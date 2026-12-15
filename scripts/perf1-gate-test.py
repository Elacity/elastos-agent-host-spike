"""Replay synthetic structured receipts against a slice 2 baseline."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

def load_sibling(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).resolve().with_name(name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


gate = load_sibling("perf1-gate")
fixture = load_sibling("perf1-baseline-test").receipt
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

    def failed_metrics(self, retry=None):
        result = self.check(retry)
        self.assertEqual(result["state"], "fail")
        return result["failures"]

    def set_timing(self, rows, seconds):
        for row in rows[:3]:
            row["timing"]["home_ready_s"] = seconds

    def test_shipped_policy_is_report_only(self):
        self.assertEqual(self.policy["mode"], "report-only")

    def test_replay_and_single_slow_sample_pass(self):
        self.assertEqual(self.check()["state"], "pass")
        self.rows[0]["timing"]["home_ready_s"] = 120
        self.assertEqual(self.check()["state"], "pass")

    def test_slow(self):
        for key in ("home_ready_s", "app_launch_to_result_s", "home_start_to_result_s"):
            with self.subTest(key=key):
                self.rows = batch()
                for row in self.rows[:3]:
                    row["timing"][key] = self.policy["limits"][key] * 2
                self.assertEqual(self.failed_metrics(), [key])

    def test_memory(self):
        rss = self.rows[0]["rss"]
        rss["peak_simultaneous_rss"] = 769 * 2**20
        rss["processes"][0]["peak_rss"] = rss["peak_simultaneous_rss"]
        failures = self.failed_metrics()
        self.assertIn("peak_simultaneous_rss", failures)
        self.assertIn("process/home_host_including_carrier/startup/1/peak_rss", failures)

    def test_process_high_water_mark(self):
        self.rows[0]["rss"]["processes"][0]["hwm"] = 769 * 2**20
        failures = self.failed_metrics()
        self.assertIn("process/home_host_including_carrier/startup/1/peak_rss", failures)
        self.assertNotIn("peak_simultaneous_rss", failures)

    def cli_report(self, root, mode, reference, extra=()):
        inputs = [root / f"receipt-{i}.json" for i in range(5)]
        ref = root / "baseline.json"
        ref.write_text(json.dumps(reference))
        for path, row in zip(inputs, self.rows):
            path.write_text(json.dumps(row))
        with redirect_stdout(io.StringIO()) as out, patch.object(
                gate, "policy", return_value=dict(self.policy, mode=mode)):
            code = gate.main([str(ref), *(str(p) for p in inputs), *extra])
        return code, json.loads(out.getvalue())

    def test_cli_report_only_and_enforcing_exit_codes(self):
        self.set_timing(self.rows, 120)
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            # A comparison lane must evaluate valid receipts, not just suppress bad input.
            comparison = batch("comparison")
            for row in comparison:
                row["host"].update(os="Darwin", architecture="arm64")
                row["installed"]["release_platform"] = "aarch64-darwin"
            comparison_ref = gate.baseline.merge(comparison, "aarch64-darwin")
            self.set_timing(comparison, 120)
            for mode, reference, rows, code, failure in (
                    ("report-only", self.reference, self.rows, 0, "home_ready_s"),
                    ("enforce", self.reference, self.rows, 1, "home_ready_s"),
                    ("enforce", comparison_ref, comparison, 0, "home_ready_s"),
                    ("enforce", {"lane": "unknown"}, self.rows, 1, "invalid_reference_baseline"),
                    ("enforce", {"lane": "aarch64-darwin"}, self.rows, 1, "invalid_reference_baseline"),
                    ("enforce", comparison_ref, self.rows, 1, "mismatched_build")):
                with self.subTest(mode=mode, lane=reference["lane"]):
                    self.rows = rows
                    actual, report = self.cli_report(root, mode, reference)
                    self.assertEqual(actual, code)
                    self.assertEqual(report["state"], "fail")
                    self.assertEqual(report["failures"], [failure])

    def test_missing_receipts_cannot_use_comparison_exemption(self):
        for row in self.rows:
            row["host"].update(os="Darwin", architecture="arm64")
            row["installed"]["release_platform"] = "aarch64-darwin"
        reference = gate.baseline.merge(self.rows, "aarch64-darwin")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "baseline.json"
            path.write_text(json.dumps(reference))
            with redirect_stdout(io.StringIO()) as out, patch.object(
                    gate, "policy", return_value=dict(self.policy, mode="enforce")):
                code = gate.main([str(path), str(root / "absent.json")])
        self.assertEqual(code, 1)
        self.assertEqual(json.loads(out.getvalue())["failures"], ["gate_input_error_FileNotFoundError"])

    def test_cli_rejects_multiple_retry_options(self):
        self.set_timing(self.rows, 105)
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            paths = []
            for row in batch("retry"):
                path = root / (row["installed"]["time_utc"] + ".json")
                path.write_text(json.dumps(row))
                paths.append(str(path))
            code, report = self.cli_report(root, "report-only", self.reference,
                                           ["--retry", *paths, "--retry", *paths])
            self.assertEqual(code, 0)
            self.assertEqual(report["state"], "fail")
            self.assertEqual(report["failures"], ["unexpected_retry_batch"])

    def test_cli_rejects_nonfinite_json_in_valid_reference(self):
        with TemporaryDirectory() as tmp:
            for value in (float("nan"), float("inf"), float("-inf")):
                with self.subTest(value=value):
                    reference = dict(self.reference, unused=value)
                    code, report = self.cli_report(Path(tmp), "report-only", reference)
                    self.assertEqual(code, 0)
                    self.assertEqual(report["state"], "fail")
                    self.assertEqual(report["failures"], ["gate_input_error_ValueError"])

    def test_enforce_requires_retry_for_reference_lane(self):
        self.set_timing(self.rows, 105)
        with TemporaryDirectory() as tmp:
            code, report = self.cli_report(Path(tmp), "enforce", self.reference)
        self.assertEqual(code, 1)
        self.assertEqual(report["state"], "retry_required")
        self.assertEqual(report["failures"], ["home_ready_s"])

    def test_cli_rejects_oversized_input_file(self):
        with TemporaryDirectory() as tmp, patch.object(gate, "MAX_JSON_BYTES", 16384):
            reference = dict(self.reference, unused=" " * 16385)
            code, report = self.cli_report(Path(tmp), "enforce", reference)
        self.assertEqual(code, 1)
        self.assertEqual(report["failures"], ["gate_input_error_ValueError"])

    def test_cleanup_failures_are_rejected(self):
        for key in ("cleanup_failure", "fixture_cleanup_failure", "private_root_retained"):
            with self.subTest(key=key):
                self.rows[0][key] = True
                with self.assertRaisesRegex(gate.baseline.Failure, "^trial_cleanup_failed$"):
                    self.check()
                del self.rows[0][key]

    def test_cli_invalid_policy(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "policy.json"
            path.write_text(json.dumps(dict(self.policy, limits=list(self.policy["limits"]))))
            with patch.object(gate, "BUDGETS", path), redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(SystemExit) as failure:
                    gate.main(["baseline.json", "receipt.json"])
            self.assertEqual(failure.exception.code, 2)
            self.assertIn("cannot read reviewed policy", err.getvalue())

    def test_simultaneous_idle_median(self):
        key = "idle_median_simultaneous_rss"
        for row in self.rows[:2]:
            row["rss"][key] = 513 * 2**20
        self.assertEqual(self.check()["state"], "pass")
        self.rows[2]["rss"][key] = 513 * 2**20
        self.assertIn(key, self.failed_metrics())

    def test_steady_process_median(self):
        for row in self.rows[:3]:
            row["rss"]["processes"][0]["idle_median_rss"] = 513 * 2**20
        self.assertIn("process/home_host_including_carrier/startup/1/idle_median_rss",
                      self.failed_metrics())

    def test_oversized(self):
        disk = self.rows[0]["disk"]
        disk["setup"]["other_state"]["allocated"] += 2**31
        disk["use"]["other_state"]["allocated"] += 2**31 + 65 * 2**20
        disk["app_delta_by_category"]["other_state"]["allocated"] += 65 * 2**20
        failures = self.failed_metrics()
        self.assertIn("post_use_non_fixture_allocated_bytes", failures)
        self.assertIn("fixture_delta_allocated_bytes", failures)

    def test_near_timing_repeats_once(self):
        fresh = batch("fresh")
        for seconds in (101, 110):
            with self.subTest(seconds=seconds):
                self.set_timing(self.rows, seconds)
                result = self.check()
                self.assertEqual(result["state"], "retry_required")
                self.assertEqual(result["failures"], ["home_ready_s"])
                self.assertEqual(len(result["batches"]), 1)
        self.set_timing(fresh, 100)
        recovered = self.check(fresh)
        self.assertEqual(recovered["state"], "pass")
        self.assertEqual(recovered["failures"], [])
        self.assertEqual(len(recovered["batches"]), 2)
        for seconds in (101, 111):
            with self.subTest(retry_seconds=seconds):
                self.set_timing(fresh, seconds)
                self.assertEqual(self.failed_metrics(fresh), ["home_ready_s"])
        self.set_timing(fresh, 100)
        fresh[0]["rss"]["peak_simultaneous_rss"] = 769 * 2**20
        self.assertEqual(self.failed_metrics(fresh), ["peak_simultaneous_rss"])

    def test_retry_requires_fresh_complete_batch(self):
        self.set_timing(self.rows, 105)
        fresh = batch("fresh")
        for retry, reason in (([self.rows[0], *fresh[1:]], "reused_trial"),
                              ([fresh[0], *fresh[:4]], "reused_trial"),
                              ([], "wrong_trial_count"), (fresh[:4], "wrong_trial_count"),
                              ([*fresh, batch("extra")[0]], "wrong_trial_count")):
            with self.subTest(reason=reason, count=len(retry)):
                with self.assertRaisesRegex(gate.baseline.Failure, reason):
                    self.check(retry)
        del fresh[0]["installed"]["time_utc"]
        with self.assertRaisesRegex(gate.baseline.Failure, "missing_trial_identity"):
            self.check(fresh)

    def test_retry_refused_after_pass_or_hard_failure(self):
        for seconds, hard_rss in ((100, False), (111, False), (105, True)):
            with self.subTest(seconds=seconds, hard_rss=hard_rss):
                self.set_timing(self.rows, seconds)
                if hard_rss:
                    self.rows[0]["rss"]["peak_simultaneous_rss"] = 769 * 2**20
                    self.assertIn("peak_simultaneous_rss", self.failed_metrics())
                with self.assertRaisesRegex(gate.baseline.Failure, "unexpected_retry_batch"):
                    self.check(batch("fresh"))

    def test_invalid_provider_start_is_named_in_either_batch(self):
        cases = (
            ("failed", "provider_start_failed: chain-provider: process_exited_before_idle_end"),
            ("unrecognized", "unknown_provider_state: chain-provider"),
        )
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for is_retry in (False, True):
                for state, reason in cases:
                    with self.subTest(is_retry=is_retry, state=state):
                        self.rows = batch()
                        candidate = batch("retry") if is_retry else self.rows
                        startup = candidate[0]["startup"]
                        startup["provider_results"]["chain-provider"] = dict(
                            state=state, reason="process_exited_before_idle_end")
                        # Legacy diagnostics cannot override the structured result.
                        startup["skip_or_missing"].pop("chain-provider", None)
                        extra = []
                        if is_retry:
                            self.set_timing(self.rows, 105)
                            extra.append("--retry")
                            for i, row in enumerate(candidate):
                                path = root / f"retry-{i}.json"
                                path.write_text(json.dumps(row))
                                extra.append(str(path))
                        for mode, expected_code in (("report-only", 0), ("enforce", 1)):
                            with self.subTest(mode=mode):
                                code, report = self.cli_report(root, mode, self.reference, extra)
                                self.assertEqual(code, expected_code)
                                self.assertEqual(report["state"], "fail")
                                self.assertEqual(report["failures"], [reason])

    def test_pre_census_failure_preserves_trial_reason(self):
        for failure in ("install_failed", "home_ready_timeout", "app_result_timeout",
                        "controller_exited_during_idle", "home_generation_changed_during_trial"):
            with self.subTest(failure=failure):
                row = self.rows[0]
                row.update(status="failed", failure=failure)
                # Older producers emitted failed starts with no census.
                row["startup"]["provider_census_s"] = (
                    32 if failure == "home_generation_changed_during_trial" else None)
                row["startup"]["provider_results"]["chain-provider"] = dict(
                    state="failed", reason="no_confirmed_process_at_idle_end")
                with self.assertRaisesRegex(gate.baseline.Failure, f"^failed_trial: {failure}$"):
                    self.check()

    def test_post_census_failure_preserves_both_causes(self):
        row = self.rows[0]
        row.update(status="failed", failure="trial_root_cleanup_failed")
        for state, provider_failure in (
                ("failed", "provider_start_failed: chain-provider: process_exited_before_idle_end"),
                ("unknown", "unknown_provider_state: chain-provider")):
            with self.subTest(state=state):
                row["startup"]["provider_results"]["chain-provider"] = dict(
                    state=state, reason="process_exited_before_idle_end")
                with self.assertRaises(gate.baseline.Failure) as error:
                    self.check()
                self.assertEqual(str(error.exception),
                                 f"failed_trial: trial_root_cleanup_failed ({provider_failure})")

    def test_only_confirmed_provider_processes_are_budgeted(self):
        for role in ("localhost-provider", "browser-local-exit"):
            with self.subTest(role=role):
                row = self.rows[0]
                row["rss"]["processes"].append(dict(
                    pid=910, start_identity="unconfirmed", names=[role], phase="startup",
                    samples=[[1, "startup", 769 * 2**20, None]], peak_rss=769 * 2**20))
                report = self.check()
                self.assertEqual(report["state"], "pass")
                metrics = report["batches"][0]["metrics"]
                self.assertFalse(any(role in name for name in metrics))
                self.assertIn("process/chain-provider/startup/1/peak_rss", metrics)
                row["rss"]["processes"].pop()

    def test_provider_coverage_matches_reference_in_either_batch(self):
        for is_retry in (False, True):
            with self.subTest(is_retry=is_retry):
                self.rows = batch()
                candidate = batch("retry") if is_retry else self.rows
                if is_retry:
                    self.set_timing(self.rows, 105)
                startup = candidate[0]["startup"]
                role = "browser-local-exit"
                startup["browser_local_exit_config_present"] = True
                sample = [startup["provider_census_s"], "idle", 9, None]
                identity = dict(pid=910, start_identity="new-relay")
                candidate[0]["rss"]["processes"].append(dict(
                    identity, names=[role], phase="startup", samples=[sample], peak_rss=9))
                startup["provider_results"][role] = dict(
                    state="started", processes=[dict(identity, sample=sample)])
                with self.assertRaisesRegex(gate.baseline.Failure,
                                            "baseline_mismatch: provider_coverage"):
                    self.check(candidate if is_retry else None)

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
