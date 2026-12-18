#!/usr/bin/env python3
"""Sampler tests for proc memory, physical footprint, the 250 MiB line, and ownership."""
import hashlib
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

    def test_rusage_budget_boundary_and_child_ownership(self):
        blob = bytearray(measure.RUSAGE_V4_BYTES)
        blob[measure.PHYS_FOOTPRINT_OFFSET:measure.PHYS_FOOTPRINT_OFFSET + 8] = (123456789).to_bytes(8, "little")
        self.assertEqual(measure.phys_footprint_from_rusage_v4(bytes(blob)), 123456789)
        with self.assertRaises(measure.MeasurementError):
            measure.phys_footprint_from_rusage_v4(b"short")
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

    def test_release_gate_refuses_a_debug_marker(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        runtime = bindir / "elastos"
        runtime.write_bytes(b"release-bytes")
        runtime.chmod(0o700)
        provider = bindir / "model-provider"
        provider.write_bytes(b"xx" + measure.DEBUG_MARKERS[1] + b"yy")
        provider.chmod(0o700)
        (bindir / "linked").symlink_to(provider)
        with self.assertRaises(measure.MeasurementError) as caught:
            measure.assert_release_binaries(self.root)
        self.assertIn("debug build", str(caught.exception))
        provider.write_bytes(b"release-provider")
        provider.chmod(0o700)
        measure.assert_release_binaries(self.root)
        digest = "sha256:" + hashlib.sha256(b"release-bytes").hexdigest()
        self.assertEqual(measure.runtime_sha256(runtime, {"runtime": {"installed_sha256": digest}}), digest)


if __name__ == "__main__":
    unittest.main()
