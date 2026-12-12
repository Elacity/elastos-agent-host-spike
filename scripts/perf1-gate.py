#!/usr/bin/env python3
"""Check an installed PERF-1 trial batch against the reviewed reference budgets."""
import argparse
import importlib.util
import json
from pathlib import Path
import sys

baseline_spec = importlib.util.spec_from_file_location(
    "perf1_baseline", Path(__file__).resolve().with_name("perf1-baseline.py"))
baseline = importlib.util.module_from_spec(baseline_spec)
baseline_spec.loader.exec_module(baseline)
require = baseline.require
BUDGETS = Path(__file__).resolve().with_name("perf1-budgets.json")
MAX_JSON_BYTES = 32 * 2**20
TIMING = ("home_ready_s", "app_launch_to_result_s", "home_start_to_result_s")
DISK = ("post_use_non_fixture_allocated_bytes", "fixture_delta_allocated_bytes")
PROCESS = dict(zip(("peak_rss", "idle_median_rss"), baseline.RSS_TOTALS))
IDENTITY = ("lane", "host", "installed", "cache", "provider_coverage")


def reject_json_constant(_constant):
    raise ValueError("non-finite JSON constant")


def read(path):
    with path.open("rb") as stream:
        payload = stream.read(MAX_JSON_BYTES + 1)
    if len(payload) > MAX_JSON_BYTES:
        raise ValueError("JSON input exceeds size limit")
    value = json.loads(payload, parse_constant=reject_json_constant)
    if not isinstance(value, dict):
        raise ValueError("expected an object")
    return value


def policy():
    rules = read(BUDGETS)
    require(rules["mode"] in ("report-only", "enforce") and
            rules["reference_lane"] in baseline.LANES.values() and
            type(rules["trials_per_batch"]) is int and rules["trials_per_batch"] >= 3 and
            rules["trials_per_batch"] % 2 == 1 and
            type(rules["margin_percent"]) is int and 0 < rules["margin_percent"] < 100 and
            isinstance(rules["limits"], dict) and
            set(rules["limits"]) == set((*TIMING, *baseline.RSS_TOTALS, *DISK)) and
            all(type(v) is int and v > 0 for v in rules["limits"].values()),
            "invalid_budget_policy")
    return rules


def app_identity(batch):
    return {cid: (row["name"], row["basis"]) for cid, row in batch["apps"].items()}


def measure(reference, rows, rules, seen):
    for row in rows:
        if row.get("status") != "passed":
            failure = row.get("failure") or "unknown_failure"
            reason = f"failed_trial: {failure}"
            startup = row.get("startup")
            # Old receipts could record a census time before checking Home's
            # generation. That failure invalidates the census as well.
            if (failure != "home_generation_changed_during_trial" and
                    isinstance(startup, dict) and baseline.number(startup.get("provider_census_s"))):
                results = startup.get("provider_results")
                if isinstance(results, dict):
                    try:
                        for role, result in sorted(results.items()):
                            baseline.provider_state(role, result)
                    except baseline.Failure as exc:
                        raise baseline.Failure(f"{reason} ({exc})") from None
            raise baseline.Failure(reason)
        require(not any(row.get(key) for key in
                        ("cleanup_failure", "fixture_cleanup_failure", "private_root_retained")),
                "trial_cleanup_failed")
    require(len(rows) == rules["trials_per_batch"], "wrong_trial_count")
    result = baseline.merge(rows, reference["lane"], confirmed_providers_only=True)
    for key in IDENTITY:
        require(result[key] == reference[key], f"baseline_mismatch: {key}")
    require(app_identity(result) == app_identity(reference), "baseline_mismatch: app")
    for row in rows:
        identity = row["installed"].get("time_utc")
        require(isinstance(identity, str) and identity, "missing_trial_identity")
        require(identity not in seen, "reused_trial")
        seen.add(identity)

    values = {key: (key, result["timing_seconds"][key]["median"]) for key in TIMING}
    for key, stat in zip(baseline.RSS_TOTALS, ("max", "median")):
        values[key] = key, result["rss_bytes"][key][stat]
    for row in result["rss_by_process"]:
        for (key, limit), stat in zip(PROCESS.items(), ("max", "median")):
            value = row["metrics"][key][stat]
            if key == "peak_rss" and row["metrics"]["hwm"]["max"] is not None:
                value = max(value, row["metrics"]["hwm"]["max"])
            if value is not None:
                name = f"process/{row['role']}/{row['phase']}/{row['slot']}/{key}"
                values[name] = limit, value

    # Subtract the signed delta in each trial, before taking the worst case.
    # The slice 2 delta includes staging, Home startup and first-use growth.
    delta = next(iter(result["apps"].values()))["disk_delta_bytes"]["total"]["allocated"]
    values[DISK[0]] = DISK[0], result["disk_bytes"]["setup"]["total"]["allocated"]["max"]
    values[DISK[1]] = DISK[1], delta["max"]
    return values


