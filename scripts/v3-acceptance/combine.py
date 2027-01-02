#!/usr/bin/env python3
"""Put the v3 tables of the three systems together: Mac ARM64, Linux ARM64 and Linux x86-64.

  combine.py MAC.json LINUX-ARM64.json LINUX-X86-64.json [--perf perf.json]... [--release DIR] [--home-server-model MODEL]
      [--main REF] [--out FILE] [--require-all]

"passes on all 3" means that a check passed on each of them. A system without a result is named in the row ("not
run") and never counts as a pass. A pass counts only from a run of what a release ships (V3_BUILD=shipped) that
started Home as a person does (V3_START=home). Any other pass reads "quick only", and the row says why. For a check
of run.TWO_HOMES a second Home may use the gateway; the last lines name these checks and what stays unproven.
A journey (run.JOURNEYS) is never better than its worst step; the last lines name every step that does not pass.
CC-2 combines the builder in path 11 and the developer pages in path 34 on each system, after the parts are collected.
A check of run.HALVES passes only when both halves of the same run passed. The first half must have started Home as a
person does; the last lines say which half proves what. The last lines also have the limit (run.LIMITS) of each check that
passed somewhere: what its test does not show.

A system may have more than one result, such as Linux ARM64 results from local and GitHub runners. The worst one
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
origin/main; run `git fetch` first) and has this very test and this runner. So everything a test uses is
what main has today, and a branch, or a test that nobody has merged, can show that a check works but cannot close it.

All results must be for the same commit, built from it, without local changes, and made by the tests that lie
beside this script: a result of an older test says nothing about what the test asks today.

PERF-1 is measured by scripts/perf-gate.py. Give each perf.json with --perf, the final publication
folder (release.json and artifacts/) with --release and the home server model confirmed by its operator
with --home-server-model. Without all three kinds of evidence the check stays open.
A measurement counts only for this commit, with its limits, gate and browser scripts
("gate_sha256" and "gate_parts_sha256" in perf.json), and the verdict is worked out again from its single readings.
The promise names a small ARM home server, so there is a row of its own for one: the file that
scripts/home-server-check.py brings back. A larger ARM machine can show a fault, but never stands in for it.
Every round has to hold every limit. When only rounds on a busy machine opened too slowly, that is NO RESULT.

Limit: this guards against mix-ups, not against somebody who writes a false result file.
"""
import argparse
import hashlib
import json
import re
import statistics
import subprocess
import sys
import tarfile
from pathlib import Path

sys.dont_write_bytecode = True
import run  # noqa: E402 - the runner beside this file
from perf_rules import cold_start, runtime_for

SYSTEMS = {"Darwin-arm64": "Mac ARM64", "Linux-aarch64": "Linux ARM64", "Linux-x86_64": "Linux x86-64"}
HOME_SERVER = "Linux-aarch64-home-server"
PERF_SYSTEMS = {**SYSTEMS, HOME_SERVER: "Linux ARM64 home server"}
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
        if row["check"] == "CC-2-SITE" and row["state"] == "PASS" and not run.valid_tested_build(row.get("tested")):
            refuse("lacks the two fingerprints of the tested project")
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
    """Every required round must hold, including cold opening time."""
    return max(values)


def perf_helper_bytes(row):
    """RSS bytes of the exact Documents worker PID recorded for this round."""
    pid = row.get("helper_pid")
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 0:
        return None
    matched = [program["bytes"] for program in (row.get("idle_after_first_app") or {}).get("programs", ())
               if program.get("program") == HELPER and program.get("pid") == pid]
    return matched[0] if len(matched) == 1 else None


