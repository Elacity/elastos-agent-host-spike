#!/usr/bin/env python3
"""Sampler tests for proc memory, physical footprint, the 250 MiB line, and ownership."""
import hashlib
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import perf_measure as measure

MIB = 1024 * 1024


class MeasureTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)

    def proc(self, pid, rollup=None, status=None, rollup_dir=False):
        base = self.root / str(pid)
        base.mkdir()
        if rollup_dir:
            (base / "smaps_rollup").mkdir()
        elif rollup is not None:
            (base / "smaps_rollup").write_text(rollup)
        if status is not None:
            (base / "status").write_text(status)

    def test_linux_rollup_fallback_and_unreadable_pid(self):
        self.proc(4, "Rss:                 20 kB\nPss:                 15 kB\n")
        row = measure.read_linux_pid(4, self.root)
        self.assertEqual((row["pss_bytes"], row["rss_bytes"]), (15 * 1024, 20 * 1024))
        self.proc(5, status="VmRSS:\t   12 kB\n")
        fallback = measure.read_linux_pid(5, self.root)
        self.assertEqual((fallback["source"], fallback["rss_bytes"], fallback["pss_bytes"]), ("status", 12 * 1024, None))
        self.proc(6, status="VmRSS:\t   12 kB\n", rollup_dir=True)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.read_linux_pid(6, self.root)
        self.assertIn("unreadable", str(caught.exception))
        self.assertNotIn("0", str(caught.exception))
        with self.assertRaises(measure.MeasurementError):
            measure.read_linux_pid(7, self.root)
        self.proc(8)
        (self.root / "8" / "smaps_rollup").write_bytes(b"\xff")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.read_linux_pid(8, self.root)
        self.assertIn("unreadable", str(caught.exception))
        self.proc(9)
        (self.root / "9" / "status").write_bytes(b"\xff")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.read_linux_pid(9, self.root)
        self.assertIn("unreadable", str(caught.exception))
        linux = measure.sample_process(4, self.root, platform="linux")
        self.assertEqual(linux["checked_bytes"], 15 * 1024)
        fallback_sample = measure.sample_process(5, self.root, platform="linux")
        self.assertEqual(fallback_sample["checked_bytes"], 12 * 1024)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.sample_process(4, self.root, platform="haiku")
        self.assertIn("unavailable", str(caught.exception))

    def test_rusage_budget_boundary_and_child_ownership(self):
        blob = bytearray(measure.RUSAGE_V4_BYTES)
        blob[measure.PHYS_FOOTPRINT_OFFSET:measure.PHYS_FOOTPRINT_OFFSET + 8] = (123456789).to_bytes(8, "little")
        self.assertEqual(measure.phys_footprint_from_rusage_v4(bytes(blob)), 123456789)
        with self.assertRaises(measure.MeasurementError):
            measure.phys_footprint_from_rusage_v4(b"short")
        measure.cross_check_footprint(10, 10)
        measure.cross_check_footprint(0, 0)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.cross_check_footprint(0, 10)
        self.assertIn("footprint", str(caught.exception))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.cross_check_footprint(10, 0)
        self.assertIn("resident", str(caught.exception))
        if sys.platform == "darwin":
            live = measure.read_macos_footprint(os.getpid())
            self.assertGreater(live["footprint_bytes"], 0)
            self.assertGreater(live["rss_bytes"], 0)
        budget = measure.home_idle_budget_bytes()
        self.assertEqual(budget, 250 * MIB)
        self.assertFalse(measure.over_budget(budget, budget))
        self.assertTrue(measure.over_budget(budget + 1, budget))
        refused = measure.evaluate_idle_sample(budget + 1)
        self.assertFalse(refused["pass"])
        self.assertIn("250", refused["cause"])
        self.assertTrue(measure.evaluate_idle_sample(budget)["pass"])
        owned = {10: {"role": "runtime"}, 11: {"role": "model_provider"}}
        total, rows = measure.sum_owned_memory(owned, {10: budget // 2, 11: budget // 2 + 1})
        self.assertEqual(total, budget + 1)
        self.assertEqual([row["role"] for row in rows], ["runtime", "model_provider"])
        with self.assertRaises(measure.MeasurementError):
            measure.sum_owned_memory(owned, {10: 10})

    def _sample(self, checked, cgroup=None):
        return {"checked_bytes": checked, "cgroup_bytes": cgroup, "processes": [{"role": "runtime", "bytes": checked}], "rss_bytes": checked}

    def test_collect_sample_cgroup_and_judge_samples(self):
        owned = {1: {"role": "runtime"}, 2: {"role": "did_provider"}}

        def read_pid(pid):
            return {"checked_bytes": 10 if pid == 1 else 15, "rss_bytes": 20}

        counted = measure.collect_sample(owned, read_pid, None)
        self.assertEqual((counted["checked_bytes"], counted["process_bytes"], counted["rss_bytes"]), (25, 25, 40))
        capped = measure.collect_sample(owned, read_pid, 100)
        self.assertEqual(capped["checked_bytes"], 100)
        self.assertEqual(capped["cgroup_bytes"], 100)
        with self.assertRaises(measure.MeasurementError):
            measure.collect_sample(owned, read_pid, -1)

        def missing_rss(_pid):
            return {"checked_bytes": 1}

        def unreadable(_pid):
            raise measure.MeasurementError("owned process memory sample is missing")

        with self.assertRaises(measure.MeasurementError):
            measure.collect_sample(owned, missing_rss, None)
        with self.assertRaises(measure.MeasurementError):
            measure.collect_sample(owned, unreadable, None)

        group = self.root / "cgroup"
        group.mkdir()
        self.assertIsNone(measure.read_cgroup_memory(group))
        (group / "memory.current").write_text("10\n", encoding="utf-8")
        (group / "memory.peak").write_text("12\n", encoding="utf-8")
        self.assertEqual(measure.read_cgroup_memory(group), {"current_bytes": 10, "peak_bytes": 12})
        (group / "memory.current").write_text("-1\n", encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.read_cgroup_memory(group)
        self.assertIn("unreadable", str(caught.exception))
        (group / "memory.current").write_bytes(b"\xff")
        with self.assertRaises(measure.MeasurementError):
            measure.read_cgroup_memory(group)
        (group / "memory.peak").unlink()
        (group / "memory.current").write_text("10\n", encoding="utf-8")
        with self.assertRaises(measure.MeasurementError):
            measure.read_cgroup_memory(group)

        digest = "sha256:" + "ab" * 32
        candidate = "c" * 40
        under = [self._sample(10), self._sample(11), self._sample(12)]
        accepted = measure.judge_samples(
            under, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=False)
        self.assertTrue(accepted["pass"])
        self.assertEqual(accepted["platform"], "linux-amd64")
        self.assertEqual(accepted["peak_bytes"], 12)
        over = [self._sample(10), self._sample(250 * MIB + 1), self._sample(12)]
        refused = measure.judge_samples(
            over, candidate=candidate, platform="darwin-arm64", binary_sha256=digest, require_cgroup=False)
        self.assertFalse(refused["pass"])
        self.assertIn("250", refused["cause"])
        for platform in (None, "", "Linux"):
            with self.assertRaises(measure.MeasurementError) as caught:
                measure.judge_samples(
                    under, candidate=candidate, platform=platform, binary_sha256=digest, require_cgroup=False)
            self.assertIn("platform", str(caught.exception))
        with self.assertRaises(measure.MeasurementError):
            measure.judge_samples(under[:2], candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=False)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.judge_samples(
                under, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)
        self.assertIn("cgroup", str(caught.exception))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.judge_samples(
                [self._sample(10, 1), self._sample(10, 1), self._sample(10, 1)],
                candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=False)
        self.assertIn("unexpected", str(caught.exception))

    def test_release_gate_refuses_a_link_and_a_changed_hash(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = bindir / "elastos"
        runtime.write_bytes(b"release-bytes")
        runtime.chmod(0o700)
        provider = bindir / "model-provider"
        provider.write_bytes(b"release-provider")
        provider.chmod(0o700)
        note = bindir / "README"
        note.write_bytes(b"attempt to add with overflow")
        quiet = bindir / "chain-provider"
        quiet.write_bytes(b"chain-bytes")
        quiet.chmod(0o644)
        self._profile_receipt("release")
        measure.assert_release_binaries(self.root)
        self._profile_receipt("dev")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("debug build", str(caught.exception))
        self._profile_receipt("release")
        linked = bindir / "did-provider"
        linked.symlink_to(provider)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))
        linked.unlink()
        runtime.unlink()
        runtime.symlink_to(provider)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.runtime_sha256(runtime, {"runtime": {"installed_sha256": "sha256:" + "ab" * 32}})
        self.assertIn("regular file", str(caught.exception))
        runtime.unlink()
        runtime.write_bytes(b"release-bytes")
        runtime.chmod(0o700)
        (bindir / "did-provider").write_bytes(b"did-bytes")
        (bindir / "did-provider").chmod(0o700)
        measure.assert_release_binaries(self.root)
        digest = "sha256:" + hashlib.sha256(b"release-bytes").hexdigest()
        self.assertEqual(measure.runtime_sha256(runtime, {"runtime": {"installed_sha256": digest}}), digest)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.runtime_sha256(runtime, {"runtime": {"installed_sha256": "sha256:" + "d" * 64}})
        self.assertIn("does not match", str(caught.exception))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.runtime_sha256(runtime, {"runtime": {}}, limit=4)
        self.assertIn("no binary", str(caught.exception))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.runtime_sha256(runtime, {"runtime": {"installed_sha256": digest}}, limit=4)
        self.assertIn("unreadable", str(caught.exception))
        runtime.unlink()
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("no binary", str(caught.exception))

    def _release_file(self, name, body):
        path = self.root / "bin" / name
        path.write_bytes(body)
        path.chmod(0o700)
        return path

    def _profile_receipt(self, profile):
        receipts = self.root / "receipts"
        receipts.mkdir(exist_ok=True)
        payload = {"runtime": {"cargo_profile": profile}}
        (receipts / "source-home-installation.json").write_text(
            json.dumps(payload) + "\n", encoding="utf-8")

    def test_release_gate_requires_recorded_cargo_profile(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        self._release_file("model-provider", b"release-provider")
        self._release_file("shell", b"release-shell")
        chain = self._release_file("chain-provider", b"chain-bytes")
        chain.chmod(0o644)
        self._profile_receipt("dev")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("debug build", str(caught.exception))
        self._profile_receipt("release")
        measure.assert_release_binaries(self.root)
        (self.root / "receipts" / "source-home-installation.json").write_text("{", encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("release profile", str(caught.exception))
        self._profile_receipt("debug")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("release profile", str(caught.exception))
        (self.root / "receipts" / "source-home-installation.json").unlink()
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("release profile", str(caught.exception))
        self._profile_receipt("release")
        chain.unlink()
        chain.symlink_to(runtime)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))

    def test_release_gate_skips_unrelated_helper_symlinks(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        self._release_file("model-provider", b"release-provider")
        self._release_file("browser-engine-adapter", b"adapter-bytes")
        self._release_file("browser-local-exit", b"exit-bytes")
        shell = self._release_file("shell", b"shell-bytes")
        helper = self.root / "outside-helper"
        helper.write_bytes(b"attempt to add with overflow")
        for name in ("node", "python3", "debugfs", "turnserver", "crosvm", "vmlinux", "initrd"):
            (bindir / name).symlink_to(helper)
        engine = bindir / "llama-server"
        engine.symlink_to(helper)
        marked = bindir / "home-cli"
        marked.write_bytes(b"unsafe precondition(s) violated")
        marked.chmod(0o755)
        self._profile_receipt("release")
        measure.assert_release_binaries(self.root)
        shell.unlink()
        shell.symlink_to(helper)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))
        shell.unlink()
        shell.write_bytes(b"shell-bytes")
        shell.chmod(0o700)
        runtime.unlink()
        runtime.symlink_to(helper)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
