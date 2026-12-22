#!/usr/bin/env python3
"""Measure an installed release Home against elastos/perf-budgets.json.

  perf-gate.py <Home folder> <Home data folder> <evidence folder> --helper <elastos-component-worker>

Four numbers, each a plain reading of the running programs:
  package  the files of each installed standard component app;
  idle     Home and every program it started, signed in once, browser closed;
  open     click to first visible frame of Documents, never opened before;
  helper   the app helper Home runs Documents in. While Home starts none, the
           helper program alone, holding Documents but not running it.
Every round uses a fresh copy of the Home. A number that cannot be read fails
the gate. Exit 0 means all four limits hold; the receipt is perf.json.
"""
import argparse
import base64
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import re
from runpy import run_path
import shutil
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
MIB = 1024 * 1024
SETTLE_SECONDS = 5
HELPER = "elastos-component-worker"
GATE = "scripts/perf-gate.py"
PARTS = ("scripts/perf-gate-home.mjs", "elastos/perf-budgets.json")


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
        rows[name] = {"values": values, "counted": counted, "limit": ceiling,
                      "holds": counted is not None and 0 < counted <= ceiling and not (broken and name == "idle")}
    return rows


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


def installed_providers(data):
    """The helpers an ordinary Home keeps running. One that failed to start
    would make Home look smaller than it is."""
    manifest = json.loads((data / "components.json").read_text())
    return {name for name in manifest["profiles"]["home"]["components"]
            if name.endswith("-provider") and (data / "bin" / name).is_file()}


