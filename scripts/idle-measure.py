#!/usr/bin/env python3
"""Measure what an installed release Home costs while nobody does anything with it.

  V3_BIN=DIR scripts/idle-measure.py RESULT.json [--windows 10] [--seconds 60] [--starts 1] [--week] [--quarter]

DIR holds the programs of a release build (V3_BUILD=shipped scripts/v3-installed-binary-acceptance.sh) and bundle-cid.
A clean Home is installed for every start and runs as a person starts it, with `elastos home --browser`. It belongs to a
Community of its own, as each released Home belongs to one: without it Home's workers for messages rest. After the sign-in
these states are weighed, each for some windows of equal length in which nothing is touched:
  open    Home's desktop is open and in front;
  hidden  another page covers it for more than a minute (only with --hidden);
  apps    Documents, Library and Inbox are open on it as well;
  closed  the browser is closed after that.
Every program of Home is counted over a window: processor seconds, how often one of its threads went to sleep and
was woken, system calls, bytes handed to the disk, and memory at the end; on a Mac also the energy that macOS puts down
to these programs. The browser is not counted. The files that changed are named, and the requests
of the open page. --week uses Home as a week does before the same states are weighed again (sign-ins, openings of apps,
saved documents, posts, a restart). --quarter holds Home to a quarter of a processor on Linux and to the slow processors of a Mac.
Nothing here is a limit. The tests beside the code count the work and refuse it when it comes back."""
import argparse
import base64
import ctypes
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
MIB = 1024 * 1024
SETTLE = 40  # the start's own work: checks of the installed files, the first look for other Homes
HIDDEN = 75  # a page out of sight listens to Home for one more minute


class Usage(ctypes.Structure):
    """macOS struct rusage_info_v6."""
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(name, ctypes.c_uint64) for name in (
        "user", "system", "idle_wakeups", "interrupt_wakeups", "pageins", "wired", "resident", "footprint", "start", "exit",
        "child_user", "child_system", "child_idle_wakeups", "child_interrupt_wakeups", "child_pageins", "child_elapsed",
        "disk_read", "disk_written", "qos_default", "qos_maintenance", "qos_background", "qos_utility", "qos_legacy",
        "qos_initiated", "qos_interactive", "billed", "serviced", "logical_writes", "peak_footprint", "instructions",
        "cycles", "billed_energy", "serviced_energy", "interval_peak", "runnable", "flags", "fast_user", "fast_system",
        "fast_instructions", "fast_cycles", "energy", "fast_energy")] + [("rest", ctypes.c_uint64 * 14)]


class Task(ctypes.Structure):
    """macOS struct proc_taskinfo."""
    _fields_ = [(name, ctypes.c_uint64) for name in ("virtual", "resident", "user", "system", "threads_user", "threads_system")] + \
               [(name, ctypes.c_int32) for name in ("policy", "faults", "pageins", "cow", "sent", "received", "mach_calls",
                                                    "unix_calls", "switches", "threads", "running", "priority")]


def mac_counters(pid):
    library = ctypes.CDLL("/usr/lib/libproc.dylib")
    usage, task, base = Usage(), Task(), (ctypes.c_uint32 * 2)()
    ctypes.CDLL("/usr/lib/libSystem.B.dylib").mach_timebase_info(base)
    if library.proc_pid_rusage(pid, 6, ctypes.byref(usage)) != 0:
        return None
    if library.proc_pidinfo(pid, 4, ctypes.c_uint64(0), ctypes.byref(task), ctypes.sizeof(task)) <= 0:
        return None
    return {"cpu": (usage.user + usage.system) * base[0] / base[1] / 1e9, "wakes": task.switches & 0xFFFFFFFF,
            "interrupts": usage.interrupt_wakeups, "calls": (task.unix_calls & 0xFFFFFFFF) + (task.mach_calls & 0xFFFFFFFF),
            "disk": usage.disk_written, "written": usage.logical_writes, "instructions": usage.instructions,
            "energy": usage.energy / 1e9, "memory": usage.footprint, "threads": task.threads}


