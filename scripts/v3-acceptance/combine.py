#!/usr/bin/env python3
"""Put the v3 tables of macOS and Linux together. A check is closed only when it passed on both.

  combine.py MAC/v3-acceptance.json LINUX/v3-acceptance.json [--out FILE] [--require-all]

Both results must be for the same commit, built from it, without local changes, and made by the tests that lie
beside this script: a result of an older test says nothing about what the test asks today.
"""
import argparse
import json
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
import run  # noqa: E402 - the runner beside this file

SYSTEMS = {"Darwin": "Mac", "Linux": "Linux"}
# The worst state wins, so nothing one system found is hidden by the other.
ORDER = ("FAIL", "NO RESULT", "NOT CONNECTED", "PASS")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("results", type=Path, nargs="+")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--require-all", action="store_true")
    options = parser.parse_args(argv)
    results = [json.loads(path.read_text()) for path in options.results]
    for path, result in zip(options.results, results):
        if result.get("schema") != run.SCHEMA or result.get("harness") != run.harness():
            raise SystemExit(f"refused: {path} was made by other tests than the ones beside this script; run it again")
        if not re.fullmatch(r"[0-9a-f]{40}", result["commit"]):
            raise SystemExit(f"refused: nobody can tell what was tested ({result['commit']})")
    commits = {result["commit"] for result in results}
    if len(commits) != 1:
        raise SystemExit(f"refused: these results are for different commits: {', '.join(sorted(commits))}")
    commit = commits.pop()
    # Every check is in the table, also one that no result names.
    seen, tests = {check: {} for _, checks in run.PATHS.values() for check in checks}, {}
    for result in results:
        system = SYSTEMS.get(result["platform"].split("-")[0])
        if not system:
            raise SystemExit(f"refused: {result['platform']} is neither macOS nor Linux")
        for row in result["rows"]:
            if row["ran"]:
                # The branch's own test is fixed by the commit. A shared one must be the file beside this script.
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
    rows = []
    for check, states in seen.items():
        states = {system: states.get(system, "NOT TRIED") for system in SYSTEMS.values()}
        tried = [state for state in states.values() if state != "NOT TRIED"]
        worst = min(tried, key=ORDER.index) if tried else "NOT CONNECTED"
        half = worst == "PASS" and len(tried) < len(states)
        rows.append({"check": check, "state": "NO RESULT" if half else worst, "systems": states})
    closed = sorted(row["check"] for row in rows if row["state"] == "PASS")
    combined = {"schema": "elastos.v3-acceptance-combined/v2", "commit": commit, "closed": closed, "rows": rows}
    lines = [f"{'check':<10} {'both systems':<14} {'Mac':<14} Linux"]
    lines += [f"{row['check']:<10} {row['state']:<14} {row['systems']['Mac']:<14} {row['systems']['Linux']}" for row in rows]
    lines.append(f"{len(closed)} of {len(rows)} checks are closed: they pass on macOS and on Linux. Commit {commit[:12]}.")
    print("\n".join(lines))
    if options.out:
        options.out.write_text(json.dumps(combined, indent=2) + "\n")
    return 1 if options.require_all and len(closed) < len(rows) else 0


if __name__ == "__main__":
    sys.exit(main())
