#!/usr/bin/env python3
"""Put the v3 tables of macOS and Linux together.

  combine.py MAC.json LINUX.json [--perf perf.json]... [--main REF] [--out FILE] [--require-all]

"passes on both" means that a check passed on macOS and on Linux. It is "closed" only when, besides that, the
commit is main's newest one (REF, by default origin/spike/agent-host; run `git fetch` first) and has this very test
and this runner. So everything a test uses is what main has today, and a branch, or a test that nobody has merged,
can show that a check works but cannot close it.

Both results must be for the same commit, built from it, without local changes, and made by the tests that lie
beside this script: a result of an older test says nothing about what the test asks today.

PERF-1 is measured by scripts/perf-gate.py. Give its perf.json of all three systems with --perf; without them it is
NO RESULT. A measurement counts only for this commit, with this commit's limits, gate and browser script
("gate_sha256" and "gate_parts_sha256" in perf.json), and the verdict is worked out again from its single readings.

Limit: this guards against mix-ups, not against somebody who writes a false result file.
"""
import argparse
import hashlib
import json
import re
import statistics
import subprocess
import sys
from pathlib import Path

sys.dont_write_bytecode = True
import run  # noqa: E402 - the runner beside this file

SYSTEMS = {"Darwin": "Mac", "Linux": "Linux"}
# The worst state wins, so nothing one system found is hidden by the other.
ORDER = ("FAIL", "NO RESULT", "NOT CONNECTED", "PASS")


def git(*args):
    """What git says in this checkout, or None when it cannot answer."""
    done = subprocess.run(["git", "-C", str(run.ROOT), *args], capture_output=True)
    return done.stdout if done.returncode == 0 else None


def same(commit, path, sha256):
    """Whether this file had this content in that commit."""
    there = git("show", f"{commit}:{path}") if sha256 else None
    return there is not None and hashlib.sha256(there).hexdigest() == sha256


def inspect(path, result):
    """Refuse a result that is not whole, that contradicts itself, or that other tests made."""
    def refuse(why):
        raise SystemExit(f"refused: {path} {why}")
    if result.get("schema") != run.SCHEMA or result.get("harness") != run.harness():
        refuse("was made by other tests than the ones beside this script; run it again")
    if not re.fullmatch(r"[0-9a-f]{40}", result["commit"]):
        refuse(f"does not say what was tested ({result['commit']})")
    if not re.fullmatch(r"[0-9a-f]{64}", result.get("program_sha256") or ""):
        refuse("does not say which program was tested")
    if result["platform"].split("-")[0] not in SYSTEMS:
        refuse(f"is from {result['platform']}, neither macOS nor Linux")
    listed = dict({name: number for number, (_, names) in run.PATHS.items() for name in names},
                  **{name: 0 for name in run.MEASURED})
    if sorted(row["check"] for row in result["rows"]) != sorted(listed) or \
            any(row["path"] != listed[row["check"]] or row["state"] not in ORDER for row in result["rows"]):
        refuse("does not have exactly one row for every check")
    for row in result["rows"]:
        own = rf"scripts/v3-acceptance/path-{row['path']:02d}-[^/]+\.py"
        if row["ran"] not in (True, False) or (row.get("test_file") or row["state"] == "PASS") and \
                not re.fullmatch(own, row.get("test_file") or ""):
            refuse(f"says that {row['check']} was tested by {row.get('test_file')}, not by a test of its path")
    passed = sorted(row["check"] for row in result["rows"] if row["state"] == "PASS")
    if passed != result["passed"] or any(row["state"] == "PASS" and not row["ran"] for row in result["rows"]):
        refuse("has a PASS that its own runner did not count")


GATE, BROWSER, BUDGETS = "scripts/perf-gate.py", "scripts/perf-gate-home.mjs", "elastos/perf-budgets.json"
HELPER = "elastos-component-worker"