def linux_counters(pid):
    root, found = Path(f"/proc/{pid}"), {"cpu": 0, "wakes": 0, "threads": 0}
    try:
        for thread in (root / "task").iterdir():
            try:
                found["cpu"] += int((thread / "schedstat").read_text().split()[0]) / 1e9
                found["wakes"] += int(re.search(r"^voluntary_ctxt_switches:\s*(\d+)", (thread / "status").read_text(), re.M)[1])
                found["threads"] += 1
            except OSError:
                continue
        try:
            text, field = (root / "smaps_rollup").read_text(), "Pss"
        except PermissionError:
            text, field = (root / "status").read_text(), "VmRSS"
        found["memory"] = int(re.search(rf"^{field}:\s*(\d+)", text, re.M)[1]) * 1024
        try:
            io = dict(line.split(": ") for line in (root / "io").read_text().splitlines())
            found.update(calls=int(io["syscr"]) + int(io["syscw"]), disk=int(io["write_bytes"]), written=int(io["wchar"]))
        except PermissionError:
            found.update(calls=0, disk=0, written=0)
    except (OSError, TypeError):
        return None
    return found


COUNTERS = mac_counters if sys.platform == "darwin" else linux_counters
SUMMED = ("cpu", "wakes", "interrupts", "calls", "disk", "written", "instructions", "energy")


def files(folder):
    """Every file below Home's data folder with its time and size, to name the ones that change."""
    found = {}
    for parent, folders, names in os.walk(folder):
        folders[:] = [name for name in folders if name not in ("bin",)]
        for name in names:
            try:
                facts = os.lstat(os.path.join(parent, name))
            except OSError:
                continue
            found[os.path.relpath(os.path.join(parent, name), folder)] = (facts.st_mtime_ns, facts.st_size, facts.st_ino)
    return found


def plain(name):
    """A changed file by its kind, so that the same file of another person or day is one line."""
    return re.sub(r"[0-9A-Za-z_-]{24,}|\d{4,}", "*", name)


def window(gate, home, names, seconds):
    """The cost of one stretch of time, for each program that lived through it."""
    root, before_files = home.process.pid, files(home.data)
    family = gate.family(root)
    before = {pid: COUNTERS(pid) for pid in family}
    began = time.monotonic()
    time.sleep(seconds)
    after = {pid: COUNTERS(pid) for pid in gate.family(root)}
    lasted = time.monotonic() - began
    rows, born = [], sorted(set(after) - set(before))
    for pid, end in after.items():
        start = before.get(pid)
        if not end or not start:
            continue
        name = "update controller" if pid == root else gate.installed_name(pid, family[pid], names)
        rows.append(dict({key: (end[key] - start[key]) / lasted for key in SUMMED if key in end}, program=name,
                         memory=end["memory"], threads=end["threads"]))
    later = files(home.data)
    changed = {}
    for name, facts in later.items():
        if before_files.get(name) != facts:
            changed[plain(name)] = changed.get(plain(name), 0) + 1
    for name in set(before_files) - set(later):
        changed[plain(name) + " (removed)"] = changed.get(plain(name) + " (removed)", 0) + 1
    total = {key: sum(row.get(key, 0) for row in rows) for key in (*SUMMED, "memory", "threads")}
    return {"seconds": round(lasted, 2), "load": gate.load(), "total": total, "started": len(born),
            "programs": sorted(rows, key=lambda row: -row["cpu"]), "files": changed}


def ask(browser, word):
    browser.stdin.write(word + "\n")
    browser.stdin.flush()


def answer(browser, step):
    for line in browser.stdout:
        if line.startswith("{"):
            said = json.loads(line)
            if said["step"] == step:
                return said
    raise RuntimeError(f"the browser stopped before '{step}'")


