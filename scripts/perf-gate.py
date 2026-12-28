#!/usr/bin/env python3
"""Measure an installed release Home against elastos/perf-budgets.json.

  V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh --perf [--out DIR]

The shared V3 runner builds the programs as a release ships them. This gate
installs them in a clean Home for every round and starts it as a person does,
with `elastos home --browser`. No other build or start counts.
Four numbers, each a plain reading of the running programs:
  package  the files of each installed standard component app;
  idle     Home and every program it started, signed in once, browser closed;
  open     click to first visible frame of Documents, never opened before;
  helper   the app helper Home runs Documents in.
A number that cannot be read gives no result. Exit 0 means all four limits
hold on every required round; the receipt is perf.json in DIR.
"""
import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
MIB = 1024 * 1024
SETTLE_SECONDS = 5
HELPER = "elastos-component-worker"
TERMINAL = "home-cli"
# Home starts these only when its owner turned paid content on (protected_content_enabled). Nobody did in a new Home.
PAID_CONTENT = {"media-provider", "protected-content-protect-provider", "protected-content-decrypt-provider"}
GATE = "scripts/perf-gate.py"
PARTS = ("scripts/perf-gate-home.mjs", "elastos/perf-budgets.json")
ROUNDS = 5


def version(root=ROOT):
    """This gate, named by its bytes: the script, and beside it the browser half
    and the limits. A result that names others was made by another gate."""
    sha256 = {name: hashlib.sha256((root / name).read_bytes()).hexdigest() for name in (GATE, *PARTS)}
    return {"gate_sha256": sha256.pop(GATE), "gate_parts_sha256": sha256}


def limits():
    table = json.loads((ROOT / "elastos/perf-budgets.json").read_text())
    return {"package": table["standard_app_package_mib"] * MIB, "open": table["first_app_open_ms"],
            "helper": table["app_helper_memory_mib"] * MIB, "idle": table["home_idle_memory_mib"] * MIB}


def load():
    """How busy the machine is; it stands beside every reading."""
    return round(os.getloadavg()[0], 1)


def processor():
    """GitHub hands out faster and slower machines under one name."""
    if sys.platform == "darwin":
        return subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
    facts = dict(line.split(":", 1) for line in Path("/proc/cpuinfo").read_text().splitlines() if ":" in line)
    facts = {name.strip(): value.strip() for name, value in facts.items()}
    return facts.get("model name") or "ARM part " + facts.get("CPU part", "unknown")


def judge(measured, limit, broken=()):
    """Each limit's verdict. The worst reading counts, except for time, where
    one slow round on a shared machine says nothing: there the median counts.
    Idle memory of a Home that was not whole is too low to hold."""
    rows = {}
    for name, ceiling in limit.items():
        values = measured.get(name) or []
        counted = None if not values else statistics.median(values) if name == "open" else max(values)
        real = bool(values) and all(value and value > 0 for value in values)
        rows[name] = {"values": values, "counted": counted, "limit": ceiling,
                      "holds": real and counted is not None and counted <= ceiling and not (broken and name == "idle")}
    return rows


def helper_in(row):
    """The helper's memory in one round, or 0 when that round did not see it."""
    found = [program["bytes"] for program in (row.get("idle_after_first_app") or {}).get("programs") or ()
             if program.get("program") == HELPER]
    return max(found) if found else 0


def readings(rounds, sizes):
    """One reading per round for each limit that a round measures."""
    return {"package": list(sizes.values()),
            "open": [row.get("open_ms") or 0 for row in rounds],
            "helper": [helper_in(row) for row in rounds],
            "idle": [(row.get("idle") or {}).get("total") or 0 for row in rounds]}


def whole(rounds, measured):
    """Every required round has a real reading for every limit."""
    return len(rounds) >= ROUNDS and all(
        values and all(value and value > 0 for value in values) for values in measured.values())


