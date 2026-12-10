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
    row = {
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
        "disk": dict(setup=copy.deepcopy(disk), staging=copy.deepcopy(disk), use=disk,
                     app_delta_basis=baseline.DELTA_BASIS,
                     app_delta_by_category={k: dict(allocated=0, logical=0) for k in disk}),
    }

    for pid, role in enumerate(baseline.trial.PROVIDERS, 100):
        if not role.endswith("local-exit"):
            row["rss"]["processes"].append(provider(pid, role))
    with TemporaryDirectory() as tmp:
        record_startup(row, Path(tmp))
    return row


def provider(pid, role):
    return dict(pid=pid, start_identity=f"birth-{pid}", names=[role], phase="startup",
                samples=[[1, "startup", 8, None], [10, "idle", 9, None], [32, "idle", 9, None]], peak_rss=9)


def record_startup(row, data, active=None):
    if active is None:
        active = {(p["pid"], p["start_identity"]) for p in row["rss"]["processes"]
                  if "start_identity" in p}
    row["startup"] = baseline.trial.startup_evidence(
        data, row["rss"], row["installed"]["components_manifest"], "aarch64", active, 32)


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
        with TemporaryDirectory() as tmp:
            record_startup(row, Path(tmp))
            observed = copy.deepcopy(row)
            observed["rss"]["processes"].append(provider(200, "kubo"))
            record_startup(observed, Path(tmp))
        result = baseline.merge([row, observed], "aarch64-linux")
        coverage = result["provider_coverage"]
        self.assertEqual(row["startup"]["default_profile"], manifest["profiles"]["home"]["components"])
        self.assertNotIn("archive-manager", coverage)
        self.assertEqual(coverage["did-provider"]["sampled_trials"], 2)
        self.assertEqual(coverage["kubo"]["skips"], {"lazy: not running during sample": 1})
        self.assertEqual(coverage["kubo"]["sampled_trials"], 1)
        self.assertEqual(coverage["media-provider"]["skips"], {"not started by this profile": 2})

    def test_post_spawn_exit_is_a_failed_start(self):
        for role in ("browser-engine-adapter", "chain-provider"):
            for reuse_pid in (False, True):
                with self.subTest(role=role, reuse_pid=reuse_pid), TemporaryDirectory() as tmp:
                    row = copy.deepcopy(self.first)
                    processes = row["rss"]["processes"]
                    dead = next(p for p in processes if p["names"] == [role])
                    dead["samples"] = [[1, "startup", 9, None]]
                    active = {(p["pid"], p["start_identity"]) for p in processes
                              if p is not dead and "start_identity" in p}
                    if reuse_pid:
                        active.add((dead["pid"], "reused"))
                    record_startup(row, Path(tmp), active)
                    result = row["startup"]["provider_results"][role]
                    self.assertEqual(result, {"state": "failed", "reason": "process_exited_before_idle_end"})
                    with self.assertRaisesRegex(baseline.Failure,
                            f"^provider_start_failed: {role}: process_exited_before_idle_end$"):
                        baseline.merge([row], "aarch64-linux")

    def test_missing_required_provider_fails_without_logs(self):
        row = self.first
        row["rss"]["processes"] = [p for p in row["rss"]["processes"]
                                   if p["names"] != ["chain-provider"]]
        with TemporaryDirectory() as tmp:
            record_startup(row, Path(tmp))
        with self.assertRaisesRegex(baseline.Failure,
                "^provider_start_failed: chain-provider: no_confirmed_process_at_idle_end$"):
            self.merge()

    def test_log_text_cannot_override_live_census(self):
        with TemporaryDirectory() as tmp:
            data = Path(tmp)
            log = data / "update-controller/runtime.log"
            log.parent.mkdir()
            log.write_text("=== start; generation test; unix time 1 ===\nFailed to start chain-provider\n")
            record_startup(self.first, data)
        self.assertEqual(self.merge()["provider_coverage"]["chain-provider"]["sampled_trials"], 2)

    def test_shared_local_exit_binary_needs_unambiguous_attribution(self):
        row = self.first
        row["rss"]["processes"].append(provider(200, "browser-local-exit"))
        with TemporaryDirectory() as tmp:
            data = Path(tmp)
            browser = data / "config/browser-local-exit.json"
            browser.parent.mkdir()
            browser.touch()
            record_startup(row, data)
            self.assertEqual(row["startup"]["provider_results"]["browser-local-exit"]["state"], "started")
            wallet = data / "ElastOS/SystemServices/WalletConnect/config.json"
            wallet.parent.mkdir(parents=True)
            wallet.touch()
            record_startup(row, data)
        for role in ("browser-local-exit", "walletconnect-local-exit"):
            self.assertEqual(row["startup"]["provider_results"][role],
                             dict(state="failed", reason="ambiguous_process_identity"))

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
                (("installed", "version"), True, "missing_build_identity"),
                (("fixture", "cid"), "", "mismatched_app"),
                (("cache",), "unknown", "mismatched_cache_mode")):
            with self.subTest(path=path):
                row = copy.deepcopy(self.first)
                target = row[path[0]] if len(path) == 2 else row
                target[path[-1]] = value
                with self.assertRaisesRegex(baseline.Failure, f"^{error}$"):
                    baseline.merge([row], "aarch64-linux")

    def test_missing_or_invalid_receipt_objects(self):
        for key, error in (
                ("installed", "missing_build_identity"), ("host", "mismatched_host"),
                ("fixture", "mismatched_app"), ("disk", "missing_app_disk_delta"),
                ("timing", "missing_timing_metric"), ("rss", "missing_total_rss"),
                ("startup", "mismatched_provider_profile"), ("cache", "mismatched_cache_mode")):
            for missing in (True, False):
                with self.subTest(key=key, missing=missing):
                    row = copy.deepcopy(self.first)
                    if missing:
                        del row[key]
                    else:
                        row[key] = []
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

    def test_invalid_or_missing_started_evidence(self):
        results = self.second["startup"]["provider_results"]
        original = copy.deepcopy(results["did-provider"])
        for change in (dict(pid=999), dict(start_identity="wrong"), dict(sample=[1, "startup", 8, None]),
                       dict(sample=[10, "idle", 9, None]), dict(sample=[32, "idle", 999, None])):
            with self.subTest(change=change):
                results["did-provider"] = copy.deepcopy(original)
                results["did-provider"]["processes"][0].update(change)
                with self.assertRaisesRegex(baseline.Failure, "^missing_provider_sample: did-provider$"):
                    self.merge()
        del results["did-provider"]
        with self.assertRaisesRegex(baseline.Failure, "^missing_provider_result: did-provider$"):
            self.merge()

    def test_started_roles_need_separate_processes(self):
        results = self.second["startup"]["provider_results"]
        results["did-provider"] = copy.deepcopy(results["chain-provider"])
        with self.assertRaisesRegex(baseline.Failure, "^missing_provider_sample: did-provider$"):
            self.merge()

    def test_home_process_cannot_prove_a_provider_role(self):
        evidence = self.second["startup"]["provider_results"]["did-provider"]["processes"][0]
        host = self.second["rss"]["processes"][0]
        host.update(start_identity="host-birth", samples=[evidence["sample"]])
        evidence.update(pid=host["pid"], start_identity=host["start_identity"])
        with self.assertRaisesRegex(baseline.Failure, "^missing_provider_sample: did-provider$"):
            self.merge()

    def test_unknown_state_is_refused_even_with_a_sample(self):
        self.second["startup"]["provider_results"]["did-provider"]["state"] = "unknown"
        with self.assertRaisesRegex(baseline.Failure, "^unknown_provider_state: did-provider$"):
            self.merge()

    def test_eager_provider_cannot_be_excluded(self):
        self.second["startup"]["provider_results"]["did-provider"] = {
            "state": "not_started_by_profile", "reason": baseline.trial.SKIP_PROFILE}
        with self.assertRaisesRegex(baseline.Failure, "^invalid_provider_exclusion: did-provider$"):
            self.merge()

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
        self.assertEqual(next(p["metrics"]["peak_rss"] for p in result["rss_by_process"]
                              if p["role"] == "home_host_including_carrier"),
                         dict(count=2, median=110, min=100, max=120, range=20))
        self.assertEqual(result["apps"]["fixture"]["disk_delta_bytes"]["total"]["allocated"]["median"], 15)
        self.assertEqual(result["provider_coverage"]["did-provider"]["sampled_trials"], 2)

    def test_run_trial_exit_status(self):
        for status in (0, 1, -15):
            with self.subTest(status=status), patch.object(baseline.subprocess, "Popen") as popen:
                popen.return_value.__enter__.return_value.wait.return_value = status
                if status:
                    with self.assertRaisesRegex(baseline.Failure, "^trial_failed$"):
                        baseline.run_trial(["trial"])
                else:
                    baseline.run_trial(["trial"])
                popen.assert_called_once_with(["trial"], start_new_session=True)

    def test_run_trial_forwards_one_signal_and_restores_handlers(self):
        sig = baseline.signal
        original = {s: sig.getsignal(s) for s in (sig.SIGINT, sig.SIGTERM)}

        def wait():
            sig.getsignal(sig.SIGINT)(sig.SIGINT, None)
            sig.getsignal(sig.SIGTERM)(sig.SIGTERM, None)
            return 0

        with patch.object(baseline.subprocess, "Popen") as popen:
            child = popen.return_value.__enter__.return_value
            child.wait.side_effect = wait
            with self.assertRaisesRegex(baseline.Failure, "^interrupted$"):
                baseline.run_trial(["trial"])
            child.send_signal.assert_called_once_with(sig.SIGINT)
        self.assertEqual({s: sig.getsignal(s) for s in original}, original)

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

    def test_runner_keeps_failed_coverage_receipt_without_baseline(self):
        row = self.first
        row["startup"]["provider_results"]["object-provider"] = dict(state="failed", reason="test_failure")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "output"

            def write_receipt(cmd):
                Path(cmd[cmd.index("--receipt") + 1]).write_text(baseline.json.dumps(row))

            with patch.object(baseline, "current_lane", return_value="aarch64-linux"), \
                 patch.object(baseline, "load_pin", return_value=row["installed"]), \
                 patch.object(baseline, "run_trial", side_effect=write_receipt):
                with self.assertRaisesRegex(baseline.Failure, "^provider_start_failed: object-provider: test_failure$"):
                    baseline.main(["--pin", str(root / "pin.json"), "--parent", str(root),
                                   "--output-dir", str(output), "--trials", "1"])
            self.assertEqual([path.name for path in output.iterdir()], ["trial-001.json"])


if __name__ == "__main__":
    unittest.main()