def perf_own_check(row, packages, mib, limits):
    """Compare Home's own reading with the gate's on all four limits.
    Returns ('missing', []), ('disagree', [reasons]), or ('agree', [])."""
    own = row.get("own_reading")
    if not isinstance(own, dict) or not own:
        return "missing", ["own_reading: missing"]
    helper_bytes = perf_helper_bytes(row) or 0
    checks = [("open", row.get("open_ms") or 0, 250),
              ("helper", helper_bytes / mib, 4),
              ("idle", ((row.get("idle") or {}).get("total") or 0) / mib, 40)]
    if packages:
        checks.append(("package", max(packages.values()) / mib, 0.05))
    wrong = []
    for name, mine, far in checks:
        if not mine:
            continue
        said = (own.get(name) or {}).get("value")
        most = limits[name] / (1 if name == "open" else mib)
        lost = (own.get(name) or {}).get("state") == "lost"
        if not said or abs(said - mine) > far or (lost or said > most) != (mine > most):
            wrong.append(f"{name}: Home says {said}, the gate read {mine:.2f}")
    return ("disagree", wrong) if wrong else ("agree", [])


def release_files(folder, commit):
    """Verify the programs and component list that the final release names for each system."""
    if folder is None:
        return {}
    manifest = folder / "release.json"
    try:
        payload = json.loads(manifest.read_text())["payload"]
        if payload["source"]["commit"] != commit or payload["channel"] != "stable":
            raise SystemExit(f"refused: {manifest} must identify the stable release of {commit}")
        platforms = payload["platforms"]
        verified = {}
        for target, name, setup in (("Darwin-arm64", "aarch64-darwin", "darwin-arm64"),
                                    ("Linux-x86_64", "x86_64-linux", "linux-amd64"),
                                    ("Linux-aarch64", "aarch64-linux", "linux-arm64")):
            platform = platforms.get(name, {})
            artifacts = folder / "artifacts"
            manifest_path = artifacts / f"components-{name}.json"
            programs = {"primary": (artifacts / f"elastos-{name}", platform.get("binary", {}))}
            minimum = None
            if target.startswith("Linux-") and "glibc" in platform:
                second = platform["glibc"]
                minimum = second.get("min_version") or ""
                programs["glibc"] = (artifacts / f"elastos-{name}-glibc", second["binary"])
            if all(path.is_file() and path.stat().st_size == info.get("size") and run.digest(path) == info.get("sha256")
                   for path, info in (*programs.values(), (manifest_path, platform.get("components", {})))):
                components = json.loads(manifest_path.read_text())
                binaries = {key: (path, "sha256:" + info["sha256"]) for key, (path, info) in programs.items()}
                home = components["profiles"]["home"]["components"]
                verified[target] = (binaries, setup, components["external"], home, minimum)
    except (OSError, KeyError, TypeError, AttributeError, UnicodeDecodeError, json.JSONDecodeError) as error:
        raise SystemExit(f"refused: cannot read the release from {manifest}: {error}") from None
    verified[HOME_SERVER] = verified.get("Linux-aarch64")
    return verified


def release_asset(folder, release, name):
    _, setup, external, *_ = release
    entries = external[name]["platforms"]
    info = entries[setup] if setup in entries else entries["*"]
    path = info["release_path"]
    if Path(path).name != path:
        raise ValueError("invalid release file name")
    file = folder / "artifacts" / path
    digest = run.digest(file)
    if not digest or info["checksum"] != "sha256:" + digest or file.stat().st_size != info["size"]:
        raise ValueError("release file differs")
    return file, info


def component_files(folder, release, name):
    """The same checked files for installing an app and comparing the installed bytes."""
    archive, info = release_asset(folder, release, name)
    prefix = info["extract_path"] + "/"
    seen = set()
    with tarfile.open(archive, "r:gz") as package:
        for member in package:
            if member.isdir():
                continue
            relative = member.name.removeprefix(prefix)
            if (not member.isfile() or relative == member.name or relative in seen
                    or any(part in ("", ".", "..") for part in relative.split("/"))):
                raise ValueError("invalid component file")
            seen.add(relative)
            with package.extractfile(member) as content:
                yield relative, content.read(), member.mode
    if not seen:
        raise ValueError("empty component archive")


