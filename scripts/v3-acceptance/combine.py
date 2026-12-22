#!/usr/bin/env python3
"""Put the v3 tables of macOS and Linux together. A check is closed only when it passed on both.

  combine.py MAC/v3-acceptance.json LINUX/v3-acceptance.json [--out FILE] [--require-all]

Both results must be for the same commit, built from it, without local changes.
"""
import argparse
import json
import sys
from pathlib import Path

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
    commits = {result["commit"] for result in results}
    if len(commits) != 1:
        raise SystemExit(f"refused: these results are for different commits: {', '.join(sorted(commits))}")
    commit = commits.pop()
    if commit.startswith("unknown") or commit.endswith("-dirty"):
        raise SystemExit(f"refused: nobody can tell what was tested ({commit})")
    seen = {}
    for result in results:
        system = SYSTEMS.get(result["platform"].split("-")[0])
        if not system:
            raise SystemExit(f"refused: {result['platform']} is neither macOS nor Linux")
        for row in result["rows"]:
            states = seen.setdefault(row["check"], {})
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
    combined = {"schema": "elastos.v3-acceptance-combined/v1", "commit": commit, "closed": closed, "rows": rows}
    lines = [f"{'check':<10} {'both systems':<14} {'Mac':<14} Linux"]
    lines += [f"{row['check']:<10} {row['state']:<14} {row['systems']['Mac']:<14} {row['systems']['Linux']}" for row in rows]
    lines.append(f"{len(closed)} of {len(rows)} checks are closed: they pass on macOS and on Linux. Commit {commit[:12]}.")
    print("\n".join(lines))
    if options.out:
        options.out.write_text(json.dumps(combined, indent=2) + "\n")
    return 1 if options.require_all and len(closed) < len(rows) else 0


if __name__ == "__main__":
    sys.exit(main())
