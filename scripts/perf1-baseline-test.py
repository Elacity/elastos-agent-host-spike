"""Synthetic receipt and runner checks. Does not install Home."""
import copy
import importlib.util
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "perf1_baseline", Path(__file__).resolve().with_name("perf1-baseline.py"))
baseline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(baseline)


def receipt():
    disk = {k: dict(allocated=10, logical=12) for k in baseline.CATEGORIES}
    return {
        "schema": "elastos.perf1.trial/v1", "status": "passed", "mode": "app",
        "cache": "uncontrolled",
        "host": dict(os="Linux", architecture="aarch64", release="test",
                     filesystem="ext4", ram_bytes=2**31, network_mode="isolated"),
        "installed": {**{k: "1" * n for k, n in baseline.HASHES.items()},
                      "version": "test", "release_platform": "aarch64-linux",
                      "components_manifest": {"profiles": {"home": {"components": []}}},
                      "time_utc": "first"},
        "fixture": dict(name="asks-nothing", cid="fixture", signer_did="disposable"),
        "timing": dict.fromkeys(baseline.TIMINGS, 2.0),
        "rss": dict(peak_simultaneous_rss=100, idle_median_simultaneous_rss=80,
                    processes=[dict(pid=42, role="home_host_including_carrier", names=["host"],
                                    phase="startup", samples=[[0, "startup", 100, None]],
                                    peak_rss=100, hwm=None, idle_median_rss=None)]),
        "startup": dict(default_profile=[], pids_by_role={},
                        skip_or_missing=dict.fromkeys(baseline.PROVIDERS, baseline.trial.SKIP_RUNTIME)),
        "disk": dict(setup=copy.deepcopy(disk), staging=copy.deepcopy(disk), use=disk,
                     app_delta_basis=baseline.DELTA_BASIS,
                     app_delta_by_category={k: dict(allocated=0, logical=0) for k in disk}),
    }


