#!/usr/bin/env python3
"""Sampler tests for proc memory, physical footprint, the 250 MiB line, and ownership."""
import hashlib
import json
import os
import subprocess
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

    def _sample(self, checked, cgroup=None, rss=None):
        rss_value = checked if rss is None else rss
        return {
            "checked_bytes": checked,
            "process_bytes": checked,
            "cgroup_bytes": cgroup,
            "processes": [{"role": "runtime", "bytes": checked, "rss_bytes": rss_value}],
            "rss_bytes": rss_value,
        }

    def test_collect_sample_cgroup_and_judge_samples(self):
        owned = {1: {"role": "runtime"}, 2: {"role": "did_provider"}}

        def read_pid(pid):
            return {"checked_bytes": 10 if pid == 1 else 15, "rss_bytes": 20 if pid == 1 else 30}

        counted = measure.collect_sample(owned, read_pid, None)
        self.assertEqual((counted["checked_bytes"], counted["process_bytes"], counted["rss_bytes"]), (50, 25, 50))
        self.assertEqual(counted["processes"], [
            {"role": "runtime", "bytes": 10, "rss_bytes": 20},
            {"role": "did_provider", "bytes": 15, "rss_bytes": 30},
        ])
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
        accepted_peak = measure.judge_samples(
            under, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=False)
        self.assertEqual(
            sum(row["rss_bytes"] for row in accepted_peak["processes"]),
            accepted_peak["rss_bytes"])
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
        # RSS over the 250 MiB budget must fail even when PSS/footprint and cgroup are under budget.
        rss_over = [
            dict(self._sample(220 * MIB, cgroup=221 * MIB, rss=300 * MIB),
                 checked_bytes=300 * MIB),
            dict(self._sample(220 * MIB, cgroup=221 * MIB, rss=220 * MIB),
                 checked_bytes=221 * MIB),
            dict(self._sample(220 * MIB, cgroup=221 * MIB, rss=220 * MIB),
                 checked_bytes=221 * MIB),
        ]
        rss_refused = measure.judge_samples(
            rss_over, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)
        self.assertFalse(rss_refused["pass"])
        self.assertEqual(rss_refused["peak_bytes"], 300 * MIB)
        self.assertEqual(rss_refused["rss_bytes"], 300 * MIB)
        self.assertEqual(rss_refused["cgroup_bytes"], 221 * MIB)
        self.assertIn("250", rss_refused["cause"])
        rss_at_limit = [dict(self._sample(220 * MIB, cgroup=221 * MIB, rss=250 * MIB),
                             checked_bytes=250 * MIB)] * 3
        self.assertTrue(measure.judge_samples(
            rss_at_limit, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)["pass"])
        rss_one_over = [dict(self._sample(220 * MIB, cgroup=221 * MIB, rss=250 * MIB + 1),
                             checked_bytes=250 * MIB + 1)] * 3
        self.assertFalse(measure.judge_samples(
            rss_one_over, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)["pass"])
        cgroup_over = [dict(self._sample(220 * MIB, cgroup=250 * MIB + 1, rss=220 * MIB),
                            checked_bytes=250 * MIB + 1)] * 3
        self.assertFalse(measure.judge_samples(
            cgroup_over, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)["pass"])
        for bad_rss in (None, -1, True, "10"):
            bad = [{
                "checked_bytes": 10, "process_bytes": 10, "cgroup_bytes": None,
                "processes": [{"role": "runtime", "bytes": 10, "rss_bytes": 10}], "rss_bytes": bad_rss,
            }] * 3
            with self.assertRaises(measure.MeasurementError):
                measure.judge_samples(
                    bad, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=False)
        missing_process = [{
            "checked_bytes": 10, "cgroup_bytes": None,
            "processes": [{"role": "runtime", "bytes": 10, "rss_bytes": 10}], "rss_bytes": 10,
        }] * 3
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.judge_samples(
                missing_process, candidate=candidate, platform="linux-amd64",
                binary_sha256=digest, require_cgroup=False)
        self.assertIn("incomplete", str(caught.exception))
        # Swapping the largest RSS consumer between Runtime and a provider must produce distinct receipts.
        runtime_heavy = [
            measure.collect_sample(
                owned,
                lambda pid: {"checked_bytes": 10 * MIB, "rss_bytes": 200 * MIB if pid == 1 else 60 * MIB},
                cgroup_bytes=20 * MIB,
            )
            for _ in range(3)
        ]
        provider_heavy = [
            measure.collect_sample(
                owned,
                lambda pid: {"checked_bytes": 10 * MIB, "rss_bytes": 60 * MIB if pid == 1 else 200 * MIB},
                cgroup_bytes=20 * MIB,
            )
            for _ in range(3)
        ]
        runtime_receipt = measure.judge_samples(
            runtime_heavy, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)
        provider_receipt = measure.judge_samples(
            provider_heavy, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)
        self.assertFalse(runtime_receipt["pass"])
        self.assertFalse(provider_receipt["pass"])
        self.assertNotEqual(runtime_receipt, provider_receipt)
        self.assertEqual(runtime_receipt["processes"], [
            {"role": "runtime", "bytes": 10 * MIB, "rss_bytes": 200 * MIB},
            {"role": "did_provider", "bytes": 10 * MIB, "rss_bytes": 60 * MIB},
        ])
        self.assertEqual(provider_receipt["processes"], [
            {"role": "runtime", "bytes": 10 * MIB, "rss_bytes": 60 * MIB},
            {"role": "did_provider", "bytes": 10 * MIB, "rss_bytes": 200 * MIB},
        ])
        # Missing, invalid, or mismatched per-process RSS entries must be refused.
        for bad_procs in (
            [],
            [{"role": "runtime", "bytes": 10}],
            [{"role": "runtime", "bytes": 10, "rss_bytes": -1}],
            [{"role": "runtime", "bytes": 10, "rss_bytes": True}],
            [{"role": "runtime", "bytes": 10, "rss_bytes": 5}],
        ):
            bad = [{
                "checked_bytes": 10, "process_bytes": 10, "cgroup_bytes": None,
                "processes": bad_procs, "rss_bytes": 10,
            }] * 3
            with self.assertRaises(measure.MeasurementError):
                measure.judge_samples(
                    bad, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=False)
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

    def test_judge_samples_receipt_keeps_matching_memory_totals(self):
        digest = "sha256:" + "ab" * 32
        candidate = "c" * 40
        owned = {1: {"role": "runtime"}, 2: {"role": "did_provider"}}

        def checked_peak(_pid):
            return {"checked_bytes": 200 * MIB, "rss_bytes": 60 * MIB}

        def rss_peak(_pid):
            return {"checked_bytes": 50 * MIB, "rss_bytes": 127 * MIB + 512 * 1024}

        samples = [
            measure.collect_sample(owned, checked_peak, None),
            measure.collect_sample(owned, rss_peak, None),
            measure.collect_sample(owned, checked_peak, None),
        ]
        receipt = measure.judge_samples(
            samples, candidate=candidate, platform="darwin-arm64", binary_sha256=digest, require_cgroup=False)
        process_rss = sum(row["rss_bytes"] for row in receipt["processes"])
        self.assertEqual(process_rss, receipt["rss_bytes"])
        self.assertEqual(receipt["rss_bytes"], 255 * MIB)
        self.assertEqual(
            sum(row["bytes"] for row in receipt["peak_processes"]),
            receipt["samples"][0]["process_bytes"])
        self.assertEqual(
            sum(row["bytes"] for row in receipt["process_peak_processes"]),
            receipt["process_bytes"])
        self.assertEqual(receipt["process_bytes"], 400 * MIB)
        self.assertEqual(receipt["rss_peak_bytes"], 255 * MIB)
        self.assertEqual(len(receipt["samples"]), 3)
        self.assertEqual(receipt["samples"][0]["processes"], samples[0]["processes"])
        self.assertEqual(receipt["samples"][1]["rss_bytes"], 255 * MIB)
        self.assertEqual(
            sum(row["rss_bytes"] for row in receipt["samples"][1]["processes"]),
            receipt["samples"][1]["rss_bytes"])
        self.assertEqual(receipt["samples"][0]["process_bytes"], 400 * MIB)
        self.assertNotEqual(
            sum(row["bytes"] for row in receipt["processes"]),
            receipt["process_bytes"])

    def _release_file(self, name, body):
        path = self.root / "bin" / name
        path.write_bytes(body)
        path.chmod(0o700)
        return path

    def _provenance_receipt(self, overrides=None, omit=()):
        receipts = self.root / "receipts"
        receipts.mkdir(exist_ok=True)
        binaries = {}
        for path in sorted((self.root / "bin").iterdir(), key=lambda item: item.name):
            if not measure._release_binary_name(path.name) or path.name in omit or path.is_symlink():
                continue
            entry = {
                "sha256": "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest(),
                "cargo_profile": "release",
                "release_settings": "shipped",
                "profile_overrides": [],
            }
            if overrides and path.name in overrides:
                entry.update(overrides[path.name])
            binaries[path.name] = entry
        payload = {"schema": measure.PROVENANCE_SCHEMA, "binaries": binaries}
        path = receipts / "source-home-build-provenance.json"
        if path.is_symlink():
            path.unlink()
        path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        runtime = self.root / "bin" / "elastos"
        if runtime.is_file() and not runtime.is_symlink():
            runtime_sha = "sha256:" + hashlib.sha256(runtime.read_bytes()).hexdigest()
            components = self.root / "components.json"
            if not components.exists():
                components.write_text("{}\n", encoding="utf-8")
            capsules = receipts / "source-home-capsules.json"
            if not capsules.exists():
                capsules.write_text(
                    '{"schema": "elastos.source-home.managed-capsules/v1"}\n', encoding="utf-8")
            (receipts / "source-home-installation.json").write_text(json.dumps({
                "schema": measure.INSTALL_SCHEMA,
                "source": {"commit": "a" * 40, "tree": "b" * 40, "clean": True},
                "runtime": {"parity": True, "built_sha256": runtime_sha,
                            "installed_sha256": runtime_sha},
                "components_sha256": "sha256:" + hashlib.sha256(components.read_bytes()).hexdigest(),
                "source_home_capsule_metadata_receipt_sha256":
                    "sha256:" + hashlib.sha256(capsules.read_bytes()).hexdigest(),
                "platform": "linux-amd64",
                "installation_time_utc": "2026-12-20T00:00:00Z",
            }) + "\n", encoding="utf-8")
        return path

    def test_release_gate_refuses_a_link_and_a_changed_hash(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        provider = self._release_file("model-provider", b"release-provider")
        note = bindir / "README"
        note.write_bytes(b"attempt to add with overflow")
        quiet = self._release_file("chain-provider", b"chain-bytes")
        quiet.chmod(0o644)
        self._provenance_receipt()
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("unclassified", str(caught.exception))
        note.unlink()
        self._provenance_receipt()
        measure.assert_release_binaries(self.root)
        # A synthetic receipt with a release Runtime and a dev provider must fail.
        self._provenance_receipt(overrides={"model-provider": {"cargo_profile": "dev"}})
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("debug build", str(caught.exception))
        self.assertIn("model-provider", str(caught.exception))
        self._provenance_receipt()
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
        runtime = self._release_file("elastos", b"release-bytes")
        self._release_file("did-provider", b"did-bytes")
        self._provenance_receipt()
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
        self.assertIn("missing: elastos", str(caught.exception))

    def test_release_gate_binds_per_binary_shipped_release_provenance(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        provider = self._release_file("model-provider", b"release-provider")
        self._release_file("shell", b"release-shell")
        chain = self._release_file("chain-provider", b"chain-bytes")
        chain.chmod(0o644)
        self._provenance_receipt()
        measure.assert_release_binaries(self.root, required_binaries=("elastos", "model-provider"))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, required_binaries=("elastos", "wallet-provider"))
        self.assertIn("wallet-provider", str(caught.exception))
        # Missing provenance for one provider must fail even when Runtime is release/shipped.
        self._provenance_receipt(omit=("model-provider",))
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("has no build provenance", str(caught.exception))
        # Override provider profile must fail.
        self._provenance_receipt(overrides={"model-provider": {"cargo_profile": "override"}})
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("not a release build", str(caught.exception))
        # CI release profile overrides must fail the shipped release gate.
        self._provenance_receipt(overrides={
            "elastos": {
                "release_settings": "overridden",
                "profile_overrides": ["CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "CARGO_PROFILE_RELEASE_LTO"],
            },
        })
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("shipped release settings", str(caught.exception))
        # Non-empty profile_overrides must fail even if release_settings says shipped.
        self._provenance_receipt(overrides={"model-provider": {"profile_overrides": ["RUSTFLAGS"]}})
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("shipped release settings", str(caught.exception))
        # Swapping a provider binary after stamping provenance must fail by SHA-256.
        self._provenance_receipt()
        provider.write_bytes(b"dev-provider-bytes")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("does not match its build provenance", str(caught.exception))
        provider.write_bytes(b"release-provider")
        # Malformed, missing, or symlinked provenance receipt must fail.
        receipt_path = self.root / "receipts" / "source-home-build-provenance.json"
        receipt_path.write_text("{", encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("unreadable", str(caught.exception))
        receipt_path.write_text(json.dumps({"schema": "wrong/v0", "binaries": {"elastos": {}}}), encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("invalid", str(caught.exception))
        outside = self.root / "outside-provenance.json"
        outside.write_text("{}", encoding="utf-8")
        receipt_path.unlink()
        receipt_path.symlink_to(outside)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))
        receipt_path.unlink()
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        # An absent record names itself; the installer writes it in its own unit.
        self.assertEqual(str(caught.exception), "build provenance receipt is missing")
        self._provenance_receipt()
        # A matching installation receipt passes, while one declaring cargo_profile or wrong hash fails.
        inst_path = self.root / "receipts" / "source-home-installation.json"
        runtime_sha = "sha256:" + hashlib.sha256(runtime.read_bytes()).hexdigest()
        valid_inst = {
            "schema": measure.INSTALL_SCHEMA,
            "source": {"commit": "a" * 40, "tree": "b" * 40, "clean": True},
            "runtime": {"built_sha256": runtime_sha, "installed_sha256": runtime_sha, "parity": True},
            "components_sha256": "sha256:" + "c" * 64,
            "source_home_capsule_metadata_receipt_sha256": "sha256:" + "d" * 64,
            "platform": "linux-amd64",
            "installation_time_utc": "2026-12-20T00:00:00Z",
        }
        inst_path.write_text(json.dumps(valid_inst, indent=2) + "\n", encoding="utf-8")
        measure.assert_release_binaries(self.root)
        for bad_inst in (
            {**valid_inst, "runtime": {**valid_inst["runtime"], "cargo_profile": "dev"}},
            {**valid_inst, "runtime": {**valid_inst["runtime"], "cargo_profile": "release"}},
            {**valid_inst, "cargo_profile": "dev"},
            {**valid_inst, "runtime": {**valid_inst["runtime"], "installed_sha256": "sha256:" + "0" * 64}},
            {**valid_inst, "schema": "wrong/v0"},
        ):
            inst_path.write_text(json.dumps(bad_inst, indent=2) + "\n", encoding="utf-8")
            with self.assertRaises(measure.MeasurementError) as caught:
                measure.assert_release_binaries(self.root)
            self.assertIn("conflicts with release build provenance", str(caught.exception))
        inst_path.unlink()
        inst_path.symlink_to(outside)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))
        inst_path.unlink()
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
        self._provenance_receipt()
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("unclassified", str(caught.exception))
        marked.unlink()
        self._provenance_receipt()
        measure.assert_release_binaries(self.root)
        shell.unlink()
        shell.symlink_to(helper)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))
        shell.unlink()
        shell = self._release_file("shell", b"shell-bytes")
        runtime.unlink()
        runtime.symlink_to(helper)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("regular file", str(caught.exception))

    def test_release_gate_requires_every_provenance_binary_on_disk(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        provider = self._release_file("model-provider", b"release-provider")
        self._provenance_receipt()
        measure.assert_release_binaries(self.root, required_binaries=("elastos", "model-provider"))
        path = self.root / "receipts" / "source-home-build-provenance.json"
        payload = json.loads(path.read_text(encoding="utf-8"))
        payload["binaries"]["shell"] = {
            "sha256": "sha256:" + hashlib.sha256(b"shell-bytes").hexdigest(),
            "cargo_profile": "dev",
            "release_settings": "shipped",
            "profile_overrides": [],
        }
        path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, required_binaries=("elastos", "model-provider"))
        self.assertIn("shell", str(caught.exception))
        self._release_file("shell", b"shell-bytes")
        payload["binaries"]["shell"]["sha256"] = "sha256:" + hashlib.sha256(b"shell-bytes").hexdigest()
        payload["binaries"]["shell"]["cargo_profile"] = "release"
        path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        measure.assert_release_binaries(self.root, required_binaries=("elastos", "model-provider", "shell"))
        runtime_sha = "sha256:" + hashlib.sha256(runtime.read_bytes()).hexdigest()
        self.assertEqual(measure.runtime_sha256(runtime, {"runtime": {"installed_sha256": runtime_sha}}), runtime_sha)
        self.assertTrue(provider.is_file())

    def test_release_gate_keeps_private_binary_names_out_of_errors(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        self._release_file("elastos", b"release-bytes")
        self._provenance_receipt()
        secret = self._release_file("SuperSecretToken-provider", b"secret-bytes")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertNotIn("SuperSecretToken", str(caught.exception))
        self.assertIn("provenance", str(caught.exception))
        self.assertTrue(secret.is_file())
        secret.unlink()
        for private_name in (
            "TOKEN-provider",
            "foo.bar-provider",
            "-provider",
        ):
            with self.subTest(private_name=private_name):
                path = bindir / private_name
                path.write_bytes(b"secret-bytes")
                path.chmod(0o700)
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertNotIn(private_name, str(caught.exception))
                path.unlink()
        for ignored_name in ("TOKEN-PROVIDER", "token provider", "token-provider?", "elastos.bak"):
            with self.subTest(ignored_name=ignored_name):
                path = bindir / ignored_name
                path.write_bytes(b"secret-bytes")
                path.chmod(0o700)
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertNotIn(ignored_name, str(caught.exception))
                path.unlink()
        public = self._release_file("model-provider", b"provider-bytes")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, required_binaries=("elastos", "model-provider"))
        self.assertIn("model-provider", str(caught.exception))
        self.assertTrue(public.is_file())

    def test_release_gate_refuses_debug_browser_vz_engine_supervisor(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        self._release_file("elastos", b"release-bytes")
        supervisor = self._release_file("browser-vz-engine-supervisor", b"debug-supervisor")
        self._provenance_receipt(overrides={
            "browser-vz-engine-supervisor": {"cargo_profile": "dev"},
        })
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("browser-vz-engine-supervisor", str(caught.exception))
        self.assertIn("debug build", str(caught.exception))
        self.assertTrue(supervisor.is_file())
        self._provenance_receipt()
        measure.assert_release_binaries(self.root)
        self.assertTrue(measure._release_binary_name("browser-vz-engine-supervisor"))
        self.assertFalse(measure._release_binary_name("Browser-vz-engine-supervisor"))
        self.assertFalse(measure._release_binary_name("browser-vz-engine-supervisor?"))
        supervisor.unlink()
        with self.assertRaises(measure.MeasurementError) as missing:
            measure.assert_release_binaries(
                self.root, required_binaries=("elastos", "browser-vz-engine-supervisor"))
        self.assertEqual(
            str(missing.exception),
            "installed release binary is missing: browser-vz-engine-supervisor")


    def test_receipts_and_budget_refuse_repeated_keys(self):
        # A repeated key must never be resolved to its last value.
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.home_idle_budget_bytes(text='{"home_idle_ram_mib": 1, "home_idle_ram_mib": 250}')
        self.assertEqual(str(caught.exception), "performance budget file repeats a key")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.home_idle_budget_bytes(text='{"home_idle_ram_mib": NaN}')
        self.assertEqual(str(caught.exception), "performance budget file is unreadable")
        bindir = self.root / "bin"
        bindir.mkdir()
        self._release_file("elastos", b"release-bytes")
        provider = self._release_file("did-provider", b"did-bytes")
        path = self._provenance_receipt()
        measure.assert_release_binaries(self.root)
        sha = "sha256:" + hashlib.sha256(provider.read_bytes()).hexdigest()
        runtime_sha = "sha256:" + hashlib.sha256(b"release-bytes").hexdigest()

        def record(profile, digest):
            return json.dumps({"sha256": digest, "cargo_profile": profile,
                               "release_settings": "shipped", "profile_overrides": []})

        # The reviewer's case: did-provider recorded twice, dev first and release second.
        path.write_text(
            '{"schema": "%s", "binaries": {"elastos": %s, "did-provider": %s, "did-provider": %s}}'
            % (measure.PROVENANCE_SCHEMA, record("release", runtime_sha), record("dev", sha), record("release", sha)),
            encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "build provenance receipt repeats a key")
        path.write_text(
            '{"schema": "%s", "schema": "%s", "binaries": {"elastos": %s, "did-provider": %s}}'
            % ("wrong/v0", measure.PROVENANCE_SCHEMA, record("release", runtime_sha), record("release", sha)),
            encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "build provenance receipt repeats a key")
        self._provenance_receipt()
        measure.assert_release_binaries(self.root)
        install = self.root / "receipts" / "source-home-installation.json"
        runtime = json.dumps({"built_sha256": runtime_sha, "installed_sha256": runtime_sha, "parity": True})
        install.write_text('{"runtime": %s, "runtime": %s}' % (runtime, runtime), encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "installation receipt repeats a key")
        install.write_text('{"runtime": %s}' % runtime, encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("conflicts with release build provenance", str(caught.exception))
        nested = '{"a": {"b": 1, "b": 2}}'
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.strict_json_loads(nested, "installation receipt")
        self.assertEqual(str(caught.exception), "installation receipt repeats a key")
        self.assertEqual(measure.strict_json_loads('{"a": {"b": 1}}', "x"), {"a": {"b": 1}})

    def test_every_measurement_error_is_a_fixed_or_vetted_sentence(self):
        """A new MeasurementError form must be reviewed before it reaches a receipt."""
        import ast
        tree = ast.parse((REPO / "scripts" / "perf_measure.py").read_text(encoding="utf-8"))
        vetted_calls = {"_missing_release_binaries", "_binary_provenance_error", "_idle_cause"}
        forms = []
        for node in ast.walk(tree):
            if not (isinstance(node, ast.Call) and getattr(node.func, "id", None) == "MeasurementError"):
                continue
            self.assertEqual(len(node.args), 1, ast.dump(node))
            first = node.args[0]
            if isinstance(first, ast.Constant):
                self.assertIsInstance(first.value, str)
                forms.append("constant")
            elif isinstance(first, ast.Name):
                self.assertIn(first.id, {"cause", "subject"}, ast.dump(node))
                forms.append(first.id)
            elif isinstance(first, ast.Call):
                self.assertIn(getattr(first.func, "id", None), vetted_calls, ast.dump(node))
                forms.append("call")
            else:
                self.assertIsInstance(first, ast.JoinedStr, ast.dump(node))
                names = {value.value.id for value in first.values if isinstance(value, ast.FormattedValue)}
                self.assertLessEqual(names, {"subject"}, ast.dump(node))
                forms.append("subject")
        self.assertIn("constant", forms)
        self.assertIn("subject", forms)


    def test_capsule_executable_needs_its_own_release_record(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        self._release_file("elastos", b"release-bytes")
        self._provenance_receipt()
        cli = self.root / "capsules/home-cli/bin/home-cli"
        cli.parent.mkdir(parents=True)
        cli.write_bytes(b"\x7fELF-debug-home-cli")
        cli.chmod(0o755)
        found = {"capsules/home-cli/bin/home-cli": "home-cli"}
        measure.assert_release_binaries(self.root)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, executables=found)
        self.assertEqual(str(caught.exception), "installed binary home-cli has no build provenance")
        path = self.root / "receipts/source-home-build-provenance.json"
        receipt = json.loads(path.read_text(encoding="utf-8"))
        entry = {"sha256": "sha256:" + hashlib.sha256(cli.read_bytes()).hexdigest(), "cargo_profile": "dev",
                 "release_settings": "shipped", "profile_overrides": []}
        receipt["binaries"]["capsules/home-cli/bin/home-cli"] = entry
        path.write_text(json.dumps(receipt), encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, executables=found)
        self.assertEqual(str(caught.exception), "installed binary home-cli is a debug build")
        entry["cargo_profile"] = "release"
        path.write_text(json.dumps(receipt), encoding="utf-8")
        measure.assert_release_binaries(self.root, executables=found)
        # A recorded capsule executable that is gone is refused, by its path never by name.
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "installed release binary is missing")
        cli.unlink()
        cli.symlink_to(self.root / "bin/elastos")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, executables=found)
        self.assertIn("regular file", str(caught.exception))
        for bad in ("bin/elastos", "/etc/passwd", "capsules/home-cli/../../bin/elastos", "capsules/Home/x"):
            with self.subTest(bad=bad):
                with self.assertRaises(measure.MeasurementError):
                    measure.assert_release_binaries(self.root, executables={bad: "home-cli"})

    def test_lowercase_private_name_stays_out_of_errors(self):
        names = measure.public_component_names()
        for public in ("localhost-provider", "browser-local-exit", "home-cli", "elastos", "browser-vz-engine-supervisor"):
            self.assertIn(public, names)
        private = "sample-private-label-provider"
        self.assertNotIn(private, names)
        self.assertFalse(measure._public_binary_name(private))
        bindir = self.root / "bin"
        bindir.mkdir()
        self._release_file("elastos", b"release-bytes")
        self._release_file(private, b"private-bytes")
        self._provenance_receipt(overrides={private: {"cargo_profile": "dev"}})
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "installed binary is a debug build")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, required_binaries=("elastos", "other-private-provider"))
        self.assertEqual(str(caught.exception), "installed release binary is missing")
        manifest = self.root / "components.json"
        manifest.write_text('{"external": {"x-provider": {}, "x-provider": {}}}', encoding="utf-8")
        with self.assertRaises(measure.MeasurementError):
            measure.public_component_names(manifest)

    def test_unlisted_role_never_enters_a_sample_or_receipt(self):
        owned = {1: {"role": "runtime"}, 2: {"role": "private_label_provider"}}
        total, rows = measure.sum_owned_memory(owned, {1: 10, 2: 20})
        self.assertEqual(total, 30)
        self.assertEqual([row["role"] for row in rows], ["runtime", "other"])
        self.assertNotIn("private_label_provider", [row["role"] for row in rows])
        sample = measure.collect_sample(
            owned, lambda _pid: {"checked_bytes": 10, "rss_bytes": 10}, None)
        self.assertNotIn("private_label_provider", [row["role"] for row in sample["processes"]])
        digest = "sha256:" + "ab" * 32
        judged = measure.judge_samples(
            [sample, sample, sample], candidate="c" * 40, platform="linux-amd64",
            binary_sha256=digest, require_cgroup=False)
        self.assertNotIn("private_label_provider", json.dumps(judged))

    def test_judge_samples_refuses_bad_identity_and_short_checked_bytes(self):
        digest = "sha256:" + "ab" * 32
        sample = self._sample(10)
        with self.assertRaises(measure.MeasurementError):
            measure.judge_samples(
                [sample, sample, sample], candidate="HEAD", platform="linux-amd64",
                binary_sha256=digest, require_cgroup=False)
        with self.assertRaises(measure.MeasurementError):
            measure.judge_samples(
                [sample, sample, sample], candidate="c" * 40, platform="linux-amd64",
                binary_sha256="deadbeef", require_cgroup=False)
        short = dict(sample, checked_bytes=1)
        with self.assertRaises(measure.MeasurementError):
            measure.judge_samples(
                [short, short, short], candidate="c" * 40, platform="linux-amd64",
                binary_sha256=digest, require_cgroup=False)

    def test_ascii_uint_and_strict_reads_refuse_hostile_numbers(self):
        with self.assertRaises(measure.MeasurementError):
            measure.parse_ascii_uint("١٢٣", "bad")
        with self.assertRaises(measure.MeasurementError):
            measure.parse_ascii_uint("+1", "bad")
        with self.assertRaises(measure.MeasurementError):
            measure.parse_ascii_uint("1_000", "bad")
        self.assertEqual(measure.parse_ascii_uint("42", "bad"), 42)
        target = self.root / "budget.json"
        target.write_text('{"home_idle_ram_mib": 250}\n', encoding="utf-8")
        link = self.root / "budget.link"
        link.symlink_to(target)
        with self.assertRaises(measure.MeasurementError):
            measure.home_idle_budget_bytes(link)

    def test_build_idle_receipt_records_release_mode(self):
        sample = {"schema": "perf-idle-ram/v1", "pass": True}
        ungated = measure.build_idle_receipt(
            sample_receipt=sample, release_gate=False, release_verified=False,
            cleanup_result={"passed": True}, failure=None,
            candidate="c" * 40, platform="linux-amd64",
            binary_sha256="sha256:" + "ab" * 32)
        gated = measure.build_idle_receipt(
            sample_receipt=sample, release_gate=True, release_verified=True,
            cleanup_result={"passed": True}, failure=None,
            candidate="c" * 40, platform="linux-amd64",
            binary_sha256="sha256:" + "ab" * 32)
        self.assertEqual((ungated["release_gate"], ungated["release_verified"], ungated["pass"]),
                         (False, False, True))
        self.assertEqual((gated["release_gate"], gated["release_verified"], gated["pass"]),
                         (True, True, True))
        failed = measure.build_idle_receipt(
            sample_receipt=sample, release_gate=True, release_verified=False,
            cleanup_result={"passed": False}, failure=None,
            candidate="c" * 40, platform="linux-amd64",
            binary_sha256="sha256:" + "ab" * 32)
        self.assertFalse(failed["pass"])
        self.assertFalse(failed["cleanup_passed"])

    def test_public_component_names_fail_closed_when_manifest_is_missing(self):
        missing = self.root / "missing-components.json"
        with self.assertRaises(measure.MeasurementError):
            measure.public_component_names(missing)

    def test_installation_receipt_requires_schema_capsule_hash_and_time(self):
        digest = "sha256:" + "ab" * 32
        receipt = {
            "schema": measure.INSTALL_SCHEMA,
            "source": {"commit": "c" * 40, "tree": "d" * 40, "clean": True},
            "runtime": {"parity": True, "built_sha256": digest, "installed_sha256": digest},
            "components_sha256": digest,
            "source_home_capsule_metadata_receipt_sha256": digest,
            "platform": "linux-amd64",
            "installation_time_utc": "2026-12-20T00:00:00Z",
        }
        self.assertEqual(
            measure.validate_installation_receipt(receipt, expected_platform="linux-amd64"),
            "linux-amd64")
        for key in ("schema", "source_home_capsule_metadata_receipt_sha256",
                    "installation_time_utc"):
            broken = dict(receipt)
            broken.pop(key)
            with self.subTest(missing=key):
                with self.assertRaises(measure.PublicFailure):
                    measure.validate_installation_receipt(broken)

    def test_build_provenance_refuses_extra_keys(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        self._release_file("elastos", b"release-bytes")
        path = self._provenance_receipt()
        parsed = json.loads(path.read_text(encoding="utf-8"))
        parsed["extra"] = True
        path.write_text(json.dumps(parsed), encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "build provenance receipt is invalid")
        parsed.pop("extra")
        parsed["binaries"]["elastos"]["note"] = "no"
        path.write_text(json.dumps(parsed), encoding="utf-8")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(str(caught.exception), "build provenance receipt is invalid")

    def test_sample_process_refuses_a_reused_pid_identity(self):
        with self.assertRaises(measure.MeasurementError):
            measure.sample_process(os.getpid(), identity=(os.getuid() + 1, "not-this-start"))

    def test_strict_reads_refuse_symlink_and_oversize_budget(self):
        target = self.root / "budget.json"
        target.write_text('{"home_idle_ram_mib": 250}\n', encoding="utf-8")
        link = self.root / "budget.link"
        link.symlink_to(target)
        with self.assertRaises(measure.MeasurementError):
            measure.read_regular_bytes(link, 64, "performance budget file")
        huge = self.root / "huge.json"
        huge.write_bytes(b"x" * 65)
        with self.assertRaises(measure.MeasurementError):
            measure.read_regular_bytes(huge, 64, "performance budget file")
        self.assertEqual(
            measure.read_regular_bytes(target, 64, "performance budget file"),
            target.read_bytes())

    def test_public_failure_fixed_refuses_arbitrary_text(self):
        leaked = measure.PublicFailure.fixed("/tmp/private home failed")
        self.assertEqual(str(leaked), "idle memory journey failed")
        kept = measure.PublicFailure.fixed("build provenance receipt is missing")
        self.assertEqual(str(kept), "build provenance receipt is missing")

    def test_linux_identity_uses_start_ticks_not_ps_dates(self):
        pid = 77
        self.proc(pid, "Rss:                  8 kB\nPss:                  4 kB\n")
        (self.root / str(pid) / "status").write_text(
            "Uid:\t%d\t%d\t%d\t%d\n" % ((os.getuid(),) * 4), encoding="utf-8")
        (self.root / str(pid) / "stat").write_text(
            "77 (elastos) S 1 77 77 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 555 0\n",
            encoding="utf-8")
        identity = measure.canonical_pid_identity(
            os.getuid(), "Sun Dec  7 00:00:00 2026", start_ticks=555, platform="linux")
        sample = measure.sample_process(
            pid, proc_root=self.root, platform="linux", identity=identity)
        self.assertEqual(sample["checked_bytes"], 4 * 1024)
        with self.assertRaises(measure.MeasurementError):
            measure.sample_process(
                pid, proc_root=self.root, platform="linux",
                identity=(os.getuid(), "Sun Dec 7 00:00:00 2026"))

    def test_kubo_provenance_accepts_a_non_cargo_digest(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        kubo = self._release_file("kubo", b"kubo-bytes")
        self._provenance_receipt()
        path = self.root / "receipts/source-home-build-provenance.json"
        parsed = json.loads(path.read_text(encoding="utf-8"))
        parsed["binaries"]["kubo"] = {
            "sha256": "sha256:" + hashlib.sha256(kubo.read_bytes()).hexdigest()}
        path.write_text(json.dumps(parsed), encoding="utf-8")
        measure.assert_release_binaries(self.root)
        self.assertTrue(runtime.is_file())

    def test_kubo_capsule_ipfs_accepts_a_non_cargo_digest(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = self._release_file("elastos", b"release-bytes")
        kubo = self._release_file("kubo", b"kubo-bytes")
        capsule = self.root / "capsules/kubo"
        capsule.mkdir(parents=True)
        ipfs = capsule / "ipfs"
        ipfs.write_bytes(b"\x7fELF-kubo-ipfs")
        ipfs.chmod(0o755)
        self._provenance_receipt()
        path = self.root / "receipts/source-home-build-provenance.json"
        parsed = json.loads(path.read_text(encoding="utf-8"))
        parsed["binaries"]["kubo"] = {
            "sha256": "sha256:" + hashlib.sha256(kubo.read_bytes()).hexdigest()}
        parsed["binaries"]["capsules/kubo/ipfs"] = {
            "sha256": "sha256:" + hashlib.sha256(ipfs.read_bytes()).hexdigest()}
        path.write_text(json.dumps(parsed), encoding="utf-8")
        measure.assert_release_binaries(
            self.root, executables={"capsules/kubo/ipfs": "kubo"})
        self.assertTrue(runtime.is_file())


if __name__ == "__main__":
    unittest.main()