def matches_install(receipt, folder, release):
    """Compare each fresh install with the worker and unpacked app files of this release."""
    if not release:
        return False
    try:
        programs, _, external, home, minimum = release
        variant = runtime_for(receipt.get("system_glibc"), minimum)
        if receipt.get("runtime") != variant or receipt["runtime_sha256"] != programs[variant][1]:
            return False
        _, worker = release_asset(folder, release, HELPER)
        bundles, content = {}, {}
        # The release names the standard apps. A receipt cannot shorten the list by omitting an app and its hash.
        for name in home:
            entry = external[name]
            if entry.get("install_path") != f"capsules/{name}" or entry.get("provider_runtime"):
                continue
            files, card = {}, {}
            for path, data, _ in component_files(folder, release, name):
                if path == "capsule.json":
                    card = json.loads(data)
                files[path] = hashlib.sha256(data).hexdigest()
            if name == "gba-nonogram":
                if (card.get("name") != name or card.get("role") != "content" or card.get("type") != "data"
                        or "execution" in card or card.get("viewer") != "gba-emulator"
                        or card.get("entrypoint") != "nonogram.gba"
                        or card.get("requires") != [{"name": "gba-emulator", "kind": "capsule"}]
                        or not {"nonogram.gba", "LICENSE", "ATTRIBUTION.md"} <= files.keys()):
                    return False
                content[name] = run.one_digest(files)
            elif card["execution"] == "component":
                bundles[name] = run.one_digest(files)
            elif card["execution"] != "web-projection":
                return False
        if content and not {"gba-emulator", "media-viewer"} <= bundles.keys():
            return False
        return "documents" in bundles and set(receipt["packages"]) == set(bundles) and all(
            row.get("worker_sha256") == worker["checksum"].removeprefix("sha256:")
            and row.get("component_sha256") == bundles and row.get("content_sha256", {}) == content
            for row in receipt["rounds"])
    except (OSError, EOFError, ValueError, KeyError, TypeError, AttributeError, tarfile.TarError):
        return False


