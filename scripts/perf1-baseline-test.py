"""Synthetic receipt and runner checks. Does not install Home."""
import copy
import importlib
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

baseline = importlib.import_module("perf1-baseline")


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
                        skip_or_missing=dict.fromkeys(baseline.PROVIDERS, "platform gate")),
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

    def test_missing_provider_sample(self):
        for reason in (None, "", "unresolved: no PID sample"):
            with self.subTest(reason=reason):
                startup = self.second["startup"]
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
        self.assertEqual(result["provider_coverage"]["did-provider"]["skips"], {"platform gate": 2})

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
