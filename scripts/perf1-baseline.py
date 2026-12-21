#!/usr/bin/env python3
"""Run serial installed PERF-1 app trials and write one baseline for this host."""
import argparse
from collections import Counter, defaultdict
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import platform
import re
import signal
import statistics
import subprocess
import sys

TRIAL = Path(__file__).resolve().with_name("perf1-trial.py")
trial_spec = importlib.util.spec_from_file_location("perf1_trial", TRIAL)
trial = importlib.util.module_from_spec(trial_spec)
trial_spec.loader.exec_module(trial)
Failure, require, load_pin = trial.Failure, trial.require, trial.load_pin
LANES = {("Darwin", "arm64"): "aarch64-darwin",
         ("Linux", "aarch64"): "aarch64-linux",
         ("Linux", "x86_64"): "x86_64-linux"}
HASHES = dict.fromkeys(("source_commit", "source_tree"), 40) | dict.fromkeys(
    ("binary_sha256", "release_sha256", "head_sha256", "components_sha256",
     "capsule_tree_sha256"), 64)
PIN_FIELDS = ("version", *(key for key in HASHES if key != "head_sha256"))
CATEGORIES = trial.CATEGORIES
SIZES = ("allocated", "logical")
DELTA_BASIS = trial.DELTA_BASIS
TIMINGS = ("controller_marker_s", "first_delivery_s", "home_ready_s",
           "app_launch_to_result_s", "home_start_to_result_s")
RSS_TOTALS = ("peak_simultaneous_rss", "idle_median_simultaneous_rss")
RSS_PROCESS = ("peak_rss", "idle_median_rss", "hwm")


def current_lane():
    lane = LANES.get((platform.system(), platform.machine()))
    require(lane is not None, "unsupported_baseline_host")
    return lane


def number(value):
    return type(value) in (int, float) and math.isfinite(value) and value >= 0


def summary(values):
    values = [v for v in values if v is not None]
    if not values:
        return dict(count=0, median=None, min=None, max=None, range=None)
    low, high = min(values), max(values)
    return dict(count=len(values), median=statistics.median(values), min=low,
                max=high, range=high - low)


def disk_rows(rows, error, signed=False):
    require(isinstance(rows, dict) and set(rows) == set(CATEGORIES), error)
    for row in rows.values():
        require(isinstance(row, dict) and set(row) == set(SIZES) and all(
            type(v) is int and (signed or v >= 0) for v in row.values()), error)
    return {**rows, "total": {key: sum(row[key] for row in rows.values()) for key in SIZES}}


def disk_summary(rows):
    return {category: {key: summary([r[category][key] for r in rows]) for key in SIZES}
            for category in (*CATEGORIES, "total")}


def provider_state(role, result):
    require(isinstance(result, dict), f"missing_provider_result: {role}")
    state = result.get("state")
    if state == "failed":
        reason = result.get("reason")
        detail = reason if isinstance(reason, str) and reason else "missing_failure_reason"
        raise Failure(f"provider_start_failed: {role}: {detail}")
    require(state in ("started", "not_started_by_profile", "lazy_not_running"),
            f"unknown_provider_state: {role}")
    return state


def process_rows(receipt, coverage, confirmed_providers_only=False):
    startup = receipt["startup"]
    results = startup["provider_results"]
    processes = receipt["rss"]["processes"]
    sampled = [p for p in processes if any(number(s[2]) for s in p["samples"])]
    identities = {(p["pid"], p.get("start_identity")): p for p in sampled}
    roles_by_identity = {}
    profile_roles = trial.profile_process_roles(receipt["installed"]["components_manifest"])
    roles = set(trial.PROCESS_ROLES) | profile_roles | set(results)
    for role in sorted(roles):
        result = results.get(role)
        state = provider_state(role, result)
        reason = result.get("reason")
        row = coverage[role]
        if state == "started":
            evidence = result.get("processes")
            error = f"missing_provider_sample: {role}"
            require(isinstance(evidence, list) and evidence, error)
            for item in evidence:
                require(isinstance(item, dict) and type(item.get("pid")) is int and item["pid"] > 0
                        and isinstance(item.get("start_identity"), str) and item["start_identity"], error)
                key = (item["pid"], item["start_identity"])
                sample = item.get("sample")
                require(key in identities and key not in roles_by_identity
                        and identities[key].get("role") is None and isinstance(sample, list)
                        and len(sample) == 4 and number(sample[0]) and sample[1] == "idle"
                        and sample[0] == startup.get("provider_census_s")
                        and number(sample[2]) and sample in identities[key]["samples"], error)
                roles_by_identity[key] = role
            row["sampled_trials"] += 1
        else:
            exclusion = trial.provider_skip(
                role, startup["default_profile"], receipt["host"]["architecture"],
                startup.get("browser_local_exit_config_present") is not False,
                startup.get("walletconnect_connector_config_present") is not False)
            require((state, reason) == exclusion and "processes" not in result,
                    f"invalid_provider_exclusion: {role}")
            row["skips"][reason] += 1
    # Pair recurring process roles across trials, never OS PIDs. Same-role
    # siblings get separate slots in first-observed order.
    slots = Counter()
    for p in sorted(sampled, key=lambda p: p["samples"][0][0]):
        role = p.get("role") or roles_by_identity.get((p["pid"], p.get("start_identity")))
        if confirmed_providers_only and (role is None or role in roles):
            # Only verified identities contribute per-provider metrics.
            # The independent simultaneous totals still include every process.
            candidates = {name.removesuffix(" (deleted)") for name in p["names"]}
            candidates.update(p.get("component_candidates", []))
            if (role in roles or candidates & roles) and (
                    p["pid"], p.get("start_identity")) not in roles_by_identity:
                continue
        if not role:
            role = "unattributed: " + " / ".join(p["names"] or ["unknown"])
        phase = p["phase"]
        slots[role, phase] += 1
        yield (role, phase, slots[role, phase]), p