def packages(data):
    """Size of every installed standard component app: all files, as installed."""
    sizes = {}
    for manifest in sorted((data / "capsules").glob("*/capsule.json")):
        if json.loads(manifest.read_text()).get("execution") == "component":
            sizes[manifest.parent.name] = sum(
                path.lstat().st_size for path in manifest.parent.rglob("*") if not path.is_dir())
    return sizes


def memory(pid):
    """Bytes one program holds: macOS physical footprint; Linux proportional
    set, or resident set (never smaller) where a program hides its page map."""
    if sys.platform == "darwin":
        usage = (ctypes.c_uint64 * 12)()  # struct rusage_info_v0
        if ctypes.CDLL("/usr/lib/libproc.dylib").proc_pid_rusage(pid, 0, ctypes.byref(usage)) != 0:
            raise RuntimeError(f"memory of process {pid} is unreadable")
        return usage[9]  # ri_phys_footprint
    try:
        text, field = Path(f"/proc/{pid}/smaps_rollup").read_text(), "Pss:"
    except PermissionError:
        text, field = Path(f"/proc/{pid}/status").read_text(), "VmRSS:"
    return next(int(line.split()[1]) * 1024 for line in text.splitlines() if line.startswith(field))


def family(root):
    """Home and everything below it: process number and program file."""
    # Linux cuts comm to 15 letters, so read the command there and its first word.
    column = "comm=" if sys.platform == "darwin" else "args="
    listed = subprocess.run(["ps", "-axo", "pid=,ppid=," + column], capture_output=True, text=True, check=True).stdout
    rows = {}
    for line in listed.splitlines():
        pid, parent, name = (line.split(None, 2) + ["?"])[:3]
        program = name if sys.platform == "darwin" else name.split(" ", 1)[0]
        rows[int(pid)] = (int(parent), Path(program.strip()))
    found = {root}
    while True:
        more = {pid for pid, (parent, _) in rows.items() if parent in found} - found
        if not more:
            return {pid: rows[pid][1] for pid in found}
        found |= more


def installed_name(pid, path, names):
    """Home runs its helpers from private copies ("provider" on macOS) or from
    memory (a bare number on Linux), so a program is named by its own bytes."""
    try:
        file = path if sys.platform == "darwin" else Path(f"/proc/{pid}/exe")
        return names.get(hashlib.sha256(file.read_bytes()).hexdigest(), path.name)
    except OSError:
        return path.name  # a program that hides its file keeps its command name


def home_memory(root, names=None):
    programs = []
    for pid, path in family(root).items():
        try:
            held = memory(pid)
            programs.append({"program": installed_name(pid, path, names) if names else path.name, "bytes": held})
        except (RuntimeError, OSError):
            if pid == root or pid in family(root):
                raise  # still running, so its memory must be counted
    return {"total": sum(row["bytes"] for row in programs),
            "programs": sorted(programs, key=lambda row: -row["bytes"])}


def standard_parts():
    """The names a standard Home has, by components.json: its page apps and its component apps from this source."""
    shipped = json.loads((ROOT / "components.json").read_text())
    pages, components = [], []
    for name in shipped["profiles"]["home"]["components"]:
        card = ROOT / "capsules" / name / "capsule.json"
        entry = shipped["external"].get(name, {})
        if not card.is_file() or entry.get("provider_runtime"):
            continue
        manifest = json.loads(card.read_text())
        if manifest.get("execution") == "component":
            components.append(name)
        elif not (card.parent / "Cargo.toml").exists():
            pages.append(name)
    return pages, components


def install(v3home, folder, components):
    """A clean Home with the shipped programs and every standard app, each app recorded as setup records it."""
    def build(home):
        for name in components:
            app = home.data / "capsules" / name
            done = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(ROOT / "capsules" / name)],
                                  env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
            if done.returncode:
                raise RuntimeError(f"{name} could not be built: {done.stderr[-300:]}")
            entrypoint = json.loads((app / "capsule.json").read_text())["entrypoint"]
            shutil.copy2(ROOT / "capsules" / name / entrypoint, app / entrypoint)
            if name == TERMINAL:  # a release packs the program of `elastos home` into this app, so it is weighed too
                (app / "bin").mkdir(exist_ok=True)
                shutil.copy2(Path(os.environ["V3_BIN"]) / name, app / "bin" / name)
    home = v3home.Home(folder).install(build)
    named = {}
    for name in components:
        app = (home.data / "capsules" / name).resolve()
        named[str(app)] = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(app)],
                                         capture_output=True, text=True, timeout=600, check=True).stdout.split()[-1]
    (home.data / "capsules/install-cids.json").write_text(json.dumps(named))
    return home