def states(gate, home, names, count, seconds, credentials, result, open_states, mode="open"):
    """Weigh the states into `result`. The browser is another program and is not counted."""
    browser = subprocess.Popen([os.environ["V3_NODE"], str(ROOT / "scripts/idle-measure-home.mjs"), home.origin, credentials, mode],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                               env=dict(os.environ, HOME=os.environ["V3_REAL_HOME"]))
    try:
        said = answer(browser, "open")
        for state in open_states if count else ():
            if state != "open":
                ask(browser, state)
                answer(browser, state)
            time.sleep(HIDDEN if state == "hidden" else SETTLE)
            ask(browser, "count")
            answer(browser, "count")
            rows = []
            for _ in range(count):
                row = window(gate, home, names, seconds)
                ask(browser, "count")
                row["requests"] = answer(browser, "count")["requests"]
                rows.append(row)
            result[state] = rows
        ask(browser, "close")
        browser.wait(60)
        time.sleep(SETTLE / 2 if count else 0)
        result["closed"] = [window(gate, home, names, seconds) for _ in range(count)]
        return json.dumps(said["credentials"])
    finally:
        if browser.poll() is None:
            browser.kill()


def begin(home):
    """Start Home. Another run on a shared machine can take its port in the moment before."""
    for _ in range(120):
        try:
            return home.start()
        except Exception as error:  # noqa: BLE001 - anything but a taken port goes on
            if "Port 8090 is in use" not in str(error):
                raise
            home.stop()
            time.sleep(15)
    raise RuntimeError("another run kept Home's port")


def community(home):
    """A Community with nobody else in it, made with the installed program's own commands."""
    work = home.folder / "community"
    work.mkdir(mode=0o700)
    begin(home)
    for words in (("create-authority-key", "--key", work / "authority.key"),
                  ("export-local-bootstrap-receipt", "--data-root", home.data, "--runtime-kind", "gateway",
                   "--output", work / "peer.json"),
                  ("generate-initial", "--authority-key", work / "authority.key", "--network-id", "test.idle",
                   "--conversation-id", "community", "--bootstrap-peer", work / "peer.json",
                   "--output", work / "community.json")):
        home.run("collaboration-config", *words)
    home.stop()
    shutil.copyfile(work / "community.json", home.data / "collaboration-network-v1.json")
    os.chmod(home.data / "collaboration-network-v1.json", 0o600)


def week(gate, home, credentials):
    """Seven days of one person, as their pages would ask for them. Returns what was done."""
    done = subprocess.run([os.environ["V3_NODE"], str(ROOT / "scripts/idle-measure-home.mjs"), home.origin, credentials, "week"],
                          stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=3600,
                          env=dict(os.environ, HOME=os.environ["V3_REAL_HOME"]))
    said = [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]
    if done.returncode or not said or said[-1]["step"] != "week":
        words = [line for line in done.stderr.splitlines() if line.strip() and not line.lstrip().startswith("at ")]
        raise RuntimeError("the week did not end: " + " / ".join(words)[:1500])
    return said[-1]