def assess(values, rules):
    failures, warnings, near_timing = [], [], []
    metrics = {}
    margin = rules["margin_percent"]
    for name, (key, value) in values.items():
        ceiling = rules["limits"][key]
        metrics[name] = {"value": value, "limit": ceiling}
        if value > ceiling:
            if key in TIMING and value * 100 <= ceiling * (100 + margin):
                near_timing.append(name)
            else:
                failures.append(name)
        elif value * 100 >= ceiling * (100 - margin):
            warnings.append(name)
    return dict(metrics=metrics, failures=failures, warnings=warnings, near_timing=near_timing)


def evaluate(reference, rows, rules, retry=None):
    require(reference.get("schema") == "elastos.perf1.baseline/v1" and
            reference.get("lane") in baseline.LANES.values() and
            reference.get("trial_count") == rules["trials_per_batch"] and
            reference.get("cache") in ("warm", "uncontrolled"), "invalid_reference_baseline")
    seen = set()
    first = assess(measure(reference, rows, rules, seen), rules)
    final = first
    batches = [first]
    if retry is not None:
        require(first["near_timing"] and not first["failures"], "unexpected_retry_batch")
        final = assess(measure(reference, retry, rules, seen), rules)
        batches.append(final)
    failures = final["failures"] + final["near_timing"]
    if first["failures"] or (retry is not None and failures):
        state = "fail"
    elif final["near_timing"]:
        state = "retry_required"
    else:
        state = "pass"
    return dict(state=state, failures=failures, warnings=final["warnings"], batches=batches)


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Use the slice 2 runner to collect five installed app trials. Pass its
baseline.json and trial-*.json files as shown below. Receipts must match
the baseline build, host, fixture, cache mode and provider coverage.
The baseline identifies what was measured. The budget file sets the limits.

  python3 -B scripts/perf1-gate.py batch/baseline.json batch/trial-*.json

For retry_required, keep the original files and append
--retry fresh/trial-*.json after collecting a separate five-trial batch.
Do not combine batches. A retry above any limit fails. Peak RSS and disk
use the worst trial. Timing and steady RSS use the median. Process rows
use the observed samples for each role, phase and slot. Each process uses
the corresponding summed RSS ceiling as an upper bound, while the
simultaneous sum remains the budget. Process peaks include available
OS high-water marks. Missing idle samples are not zero.

Report-only mode prints the verdict and returns zero. After the lab
records and reviews a passing installed batch on the 2 GiB Linux aarch64
NAS, review the ceilings with at least 25% headroom where the device
allows it. Then change mode to enforce in perf1-budgets.json. Under
enforcement, invalid input returns 1. The reference lane also returns 1
on a failed or unconfirmed verdict. Valid comparison batches report and
return zero.
""")
    parser.add_argument("baseline", type=Path)
    parser.add_argument("receipts", type=Path, nargs="+")
    parser.add_argument("--retry", type=Path, nargs="+", action="append")
    args = parser.parse_args(argv)
    try:
        rules = policy()
    except (baseline.Failure, OSError, KeyError, TypeError, ValueError, OverflowError) as exc:
        parser.error(f"cannot read reviewed policy ({type(exc).__name__})")
    lane = None
    try:
        reference = read(args.baseline)
        require(not args.retry or len(args.retry) == 1, "unexpected_retry_batch")
        report = evaluate(reference, [read(path) for path in args.receipts], rules,
                          [read(path) for path in args.retry[0]] if args.retry else None)
        lane = reference["lane"]
    except baseline.Failure as exc:
        report = dict(state="fail", failures=[str(exc)])
    except (OSError, KeyError, TypeError, ValueError, IndexError, AttributeError, OverflowError) as exc:
        report = dict(state="fail", failures=["gate_input_error_" + type(exc).__name__])
    # Unknown lane is bad input, not an exemption from enforcement.
    enforcing = rules["mode"] == "enforce" and (
        lane == rules["reference_lane"] or lane not in baseline.LANES.values())
    print(json.dumps(dict(mode="enforce" if enforcing else "report-only",
                          lane=lane, **report), indent=2, allow_nan=False))
    return int(enforcing and report["state"] != "pass")


if __name__ == "__main__":
    sys.exit(main())
