"""Replay synthetic slice 1 receipts against a slice 2 baseline."""
from contextlib import redirect_stdout
import importlib
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

gate = importlib.import_module("perf1-gate")
fixture = importlib.import_module("perf1-baseline-test").receipt
lane = "aarch64-linux"


def batch(prefix="first"):
    rows = [fixture() for _ in range(5)]
    for i, row in enumerate(rows):
        row["installed"]["time_utc"] = f"{prefix}-{i}"
    return rows


class GateTest(unittest.TestCase):
    def setUp(self):
        self.rows = batch()
        self.reference = gate.baseline.merge(self.rows, lane)
        self.policy = gate.policy()

    def check(self, retry=None):
        return gate.evaluate(self.reference, self.rows, self.policy, retry)

    def test_replay_and_single_slow_sample_pass(self):
        self.assertEqual(self.check()["state"], "pass")
        self.rows[0]["timing"]["home_ready_s"] = 120
        self.assertEqual(self.check()["state"], "pass")

    def test_slow(self):
        for row in self.rows[:3]:
            row["timing"]["home_ready_s"] = 111
        self.assertIn("home_ready_s", self.check()["failures"])

    def test_memory(self):
        rss = self.rows[0]["rss"]
        rss["peak_simultaneous_rss"] = 769 * 2**20
        rss["processes"][0]["peak_rss"] = rss["peak_simultaneous_rss"]
        failures = self.check()["failures"]
        self.assertIn("peak_simultaneous_rss", failures)
        self.assertIn("process/home_host_including_carrier/startup/1/peak_rss", failures)

    def test_process_high_water_mark(self):
        self.rows[0]["rss"]["processes"][0]["hwm"] = 769 * 2**20
        failures = self.check()["failures"]
        self.assertIn("process/home_host_including_carrier/startup/1/peak_rss", failures)
        self.assertNotIn("peak_simultaneous_rss", failures)

    def test_cli_report_only_and_enforcing_exit_codes(self):
        for row in self.rows:
            row["timing"]["home_ready_s"] = 120
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            inputs = [root / f"receipt-{i}.json" for i in range(5)]
            ref = root / "baseline.json"
            ref.write_text(json.dumps(self.reference))
            for path, row in zip(inputs, self.rows):
                path.write_text(json.dumps(row))
            for mode, expected in (("report-only", 0), ("enforce", 1)):
                with self.subTest(mode=mode), redirect_stdout(io.StringIO()) as out, \
                     patch.object(gate, "policy", return_value=dict(self.policy, mode=mode)):
                    self.assertEqual(gate.main([str(ref), *(str(p) for p in inputs)]), expected)
                    self.assertEqual(json.loads(out.getvalue())["failures"], ["home_ready_s"])

    def test_steady_process_median(self):
        for row in self.rows[:3]:
            row["rss"]["processes"][0]["idle_median_rss"] = 513 * 2**20
        self.assertIn("process/home_host_including_carrier/startup/1/idle_median_rss",
                      self.check()["failures"])

    def test_oversized(self):
        disk = self.rows[0]["disk"]
        disk["setup"]["other_state"]["allocated"] += 2**31
        disk["use"]["other_state"]["allocated"] += 2**31 + 65 * 2**20
        disk["app_delta_by_category"]["other_state"]["allocated"] += 65 * 2**20
        failures = self.check()["failures"]
        self.assertIn("post_use_non_fixture_allocated_bytes", failures)
        self.assertIn("fixture_delta_allocated_bytes", failures)

    def test_near_timing_repeats_once(self):
        for row in self.rows:
            row["timing"]["home_ready_s"] = 105
        self.assertEqual(self.check()["state"], "retry_required")
        with self.assertRaisesRegex(gate.baseline.Failure, "reused_trial"):
            self.check(self.rows)
        fresh = batch("fresh")
        self.assertEqual(self.check(fresh)["state"], "pass")
        for row in fresh:
            row["timing"]["home_ready_s"] = 101
        self.assertIn("home_ready_s", self.check(fresh)["failures"])

    def test_warning_at_inclusive_margin(self):
        for row in self.rows:
            row["timing"]["home_ready_s"] = 90
        result = self.check()
        self.assertEqual(result["state"], "pass")
        self.assertIn("home_ready_s", result["warnings"])

    def test_failed_trial_reason_and_provenance(self):
        self.rows[0].update(status="failed", failure="home_ready_timeout")
        with self.assertRaisesRegex(gate.baseline.Failure, "home_ready_timeout"):
            self.check()
        self.rows[0]["status"] = "passed"
        self.rows[0]["installed"]["binary_sha256"] = "2" * 64
        with self.assertRaisesRegex(gate.baseline.Failure, "mismatched_build"):
            self.check()


if __name__ == "__main__":
    unittest.main()