def home_round(journey, home, data, scratch):
    fixture = scratch / "home"
    copied = journey["prepare_documents_fixture"](home, data, fixture)
    port = journey["free_port"]()
    environment = dict(os.environ, HOME=str(fixture), XDG_DATA_HOME=str(copied.parent))
    names = {hashlib.sha256(path.read_bytes()).hexdigest(): path.name
             for path in (copied / "bin").iterdir() if path.is_file()}
    browser = None
    with (scratch / "home.private.log").open("wb") as log:
        child = subprocess.Popen([str(copied / "bin/elastos"), "gateway", "--addr", f"127.0.0.1:{port}"],
                                 env=environment, stdout=log, stderr=log, start_new_session=True)
        try:
            journey["wait_healthy"](child, f"localhost:{port}", "Home")
            browser = subprocess.Popen(["node", str(ROOT / "scripts/perf-gate-home.mjs"), f"http://localhost:{port}"],
                                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

            def step(name):
                for line in browser.stdout:
                    if line.startswith('{"step":"' + name):
                        return json.loads(line)
                raise RuntimeError(f"the browser stopped before '{name}'")
            step("idle")
            time.sleep(SETTLE_SECONDS)
            idle = []
            for _ in range(3):
                idle.append(home_memory(child.pid, names))
                time.sleep(1)
            idle_load = load()
            missing = installed_providers(copied) - {row["program"] for row in idle[-1]["programs"]}
            logs = [path for path in (scratch / "home.private.log", copied / "logs/runtime.log") if path.exists()]
            since = [path.stat().st_size for path in logs]
            browser.stdin.write("\n")
            browser.stdin.flush()
            opened = step("opened")
            open_load = load()
            told = stages(logs, since)
            if browser.wait(30):
                raise RuntimeError("the browser failed")
            time.sleep(SETTLE_SECONDS)
            used = home_memory(child.pid, names)
            return {"idle": max(idle, key=lambda row: row["total"]), "not_running": sorted(missing),
                    "open_ms": opened["visible_ms"], "launch_answer_ms": opened["launch_answer_ms"],
                    "idle_after_first_app": used, "stages": told, "app_runtime_starts": runtime_starts(scratch / "home.private.log"),
                    "load": {"idle": idle_load, "open": open_load, "after_first_app": load()}}
        finally:
            if browser and browser.poll() is None:
                browser.kill()
            cleanup = journey["cleanup_runtime"](child, copied)
            if cleanup["status"] == "passed":
                shutil.rmtree(fixture)


def stages(logs, since):
    """Times that a measuring build says about itself since the click, as lines
    `PERFSTAGE <name> <milliseconds>`. Nothing else of a log leaves the machine."""
    found = []
    for log, start in zip(logs, since):
        with log.open("rb") as file:
            file.seek(start)
            for line in file.read().decode(errors="replace").splitlines():
                if match := re.fullmatch(r"PERFSTAGE ([a-z0-9-]{1,40}) ([0-9]{1,6}(?:\.[0-9]{1,3})?)", line.strip()):
                    found.append([match[1], float(match[2])])
    return found


def runtime_starts(log):
    """How often Home started its app Runtime in this round. More than once
    means that it was lost in between."""
    return sum(line.startswith("Runtime started (pid ") for line in log.read_text(errors="replace").splitlines())


def helper_alone(helper, component):
    """The helper program with Documents handed over as Home would, not started."""
    data = component.read_bytes()
    child = subprocess.Popen([str(helper)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        child.stdin.write(b'{"op":"launch_verified"}\n')
        for index, at in enumerate(range(0, len(data), 32768)):
            load = {"v": 1, "op": "load", "activation": "perf-gate", "generation": 1, "total": len(data),
                    "seq": index + 1, "index": index, "chunk": base64.b64encode(data[at:at + 32768]).decode()}
            if index == 0:
                load["admitted"] = {"digest": hashlib.sha256(data).hexdigest()}
            body = json.dumps(load).encode()
            child.stdin.write(len(body).to_bytes(4, "big") + body)
        child.stdin.flush()
        ready = child.stdout.readline()
        answer = child.stdout.read(int.from_bytes(child.stdout.read(4), "big"))
        if ready != b'{"ready":true}\n' or json.loads(answer or b"{}").get("op") != "loaded":
            raise RuntimeError("the app helper did not accept Documents")
        return memory(child.pid)
    finally:
        child.kill()
        child.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("home", type=Path)
    parser.add_argument("data", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=5)
    args = parser.parse_args()
    journey = run_path(str(ROOT / "scripts/ci-installed-journeys.py"))
    home, data = args.home.resolve(), args.data.resolve()
    args.evidence.mkdir(parents=True, exist_ok=True)
    installed = json.loads((data / "receipts/source-home-installation.json").read_text())
    runtime = "sha256:" + journey["digest"](data / "bin/elastos")
    if installed["runtime"]["installed_sha256"] != runtime:
        raise SystemExit("this Home's program is not the one its installation recorded")
    head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    if installed["source"]["commit"] != head.strip():
        raise SystemExit("this Home was built from another version of the source")
    gate = version()
    sizes = packages(data)
    rounds = []
    for number in range(args.rounds):
        scratch = args.evidence.resolve().parent / f"perf-round-{number}"
        scratch.mkdir(mode=0o700)
        row = home_round(journey, home, data, scratch)
        rounds.append(row)
        if row["stages"]:
            print(f"stages {number + 1}: " + ", ".join(f"{name} {took:g} ms" for name, took in row["stages"]), flush=True)
        print(f"round {number + 1}: idle {row['idle']['total'] / MIB:.0f} MiB at load {row['load']['idle']}, "
              f"first open {row['open_ms']:.0f} ms at load {row['load']['open']}", flush=True)
    helpers = [program["bytes"] for row in rounds for program in row["idle_after_first_app"]["programs"]
               if program["program"] == HELPER]
    basis = "started by Home, running Documents"
    if not helpers and (data / "bin" / HELPER).exists():
        basis = "installed, but Home ran Documents without it"  # no reading, so the limit breaks
    elif not helpers:
        basis = "the program alone, holding Documents; Home does not run apps in it yet"
        helpers = [helper_alone(args.helper.resolve(), data / "capsules/documents/documents.component.wasm")
                   for _ in range(args.rounds)]
    helper_loads = [row["load"]["after_first_app"] for row in rounds] if "started by Home" in basis else [load()]
    broken = [f"round {number}: {', '.join(row['not_running'])} (app Runtime started {row['app_runtime_starts']} times)"
              for number, row in enumerate(rounds, 1) if row["not_running"]]
    rows = judge({"package": list(sizes.values()), "open": [row["open_ms"] for row in rounds],
                  "helper": helpers,
                  "idle": [row["idle"]["total"] for row in rounds]}, limits(), broken)
    loads = {"package": [], "open": [row["load"]["open"] for row in rounds], "helper": helper_loads,
             "idle": [row["load"]["idle"] for row in rounds]}
    receipt = {"source": installed["source"], "runtime_sha256": runtime,
               **gate, "machine": f"{platform.system()} {platform.machine()}, {os.cpu_count()} cores, {processor()}",
               "helper_basis": basis, "loads": loads, "results": rows, "packages": sizes, "rounds": rounds, "not_running": broken}
    (args.evidence / "perf.json").write_text(json.dumps(receipt, indent=2) + "\n")
    for name, row in rows.items():
        unit, scale = ("ms", 1) if name == "open" else ("MiB", MIB)
        spread = ", ".join(f"{value / scale:.2f}" for value in row["values"])
        busy = f"; machine load {', '.join(map(str, loads[name]))}" if loads[name] else ""
        print(f"{'ok  ' if row['holds'] else 'FAIL'} {name}: {spread} {unit}; limit {row['limit'] / scale:g} {unit}{busy}")
    print("helper: " + basis + ("" if "started by Home" in basis else ". This does not prove its limit"))
    print("machine: " + receipt["machine"])
    failed = [name for name, row in rows.items() if not row["holds"]]
    if failed:
        why = f". Home was not whole while idle, so that reading does not count; not running in {'; '.join(broken)}" if broken else ""
        print(f"FAILED: {', '.join(failed)}{why}")
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    main()
