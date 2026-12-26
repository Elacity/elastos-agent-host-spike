#!/usr/bin/env python3
"""Put the v3 tables of the three systems together: Mac ARM64, Linux ARM64 and Linux x86-64.

  combine.py MAC.json LINUX-ARM64.json LINUX-X86-64.json [--perf perf.json]... [--main REF] [--out FILE] [--require-all]

"passes on all 3" means that a check passed on each of them. A system without a result is named in the row ("not
run") and never counts as a pass. A pass counts only from a run of what a release ships (V3_BUILD=shipped) that
started Home as a person does (V3_START=home). Any other pass reads "quick only", and the row says why. For a check
of run.TWO_HOMES a second Home may use the gateway; the last lines name these checks and what stays unproven.
A journey (run.JOURNEYS) is never better than its worst step; the last lines name every step that does not pass.
A check of run.HALVES passes only when both halves of the same run passed. The first half must have started Home as a
person does; the last lines say which half proves what. The last lines also have the limit (run.LIMITS) of each check that
passed somewhere: what its test does not show.

A system may have more than one result, for Linux ARM64 one of the lab and one of GitHub's machine. The worst one
counts, so nobody can repeat a run until it passes. One exception: NO RESULT for a reason outside Home (run.OUTSIDE: its
port was taken before the start, a public service was down, or the machine lacks a test tool, KVM or the pinned builder) is
set aside when a run of the same commit passed as above. The check's row names every such run. A hang, a time-out, a
crash or a program that was left running is never set aside.

A run may be divided into parts that several machines make at the same time (run.PARTS). Give all of them. The last lines
name a part that has no result, with its paths that no other result of that system tried either (a quick one does not
stand in for a shipped one); when nothing of a part is left, it is not named. All parts of one system must have tried the
same programs: parts of two runs that are both whole may stand beside each other, but a part of one never fills a gap in
the other.

A check is "closed" only when, besides that, the commit is main's newest one (REF, by default
origin/spike/agent-host; run `git fetch` first) and has this very test and this runner. So everything a test uses is
what main has today, and a branch, or a test that nobody has merged, can show that a check works but cannot close it.

All results must be for the same commit, built from it, without local changes, and made by the tests that lie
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

SYSTEMS = {"Darwin-arm64": "Mac ARM64", "Linux-aarch64": "Linux ARM64", "Linux-x86_64": "Linux x86-64"}
# The worst state wins, so nothing one system found is hidden by the other. merge() says what NO RESULT is worth.
ORDER = ("FAIL", "NO RESULT", "NOT CONNECTED", "PASS")
ASIDE = "NO RESULT, outside Home"
QUICK = "quick only"  # it passes, but not with the shipped programs, or not with Home started as a person does


def merge(states):
    """All results of one system, in any order. A quick pass adds nothing to a result that counts. ASIDE, a NO RESULT for a
    reason outside Home, takes nothing from a pass that counts; without one it is a NO RESULT like any other."""
    counted = [state for state in states if state != QUICK]
    counted = [state for state in counted if state != ASIDE] if "PASS" in counted else [
        "NO RESULT" if state == ASIDE else state for state in counted]
    return min(counted, key=ORDER.index) if counted else QUICK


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
    if not re.fullmatch(r"[0-9a-f]{64}", result.get("programs_sha256") or ""):
        refuse("does not say which programs lay beside it")
    part = result.get("part")
    if part is not None and (not isinstance(part, dict) or part not in [
            {"number": number, "of": len(run.PARTS)} for number in run.PARTS] or
            any(row["ran"] and row["path"] not in run.PARTS[part["number"]] for row in result["rows"])):
        refuse("does not say truly which part of a divided run it is")

    def told(start):
        """Whether a row or a half says how its Homes were started, in words that fit this run."""
        return start in ("none", "home", "home+second", "gateway") and \
            (result["start"] == "home" or not start.startswith("home"))
    if result.get("start") not in run.STARTS or not all(told(row.get("start")) for row in result["rows"]):
        refuse("does not say how Home was started")
    if result.get("build") not in run.BUILDS:
        refuse("does not say which build was tested")
    if result["platform"] not in SYSTEMS:
        refuse(f"is from {result['platform']}, none of {', '.join(SYSTEMS.values())}")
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
        if row["ran"] and not (isinstance(row.get("helpers"), dict) and all(
                name.startswith("scripts/") and ".." not in name and re.fullmatch(r"[0-9a-f]{64}", sha256 or "")
                for name, sha256 in row["helpers"].items())):
            refuse(f"does not say which helper files the test of {row['check']} used")
        if row["state"] == "PASS" and SHARED not in (row.get("helpers") or {}):
            refuse(f"does not say which helper files the test of {row['check']} used: every test uses {SHARED}")
        kinds = row.get("outside")
        if kinds is not None and (row["state"] != "NO RESULT" or not isinstance(kinds, list) or not kinds or
                                  not set(kinds) <= set(run.OUTSIDE)):
            refuse(f"gives a reason outside Home for {row['check']} that nobody knows")
        if kinds and any(isinstance(half, dict) and half.get("state") not in ("PASS", "NO RESULT")
                         for half in (row.get("halves") or {}).values()):
            refuse(f"would set {row['check']} aside although one half of it found something out")
        # Both halves or no result at all, and never a better word than the worse one of them.
        halves, two = row.get("halves"), row["ran"] and row["check"] in run.HALVES
        if two and (not isinstance(halves, dict) or set(halves) != {row["check"], run.HALVES[row["check"]][0]} or
                    any(not isinstance(half, dict) or half.get("state") not in ORDER or not told(half.get("start")) or
                        half["state"] == "PASS" and half["start"] == "none" for half in halves.values()) or
                    halves[row["check"]]["start"] != row["start"] or
                    ORDER.index(row["state"]) > min(ORDER.index(half["state"]) for half in halves.values())) or \
                halves and not two:
            refuse(f"does not say truly how the two halves of {row['check']} ended")
        # A journey names each of its steps, and is never better than the worst one.
        steps, many = row.get("steps"), row["ran"] and row["check"] in run.JOURNEYS
        if many and (not isinstance(steps, dict) or set(steps) != set(run.JOURNEYS[row["check"]]) or
                     not set(steps.values()) <= set(ORDER) or
                     ORDER.index(row["state"]) > min(map(ORDER.index, steps.values()))) or steps and not many:
            refuse(f"does not say truly how the steps of {row['check']} ended")
    passed = sorted(row["check"] for row in result["rows"] if row["state"] == "PASS")
    if passed != result["passed"] or any(row["state"] == "PASS" and not row["ran"] for row in result["rows"]):
        refuse("has a PASS that its own runner did not count")


def gaps_of(results):
    """{system: {part without a result: its paths that nobody tried}} of the divided runs. Parts are one run only with the same
    programs, the same build and the same start. Beside parts of another run nothing may be missing: together two runs with
    gaps look whole. Another result tried a path as well when it can close a check, or has the build and start of the parts."""
    runs, tried, gaps = {}, {}, {}
    for result in results:
        tried.setdefault((SYSTEMS[result["platform"]], result["build"], result["start"]), set()).update(
            row["path"] for row in result["rows"] if row["ran"])
        if result.get("part"):
            of = tuple(result[name] for name in ("program_sha256", "programs_sha256", "build", "start"))
            runs.setdefault(SYSTEMS[result["platform"]], {}).setdefault(of, set()).add(result["part"]["number"])
    for system, made in runs.items():
        if len(made) > 1 and any(there != set(run.PARTS) for there in made.values()):
            raise SystemExit(f"refused: the parts from {system} are not one run, with the same programs, build and start: " + " and ".join(sorted(
                f"{', '.join(map(str, sorted(there)))} with programs {of[1][:12]}, {of[2]}, {of[3]}" for of, there in made.items())))
        there = tried.get((system, "shipped", "home"), set()).union(*(tried[system, of[2], of[3]] for of in made))
        left = {part: [path for path in paths if path not in there] for part, paths in run.PARTS.items()
                if part not in set.union(*made.values())}
        gaps[system] = {part: paths for part, paths in left.items() if paths}
    return gaps


SHARED = "scripts/v3-acceptance/v3home.py"
GATE, BROWSER, BUDGETS = "scripts/perf-gate.py", "scripts/perf-gate-home.mjs", "elastos/perf-budgets.json"
HELPER = "elastos-component-worker"


def counted(name, values):
    """As the gate judges: the worst reading counts, and for time the median."""
    return statistics.median(values) if name == "open" else max(values)


def perf(receipts, commit):
    """{system: state} of PERF-1, worked out from the rounds that its gate measured and from the sizes of
    the installed apps, and a line for each measurement that says what it read on which processor: a slow machine is
    no slow program. The receipt's own summary and verdict are not read."""
    budgets = json.loads(git("show", f"{commit}:{BUDGETS}") or "{}")
    tree = git("rev-parse", f"{commit}^{{tree}}") or b""
    mib = 1024 * 1024
    limits = {"package": budgets.get("standard_app_package_mib", 0) * mib,
              "open": budgets.get("first_app_open_ms", 0),
              "helper": budgets.get("app_helper_memory_mib", 0) * mib,
              "idle": budgets.get("home_idle_memory_mib", 0) * mib}
    found = {platform.replace("-", " "): [] for platform in SYSTEMS}
    notes, units = [], {"open": ("opening an app", 1, "ms"), "idle": ("Home at rest", mib, "MiB"),
                        "helper": ("an app's helper", mib, "MiB"), "package": ("the largest app", mib, "MiB")}
    source = {"commit": commit, "clean": True, "tree": tree.decode().strip()}
    for receipt in receipts:
        machine, rounds, basis = receipt["machine"].split(",")[0], receipt["rounds"], receipt["helper_basis"]
        measured_by = dict(receipt.get("gate_parts_sha256") or {}, **{GATE: receipt.get("gate_sha256")})
        if machine not in found or receipt["source"] != source or not all(limits.values()) or \
                not {BROWSER, BUDGETS} <= set(measured_by) or \
                not all(same(commit, path, sha256) for path, sha256 in measured_by.items()) or \
                not re.fullmatch(r"sha256:[0-9a-f]{64}", receipt.get("runtime_sha256") or "") or \
                receipt.get("build") != "shipped" or receipt.get("start") != "home" or \
                any(row.get("start") != "home" for row in rounds):
            # Measured, but not this commit with its own gate, or not what a person gets.
            found.get(machine, []).append("NO RESULT")
            continue
        read = {"package": list(receipt["packages"].values()),
                "open": [row.get("open_ms") for row in rounds],
                "idle": [row.get("idle", {}).get("total") for row in rounds],
                "helper": [max((program["bytes"] for program in row.get("idle_after_first_app", {}).get("programs", ())
                                if program["program"] == HELPER), default=None) for row in rounds]}
        good = {name: [value for value in values if value and value > 0] for name, values in read.items()}
        by_home = basis.startswith("started by Home")
        numbers = [f"{what} {counted(name, good[name]) / size:.3g} of {limits[name] / size:g} {unit}"
                   for name, (what, size, unit) in units.items() if good[name]]
        computer = ", ".join(receipt["machine"].split(", ")[1:])
        notes.append(f"PERF-1 on {SYSTEMS[machine.replace(' ', '-')]} ({computer}): {', '.join(numbers)}.")
        # Five rounds, and every reading in every one of them: a helper that is gone in four rounds was not measured.
        whole = len(rounds) >= 5 and all(good[name] and len(good[name]) == len(read[name])
                                         for name in read if name != "helper" or by_home)
        over = any(values and counted(name, values) > limits[name] for name, values in good.items())
        wrong = over or any(row.get("not_running") for row in rounds) or basis.startswith("installed, but")
        found[machine].append("FAIL" if wrong else "NO RESULT" if not whole else "PASS" if by_home else "NOT CONNECTED")
    return {SYSTEMS[machine.replace(" ", "-")]: min(states, key=ORDER.index) if states else "not run"
            for machine, states in found.items()}, notes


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
    absent = {system: parts for system, parts in gaps_of(results).items() if parts}
    # Every check is in the table, also one that no result names.
    seen, tests = {check: {} for _, checks in run.PATHS.values() for check in checks}, {}
    seen["PERF-1"], second, reasons, unknown, found = {}, {}, {}, [], {}
    for path, result in zip(options.results, results):
        place = f"{path.resolve().parent.name}/{path.name}"  # every run writes the same file name into its own folder
        system = SYSTEMS[result["platform"]]
        for row in result["rows"]:
            if row["ran"]:
                # The same test on every system, and a shared one must be the file beside this script.
                files, _ = run.test_files(row["path"], run.HERE, Path("/nowhere"))
                known = [run.digest(files[0])] if len(files) == 1 else []
                # A test that ended early used fewer files than one that passed, but never another version of one.
                used = dict(row["helpers"], test=row["test_sha256"])
                if row["test"] == "shared" and row["test_sha256"] not in known or \
                        any(tests.setdefault((row["check"], name), sha256) != sha256 for name, sha256 in used.items()):
                    raise SystemExit(f"refused: {row['check']} was tested by another version of its test or of a helper "
                                     "file; run it again")
            states = seen[row["check"]]
            if row["ran"]:
                as_a_person = result["start"] == "home" and (
                    row["start"] == "home" or row["start"] == "none" and row["check"] in run.NO_HOME or
                    row["start"] == "home+second" and row["check"] in run.TWO_HOMES)
                why = [] if row["state"] != "PASS" else [
                    *([] if as_a_person else ["no Home was started"] if row["start"] == "none" else
                      ["not started as a person does"]),
                    *(["not what a release ships"] if result["build"] != "shipped" else [])]
                state = QUICK if why else ASIDE if row.get("outside") else row["state"]
                found.setdefault((row["check"], system), []).append(state)
                states[system] = merge(found[row["check"], system])
                reasons[row["check"], system] = " and ".join(why)
                if state == ASIDE:
                    unknown.append((row["check"], system, place, "; ".join(run.OUTSIDE[kind] for kind in row["outside"])))
                if state == "PASS" and row["start"] == "home+second":
                    second[row["check"]] = run.TWO_HOMES[row["check"]]
    on_main = (git("rev-parse", "--verify", f"{options.main}^{{commit}}") or b"").decode().strip() == commit
    runner = all(same(commit, f"scripts/{name}", run.digest(run.HERE.parent / name)) for name in (
        "v3-acceptance/run.py", "v3-acceptance/v3home.py", "v3-acceptance/combine.py",
        "v3-installed-binary-acceptance.sh"))
    # What a test asks is also in its helper files, so those must be the commit's own as well.
    ours = {}
    for row in (row for result in results for row in result["rows"] if row["ran"]):
        ours[row["check"]] = ours.get(row["check"], True) and same(commit, row["test_file"], row["test_sha256"]) and \
            all(same(commit, name, sha256) for name, sha256 in row["helpers"].items())
    seen["PERF-1"], notes = perf([json.loads(path.read_text()) for path in options.perf], commit)
    ours["PERF-1"] = True  # perf() compares it with the commit itself
    rows = []
    for check, states in seen.items():
        states = {system: states.get(system, "not run") for system in SYSTEMS.values()}
        ran = [state for state in states.values() if state != "not run"]
        missing = [system for system, state in states.items() if state == "not run"]
        nothing = "NO RESULT" if check in run.MEASURED else "NOT CONNECTED"
        state = min(("PASS" if state == QUICK else state for state in ran), key=ORDER.index) if ran else nothing
        if state == "PASS" and (missing or QUICK in ran):
            state = "NO RESULT"
        aside = [{"system": system, "result": place, "reason": why} for name, system, place, why in unknown
                 if name == check and states[system] == "PASS"]
        rows.append({"check": check, "state": state, "systems": states, "missing": missing, "set_aside": aside,
                     "limit": run.LIMITS.get(check), "closed": state == "PASS" and on_main and runner and ours[check]})
    closed = sorted(row["check"] for row in rows if row["closed"])
    every = sum(row["state"] == "PASS" for row in rows)
    combined = {"schema": "elastos.v3-acceptance-combined/v5", "commit": commit, "newest_on_main": on_main,
                "closed": closed, "parts_without_result": {system: list(parts) for system, parts in absent.items()}, "rows": rows}
    lines = [f"{'check':<10} {'all 3 systems':<16}" + "".join(f"{system:<15}" for system in SYSTEMS.values())]
    for row in rows:
        word = "closed" if row["closed"] else "passes on all 3" if row["state"] == "PASS" else row["state"]
        # One that ran somewhere says where it did not.
        gaps = [f"{system}: not run" for system in row["missing"]] if len(row["missing"]) < len(SYSTEMS) else []
        gaps += [f"{system}: {reasons[row['check'], system]}"
                 for system, state in row["systems"].items() if state == QUICK]
        gaps += [f"{one['system']}: {one['result']} set aside, {one['reason']}" for one in row["set_aside"]]
        lines.append((f"{row['check']:<10} {word:<16}" + "".join(f"{state:<15}" for state in row["systems"].values())
                      + "; ".join(gaps)).rstrip())
    lines.append(f"{len(closed)} of {len(rows)} checks are closed. {every} pass on {', '.join(SYSTEMS.values())}. "
                 f"Commit {commit[:12]}, "
                 f"{'the newest' if on_main else 'not the newest'} of {options.main}.")
    if every > len(closed):
        lines.append("Not closed although it passes: " + (
            "this is not main's newest commit." if not on_main else
            "this runner is not the one on main." if not runner else
            "the test that ran, or a helper file of it, is not the one in this commit."))
    lines += [f"{system}: part {part} of {len(run.PARTS)} has no result (paths {', '.join(map(str, paths))})."
              for system, parts in absent.items() for part, paths in parts.items()]
    lines += notes
    for check, home in second.items():
        lines.append(f"{check}: {home} was started with `elastos gateway`, because the person's start has one port.")
    lines += [f"{check}: {what}." for check, (_, what) in run.HALVES.items() if any(
        row["check"] == check and row["ran"] for result in results for row in result["rows"])]
    for check, steps in run.JOURNEYS.items():
        told = [(SYSTEMS[result["platform"]], row["steps"]) for result in results for row in result["rows"]
                if row["check"] == check and row["ran"]]
        for step, why in steps.items():
            ended = sorted({f"{ended[step]} on {system}" for system, ended in told if ended[step] != "PASS"})
            if ended:
                lines.append(f"{check}, {step}: {', '.join(ended)}{f' ({why})' if why else ''}.")
    lines += [f"{check}, limit: {what}." for check, what in run.LIMITS.items() if {"PASS", QUICK} & set(seen[check].values())]
    lines += [run.NO_PACKAGE, run.WITHOUT_ROW]
    print("\n".join(lines))
    if options.out:
        options.out.write_text(json.dumps(combined, indent=2) + "\n")
    return 1 if options.require_all and len(closed) < len(rows) else 0


if __name__ == "__main__":
    sys.exit(main())