def receipt_object(receipt, key, error):
    value = receipt.get(key)
    require(isinstance(value, dict), error)
    return value


def merge(receipts, lane, pin=None, *, confirmed_providers_only=False):
    require(bool(receipts), "no_trial_receipts")
    identity = host = fixture = cache = None
    process_metrics = defaultdict(list)
    coverage = defaultdict(lambda: {"sampled_trials": 0, "skips": Counter()})
    snapshots = defaultdict(list)
    deltas = []
    for receipt in receipts:
        require(isinstance(receipt, dict) and receipt.get("schema") == "elastos.perf1.trial/v1" and
                receipt.get("status") == "passed" and receipt.get("mode") == "app",
                "invalid_or_failed_trial_receipt")
        installed = receipt_object(receipt, "installed", "missing_build_identity")
        require(all(isinstance(installed.get(k), str) and re.fullmatch(
            f"[0-9a-f]{{{n}}}", installed[k]) for k, n in HASHES.items())
            and isinstance(installed.get("version"), str) and installed["version"], "missing_build_identity")
        require(isinstance(installed.get("components_manifest"), dict),
                "mismatched_provider_profile")
        this_identity = {k: installed.get(k) for k in (*HASHES, "version", "release_platform",
                                                    "components_manifest")}
        require(installed.get("release_platform") == lane and
                (identity is None or this_identity == identity) and
                (pin is None or all(installed[k] == pin[k] for k in PIN_FIELDS)),
                "mismatched_build")
        identity = this_identity
        host_fields = receipt_object(receipt, "host", "mismatched_host")
        this_host = {k: host_fields.get(k) for k in (
            "os", "architecture", "release", "filesystem", "ram_bytes", "network_mode")}
        require(all(isinstance(this_host[k], str) and this_host[k] for k in this_host
                    if k != "ram_bytes") and type(this_host["ram_bytes"]) is int and
                this_host["ram_bytes"] > 0 and LANES.get((this_host["os"], this_host["architecture"])) == lane and
                (host is None or host == this_host), "mismatched_host")
        host = this_host
        fixture_fields = receipt_object(receipt, "fixture", "mismatched_app")
        this_fixture = {k: fixture_fields.get(k) for k in ("cid", "name")}
        require(all(isinstance(v, str) and v for v in this_fixture.values()) and
                (fixture is None or fixture == this_fixture), "mismatched_app")
        fixture = this_fixture
        this_cache = receipt.get("cache")
        require(this_cache in ("uncontrolled", "warm", "reboot-first") and
                (cache is None or cache == this_cache), "mismatched_cache_mode")
        cache = this_cache
        disk = receipt_object(receipt, "disk", "missing_app_disk_delta")
        require(disk.get("app_delta_basis") == DELTA_BASIS, "missing_app_disk_delta")
        delta = disk_rows(disk.get("app_delta_by_category"), "missing_app_disk_delta", signed=True)
        for point in ("setup", "staging", "use"):
            snapshots[point].append(disk_rows(disk.get(point), "missing_disk_snapshot"))
        require(all(delta[c][s] == snapshots["use"][-1][c][s] - snapshots["setup"][-1][c][s]
                    for c in CATEGORIES for s in SIZES), "inconsistent_app_disk_delta")
        deltas.append(delta)
        timing = receipt_object(receipt, "timing", "missing_timing_metric")
        require(all(number(timing.get(k)) for k in TIMINGS), "missing_timing_metric")
        rss = receipt_object(receipt, "rss", "missing_total_rss")
        require(all(number(rss.get(k)) for k in RSS_TOTALS), "missing_total_rss")
        require(isinstance(rss.get("processes"), list), "invalid_process_rss")
        startup = receipt_object(receipt, "startup", "mismatched_provider_profile")
        home = trial.home_profile(installed["components_manifest"])
        require(startup.get("default_profile") == home and
                isinstance(startup.get("provider_results"), dict),
            "mismatched_provider_profile")
        for key, p in process_rows(receipt, coverage, confirmed_providers_only):
            require(number(p.get("peak_rss")) and all(
                p.get(k) is None or number(p[k]) for k in RSS_PROCESS), "invalid_process_rss")
            process_metrics[key].append(p)

    return {
        "schema": "elastos.perf1.baseline/v1", "lane": lane, "trial_count": len(receipts),
        "host": host, "installed": identity, "cache": cache,
        "timing_seconds": {k: summary([r["timing"][k] for r in receipts]) for k in TIMINGS},
        "rss_bytes": {k: summary([r["rss"][k] for r in receipts]) for k in RSS_TOTALS},
        "rss_by_process": [
            dict(role=role, phase=phase, slot=slot, observed_trials=len(rows),
                 metrics={k: summary([p.get(k) for p in rows]) for k in RSS_PROCESS})
            for (role, phase, slot), rows in sorted(process_metrics.items())],
        "provider_coverage": dict(sorted(coverage.items())),
        "disk_bytes": {point: disk_summary(rows) for point, rows in snapshots.items()},
        "apps": {fixture["cid"]: dict(name=fixture["name"], basis=DELTA_BASIS,
                                     disk_delta_bytes=disk_summary(deltas))},
    }