def middle(rows):
    """Median and worst window of one state, in units a person can read."""
    def both(values):
        return {"median": round(statistics.median(values), 3), "worst": round(max(values), 3)}
    facts = {"processor seconds per hour": [row["total"]["cpu"] * 3600 for row in rows],
             "wake-ups per second": [row["total"]["wakes"] for row in rows],
             "system calls per second": [row["total"]["calls"] for row in rows],
             "MB to disk per hour": [row["total"]["disk"] * 3600 / 1e6 for row in rows],
             "memory MiB": [row["total"]["memory"] / MIB for row in rows],
             "files changed per hour": [sum(row["files"].values()) * 3600 / row["seconds"] for row in rows]}
    if all("energy" in row["total"] and row["total"]["energy"] for row in rows):
        facts["joules per hour"] = [row["total"]["energy"] * 3600 for row in rows]
    if rows and "requests" in rows[0]:
        facts["requests of the page per hour"] = [sum(row["requests"].values()) * 3600 / row["seconds"] for row in rows]
    return {name: both(values) for name, values in facts.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("result", type=Path)
    parser.add_argument("--windows", type=int, default=10)
    parser.add_argument("--seconds", type=float, default=60)
    parser.add_argument("--starts", type=int, default=1)
    parser.add_argument("--week", action="store_true")
    parser.add_argument("--only-week", action="store_true", help="weigh the used Home only")
    parser.add_argument("--quarter", action="store_true")
    parser.add_argument("--hidden", action="store_true", help="weigh the page out of sight as well")
    args = parser.parse_args()
    if args.quarter and os.environ.get("IDLE_MEASURE_HELD") != "1":
        held = ["taskpolicy", "-b"] if sys.platform == "darwin" else \
            ["systemd-run", "--user", "--scope", "--quiet", "-p", "CPUQuota=25%"]
        os.execvpe(held[0], [*held, sys.executable, *sys.argv], dict(os.environ, IDLE_MEASURE_HELD="1"))
    os.environ.setdefault("V3_REAL_HOME", os.environ["HOME"])
    os.environ.update(V3_START="home", V3_BUILT="1", V3_TREE=str(ROOT))
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    import run
    base = Path.home() / ".cache/elastos-v3-acceptance"
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="perf-", dir=base))
    os.environ.update(V3_SAFE=str(base), V3_WORK=str(work))
    import v3home
    gate = v3home.script("perf-gate")
    gate.find_browser(run)
    pages, components = gate.standard_parts(old_pages=True)
    v3home.PAGES = (*pages, *components)
    turn = None if os.environ.get("IDLE_MEASURE_OWN_PORT") == "1" else run.alone(base, "home")
    if turn and turn[1]:
        raise SystemExit(turn[1])
    open_states = ("open", "hidden", "apps") if args.hidden else ("open", "apps")
    receipt = {"machine": f"{platform.system()} {platform.machine()}, {os.cpu_count()} cores, {gate.processor()}",
               "quarter": args.quarter, "window seconds": args.seconds, "starts": []}
    try:
        for number in range(args.starts):
            folder = work / f"start-{number}"
            folder.mkdir(mode=0o700)
            home = gate.install(v3home, folder, components)
            names = {gate.hashlib.sha256(path.read_bytes()).hexdigest(): path.name
                     for path in (home.data / "bin").iterdir() if path.is_file()}
            row, credentials = {}, "[]"
            try:
                community(home)
                begin(home)
                credentials = states(gate, home, names, 0 if args.only_week else args.windows, args.seconds, credentials,
                                     row.setdefault("new", {}), open_states)
                if args.week or args.only_week:
                    done = week(gate, home, credentials)
                    credentials = json.dumps(done.pop("credentials"))
                    done["posts kept, bytes"] = sum(
                        path.stat().st_size for path in home.data.rglob("*history*.json") if path.is_file())
                    row["done in the week"] = done
                    home.stop()
                    begin(home)
                    states(gate, home, names, args.windows, args.seconds, credentials, row.setdefault("week", {}),
                           open_states, "unlock")
            finally:
                home.stop()
                receipt["starts"].append(row)
                args.result.write_text(json.dumps(receipt, indent=1) + "\n")
    finally:
        if turn and turn[0]:
            turn[0].close()
        run.clear(work, base)
    receipt["summary"] = {}
    for age in ("new", "week"):
        for state in ("closed", "open", "hidden", "apps"):
            rows = [window for start in receipt["starts"] for window in start.get(age, {}).get(state, [])]
            if rows:
                receipt["summary"][f"{age}, {state}"] = middle(rows)
    args.result.write_text(json.dumps(receipt, indent=1) + "\n")
    print(json.dumps(receipt["summary"], indent=1))


if __name__ == "__main__":
    main()