class BaselineTest(unittest.TestCase):
    def setUp(self):
        self.first = receipt()
        self.second = copy.deepcopy(self.first)

    def merge(self):
        return baseline.merge([self.first, self.second], "aarch64-linux")

    def test_home_profile_from_manifest(self):
        manifest = baseline.json.loads(
            Path(__file__).resolve().parents[1].joinpath("components.json").read_text())
        row = self.first
        row["installed"]["components_manifest"] = manifest
        # Exercise the producer and consumer together. Model boot providers with
        # RSS, an unconfigured pair of local exits, and no Kubo process.
        for pid, role in enumerate(baseline.trial.PROVIDERS, 100):
            if role.endswith("local-exit"):
                continue
            row["rss"]["processes"].append(dict(
                pid=pid, names=[role], phase="startup",
                samples=[[1, "startup", 9, None]], peak_rss=9))
        with TemporaryDirectory() as tmp:
            row["startup"] = baseline.trial.startup_evidence(
                Path(tmp), None, row["rss"], manifest, "aarch64")
            observed = copy.deepcopy(row)
            observed["rss"]["processes"].append(dict(
                pid=200, names=["kubo"], phase="app",
                samples=[[2, "app", 9, None]], peak_rss=9))
            observed["startup"] = baseline.trial.startup_evidence(
                Path(tmp), None, observed["rss"], manifest, "aarch64")
        result = baseline.merge([row, observed], "aarch64-linux")
        coverage = result["provider_coverage"]
        self.assertEqual(row["startup"]["default_profile"], manifest["profiles"]["home"]["components"])
        self.assertNotIn("archive-manager", coverage)
        self.assertEqual(coverage["did-provider"]["sampled_trials"], 2)
        self.assertEqual(coverage["kubo"]["skips"], {"lazy: not running during sample": 1})
        self.assertEqual(coverage["kubo"]["sampled_trials"], 1)
        self.assertEqual(coverage["media-provider"]["skips"], {"not started by this profile": 2})

    def test_runtime_start_failure_is_not_a_skip(self):
        for message in ("Failed to spawn did-provider: error",
                        "Skipping did-provider: Failed to spawn did-provider: error",
                        "Skipping did-provider because startup failed"):
            with self.subTest(message=message), TemporaryDirectory() as tmp:
                data = Path(tmp)
                log = data / "update-controller/runtime.log"
                log.parent.mkdir()
                log.write_text(f"=== start; generation test; unix time 1 ===\n{message}\n")
                for sampled in (False, True):
                    with self.subTest(sampled=sampled):
                        self.second = copy.deepcopy(self.first)
                        rss = self.second["rss"]
                        if sampled:
                            rss["processes"][0]["names"] = ["did-provider"]
                        startup = baseline.trial.startup_evidence(
                            data, "test", rss, self.first["installed"]["components_manifest"],
                            "aarch64")
                        self.assertEqual(startup["skip_or_missing"]["did-provider"],
                                         "provider_start_failed")
                        self.second["startup"]["pids_by_role"] = startup["pids_by_role"]
                        self.second["startup"]["skip_or_missing"]["did-provider"] = (
                            startup["skip_or_missing"]["did-provider"])
                        with self.assertRaisesRegex(baseline.Failure,
                                                    "provider_start_failed: did-provider"):
                            self.merge()

    def test_receipt_refusals(self):
        cases = [
            (("schema",), "other", "invalid_or_failed_trial_receipt"),
            (("status",), "failed", "invalid_or_failed_trial_receipt"),
            (("mode",), "idle", "invalid_or_failed_trial_receipt"),
            (("installed", "version"), "", "missing_build_identity"),
            (("installed", "release_platform"), "x86_64-linux", "mismatched_build"),
            (("host", "release"), "different OS release", "mismatched_host"),
            (("fixture", "cid"), "different CID", "mismatched_app"),
            (("fixture", "name"), "different name", "mismatched_app"),
            (("cache",), "warm", "mismatched_cache_mode"),
            (("disk", "app_delta_basis"), "different basis", "missing_app_disk_delta"),
            (("disk", "staging"), {}, "missing_disk_snapshot"),
            (("startup", "default_profile"), ["did-provider"], "mismatched_provider_profile"),
            (("timing", "home_ready_s"), None, "missing_timing_metric"),
            (("rss", "peak_simultaneous_rss"), True, "missing_total_rss"),
            (("rss", "processes", 0, "peak_rss"), -1, "invalid_process_rss"),
        ]
        for path, value, error in cases:
            with self.subTest(path=path):
                self.second = copy.deepcopy(self.first)
                row = self.second
                for key in path[:-1]:
                    row = row[key]
                row[path[-1]] = value
                with self.assertRaisesRegex(baseline.Failure, f"^{error}$"):
                    self.merge()

    def test_single_receipt_refusals(self):
        for path, value, error in (
                (("host", "architecture"), "x86_64", "mismatched_host"),
                (("fixture", "cid"), "", "mismatched_app"),
                (("cache",), "unknown", "mismatched_cache_mode")):
            with self.subTest(path=path):
                row = copy.deepcopy(self.first)
                target = row[path[0]] if len(path) == 2 else row
                target[path[-1]] = value
                with self.assertRaisesRegex(baseline.Failure, f"^{error}$"):
                    baseline.merge([row], "aarch64-linux")

    def test_pin_mismatch(self):
        for field in baseline.PIN_FIELDS:
            with self.subTest(field=field):
                pin = {**self.first["installed"], field: "wrong"}
                with self.assertRaisesRegex(baseline.Failure, "^mismatched_build$"):
                    baseline.merge([self.first], "aarch64-linux", pin)

    def test_empty_receipts_and_unsupported_host(self):
        with self.assertRaisesRegex(baseline.Failure, "^no_trial_receipts$"):
            baseline.merge([], "aarch64-linux")
        with patch.object(baseline.platform, "system", return_value="Windows"):
            with self.assertRaisesRegex(baseline.Failure, "^unsupported_baseline_host$"):
                baseline.current_lane()

    def test_missing_provider_sample(self):
        for reason in (None, "", "unresolved: no PID sample", "start failure",
                       "runtime reported a skip or a start failure", baseline.trial.SKIP_RUNTIME):
            with self.subTest(reason=reason):
                startup = self.second["startup"]
                if reason == baseline.trial.SKIP_RUNTIME:
                    startup["pids_by_role"]["did-provider"] = [999]
                startup["skip_or_missing"]["did-provider"] = reason
                with self.assertRaisesRegex(baseline.Failure, "missing_provider_sample: did-provider"):
                    self.merge()

    def test_provider_with_sample_needs_no_skip(self):
        for row in (self.first, self.second):
            startup = row["startup"]
            del startup["skip_or_missing"]["did-provider"]
            startup["pids_by_role"]["did-provider"] = [77]
            row["rss"]["processes"].append(dict(
                pid=77, names=["did-provider"], phase="startup",
                samples=[[1, "startup", 9, None]], peak_rss=9))
        result = self.merge()
        self.assertEqual(result["provider_coverage"]["did-provider"]["sampled_trials"], 2)
        self.assertEqual(result["rss_by_process"][0]["role"], "did-provider")

    def test_mismatched_build(self):
        for key in baseline.HASHES:
            with self.subTest(key=key):
                self.second["installed"][key] = "2" * baseline.HASHES[key]
                with self.assertRaisesRegex(baseline.Failure, "mismatched_build"):
                    self.merge()
                self.second = copy.deepcopy(self.first)

    def test_missing_app_disk_delta(self):
        del self.second["disk"]["app_delta_by_category"]["capsules"]["allocated"]
        with self.assertRaisesRegex(baseline.Failure, "missing_app_disk_delta"):
            self.merge()

    def test_inconsistent_app_disk_delta(self):
        self.second["disk"]["app_delta_by_category"]["capsules"]["allocated"] = 1
        with self.assertRaisesRegex(baseline.Failure, "inconsistent_app_disk_delta"):
            self.merge()

    def test_summary_ignores_pid_and_disposable_signer(self):
        self.second["installed"]["time_utc"] = "second"
        self.second["fixture"]["signer_did"] = "another"
        self.second["rss"]["processes"][0].update(pid=21, peak_rss=120)
        self.second["disk"]["use"]["caches"]["allocated"] += 30
        self.second["disk"]["app_delta_by_category"]["caches"]["allocated"] += 30
        result = self.merge()
        self.assertEqual(result["rss_by_process"][0]["metrics"]["peak_rss"],
                         dict(count=2, median=110, min=100, max=120, range=20))
        self.assertEqual(result["apps"]["fixture"]["disk_delta_bytes"]["total"]["allocated"]["median"], 15)
        self.assertEqual(result["provider_coverage"]["did-provider"]["skips"], {baseline.trial.SKIP_RUNTIME: 2})

    def test_runner_calls_trial_n_times_and_keeps_receipts(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            with patch.object(baseline, "current_lane", return_value="aarch64-linux"), \
                 patch.object(baseline, "load_pin", return_value=self.first["installed"]), \
                 patch.object(baseline, "run_trial", side_effect=lambda cmd: Path(cmd[cmd.index(
                     "--receipt") + 1]).write_text(baseline.json.dumps(self.first))) as trial:
                baseline.main(["--pin", str(root / "pin.json"), "--parent", str(root),
                               "--output-dir", str(root / "output"), "--trials", "2"])
            self.assertEqual(trial.call_count, 2)
            output = root / "output"
            self.assertTrue((output / "baseline.json").is_file())
            self.assertEqual(len(list(output.glob("trial-*.json"))), 2)


if __name__ == "__main__":
    unittest.main()