def installed_providers(data):
    """The helpers an ordinary Home keeps running. One that failed to start
    would make Home look smaller than it is."""
    profile = json.loads((ROOT / "components.json").read_text())["profiles"]["home"]["components"]
    return {name for name in profile if name.endswith("-provider") and (data / "bin" / name).is_file()} - PAID_CONTENT


def app_runtime(data):
    """The process number of the Runtime that Home started for its apps."""
    return json.loads((data / "home-runtime-coords.json").read_text())["pid"]


def home_round(v3home, folder, components):
    folder.mkdir(mode=0o700)
    home = install(v3home, folder, components)
    sizes = packages(home.data)
    names = {hashlib.sha256(path.read_bytes()).hexdigest(): path.name
             for path in (home.data / "bin").iterdir() if path.is_file()}
    browser = None
    try:
        home.start()
        browser = subprocess.Popen([os.environ["V3_NODE"], str(ROOT / "scripts/perf-gate-home.mjs"), home.origin],
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=browser_settings())

        def step(name):
            for line in browser.stdout:
                if line.startswith('{"step":"' + name):
                    return json.loads(line)
            raise RuntimeError(f"the browser stopped before '{name}'")
        step("idle")
        time.sleep(SETTLE_SECONDS)
        idle, runtimes = [], set()
        for _ in range(3):
            idle.append(home_memory(home.process.pid, names))
            time.sleep(1)
        runtimes.add(app_runtime(home.data))
        idle_load = load()
        missing = installed_providers(home.data) - {row["program"] for row in idle[-1]["programs"]}
        browser.stdin.write("\n")
        browser.stdin.flush()
        opened = step("opened")
        open_load = load()
        if browser.wait(30):
            raise RuntimeError("the browser failed")
        time.sleep(SETTLE_SECONDS)
        used = home_memory(home.process.pid, names)
        runtimes.add(app_runtime(home.data))
        return sizes, {"start": home.way, "idle": max(idle, key=lambda row: row["total"]),
                       "not_running": sorted(missing), "open_ms": opened["visible_ms"],
                       "launch_answer_ms": opened["launch_answer_ms"], "idle_after_first_app": used,
                       "app_runtimes": len(runtimes),
                       "load": {"idle": idle_load, "open": open_load, "after_first_app": load()}}
    finally:
        if browser and browser.poll() is None:
            browser.kill()
        home.stop()


def find_browser(run):
    """The node and the browser library that run.py --ready found before the build. The browser half never looks for
    others: it would learn after the whole build that they are missing."""
    for name, found in (("V3_NODE", run.node_program()), ("ELASTOS_PLAYWRIGHT_MODULE", run.browser_module(ROOT))):
        if not found:
            raise SystemExit(f"this machine has no node or no browser library ({name}), so nothing can be measured")
        os.environ[name] = found