def run_trial(command):
    # Forward interrupts only to the trial. Let its ownership-aware cleanup
    # stop Home and finish the receipt before the runner exits.
    with subprocess.Popen(command, start_new_session=True) as child:
        interrupted = False

        def forward(signum, _frame):
            nonlocal interrupted
            if not interrupted:
                interrupted = True
                child.send_signal(signum)

        handlers = {sig: signal.signal(sig, forward) for sig in (signal.SIGINT, signal.SIGTERM)}
        try:
            code = child.wait()
        finally:
            for sig, handler in handlers.items():
                signal.signal(sig, handler)
        require(not interrupted, "interrupted")
        require(code == 0, "trial_failed")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, epilog="""On native macOS arm64,
Linux aarch64 (reference NAS), and Linux x86_64, run this in a separate
exclusive lab environment with loopback port 8090 free. Use Python 3.9+
and a reviewed release pin for that lane (musl on Linux). Use the same
release commit and tree on all three hosts. See perf1-trial.py --help for
the pin fields and space estimate. Example on each host:

  python3 -B scripts/perf1-baseline.py --trials 5 --pin "$PIN" \\
    --parent "$PRIVATE_TEST_PARENT" --output-dir "$NEW_EVIDENCE_DIR"

The parent must already exist on stable storage, be private (0700), and
belong to the operator. Keep evidence outside the disposable trial roots.
The output directory must be new. Keep baseline.json with its trial-*.json
receipts. Trial-level failures leave receipts for inspection and produce no
baseline. Inspect any retained private root before another run.
Each process slot uses role, first observed phase, and occurrence order.
Unattributed processes use executable-name hints. Missing optional metrics
are excluded from statistics, never counted as zero. Spread is max minus
min. The app delta includes Home startup and first-use growth. It is not
an app-only size estimate. Each baseline covers the one installed fixture
from slice 1 and describes only the host that collected it.
""", formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pin", required=True, type=Path)
    parser.add_argument("--parent", required=True, type=Path)
    parser.add_argument("--output-dir", required=True, type=Path)
    parser.add_argument("--trials", type=int, default=5)
    parser.add_argument("--cache", choices=("uncontrolled", "warm", "reboot-first"),
                        default="uncontrolled")
    args = parser.parse_args(argv)
    if args.trials < 1 or (args.cache == "reboot-first" and args.trials != 1):
        parser.error("--trials must be positive, and reboot-first requires one trial")
    lane = current_lane()
    pin = load_pin(args.pin)
    args.output_dir.mkdir(mode=0o700)
    receipts, inputs = [], []
    for index in range(1, args.trials + 1):
        path = args.output_dir / f"trial-{index:03d}.json"
        run_trial([sys.executable, "-B", str(TRIAL), "--pin", str(args.pin),
                   "--parent", str(args.parent), "--receipt", str(path),
                   "--mode", "app", "--cache", args.cache])
        raw = path.read_bytes()
        receipts.append(trial.obj(raw))
        inputs.append(dict(file=path.name, sha256=hashlib.sha256(raw).hexdigest()))
    baseline = merge(receipts, lane, pin)
    baseline["receipts"] = inputs
    pending = args.output_dir / ".baseline.pending"
    with pending.open("x") as stream:
        json.dump(baseline, stream, indent=2, allow_nan=False)
        stream.write("\n")
    os.replace(pending, args.output_dir / "baseline.json")


if __name__ == "__main__":
    try:
        main()
    except Failure as exc:
        sys.exit(str(exc))
    except (OSError, KeyError, TypeError, ValueError, IndexError) as exc:
        sys.exit("baseline_error_" + type(exc).__name__)