def perf(receipts, commit):
    """{"Mac": state, "Linux": state} of PERF-1, worked out from the rounds that its gate measured and from the sizes of
    the installed apps. The receipt's own summary and verdict are not read."""
    budgets = json.loads(git("show", f"{commit}:{BUDGETS}") or "{}")
    tree = git("rev-parse", f"{commit}^{{tree}}") or b""
    mib = 1024 * 1024
    limits = {"package": budgets.get("standard_app_package_mib", 0) * mib,
              "open": budgets.get("first_app_open_ms", 0),
              "helper": budgets.get("app_helper_memory_mib", 0) * mib,
              "idle": budgets.get("home_idle_memory_mib", 0) * mib}
    found = {"Darwin arm64": [], "Linux x86_64": [], "Linux aarch64": []}
    source = {"commit": commit, "clean": True, "tree": tree.decode().strip()}
    for receipt in receipts:
        machine, rounds, basis = receipt["machine"].split(",")[0], receipt["rounds"], receipt["helper_basis"]
        measured_by = dict(receipt.get("gate_parts_sha256") or {}, **{GATE: receipt.get("gate_sha256")})
        if machine not in found or receipt["source"] != source or not all(limits.values()) or \
                not {BROWSER, BUDGETS} <= set(measured_by) or \
                not all(same(commit, path, sha256) for path, sha256 in measured_by.items()) or \
                not re.fullmatch(r"sha256:[0-9a-f]{64}", receipt.get("runtime_sha256") or ""):
            continue
        read = {"package": list(receipt["packages"].values()),
                "open": [row.get("open_ms") for row in rounds],
                "idle": [row.get("idle", {}).get("total") for row in rounds],
                "helper": [max((program["bytes"] for program in row.get("idle_after_first_app", {}).get("programs", ())
                                if program["program"] == HELPER), default=None) for row in rounds]}
        good = {name: [value for value in values if value and value > 0] for name, values in read.items()}
        by_home = basis.startswith("started by Home")
        # Five rounds, and every reading in every one of them: a helper that is gone in four rounds was not measured.
        whole = len(rounds) >= 5 and all(good[name] and len(good[name]) == len(read[name])
                                         for name in read if name != "helper" or by_home)
        # As the gate judges: the worst reading counts, and for time the median.
        over = any(values and (statistics.median(values) if name == "open" else max(values)) > limits[name]
                   for name, values in good.items())
        wrong = over or any(row.get("not_running") for row in rounds) or basis.startswith("installed, but")
        found[machine].append("FAIL" if wrong else "NO RESULT" if not whole else "PASS" if by_home else "NOT CONNECTED")
    state = {machine: min(states, key=ORDER.index) if states else "NO RESULT" for machine, states in found.items()}
    return {"Mac": state["Darwin arm64"], "Linux": min(state["Linux x86_64"], state["Linux aarch64"], key=ORDER.index)}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("results", type=Path, nargs="+")
    parser.add_argument("--perf", type=Path, action="append", default=[], metavar="FILE")
    parser.add_argument("--main", default="origin/spike/agent-host", metavar="REF")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--require-all", action="store_true")
    options = parser.parse_args(argv)
    results = [json.loads(path.read_text()) for path in options.results]
    for path, result in zip(options.results, results):
        inspect(path, result)
    commits = {result["commit"] for result in results}
    if len(commits) != 1:
        raise SystemExit(f"refused: these results are for different commits: {', '.join(sorted(commits))}")
    commit = commits.pop()
    # Every check is in the table, also one that no result names.
    seen, tests = {check: {} for _, checks in run.PATHS.values() for check in checks}, {}
    seen["PERF-1"] = {}
    for result in results:
        system = SYSTEMS[result["platform"].split("-")[0]]
        for row in result["rows"]:
            if row["ran"]:
                # The same test on both systems, and a shared one must be the file beside this script.
                files, _ = run.test_files(row["path"], run.HERE, Path("/nowhere"))
                known = [run.digest(files[0])] if len(files) == 1 else []
                if row["test"] == "shared" and row["test_sha256"] not in known or \
                        tests.setdefault(row["check"], row["test_sha256"]) != row["test_sha256"]:
                    raise SystemExit(f"refused: {row['check']} was tested by another version of its test; run it again")
            states = seen[row["check"]]
            state = row["state"] if row["ran"] else "NOT TRIED"
            # Two Linux machines, for example x86 and ARM: the worse one counts.
            if state != "NOT TRIED" or system not in states:
                old = states.get(system, "NOT TRIED")
                states[system] = state if old == "NOT TRIED" else min(old, state, key=ORDER.index)
    on_main = (git("rev-parse", "--verify", f"{options.main}^{{commit}}") or b"").decode().strip() == commit
    runner = all(same(commit, f"scripts/{name}", run.digest(run.HERE.parent / name)) for name in (
        "v3-acceptance/run.py", "v3-acceptance/v3home.py", "v3-acceptance/combine.py",
        "v3-installed-binary-acceptance.sh"))
    ours = {row["check"]: same(commit, row["test_file"], row["test_sha256"])
            for result in results for row in result["rows"] if row["ran"]}
    seen["PERF-1"] = perf([json.loads(path.read_text()) for path in options.perf], commit)
    ours["PERF-1"] = True  # perf() compares it with the commit itself
    rows = []
    for check, states in seen.items():
        states = {system: states.get(system, "NOT TRIED") for system in SYSTEMS.values()}
        tried = [state for state in states.values() if state != "NOT TRIED"]
        worst = min(tried, key=ORDER.index) if tried else "NOT CONNECTED"
        half = worst == "PASS" and len(tried) < len(states)
        state = "NO RESULT" if half else worst
        rows.append({"check": check, "state": state, "systems": states,
                     "closed": state == "PASS" and on_main and runner and ours[check]})
    closed = sorted(row["check"] for row in rows if row["closed"])
    both = sum(row["state"] == "PASS" for row in rows)
    combined = {"schema": "elastos.v3-acceptance-combined/v2", "commit": commit, "newest_on_main": on_main,
                "closed": closed, "rows": rows}
    lines = [f"{'check':<10} {'both systems':<15} {'Mac':<14} Linux"]
    lines += [f"{row['check']:<10} "
              f"{'closed' if row['closed'] else 'passes on both' if row['state'] == 'PASS' else row['state']:<15} "
              f"{row['systems']['Mac']:<14} {row['systems']['Linux']}" for row in rows]
    lines.append(f"{len(closed)} of {len(rows)} checks are closed. {both} pass on macOS and on Linux. "
                 f"Commit {commit[:12]}, "
                 f"{'the newest' if on_main else 'not the newest'} of {options.main}.")
    if both > len(closed):
        lines.append("Not closed although it passes: " + (
            "this is not main's newest commit." if not on_main else
            "this runner is not the one on main." if not runner else
            "the test that ran is not the one in this commit."))
    lines.append(run.WITHOUT_ROW)
    print("\n".join(lines))
    if options.out:
        options.out.write_text(json.dumps(combined, indent=2) + "\n")
    return 1 if options.require_all and len(closed) < len(rows) else 0


if __name__ == "__main__":
    sys.exit(main())