def browser_settings():
    """As run.py gives them to its tests: without this computer's screen. The browser has no window, and a screen server
    that never answers would leave the page without a single drawn frame."""
    kept = {name: value for name, value in os.environ.items() if name not in ("DISPLAY", "WAYLAND_DISPLAY")}
    return dict(kept, HOME=os.environ["V3_REAL_HOME"])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("evidence", type=Path)
    args = parser.parse_args()
    if os.environ.get("V3_BUILT") != "1" or os.environ.get("V3_BUILD") != "shipped" or os.environ.get("V3_START") != "home":
        raise SystemExit("only a shipped build that is started as a person starts Home counts: "
                         "V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh --perf")
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    import run
    find_browser(run)
    commit = run.source(ROOT)
    if commit != os.environ["V3_COMMIT"] or commit.startswith("unknown") or commit.endswith("-dirty"):
        raise SystemExit(f"the programs come from {os.environ['V3_COMMIT']} and this source is {commit}: commit first")
    tree = subprocess.run(["git", "rev-parse", f"{commit}^{{tree}}"], cwd=ROOT, capture_output=True, text=True, check=True)
    safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
    base = Path(os.environ["V3_WORK_ROOT"]) / "elastos-v3-acceptance" if os.environ.get("V3_WORK_ROOT") else safe
    for folder in (safe, base, args.evidence):
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="perf-", dir=base))
    os.environ.update(V3_SAFE=str(safe), V3_WORK=str(work))
    import v3home
    pages, components = standard_parts()
    v3home.PAGES = (*pages, *components)
    program = Path(os.environ["V3_BIN"]) / "elastos"
    runtime, gate, sizes, rounds = "sha256:" + run.digest(program), version(), {}, []
    turn, late = run.alone(safe, "home")
    if late:
        raise SystemExit(late)
    try:
        for number in range(ROUNDS):
            sizes, row = home_round(v3home, work / f"round-{number}", components)
            rounds.append(row)
            print(f"round {number + 1}: idle {row['idle']['total'] / MIB:.0f} MiB at load {row['load']['idle']}, "
                  f"first open {row['open_ms']:.0f} ms at load {row['load']['open']}", flush=True)
    finally:
        if turn:
            turn.close()
        run.clear(work, base)
        run.drop(program.parent)
    if run.source(ROOT) != commit:
        raise SystemExit("the source changed during the run, so nobody can tell what was measured")
    measured = readings(rounds, sizes)
    helpers = measured["helper"]
    basis = ("started by Home, running Documents" if helpers and all(helpers)
             else "installed, but Home ran Documents without it")
    broken = [f"round {number}: {', '.join(row['not_running'])}" for number, row in enumerate(rounds, 1) if row["not_running"]]
    rows = judge(measured, limits(), broken)
    loads = {"package": [], "open": [row["load"]["open"] for row in rounds],
             "helper": [row["load"]["after_first_app"] for row in rounds], "idle": [row["load"]["idle"] for row in rounds]}
    receipt = {"source": {"commit": commit, "clean": True, "tree": tree.stdout.strip()}, "runtime_sha256": runtime,
               "build": "shipped", "start": "home",
               **gate, "machine": f"{platform.system()} {platform.machine()}, {os.cpu_count()} cores, {processor()}",
               "helper_basis": basis, "loads": loads, "results": rows, "packages": sizes, "rounds": rounds, "not_running": broken}
    (args.evidence / "perf.json").write_text(json.dumps(receipt, indent=2) + "\n")
    for name, row in rows.items():
        unit, scale = ("ms", 1) if name == "open" else ("MiB", MIB)
        spread = ", ".join(f"{value / scale:.2f}" for value in row["values"])
        busy = f"; machine load {', '.join(map(str, loads[name]))}" if loads[name] else ""
        print(f"{'ok  ' if row['holds'] else 'FAIL'} {name}: {spread} {unit}; limit {row['limit'] / scale:g} {unit}{busy}")
    print("helper: " + basis)
    print("machine: " + receipt["machine"])
    print("start: a person's, of the programs that a release ships")
    others = [row["start"] for row in rounds if row["start"] != "home"]
    lost = sum(row["app_runtimes"] > 1 for row in rounds)
    if lost:
        print(f"Home started its app Runtime again in {lost} rounds")
    failed = [name for name, row in rows.items() if not row["holds"] or others]
    if not whole(rounds, measured) or others:
        print("NO RESULT")
        raise SystemExit(1)
    if failed:
        why = f". Home was not whole while idle, so that reading does not count; not running in {'; '.join(broken)}" if broken else ""
        print(f"FAILED: {', '.join(failed)}{why}")
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    main()