def perf(receipts, commit, release=None, home_server_model=None):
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
    artifacts = release_files(release, commit) if receipts else {}
    found = {key: [] for key in PERF_SYSTEMS}
    notes, units = [], {"open": ("opening an app", 1, "ms"), "idle": ("Home at rest", mib, "MiB"),
                        "helper": ("an app's helper", mib, "MiB"), "package": ("the largest app", mib, "MiB")}
    source = {"commit": commit, "clean": True, "tree": tree.decode().strip()}
    for receipt in receipts:
        if "rounds" not in receipt:  # what a home server sends back when it could not measure
            notes.append(f"PERF-1: a home server gave no reading: {receipt.get('why', 'it does not say why')}")
            continue
        target = receipt.get("target_machine")
        rounds, basis = receipt.get("rounds") or [], receipt.get("helper_basis") or ""
        measured_by = dict(receipt.get("gate_parts_sha256") or {}, **{GATE: receipt.get("gate_sha256")})
        if target not in found or receipt.get("source") != source or not all(limits.values()) or \
                not {BROWSER, "scripts/lib/journey.mjs", "scripts/v3-acceptance/perf_rules.py", BUDGETS} <= set(measured_by) or \
                not all(same(commit, path, sha256) for path, sha256 in measured_by.items()) or \
                not re.fullmatch(r"sha256:[0-9a-f]{64}", receipt.get("runtime_sha256") or "") or \
                receipt.get("build") != "shipped" or receipt.get("start") != "home" or \
                any(row.get("start") != "home" for row in rounds):
            # Measured, but not this commit with its own gate, not an accepted target machine, or not what a person gets.
            if target in found:
                found[target].append("NO RESULT")
            continue
        packages = receipt.get("packages") or {}
        read = {"package": list(packages.values()),
                "open": [row.get("open_ms") for row in rounds],
                "idle": [(row.get("idle") or {}).get("total") for row in rounds],
                "helper": [perf_helper_bytes(row) for row in rounds]}
        good = {name: [value for value in values if value and value > 0] for name, values in read.items()}
        by_home = basis.startswith("started by Home")
        numbers = [f"{what} {counted(name, good[name]) / size:.3g} of {limits[name] / size:g} {unit}"
                   for name, (what, size, unit) in units.items() if good[name]]
        computer = ", ".join((receipt.get("machine") or "").split(", ")[1:])
        notes.append(f"PERF-1 on {PERF_SYSTEMS[target]} ({computer}): {', '.join(numbers)}.")
        own_states = [perf_own_check(row, packages, mib, limits)[0] for row in rounds]
        starts = [cold_start(row) for row in rounds]
        compiled_missing = None in starts
        prepared_hit = False in starts
        # Five rounds, every reading in every one of them, compiled cold open, and Home's own reading present.
        whole = (len(rounds) >= 5
                 and all(good[name] and len(good[name]) == len(read[name])
                         for name in read if name != "helper" or by_home)
                 and all(row.get("faults") == [] for row in rounds)
                 and not compiled_missing
                 and not any(status == "missing" for status in own_states))
        over = {name for name, values in good.items() if values and counted(name, values) > limits[name]}
        # Rounds on a machine that other programs kept busy say nothing about a slow opening, unless a calm one is slow too.
        calm_open = [row.get("open_ms") for row in rounds if (row.get("calm") or {}).get("calm") is not False]
        calm_slow = any(not value or value > limits["open"] for value in calm_open)
        if "open" in over and len(calm_open) < len(rounds) and not calm_slow:
            over, whole = over - {"open"}, False
            notes.append(f"PERF-1: other programs kept the {PERF_SYSTEMS[target]} machine busy, so its slow opening is no result.")
        own_disagree = any(status == "disagree" for status in own_states)
        wrong = (bool(over) or prepared_hit or own_disagree
                 or any("FAIL" in (row.get("faults") or []) for row in rounds)
                 or any(row.get("not_running") for row in rounds)
                 or basis.startswith("installed, but"))
        found[target].append("FAIL" if wrong else "NO RESULT" if not whole else "PASS" if by_home else "NOT CONNECTED")
        if not matches_install(receipt, release, artifacts.get(target)):
            found[target].append("NO RESULT")
            notes.append(f"PERF-1: {PERF_SYSTEMS[target]} needs the matching Runtime, worker and app bundles from --release.")
        if target == HOME_SERVER and (not home_server_model or (receipt.get("server") or {}).get("model") != home_server_model):
            found[target].append("NO RESULT")
            notes.append("PERF-1: give the home server model confirmed by the operator with --home-server-model.")
        # Its name alone makes no home server: the gate has to have seen the board of a small one.
        if target == HOME_SERVER and (receipt.get("server") or {}).get("home_server") is not True:
            found[target].append("NO RESULT")
            notes.append("PERF-1: no small ARM home server was measured, and the promise names one. "
                         "scripts/home-server-check.py makes the one file for somebody who has one.")
    return {PERF_SYSTEMS[key]: min(states, key=ORDER.index) if states else "not run"
            for key, states in found.items()}, notes


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("results", type=Path, nargs="+")
    parser.add_argument("--perf", type=Path, action="append", default=[], metavar="FILE")
    parser.add_argument("--release", type=Path, metavar="DIR")
    parser.add_argument("--home-server-model", metavar="MODEL")
    parser.add_argument("--main", default="origin/main", metavar="REF")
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
    tested = []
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
                if row["check"] == "CC-2-SITE" and state == "PASS":
                    tested.append(row["tested"])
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
        "v3-acceptance/perf_rules.py", "v3-installed-binary-acceptance.sh"))
    # What a test asks is also in its helper files, so those must be the commit's own as well.
    ours = {}
    for row in (row for result in results for row in result["rows"] if row["ran"]):
        ours[row["check"]] = ours.get(row["check"], True) and same(commit, row["test_file"], row["test_sha256"]) and \
            all(same(commit, name, sha256) for name, sha256 in row["helpers"].items())
    # These paths run in different parts. Resolve repeated attempts at each one before requiring both.
    builds, pages = seen["CC-2"], seen["CC-2-SITE"]
    combined = {}
    for system in builds.keys() | pages.keys():
        pair = [part[system] for part in (builds, pages) if system in part]
        # Keep a missing path visible as "not run", unless the other path already found a failure.
        if len(pair) == 2 or "FAIL" in pair:
            combined[system] = min(("NO RESULT" if state == QUICK else state for state in pair), key=ORDER.index)
    seen["CC-2"] = combined
    ours["CC-2"] = ours.get("CC-2", False) and ours.get("CC-2-SITE", False)
    seen["PERF-1"], notes = perf([json.loads(path.read_text()) for path in options.perf], commit,
                                   options.release, options.home_server_model)
    ours["PERF-1"] = True  # perf() compares it with the commit itself
    differences = [field for field in run.TESTED_FIELDS if len({pair[field] for pair in tested}) > 1]
    if differences:
        notes.append(f"CC-2: builds of the guide's tested project differ in {', '.join(differences)}.")
    rows = []
    for check, states in seen.items():
        required_systems = PERF_SYSTEMS.values() if check == "PERF-1" else SYSTEMS.values()
        states = {system: states.get(system, "not run") for system in required_systems}
        ran = [state for state in states.values() if state != "not run"]
        missing = [system for system, state in states.items() if state == "not run"]
        nothing = "NO RESULT" if check in run.MEASURED or check == "CC-2" and (builds or pages) else "NOT CONNECTED"
        state = min(("PASS" if state == QUICK else state for state in ran), key=ORDER.index) if ran else nothing
        if state == "PASS" and (missing or QUICK in ran):
            state = "NO RESULT"
        if differences and check in ("CC-2", "CC-2-SITE"):
            state = "FAIL"
        aside = [{"system": system, "result": place, "reason": why} for name, system, place, why in unknown
                 if name == check and states[system] == "PASS"]
        rows.append({"check": check, "state": state, "systems": states, "missing": missing, "set_aside": aside,
                     "limit": run.LIMITS.get(check), "closed": state == "PASS" and on_main and runner and ours[check]})
    closed = sorted(row["check"] for row in rows if row["closed"])
    every = sum(row["state"] == "PASS" for row in rows)
    combined = {"schema": "elastos.v3-acceptance-combined/v5", "commit": commit, "newest_on_main": on_main,
                "closed": closed, "parts_without_result": {system: list(parts) for system, parts in absent.items()}, "rows": rows}
    if options.perf:
        combined["operator_home_server_model"] = options.home_server_model
    lines = [f"{'check':<10} {'all required':<16}" + "".join(f"{system:<17}" for system in PERF_SYSTEMS.values())]
    for row in rows:
        word = ("closed" if row["closed"] else f"passes on all {len(row['systems'])}"
                if row["state"] == "PASS" else row["state"])
        # One that ran somewhere says where it did not.
        gaps = [f"{system}: not run" for system in row["missing"]] if len(row["missing"]) < len(row["systems"]) else []
        gaps += [f"{system}: {reasons[row['check'], system]}"
                 for system, state in row["systems"].items() if state == QUICK]
        gaps += [f"{one['system']}: {one['result']} set aside, {one['reason']}" for one in row["set_aside"]]
        lines.append((f"{row['check']:<10} {word:<16}"
                      + "".join(f"{row['systems'].get(system, ''):<17}" for system in PERF_SYSTEMS.values())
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
    lines.append("CC-2 requires both the builder (path 11) and CC-2-SITE (path 34) on each system.")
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
