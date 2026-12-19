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
            self._sample(220 * MIB, cgroup=221 * MIB, rss=300 * MIB),
            self._sample(220 * MIB, cgroup=221 * MIB, rss=220 * MIB),
            self._sample(220 * MIB, cgroup=221 * MIB, rss=220 * MIB),
        ]
        rss_refused = measure.judge_samples(
            rss_over, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)
        self.assertFalse(rss_refused["pass"])
        self.assertEqual(rss_refused["peak_bytes"], 300 * MIB)
        self.assertEqual(rss_refused["rss_bytes"], 300 * MIB)
        self.assertEqual(rss_refused["cgroup_bytes"], 221 * MIB)
        self.assertIn("250", rss_refused["cause"])
        rss_at_limit = [self._sample(220 * MIB, cgroup=221 * MIB, rss=250 * MIB)] * 3
        self.assertTrue(measure.judge_samples(
            rss_at_limit, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)["pass"])
        rss_one_over = [self._sample(220 * MIB, cgroup=221 * MIB, rss=250 * MIB + 1)] * 3
        self.assertFalse(measure.judge_samples(
            rss_one_over, candidate=candidate, platform="linux-amd64", binary_sha256=digest, require_cgroup=True)["pass"])
        cgroup_over = [self._sample(220 * MIB, cgroup=250 * MIB + 1, rss=220 * MIB)] * 3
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
        self.assertIn("unreadable", str(caught.exception))
        self._provenance_receipt()
        # A matching installation receipt passes, while one declaring cargo_profile or wrong hash fails.
        inst_path = self.root / "receipts" / "source-home-installation.json"
        runtime_sha = "sha256:" + hashlib.sha256(runtime.read_bytes()).hexdigest()
        valid_inst = {
            "schema": measure.INSTALL_SCHEMA,
            "source": {"commit": "a" * 40, "tree": "b" * 40, "clean": True},
            "runtime": {"built_sha256": runtime_sha, "installed_sha256": runtime_sha, "parity": True},
            "components_sha256": "sha256:" + "c" * 64,
            "platform": "linux-amd64",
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

    def test_setup_source_home_stamps_per_binary_build_provenance(self):
        setup = (REPO / "scripts" / "setup-source-home.sh").read_text(encoding="utf-8")
        main = setup.split('echo "[setup-source-home] repo:', 1)[1]
        self.assertLess(
            main.index("install_collaboration_startup_config\n"),
            main.index("stamp_source_home_build_provenance\n"),
        )
        self.assertLess(
            main.index("stamp_source_home_build_provenance\n"),
            main.index('built_runtime="$(source_home_runtime_bin)"'),
        )
        start = setup.index("stamp_source_home_build_provenance() {")
        end = setup.index("\ninstall_collaboration_startup_config", start)
        function = setup[start:end]

        bindir = self.root / "bin"
        bindir.mkdir()
        (self.root / "receipts").mkdir()
        runtime = self._release_file("elastos", b"runtime-bytes")
        self._release_file("shell", b"shell-bytes")
        self._release_file("did-provider", b"did-bytes")
        self._release_file("ipfs-provider", b"ipfs-bytes")

        cargo_home = self.root / "cargo-home"
        cargo_home.mkdir()
        stamp_home = self.root / "stamp-home"
        stamp_home.mkdir()
        fake_repo = self.root / "repo"
        (fake_repo / ".cargo").mkdir(parents=True)
        (fake_repo / ".cargo" / "config.toml").write_text('[build]\nbuild-dir = "target-build"\n', encoding="utf-8")
        (fake_repo / "elastos" / ".cargo").mkdir(parents=True)
        (fake_repo / "elastos" / ".cargo" / "config.toml").write_text("[build]\n# default\n", encoding="utf-8")

        def run_stamp(extra_env):
            env = {
                key: value for key, value in os.environ.items()
                if not key.startswith((
                    "CARGO_PROFILE_RELEASE_",
                    "CARGO_TARGET_",
                    "CARGO_BUILD_",
                    "CARGO_UNSTABLE_",
                    "SETUP_SOURCE_HOME_",
                ))
                and key not in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_BOOTSTRAP")
            }
            env["CARGO_HOME"] = str(cargo_home)
            env["HOME"] = str(stamp_home)
            env.update(extra_env)
            body = "\n".join((
                "set -euo pipefail",
                f'ROOT="{fake_repo}"',
                f'DATA_DIR="{self.root}"',
                'SOURCE_HOME_BINARY_NAMES_JSON=\'["did-provider","ipfs-provider"]\'',
                f'source_home_runtime_bin() {{ printf "%s\\n" "{runtime}"; }}',
                function,
                "stamp_source_home_build_provenance",
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                env=env, capture_output=True, text=True, check=False, timeout=15)

        # Clean shipped environment passes the release gate.
        self.assertEqual(run_stamp({}).returncode, 0)
        measure.assert_release_binaries(self.root)
        # Global CI warning flag (-D warnings) and explicit non-incremental flags keep shipped settings.
        self.assertEqual(run_stamp({
            "RUSTFLAGS": "-D warnings",
            "CARGO_INCREMENTAL": "0",
            "CARGO_BUILD_INCREMENTAL": "false",
            "RUSTC_BOOTSTRAP": "0",
        }).returncode, 0)
        measure.assert_release_binaries(self.root)
        # CI journey release profile overrides are recorded and rejected by the release gate.
        self.assertEqual(run_stamp({
            "CARGO_PROFILE_RELEASE_LTO": "false",
            "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16",
        }).returncode, 0)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("shipped release settings", str(caught.exception))
        # CARGO_BUILD_RUSTFLAGS and other effective build-setting env overrides are rejected.
        for override_env in (
            {"CARGO_BUILD_RUSTFLAGS": "-C opt-level=0 -C debug-assertions=yes"},
            {"CARGO_ENCODED_RUSTFLAGS": "-C\x1fopt-level=0"},
            {"CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS": "-C opt-level=0"},
            {"CARGO_INCREMENTAL": "1"},
            {"CARGO_BUILD_INCREMENTAL": "true"},
            {"CARGO_UNSTABLE_BUILD_STD": "core"},
            {"RUSTC_BOOTSTRAP": "1"},
            {"CARGO_BUILD_TARGET": "x86_64-unknown-linux-musl"},
            {"RUSTFLAGS": "-D warnings -C opt-level=0"},
        ):
            with self.subTest(override_env=override_env):
                self.assertEqual(run_stamp(override_env).returncode, 0)
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertIn("shipped release settings", str(caught.exception))
        # Cargo config.toml build overrides in CARGO_HOME are rejected; benign config passes.
        cargo_cfg = cargo_home / "config.toml"
        for bad_toml in (
            "[profile.release]\nopt-level = 0\n",
            '[build]\nrustflags = ["-C", "opt-level=0"]\n',
            "[build]\nincremental = true\n",
            '[target.x86_64-unknown-linux-gnu]\nrustflags = ["-C", "debug-assertions=yes"]\n',
            "[unstable]\nbuild-std = ['core']\n",
        ):
            with self.subTest(bad_toml=bad_toml):
                cargo_cfg.write_text(bad_toml, encoding="utf-8")
                self.assertEqual(run_stamp({}).returncode, 0)
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertIn("shipped release settings", str(caught.exception))
        cargo_cfg.write_text('[target.x86_64-unknown-linux-musl]\nlinker = "musl-gcc"\n', encoding="utf-8")
        self.assertEqual(run_stamp({}).returncode, 0)
        measure.assert_release_binaries(self.root)
        cargo_cfg.unlink()
        cargo_cfg.symlink_to(cargo_home / "missing-config.toml")
        self.assertEqual(run_stamp({}).returncode, 0)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("shipped release settings", str(caught.exception))
        cargo_cfg.unlink()
        # Provider override marks only that provider as override and fails the release gate.
        self.assertEqual(run_stamp({"SETUP_SOURCE_HOME_IPFS_PROVIDER_BIN": str(bindir / "ipfs-provider")}).returncode, 0)
        provenance = json.loads((self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
        self.assertEqual(provenance["binaries"]["elastos"]["cargo_profile"], "release")
        self.assertEqual(provenance["binaries"]["ipfs-provider"]["cargo_profile"], "override")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("ipfs-provider is not a release build", str(caught.exception))
        # Runtime override fails the release gate.
        self.assertEqual(run_stamp({"SETUP_SOURCE_HOME_RUNTIME_BIN": str(runtime)}).returncode, 0)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("elastos is not a release build", str(caught.exception))
        # Symlink at the provenance receipt destination is refused.
        receipt_path = self.root / "receipts/source-home-build-provenance.json"
        outside = self.root / "outside-target"
        outside.write_text("keep", encoding="utf-8")
        receipt_path.unlink()
        receipt_path.symlink_to(outside)
        failed = run_stamp({})
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("unsafe", failed.stderr)
        self.assertEqual(outside.read_text(encoding="utf-8"), "keep")

    def test_setup_source_home_refuses_quoted_and_spaced_release_profile(self):
        setup = (REPO / "scripts" / "setup-source-home.sh").read_text(encoding="utf-8")
        start = setup.index("stamp_source_home_build_provenance() {")
        end = setup.index("\ninstall_collaboration_startup_config", start)
        function = setup[start:end]
        bindir = self.root / "bin"
        bindir.mkdir()
        (self.root / "receipts").mkdir()
        runtime = self._release_file("elastos", b"runtime-bytes")
        self._release_file("shell", b"shell-bytes")
        self._release_file("did-provider", b"did-bytes")
        cargo_home = self.root / "cargo-home"
        cargo_home.mkdir()
        stamp_home = self.root / "stamp-home"
        stamp_home.mkdir()
        fake_repo = self.root / "repo"
        fake_repo.mkdir()
        shadow = self.root / "no-tomllib"
        shadow.mkdir()
        (shadow / "tomllib.py").write_text("raise ImportError('forced fallback parser')\n", encoding="utf-8")

        def run_stamp():
            env = {
                key: value for key, value in os.environ.items()
                if not key.startswith((
                    "CARGO_PROFILE_RELEASE_",
                    "CARGO_TARGET_",
                    "CARGO_BUILD_",
                    "CARGO_UNSTABLE_",
                    "SETUP_SOURCE_HOME_",
                ))
                and key not in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_BOOTSTRAP")
            }
            env["CARGO_HOME"] = str(cargo_home)
            env["HOME"] = str(stamp_home)
            env["PYTHONPATH"] = str(shadow)
            body = "\n".join((
                "set -euo pipefail",
                f'ROOT="{fake_repo}"',
                f'DATA_DIR="{self.root}"',
                'SOURCE_HOME_BINARY_NAMES_JSON=\'["did-provider"]\'',
                f'source_home_runtime_bin() {{ printf "%s\\n" "{runtime}"; }}',
                function,
                "stamp_source_home_build_provenance",
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                env=env, capture_output=True, text=True, check=False, timeout=15)

        cargo_cfg = cargo_home / "config.toml"
        for bad_toml in (
            '[profile."release"]\nopt-level = 0\ndebug-assertions = true\n',
            "[profile . release]\nopt-level = 0\ndebug-assertions = true\n",
            "[profile.'release']\nopt-level = 0\n",
            'profile.release.opt-level = 0\n',
        ):
            with self.subTest(bad_toml=bad_toml):
                cargo_cfg.write_text(bad_toml, encoding="utf-8")
                stamped = run_stamp()
                self.assertEqual(stamped.returncode, 0, stamped.stderr)
                provenance = json.loads(
                    (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
                overrides = provenance["binaries"]["elastos"]["profile_overrides"]
                self.assertIn("cargo-config:profile.release", overrides)
                self.assertEqual(provenance["binaries"]["elastos"]["release_settings"], "overridden")
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertIn("shipped release settings", str(caught.exception))
        cargo_cfg.write_text('[build]\nbuild-dir = "target-build"\n', encoding="utf-8")
        self.assertEqual(run_stamp().returncode, 0)
        measure.assert_release_binaries(self.root)
        cargo_cfg.write_text("[profile.dev]\nopt-level = 0\n", encoding="utf-8")
        self.assertEqual(run_stamp().returncode, 0)
        measure.assert_release_binaries(self.root)
        cargo_cfg.write_text("[profile.Release]\nopt-level = 0\n", encoding="utf-8")
        self.assertEqual(run_stamp().returncode, 0)
        measure.assert_release_binaries(self.root)
        for bad_header in ("[]\n", "[profile.]\n", "[profile.release\n"):
            with self.subTest(bad_header=bad_header):
                cargo_cfg.write_text(bad_header + "opt-level = 0\n", encoding="utf-8")
                self.assertEqual(run_stamp().returncode, 0)
                provenance = json.loads(
                    (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
                self.assertIn("cargo-config:unreadable", provenance["binaries"]["elastos"]["profile_overrides"])
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertIn("shipped release settings", str(caught.exception))

    def test_setup_source_home_refuses_escaped_and_inline_cargo_overrides(self):
        setup = (REPO / "scripts" / "setup-source-home.sh").read_text(encoding="utf-8")
        start = setup.index("stamp_source_home_build_provenance() {")
        end = setup.index("\ninstall_collaboration_startup_config", start)
        function = setup[start:end]
        bindir = self.root / "bin"
        bindir.mkdir()
        (self.root / "receipts").mkdir()
        runtime = self._release_file("elastos", b"runtime-bytes")
        self._release_file("shell", b"shell-bytes")
        self._release_file("did-provider", b"did-bytes")
        cargo_home = self.root / "cargo-home"
        cargo_home.mkdir()
        stamp_home = self.root / "stamp-home"
        stamp_home.mkdir()
        fake_repo = self.root / "repo"
        fake_repo.mkdir()
        shadow = self.root / "no-tomllib"
        shadow.mkdir()
        (shadow / "tomllib.py").write_text("raise ImportError('forced fallback parser')\n", encoding="utf-8")

        def run_stamp():
            env = {
                key: value for key, value in os.environ.items()
                if not key.startswith((
                    "CARGO_PROFILE_RELEASE_",
                    "CARGO_TARGET_",
                    "CARGO_BUILD_",
                    "CARGO_UNSTABLE_",
                    "SETUP_SOURCE_HOME_",
                ))
                and key not in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_BOOTSTRAP")
            }
            env["CARGO_HOME"] = str(cargo_home)
            env["HOME"] = str(stamp_home)
            env["PYTHONPATH"] = str(shadow)
            body = "\n".join((
                "set -euo pipefail",
                f'ROOT="{fake_repo}"',
                f'DATA_DIR="{self.root}"',
                'SOURCE_HOME_BINARY_NAMES_JSON=\'["did-provider"]\'',
                f'source_home_runtime_bin() {{ printf "%s\\n" "{runtime}"; }}',
                function,
                "stamp_source_home_build_provenance",
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                env=env, capture_output=True, text=True, check=False, timeout=15)

        cargo_cfg = cargo_home / "config.toml"
        for bad_toml, needle in (
            ('[profile."rele\\u0061se"]\nopt-level = 0\n', "cargo-config:profile.release"),
            ('[profile."\\u0072elease"]\nopt-level = 0\ndebug-assertions = true\n', "cargo-config:profile.release"),
            ('target.x86_64-unknown-linux-gnu = { rustflags = ["-C", "opt-level=0"] }\n',
             "cargo-config:target.rustflags"),
            ('target.aarch64-apple-darwin = { rustflags = ["-C", "link-arg=-fuse-ld=lld"] }\n',
             "cargo-config:target.rustflags"),
        ):
            with self.subTest(bad_toml=bad_toml):
                cargo_cfg.write_text(bad_toml, encoding="utf-8")
                stamped = run_stamp()
                self.assertEqual(stamped.returncode, 0, stamped.stderr)
                provenance = json.loads(
                    (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
                overrides = provenance["binaries"]["elastos"]["profile_overrides"]
                self.assertTrue(
                    needle in overrides or "cargo-config:unreadable" in overrides,
                    overrides)
                self.assertEqual(provenance["binaries"]["elastos"]["release_settings"], "overridden")
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertIn("shipped release settings", str(caught.exception))
        cargo_cfg.write_text(
            'target.x86_64-unknown-linux-musl = { linker = "musl-gcc" }\n', encoding="utf-8")
        self.assertEqual(run_stamp().returncode, 0)
        measure.assert_release_binaries(self.root)
        cargo_cfg.write_text('[profile."rele\\u0061se"\nopt-level = 0\n', encoding="utf-8")
        self.assertEqual(run_stamp().returncode, 0)
        provenance = json.loads(
            (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
        self.assertIn("cargo-config:unreadable", provenance["binaries"]["elastos"]["profile_overrides"])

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

    def test_setup_source_home_refuses_escaped_inline_profile_and_invocation_config(self):
        setup = (REPO / "scripts" / "setup-source-home.sh").read_text(encoding="utf-8")
        start = setup.index("stamp_source_home_build_provenance() {")
        end = setup.index("\ninstall_collaboration_startup_config", start)
        function = setup[start:end]
        bindir = self.root / "bin"
        bindir.mkdir()
        (self.root / "receipts").mkdir()
        runtime = self._release_file("elastos", b"runtime-bytes")
        self._release_file("shell", b"shell-bytes")
        self._release_file("did-provider", b"did-bytes")
        cargo_home = self.root / "cargo-home"
        cargo_home.mkdir()
        stamp_home = self.root / "stamp-home"
        stamp_home.mkdir()
        fake_repo = self.root / "repo"
        fake_repo.mkdir()
        invoke = self.root / "invoke-dir"
        invoke.mkdir()
        (invoke / ".cargo").mkdir()
        shadow = self.root / "no-tomllib"
        shadow.mkdir()
        (shadow / "tomllib.py").write_text("raise ImportError('forced fallback parser')\n", encoding="utf-8")

        def run_stamp(cwd=None):
            env = {
                key: value for key, value in os.environ.items()
                if not key.startswith((
                    "CARGO_PROFILE_RELEASE_",
                    "CARGO_TARGET_",
                    "CARGO_BUILD_",
                    "CARGO_UNSTABLE_",
                    "SETUP_SOURCE_HOME_",
                ))
                and key not in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_BOOTSTRAP")
            }
            env["CARGO_HOME"] = str(cargo_home)
            env["HOME"] = str(stamp_home)
            env["PYTHONPATH"] = str(shadow)
            body = "\n".join((
                "set -euo pipefail",
                f'ROOT="{fake_repo}"',
                f'DATA_DIR="{self.root}"',
                'SOURCE_HOME_BINARY_NAMES_JSON=\'["did-provider"]\'',
                f'source_home_runtime_bin() {{ printf "%s\\n" "{runtime}"; }}',
                function,
                "stamp_source_home_build_provenance",
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                env=env, capture_output=True, text=True, check=False, timeout=15, cwd=cwd)

        cargo_cfg = cargo_home / "config.toml"
        for bad_toml, needle in (
            ('profile = { "rele\\u0061se" = { opt-level = 0 } }\n', "cargo-config:profile.release"),
            ('profile = { "rele\\u0061se" = { debug-assertions = true } }\n', "cargo-config:profile.release"),
            ('build = { "rust\\u0066lags" = ["-C", "opt-level=0"] }\n', "cargo-config:build.rustflags"),
            ('target.x86_64-unknown-linux-gnu = { "rust\\u0066lags" = ["-C"] }\n',
             "cargo-config:target.rustflags"),
        ):
            with self.subTest(bad_toml=bad_toml):
                cargo_cfg.write_text(bad_toml, encoding="utf-8")
                stamped = run_stamp()
                self.assertEqual(stamped.returncode, 0, stamped.stderr)
                provenance = json.loads(
                    (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
                overrides = provenance["binaries"]["elastos"]["profile_overrides"]
                self.assertTrue(
                    needle in overrides or "cargo-config:unreadable" in overrides,
                    overrides)
                self.assertEqual(provenance["binaries"]["elastos"]["release_settings"], "overridden")
                with self.assertRaises(measure.MeasurementError) as caught:
                    measure.assert_release_binaries(self.root)
                self.assertIn("shipped release settings", str(caught.exception))
        cargo_cfg.write_text('[build]\nbuild-dir = "target-build"\n', encoding="utf-8")
        invoke_cfg = invoke / ".cargo" / "config.toml"
        invoke_cfg.write_text("[profile.release]\nopt-level = 0\n", encoding="utf-8")
        stamped = run_stamp(cwd=str(invoke))
        self.assertEqual(stamped.returncode, 0, stamped.stderr)
        provenance = json.loads(
            (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
        overrides = provenance["binaries"]["elastos"]["profile_overrides"]
        self.assertTrue(
            "cargo-config:profile.release" in overrides or "cargo-config:unreadable" in overrides,
            overrides)
        self.assertEqual(provenance["binaries"]["elastos"]["release_settings"], "overridden")
        invoke_cfg.write_text('[build]\nbuild-dir = "ok"\n', encoding="utf-8")
        self.assertEqual(run_stamp(cwd=str(invoke)).returncode, 0)
        measure.assert_release_binaries(self.root)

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
                measure.assert_release_binaries(self.root)
                path.unlink()
        public = self._release_file("model-provider", b"provider-bytes")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root, required_binaries=("elastos", "model-provider"))
        self.assertIn("model-provider", str(caught.exception))
        self.assertTrue(public.is_file())

    def test_setup_source_home_refuses_cargo_config_include(self):
        setup = (REPO / "scripts" / "setup-source-home.sh").read_text(encoding="utf-8")
        start = setup.index("stamp_source_home_build_provenance() {")
        end = setup.index("\ninstall_collaboration_startup_config", start)
        function = setup[start:end]
        bindir = self.root / "bin"
        bindir.mkdir()
        (self.root / "receipts").mkdir()
        runtime = self._release_file("elastos", b"runtime-bytes")
        self._release_file("shell", b"shell-bytes")
        self._release_file("did-provider", b"did-bytes")
        cargo_home = self.root / "cargo-home"
        cargo_home.mkdir()
        stamp_home = self.root / "stamp-home"
        stamp_home.mkdir()
        fake_repo = self.root / "repo"
        fake_repo.mkdir()
        included = cargo_home / "included.toml"
        included.write_text("[profile.release]\nopt-level = 0\n", encoding="utf-8")
        shadow = self.root / "no-tomllib"
        shadow.mkdir()
        (shadow / "tomllib.py").write_text("raise ImportError('forced fallback parser')\n", encoding="utf-8")

        def run_stamp(force_fallback):
            env = {
                key: value for key, value in os.environ.items()
                if not key.startswith((
                    "CARGO_PROFILE_RELEASE_",
                    "CARGO_TARGET_",
                    "CARGO_BUILD_",
                    "CARGO_UNSTABLE_",
                    "SETUP_SOURCE_HOME_",
                ))
                and key not in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_BOOTSTRAP")
            }
            env["CARGO_HOME"] = str(cargo_home)
            env["HOME"] = str(stamp_home)
            if force_fallback:
                env["PYTHONPATH"] = str(shadow)
            body = "\n".join((
                "set -euo pipefail",
                f'ROOT="{fake_repo}"',
                f'DATA_DIR="{self.root}"',
                'SOURCE_HOME_BINARY_NAMES_JSON=\'["did-provider"]\'',
                f'source_home_runtime_bin() {{ printf "%s\\n" "{runtime}"; }}',
                function,
                "stamp_source_home_build_provenance",
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                env=env, capture_output=True, text=True, check=False, timeout=15)

        cargo_cfg = cargo_home / "config.toml"
        for force_fallback in (True, False):
            for bad_toml in (
                'include = ["included.toml"]\n',
                'include = [{ path = "included.toml" }]\n',
                '"include" = ["included.toml"]\n',
                'Include = ["included.toml"]\n',
                'INCLUDE = ["included.toml"]\n',
            ):
                with self.subTest(fallback=force_fallback, bad_toml=bad_toml):
                    cargo_cfg.write_text(bad_toml, encoding="utf-8")
                    stamped = run_stamp(force_fallback)
                    self.assertEqual(stamped.returncode, 0, stamped.stderr)
                    provenance = json.loads(
                        (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
                    overrides = provenance["binaries"]["elastos"]["profile_overrides"]
                    self.assertIn("cargo-config:include", overrides)
                    self.assertEqual(provenance["binaries"]["elastos"]["release_settings"], "overridden")
                    with self.assertRaises(measure.MeasurementError) as caught:
                        measure.assert_release_binaries(self.root)
                    self.assertIn("shipped release settings", str(caught.exception))
            cargo_cfg.write_text('[build]\nbuild-dir = "target-build"\n', encoding="utf-8")
            self.assertEqual(run_stamp(force_fallback).returncode, 0)
            measure.assert_release_binaries(self.root)
        supervisor = self._release_file("browser-vz-engine-supervisor", b"supervisor-bytes")
        (self.root / "receipts/browser-vz-engine-supervisor.cargo-profile").write_text(
            "release\n", encoding="utf-8")
        self.assertEqual(run_stamp(False).returncode, 0)
        stamped = json.loads(
            (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
        self.assertIn("browser-vz-engine-supervisor", stamped["binaries"])
        self.assertEqual(
            stamped["binaries"]["browser-vz-engine-supervisor"]["sha256"],
            "sha256:" + hashlib.sha256(b"supervisor-bytes").hexdigest())
        self.assertTrue(supervisor.is_file())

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

    def test_setup_stamps_recorded_debug_supervisor_profile(self):
        setup = (REPO / "scripts" / "setup-source-home.sh").read_text(encoding="utf-8")
        start = setup.index("stamp_source_home_build_provenance() {")
        end = setup.index("\ninstall_collaboration_startup_config", start)
        function = setup[start:end]
        bindir = self.root / "bin"
        bindir.mkdir()
        (self.root / "receipts").mkdir()
        runtime = self._release_file("elastos", b"runtime-bytes")
        self._release_file("shell", b"shell-bytes")
        self._release_file("did-provider", b"did-bytes")
        supervisor = self._release_file("browser-vz-engine-supervisor", b"debug-supervisor")
        cargo_home = self.root / "cargo-home"
        cargo_home.mkdir()
        stamp_home = self.root / "stamp-home"
        stamp_home.mkdir()
        fake_repo = self.root / "repo"
        fake_repo.mkdir()
        profile_path = self.root / "receipts/browser-vz-engine-supervisor.cargo-profile"

        def run_stamp():
            env = {
                key: value for key, value in os.environ.items()
                if not key.startswith((
                    "CARGO_PROFILE_RELEASE_",
                    "CARGO_TARGET_",
                    "CARGO_BUILD_",
                    "CARGO_UNSTABLE_",
                    "SETUP_SOURCE_HOME_",
                ))
                and key not in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "RUSTC_BOOTSTRAP")
            }
            env["CARGO_HOME"] = str(cargo_home)
            env["HOME"] = str(stamp_home)
            body = "\n".join((
                "set -euo pipefail",
                f'ROOT="{fake_repo}"',
                f'DATA_DIR="{self.root}"',
                'SOURCE_HOME_BINARY_NAMES_JSON=\'["did-provider"]\'',
                f'source_home_runtime_bin() {{ printf "%s\\n" "{runtime}"; }}',
                function,
                "stamp_source_home_build_provenance",
            ))
            return subprocess.run(
                ["/bin/bash", "--noprofile", "--norc", "-c", body],
                env=env, capture_output=True, text=True, check=False, timeout=15)

        profile_path.write_text("dev\n", encoding="utf-8")
        stamped = run_stamp()
        self.assertEqual(stamped.returncode, 0, stamped.stderr)
        provenance = json.loads(
            (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
        self.assertEqual(
            provenance["binaries"]["browser-vz-engine-supervisor"]["cargo_profile"], "dev")
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertEqual(
            str(caught.exception),
            "installed binary browser-vz-engine-supervisor is a debug build")
        self.assertTrue(supervisor.is_file())

        profile_path.write_text("release\n", encoding="utf-8")
        self.assertEqual(run_stamp().returncode, 0)
        measure.assert_release_binaries(self.root)
        provenance = json.loads(
            (self.root / "receipts/source-home-build-provenance.json").read_text(encoding="utf-8"))
        self.assertEqual(
            provenance["binaries"]["browser-vz-engine-supervisor"]["cargo_profile"], "release")

        for bad in ("Dev", "DEBUG", "Release", "", "dev ", "debug", "dev\nrelease"):
            with self.subTest(profile=bad):
                profile_path.write_text(bad, encoding="utf-8")
                refused = run_stamp()
                self.assertNotEqual(refused.returncode, 0, refused.stderr)
                self.assertIn("Browser supervisor build profile", refused.stderr)
        profile_path.unlink()
        missing = run_stamp()
        self.assertNotEqual(missing.returncode, 0, missing.stderr)
        self.assertIn("Browser supervisor build profile", missing.stderr)
        target = self.root / "receipts/profile-target"
        target.write_text("release\n", encoding="utf-8")
        profile_path.symlink_to(target)
        linked = run_stamp()
        self.assertNotEqual(linked.returncode, 0, linked.stderr)
        self.assertIn("Browser supervisor build profile", linked.stderr)

        install = setup.split(
            'local vz_supervisor="${DATA_DIR}/bin/browser-vz-engine-supervisor"', 1)[1]
        install = install.split("setup-source-home-browser-artifacts.sh", 1)[0]
        for word in (
            "browser-vz-engine-supervisor.cargo-profile",
            'printf \'dev\\n\'',
            'printf \'release\\n\'',
        ):
            self.assertIn(word, install)
            missing_word = install.replace(word, "")
            self.assertNotIn(word, missing_word)
            with self.assertRaises(AssertionError):
                self.assertIn(word, missing_word)


if __name__ == "__main__":
    unittest.main()
