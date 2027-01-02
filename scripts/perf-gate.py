#!/usr/bin/env python3
"""Measure an installed release Home against elastos/perf-budgets.json.

  V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh --perf [--release DIR] [--out DIR]

Give the same --release folder as combine.py to install its programs and component apps in every round.

Without --release the shared V3 runner builds the programs as a release ships them. This gate
installs them in a clean Home for every round and starts it as a person does,
with `elastos home --browser`. No other build or start counts.
Four numbers, each a plain reading of the running programs:
  package  the files of each installed standard component app;
  idle     Home and every program it started, signed in once, browser closed;
  open     click to first visible frame of an app that a person installed and never opened: the
           gate's own, with the program of Sharing. Home prepares the apps that a release brings;
  helper   the app helper Home runs that app in.
A number that cannot be read gives no result. Exit 0 means all four limits
hold on every required round; the receipt is perf.json in DIR. A limit that holds
with less than room_percent of it to spare is called tight, so that it is seen
before it is lost. Beside the four, the receipt keeps where the time goes: the
parts of an opening, of Home's start and of its pages. No limit is promised for those.

A calm machine is part of the measurement: before Home starts, each round waits
until other programs use less than a quarter of the processors, CALM_MINUTES for
all rounds together. Every round has to hold every limit. When only rounds on a
busy machine opened too slowly, the result is NO RESULT: a calm round that is too
slow is Home's own.

  V3_HOME_SERVER=1 in front of the command gives Home what a small home server has: two
  processors at half their time and 2 GiB (Linux, with a systemd that runs for
  this user). The limits stay the same. The operator confirms the board model
  separately when combining results.
"""
import argparse
import base64
from contextlib import ExitStack
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
from perf_rules import cold_start, compiled_during_open, runtime_for

MIB = 1024 * 1024
SETTLE_SECONDS = 5
PREPARE_SECONDS = 180  # the longest that Home may need to prepare all its apps, on a small home server too
OWN_APP, OWNER = "speed-check", "Performance gate"
HELPER = "elastos-component-worker"
TERMINAL = "home-cli"
GAME = "gba-nonogram"
# Home starts these only when its owner turned paid content on (protected_content_enabled). Nobody did in a new Home.
PAID_CONTENT = {"media-provider", "protected-content-protect-provider", "protected-content-decrypt-provider"}
GATE = "scripts/perf-gate.py"
PARTS = ("scripts/perf-gate-home.mjs", "scripts/lib/journey.mjs", "elastos/perf-budgets.json",
         "scripts/v3-acceptance/perf_rules.py")
KIT = "home-server-kit.json"  # only in the folder that scripts/home-server-check.py packs for a home server
ROUNDS = 5
CALM_SHARE = 0.25  # of the processors, as the load of the last minute
CALM_MINUTES = 30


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


def wait_until_calm(left):
    """Wait until this machine is calm, for at most this many seconds, and say how it was then."""
    begun, told = time.monotonic(), False
    while True:
        busy, waited = os.getloadavg()[0], time.monotonic() - begun
        calm = busy < os.cpu_count() * CALM_SHARE
        if calm or waited >= left:
            return {"calm": calm, "waited_s": round(waited), "load": round(busy, 2)}
        if not told:
            print(f"waiting: other programs keep this machine busy (load {busy:.1f}); it is calm under "
                  f"{os.cpu_count() * CALM_SHARE:g}", flush=True)
            told = True
        time.sleep(5)


def processor():
    """GitHub hands out faster and slower machines under one name."""
    if sys.platform == "darwin":
        return subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
    facts = dict(line.split(":", 1) for line in Path("/proc/cpuinfo").read_text().splitlines() if ":" in line)
    facts = {name.strip(): value.strip() for name, value in facts.items()}
    return facts.get("model name") or "ARM part " + facts.get("CPU part", "unknown")


def server(place=Path("/proc")):
    """Identify a candidate board without recording the owner or host name.
    combine.py requires an independent model match before counting this home server."""
    def told(name):
        try:
            return (place / "device-tree" / name).read_bytes().decode(errors="replace").strip("\0").replace("\0", " ")
        except OSError:
            return ""
    try:
        facts = dict(line.split(":", 1) for line in (place / "meminfo").read_text().splitlines() if ":" in line)
        memory_mib = int(facts["MemTotal"].split()[0]) // 1024
    except (OSError, KeyError):
        memory_mib = None  # a Mac
    virtual = "virt" in told("compatible") or (place / "device-tree/hypervisor").exists()
    small = memory_mib is not None and memory_mib <= 8 * 1024 and os.cpu_count() <= 8
    return {"model": told("model") or None, "cores": os.cpu_count(), "memory_mib": memory_mib,
            "home_server": bool(platform.system() == "Linux" and platform.machine() == "aarch64" and told("model")
                                and not virtual and small)}


def room():
    """How much of a limit should stay free, as a share."""
    return json.loads((ROOT / "elastos/perf-budgets.json").read_text()).get("room_percent", 0) / 100


def judge(measured, limit, broken=(), spare=0.0, not_first_open=(), busy=(), calm_open=()):
    """Each limit's verdict. Every required round must hold, including first
    opening time. Idle memory of a Home that was not whole is too low to hold,
    and an opening that did not start a fresh worker does not count. An opening
    over the limit is disturbed only when each calm round held it: then no
    result. Load adds nothing to a size or to memory, so those have no excuse."""
    rows = {}
    calm_slow = any(not value or value > limit.get("open", 0) for value in calm_open)
    for name, ceiling in limit.items():
        values = measured.get(name) or []
        counted = None if not values else max(values)
        real = bool(values) and all(value and value > 0 for value in values)
        holds = (real and counted is not None and counted <= ceiling
                 and not (broken and name == "idle")
                 and not (not_first_open and name == "open"))
        rows[name] = {"values": values, "counted": counted, "limit": ceiling, "holds": holds,
                      "tight": holds and counted > ceiling * (1 - spare),
                      "disturbed": bool(real and not holds and busy and name == "open" and not calm_slow
                                        and not not_first_open)}
    return rows


def system_glibc():
    """Read the same host version as install.sh, on the machine that runs Home."""
    if platform.system() != "Linux":
        return ""
    try:
        version = subprocess.check_output(["getconf", "GNU_LIBC_VERSION"], text=True, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.CalledProcessError):
        return ""
    match = re.fullmatch(r"glibc ([0-9]+[.][0-9]+)(?:[.][0-9]+)*", version.rstrip("\n"))
    return match[1] if match else ""


def target_machine(home_server_mode="", system=None, machine=None, home_server=None):
    """Canonical target machine identifier for PERF-1 receipts. Only a real small
    ARM board is a home server; a share of a larger machine (V3_HOME_SERVER=1) is tagged as
    simulated and never stands in for one."""
    system = system or platform.system()
    machine = machine or platform.machine()
    real = server()["home_server"] if home_server is None else home_server
    if home_server_mode == "reference" and not real:
        raise SystemExit("V3_HOME_SERVER=reference requires a small aarch64 Linux home server")
    if home_server_mode == "1":
        return f"{system}-{machine}-home-server-simulated"
    return "Linux-aarch64-home-server" if real else f"{system}-{machine}"


def parts(rounds, *place):
    """The middle time of each part over the rounds, longest first."""
    times = {}
    for row in rounds:
        found = row
        for name in place:
            found = (found or {}).get(name)
        for part in found or ():
            times.setdefault(part["name"], []).append(part["ms"])
    return sorted(((name, statistics.median(values)) for name, values in times.items()), key=lambda part: -part[1])


SMALL = ("AllowedCPUs=0-1", "CPUQuota=100%", "MemoryMax=2G", "MemorySwapMax=0")


def small_machine():
    """The command that gives a program and all it starts no more than a small home server has, and becomes that program."""
    if not sys.platform.startswith("linux"):
        raise SystemExit("V3_HOME_SERVER=1 needs Linux: a Mac cannot hold a program to a share of its processors")
    limits = [word for limit in SMALL for word in ("-p", limit)]
    # Home's own environment does not know where this user's systemd is, and Home shall not learn it here.
    place = f"XDG_RUNTIME_DIR={os.environ.get('XDG_RUNTIME_DIR') or f'/run/user/{os.getuid()}'}"
    command = ["env", place, "systemd-run", "--user", "--scope", "--quiet", "--collect", *limits,
               "env", "-u", "XDG_RUNTIME_DIR"]
    # A scope that takes the words and holds nothing would measure this whole machine and call it a home server.
    held = subprocess.run([*command, "sh", "-c", "cd /sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup) && cat cpu.max "
                           "memory.max cpuset.cpus.effective"], capture_output=True, text=True)
    if held.returncode or held.stdout.split() != ["100000", "100000", str(2 * 1024 * MIB), "0-1"]:
        raise SystemExit(f"this machine cannot hold Home to a home server's share: {held.stderr.strip() or held.stdout.split()}")
    return command


def home_start(log):
    """The parts of the start that Home wrote to its log: `[speed] Home was ready after 900 ms: wallet 300, …`."""
    found = {}
    for line in log.splitlines():
        if line.startswith("[speed] ") and " was ready after " in line:
            who, rest = line[len("[speed] "):].split(" was ready after ", 1)
            total, _, named = rest.partition(" ms: ")
            rows = [part.rsplit(" ", 1) for part in named.split(", ") if " " in part]
            found[who] = {"ms": float(total), "parts": [{"name": name, "ms": float(ms)} for name, ms in rows]}
    return found

def helper_in(row):
    """The measured RSS of the exact worker PID of the gate's own app in one round, or 0 when unmatched."""
    pid = row.get("helper_pid")
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 0:
        return 0
    found = [program["bytes"] for program in (row.get("idle_after_first_app") or {}).get("programs") or ()
             if program.get("program") == HELPER and program.get("pid") == pid]
    return found[0] if len(found) == 1 else 0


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


def packages(data, expected=()):
    """Count all installed files. A missing standard app has no reading."""
    sizes = dict.fromkeys(expected, 0)
    for manifest in sorted((data / "capsules").glob("*/capsule.json")):
        if json.loads(manifest.read_text()).get("execution") == "component":
            sizes[manifest.parent.name] = sum(
                path.lstat().st_size for path in manifest.parent.rglob("*") if not path.is_dir())
    return sizes


def _darwin_rusage(pid):
    usage = (ctypes.c_uint64 * 12)()  # struct rusage_info_v0
    if ctypes.CDLL("/usr/lib/libproc.dylib").proc_pid_rusage(pid, 0, ctypes.byref(usage)) != 0:
        raise RuntimeError(f"memory of process {pid} is unreadable")
    return usage


def memory(pid):
    """Bytes one program holds: macOS physical footprint; Linux proportional
    set, or resident set (never smaller) where a program hides its page map. What
    moved to the disk counts too: on a small machine Home would look small only
    because the rest of it no longer fits."""
    if sys.platform == "darwin":
        return _darwin_rusage(pid)[9]  # ri_phys_footprint
    try:
        text, held, moved = Path(f"/proc/{pid}/smaps_rollup").read_text(), "Pss:", "SwapPss:"
    except PermissionError:
        text, held, moved = Path(f"/proc/{pid}/status").read_text(), "VmRSS:", "VmSwap:"
    rows = {line.split()[0]: int(line.split()[1]) * 1024 for line in text.splitlines() if line.startswith((held, moved))}
    if held not in rows:
        raise RuntimeError(f"memory of process {pid} is unreadable")
    return rows[held] + rows.get(moved, 0)  # a kernel without swap may leave that line out


def rss(pid):
    """Resident set size of one process: macOS ri_resident_size; Linux VmRSS."""
    if sys.platform == "darwin":
        return _darwin_rusage(pid)[8]  # ri_resident_size
    text = Path(f"/proc/{pid}/status").read_text()
    return next(int(line.split()[1]) * 1024 for line in text.splitlines() if line.startswith("VmRSS:"))


def family(root):
    """Home and everything below it: process number and program file."""
    # Linux cuts comm to 15 letters, so read the command there and its first word.
    column = "comm=" if sys.platform == "darwin" else "args="
    listed = subprocess.run(["ps", "-axo", "pid=,ppid=," + column], capture_output=True, text=True, errors="replace",
                            check=True).stdout
    rows = {}
    for line in listed.rstrip("\n").split("\n"):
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
            program = installed_name(pid, path, names) if names else path.name
            held = rss(pid) if program == HELPER else memory(pid)
            programs.append({"program": program, "pid": pid, "bytes": held})
        except (RuntimeError, OSError):
            if pid == root or pid in family(root):
                raise  # still running, so its memory must be counted
    return {"total": sum(row["bytes"] for row in programs),
            "programs": sorted(programs, key=lambda row: -row["bytes"])}


def app_sources(names):
    """The folder that the publisher takes each app from. Some have an old page and a sealed app, and only one ships."""
    find = 'source scripts/publish-release.sh; for name in "$@"; do resolve_capsule_dir "$name"; done'
    found = subprocess.run(["bash", "-c", find, "release-app", *names], cwd=ROOT, capture_output=True, text=True, timeout=60)
    folders = found.stdout.split()
    if found.returncode or len(folders) != len(names):
        raise RuntimeError(f"the publisher does not name a folder for each app: {found.stderr[-300:]}")
    return {name: ROOT / folder for name, folder in zip(names, folders)}


def standard_parts(old_pages=False):
    """The names a standard Home has, by components.json: its page apps and its component apps, as a release ships them.
    `old_pages` counts an app that still has its old page beside the sealed one as that page. Two tools of the lab
    drive those pages (perf-large-home.py and idle-measure.py); the gate never does."""
    shipped = json.loads((ROOT / "components.json").read_text())
    external = shipped["external"]
    names = [name for name in shipped["profiles"]["home"]["components"]
             if external[name].get("install_path") == f"capsules/{name}" and not external[name].get("provider_runtime")]
    pages, components = [], []
    for name, source in app_sources(names).items():
        page = ROOT / "capsules" / name
        if old_pages and (page / "capsule.json").is_file():
            source = page
        manifest = json.loads((source / "capsule.json").read_text())
        (components if manifest.get("execution") == "component" else pages).append(name)
    return pages, components


def _copy_clean_tree(src, dest):
    shutil.copytree(src, dest, ignore=shutil.ignore_patterns("target", "node_modules", ".git", ".DS_Store"))


def stage_component_release(name, source_dir, dest_dir, bin_dir=None):
    """Stage only the files scripts/publish-release.sh packages for a component capsule."""
    manifest = json.loads((source_dir / "capsule.json").read_text())
    entrypoint = manifest["entrypoint"]
    if dest_dir.exists():
        shutil.rmtree(dest_dir)
    dest_dir.mkdir(parents=True)
    shutil.copy2(source_dir / "capsule.json", dest_dir / "capsule.json")
    if (source_dir / "browser").is_dir():
        _copy_clean_tree(source_dir / "browser", dest_dir / "browser")
    icon = manifest.get("icon")
    if isinstance(icon, str):
        icon = icon.strip().rstrip("/")
        if icon and icon != "browser" and not icon.startswith("browser/"):
            (dest_dir / icon).mkdir(parents=True, exist_ok=True)
            for size in (32, 64, 128, 256):
                shutil.copy2(source_dir / icon / f"icon-{size}.png", dest_dir / icon / f"icon-{size}.png")
    if name == "gba-emulator":
        for notice in ("UPSTREAM.md", "MPL-2.0.txt"):
            shutil.copy2(source_dir / "engine" / notice, dest_dir / notice)
    if name == "chat-room" and (source_dir / "guest").is_dir():
        _copy_clean_tree(source_dir / "guest", dest_dir / "guest")
    if name == "wallet-walletconnect" and (source_dir / "vendor").is_dir():
        _copy_clean_tree(source_dir / "vendor", dest_dir / "vendor")
    entry_dest = dest_dir / entrypoint
    entry_dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source_dir / entrypoint, entry_dest)
    if name == TERMINAL:  # a release packs the program of `elastos home` into this app, so it is weighed too
        (dest_dir / "bin").mkdir(exist_ok=True)
        shutil.copy2(Path(bin_dir) / name, dest_dir / "bin" / name)


def release_apps(folder, commit, machine, components, dest):
    """Stage the complete app archives, including this platform's Terminal renderer."""
    import combine

    release = combine.release_files(folder, commit).get(machine)
    if not release:
        raise SystemExit(f"missing or changed release files for {machine}")
    _, _, _, home, _ = release
    for name in [*components, GAME] if GAME in home else components:
        for relative, data, mode in combine.component_files(folder, release, name):
            file = dest / name / relative
            file.parent.mkdir(parents=True, exist_ok=True)
            with file.open("xb") as output:
                output.write(data)
            file.chmod(0o755 if mode & 0o111 else 0o644)
    return release


def stage_release(folder, commit, machine, components, apps, programs, *, system_glibc="", pack=False):
    """Stage the same verified release for a local run and for the home server kit."""
    import combine

    release = release_apps(folder, commit, machine, components, apps)
    binaries, setup, _, _, minimum = release
    programs.mkdir(parents=True, exist_ok=True)

    def stage(source, name, checksum):
        path = programs / name
        with source.open("rb") as file, path.open("xb") as output:
            shutil.copyfileobj(file, output)
        if "sha256:" + sha256_of(path) != checksum:
            raise SystemExit(f"changed release program: {name}")
        path.chmod(0o755)
        if not os.access(path, os.X_OK):
            raise SystemExit(f"cannot execute release program: {name}")

    # A kit travels to a different machine. Let that machine choose from the same verified programs.
    variant = runtime_for(system_glibc, minimum)
    if pack and minimum is not None:
        for name, (binary, checksum) in binaries.items():
            stage(binary, f"elastos-{name}", checksum)
    else:
        binary, checksum = binaries[variant]
        stage(binary, "elastos", checksum)
    # Match Home.lay_out: the source template names the native programs for this platform.
    for name, entry in json.loads((ROOT / "components.json").read_text())["external"].items():
        info = entry.get("platforms", {}).get(setup)
        if entry.get("install_path") == f"bin/{name}" and info is not None and "source" not in info:
            source, asset = combine.release_asset(folder, release, name)
            stage(source, name, asset["checksum"])
    return minimum if pack else variant


def install(v3home, folder, components, apps=None):
    """A clean Home with the shipped programs and every standard app, staged by release packaging rules."""
    def build(home):
        sources = {} if apps is not None else app_sources(components)
        for name in components:
            if apps is not None:
                shutil.copytree(apps / name, home.data / "capsules" / name)
                continue
            source_dir = sources[name]
            done = (ROOT / KIT).is_file() or subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source_dir)],
                                  env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
            if done is not True and done.returncode:  # a home server compiles nothing: its folder has the built apps
                raise RuntimeError(f"{name} could not be built: {done.stderr[-300:]}")
            stage_component_release(name, source_dir, home.data / "capsules" / name, Path(os.environ["V3_BIN"]))
        # Home has only the apps that its list names: an app without a row is neither shown nor prepared.
        listed, shipped = home.data / "components.json", json.loads((ROOT / "components.json").read_text())
        installed = json.loads(listed.read_text())
        if apps is not None and GAME in installed["external"]:
            # Home.lay_out copied the source page. Replace it before signing, including any checkout-only files.
            game = home.data / "capsules" / GAME
            shutil.rmtree(game)
            shutil.copytree(apps / GAME, game)
        installed["external"].update({name: shipped["external"][name] for name in components})
        listed.write_text(json.dumps(installed, sort_keys=True) + "\n")
    home = v3home.Home(folder).install(build)
    named = {}
    for name in components:
        app = (home.data / "capsules" / name).resolve()
        named[str(app)] = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(app)],
                                         capture_output=True, text=True, timeout=600, check=True).stdout.split()[-1]
    (home.data / "capsules/install-cids.json").write_text(json.dumps(named))
    return home


def wait_until_prepared(home):
    """Home prepares the apps that a release brings once its desktop is on the screen, each with a worker that ends.
    That is over when the same programs have run for SETTLE_SECONDS."""
    ends = time.monotonic() + PREPARE_SECONDS
    running, since = None, time.monotonic()
    while time.monotonic() < ends:
        now = set(family(home.process.pid))
        if now != running:
            running, since = now, time.monotonic()
        elif time.monotonic() - since >= SETTLE_SECONDS:
            return
        time.sleep(0.2)
    raise RuntimeError(f"Home still starts and ends programs {PREPARE_SECONDS} seconds after its desktop opened")


def build_fixture(dest, settings):
    """Sharing is part of System now. Build the standalone test program once, outside the installed Home."""
    source = ROOT / "capsules/services"
    shutil.copytree(source / "icons", dest / "icons")
    shutil.copy2(source / "capsule.json", dest)
    subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                   cwd=ROOT, env=dict(settings, COMPONENT_CAPSULE_OUT_DIR=str(dest)), check=True, timeout=900)


def own_app(sharing, folder):
    """Sharing draws its first screen by itself. Give the test app a distinct name and program bytes."""
    app = folder / "own-app" / OWN_APP
    shutil.copytree(sharing, app)
    card = json.loads((app / "capsule.json").read_text())
    card.update(name=OWN_APP, role="app", description="Shows how fast an app opens")
    card.pop("interfaces", None)
    (app / "capsule.json").write_text(json.dumps(card, indent=2) + "\n")
    note = bytes([len(OWN_APP)]) + OWN_APP.encode()  # the name of a custom section: any program may carry one, none is run
    with (app / card["entrypoint"]).open("ab") as program:
        program.write(bytes([0, len(note)]) + note)
    return app


def set_up(home, folder):
    """The owner, and the one app that they install themselves. Home prepares the apps that a release brings, so a first
    opening of those is never a cold one. One that a person installed is compiled at the press."""
    home.enrol(OWNER)
    app = own_app((ROOT if (ROOT / KIT).is_file() else folder.parent) / "opening-app", folder)
    accepted, cid = home.install_app(app, OWN_APP)
    if not accepted:
        raise RuntimeError(f"Home refuses the app of this gate: {cid}")
    home.add_app(app, cid)
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    # Through standard input: others can read a command line.
    return {"id": base64.b64encode(home.passkey.id).decode(), "key": base64.b64encode(key).decode(),
            "name": OWNER, "count": home.passkey.count + 1000}


def browser_engine_configured(data, system=None, machine=None):
    """Whether this computer and Home configuration start browser-engine-adapter at idle."""
    system = system or platform.system()
    machine = machine or platform.machine()
    if (system, machine) not in (("Darwin", "arm64"), ("Linux", "aarch64")):
        return False
    config = data / "config/browser-engine-adapter.json"
    if not config.is_file():
        return False
    try:
        return bool(json.loads(config.read_text()).get("adapters"))
    except (OSError, json.JSONDecodeError, AttributeError):
        return False


def kubo_configured(data):
    """Whether this Home starts kubo at idle (only when IPFS peering is configured)."""
    peering = data / "ipfs-peering.json"
    if peering.is_file():
        try:
            entries = json.loads(peering.read_text())
            if isinstance(entries, list) and any(
                isinstance(entry, dict) and entry.get("id") for entry in entries
            ):
                return True
        except (OSError, json.JSONDecodeError):
            pass
    operator = data / "operator-control.json"
    if operator.is_file():
        try:
            peers = json.loads(operator.read_text()).get("peers")
            if isinstance(peers, list) and any(
                isinstance(peer, dict)
                and isinstance(peer.get("ipfs_peer"), dict)
                and peer["ipfs_peer"].get("id")
                for peer in peers
            ):
                return True
        except (OSError, json.JSONDecodeError, AttributeError):
            pass
    return False


def expected_idle_programs(data, system=None, machine=None):
    """Every program an ordinary idle Home must keep running on this system.
    Missing any one of them would make Home look smaller than it is."""
    shipped = json.loads((ROOT / "components.json").read_text())
    profile = shipped["profiles"]["home"]["components"]
    external = shipped["external"]
    expected = {"elastos"}
    for name in profile:
        if name in PAID_CONTENT or not (data / "bin" / name).is_file():
            continue
        entry = external.get(name, {})
        if name == "browser-engine-adapter":
            if browser_engine_configured(data, system, machine):
                expected.add(name)
        elif name == "kubo":
            if kubo_configured(data):
                expected.add(name)
        elif entry.get("provider_runtime") or name.endswith("-provider"):
            expected.add(name)
    return expected


def installed_providers(data):
    """Alias for expected_idle_programs for existing callers."""
    return expected_idle_programs(data)


def app_runtime(data):
    """The process number of the Runtime that Home started for its apps."""
    return json.loads((data / "home-runtime-coords.json").read_text())["pid"]


def timed_start(v3home, home):
    """How long the port was taken, and how long Home then took to answer. Another program may still have the one port
    of a person's start: that is not Home's time. home.start() asks for the port again and says who has it."""
    asked = time.monotonic()
    home.until(lambda: v3home.port_is_free(v3home.PERSON_PORT), v3home.LIMIT)
    begun = time.monotonic()
    # Home prepares its apps before a person opens them. This one stays as it is after an installation, so the time is
    # that of an app which nobody prepared.
    home.start()
    return {"port_wait_ms": (begun - asked) * 1000, "ready_ms": (time.monotonic() - begun) * 1000}


def stop_with_home():
    """Home runs in a session of its own, so nobody ends it when this program is ended from outside or its terminal goes
    away. Both end the round as Ctrl-C does: Home first. Whoever started this so that it outlives its terminal keeps that."""
    def stop(*_):
        raise SystemExit("the measurement was stopped")
    for number in (signal.SIGTERM, signal.SIGHUP):
        if signal.getsignal(number) != signal.SIG_IGN:
            signal.signal(number, stop)


def component_hashes(data, sizes, installed=None):
    """Hash every archive file. Check the fixture's additional setup receipts against its manifest."""
    from run import one_digest

    hashes = {}
    for name in sizes:
        app = data / "capsules" / name
        files = {path.relative_to(app).as_posix(): sha256_of(path) for path in app.rglob("*") if path.is_file()}
        if installed is not None:
            info, = installed[name]["platforms"].values()
            markers = {".elastos-cid": info["cid"], ".elastos-artifact-sha256": info["checksum"].removeprefix("sha256:")}
            if name == TERMINAL:
                markers[".elastos-executable-sha256"] = files["bin/home-cli"]
            for path, value in markers.items():
                if files.pop(path, None) != hashlib.sha256((value + "\n").encode()).hexdigest():
                    raise RuntimeError(f"{name} has a missing or changed setup receipt: {path}")
        hashes[name] = one_digest(files)
    return hashes


def home_round(v3home, folder, components, within=(), patience=0, apps=None):
    folder.mkdir(mode=0o700)
    home = install(v3home, folder, components, apps)
    home.within = list(within)
    sizes = packages(home.data, components)
    installed = {path.name: sha256_of(path) for path in (home.data / "bin").iterdir() if path.is_file()}
    names = {digest: name for name, digest in installed.items()}
    external = json.loads((home.data / "components.json").read_text())["external"]
    bundles = component_hashes(home.data, sizes, external)
    content = component_hashes(home.data, [GAME], external)
    browser = None
    try:
        # Asked before Home starts, so that Home's own work is never taken for that of others.
        calm = wait_until_calm(patience)
        start = timed_start(v3home, home)
        owner = set_up(home, folder)
        browser = subprocess.Popen([os.environ["V3_NODE"], str(ROOT / "scripts/perf-gate-home.mjs"), home.origin, OWN_APP],
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=browser_settings())

        def step(name):
            for line in browser.stdout:
                if line.startswith('{"step":"' + name):
                    return json.loads(line)
            raise RuntimeError(f"the browser stopped before '{name}'")

        def tell(line):
            browser.stdin.write(line + "\n")
            browser.stdin.flush()
        tell(json.dumps(owner))
        first = step("idle")
        wait_until_prepared(home)  # a Home that still prepares its apps is not at rest
        idle, runtimes = [], set()
        for _ in range(3):
            idle.append(home_memory(home.process.pid, names))
            time.sleep(1)
        runtimes.add(app_runtime(home.data))
        idle_load = load()
        resting = speed(home)
        running = set.intersection(*({entry["program"] for entry in sample["programs"]} for sample in idle))
        missing = expected_idle_programs(home.data) - running
        before_workers = {entry["pid"] for sample in idle for entry in sample["programs"]
                          if entry.get("program") == HELPER and entry.get("pid")}
        tell("")
        step("desktop")
        wait_until_prepared(home)
        tell("")
        opened = step("opened")
        open_load = load()
        if browser.wait(30):
            raise RuntimeError("the browser failed")
        time.sleep(SETTLE_SECONDS)
        used = home_memory(home.process.pid, names)
        runtimes.add(app_runtime(home.data))
        logs = [path.read_text(errors="replace") for path in (home.log, home.data / "logs/runtime.log") if path.is_file()]
        helper_pid, own = own_app_reading(speed(home), opened.get("opening"))
        if helper_pid in before_workers:
            helper_pid = None  # a fresh worker is still required
        own["idle"] = next((row for row in resting["rows"] if row["limit"] == "idle"), None)
        if not idle_matches(resting, idle):
            own["idle"] = None
        row = {**start, "starts": home_start("\n".join(logs)), "pages": opened["pages"],
               "steps": opened["steps"], "compiled_during_open": compiled_during_open(opened["steps"]),
               "app_runtime_start": first.get("app_runtime_start"), "own_reading": own,
               "start": home.way, "idle": max(idle, key=lambda row: row["total"]),
               "not_running": sorted(missing), "open_ms": opened["visible_ms"],
               "launch_answer_ms": opened["launch_answer_ms"], "helper_pid": helper_pid,
               "idle_after_first_app": used, "app_runtimes": len(runtimes), "calm": calm,
               "load": {"idle": idle_load, "open": open_load, "after_first_app": load()}}
    finally:
        # A stop that comes now waits until Home has ended.
        held = signal.pthread_sigmask(signal.SIG_BLOCK, (signal.SIGINT, signal.SIGTERM, signal.SIGHUP))
        with ExitStack() as cleanup:
            cleanup.callback(signal.pthread_sigmask, signal.SIG_SETMASK, held)
            cleanup.callback(home.stop)
            if browser is not None:
                cleanup.enter_context(browser)
                if browser.poll() is None:
                    browser.kill()
    # Keep the verdicts after stop(), while log lines and local paths stay private.
    row["faults"] = [state for state, _ in home.faults]
    row["worker_sha256"] = installed[HELPER]
    row["component_sha256"] = bundles
    row["content_sha256"] = content
    return sizes, row


def sha256_of(path):
    """In pieces: the browser that comes along is larger than what a small home server has free."""
    whole = hashlib.sha256()
    with path.open("rb") as file:
        for piece in iter(lambda: file.read(1 << 20), b""):
            whole.update(piece)
    return whole.hexdigest()


def made_from(run):
    """(commit, tree, kit) of what is measured. In a checkout git says it. A home server has no git: there the list
    that came along says it, and every file is compared with it. Asked before and after the measurement."""
    place = ROOT / KIT
    if (ROOT / ".git").exists() or not place.is_file():
        commit = run.source(ROOT)
        if commit.startswith("unknown") or commit.endswith("-dirty"):
            return commit, None, None
        tree = subprocess.run(["git", "rev-parse", f"{commit}^{{tree}}"], cwd=ROOT, capture_output=True, text=True, check=True)
        return commit, tree.stdout.strip(), None
    told = json.loads(place.read_text())
    wrong = [name for name, sha256 in told["files"].items() if not (ROOT / name).is_file() or sha256_of(ROOT / name) != sha256]
    if wrong:
        raise SystemExit(f"{len(wrong)} files are not the ones that were packed, {wrong[0]} is the first")
    return told["commit"], told["tree"], sha256_of(place)


def speed(home):
    """What Home says about itself: a person on a home server has only that. It must be able to say it, and agree."""
    code, out, err = home.command("speed", "--json", timeout=60)
    if code not in (0, 1, 2) or not out.startswith("{"):
        raise RuntimeError(f"`elastos speed` ended with {code}: {err[-300:]}")
    return json.loads(out)


def idle_matches(report, samples):
    """Home must be idle now, with the same desktop in every independent sample."""
    desktop = report.get("desktop_pid")
    workers = [desktop] if desktop else []
    return report.get("idle_now") is True and all(
        [entry.get("pid") for entry in sample["programs"] if entry["program"] == HELPER] == workers
        and not any(entry["program"] == "llama-server" for entry in sample["programs"]) for sample in samples)


def own_app_reading(report, opening):
    """Use Home's own process reading for the exact opening that the person pressed."""
    own = {row["limit"]: row for row in report["rows"]}
    own["open"] = None
    own["helper"] = None
    matches = [one for one in report.get("openings", ())
               if opening and one["app"] == OWN_APP and one.get("id") == opening]
    if len(matches) != 1:
        return None, own
    opened = matches[0]
    if opened.get("compiled") is True and opened.get("painted") is True and opened.get("shown_ms"):
        own["open"] = {"value": opened["shown_ms"], "id": opening}
    pid = opened.get("worker_pid")
    if not pid:
        return None, own
    workers = [one for one in report.get("programs", ()) if one["name"] == HELPER and one.get("pid") == pid]
    if len(workers) != 1:
        return None, own
    own["helper"] = {"value": workers[0]["bytes"] / MIB, "pid": pid}
    return pid, own


def disagreement(row, packages=None):
    """Where Home's own reading and this gate's are too far apart to be of the same thing, across all four limits."""
    own = row.get("own_reading")
    if not isinstance(own, dict) or not own:
        return ["own_reading: missing"]
    budget = limits()
    wrong = []
    checks = [("open", row.get("open_ms") or 0, 250), ("helper", helper_in(row) / MIB, 4),
              ("idle", ((row.get("idle") or {}).get("total") or 0) / MIB, 40)]
    if packages:
        checks.append(("package", max(packages.values()) / MIB, 0.05))
    for name, mine, far in checks:
        said = (own.get(name) or {}).get("value")
        most = budget[name] / (1 if name == "open" else MIB)
        lost = (own.get(name) or {}).get("state") == "lost"  # the value may round down
        if not said or not mine or abs(said - mine) > far or (lost or said > most) != (mine > most):
            wrong.append(f"{name}: Home says {said}, the gate read {mine:.2f}")
    return wrong


def where_it_goes(rounds):
    """What has no limit of its own and still says why a limit is near: lines for a person."""
    lines = []
    for title, place in (("an opening", ("steps",)), ("Home's start", ("starts", "Home", "parts")),
                         ("the app Runtime's start", ("starts", "The app Runtime", "parts"))):
        told = ", ".join(f"{name} {ms:.0f}" for name, ms in parts(rounds, *place)[:8])
        lines.append(f"where {title} spends its time, in ms: {told or 'not said'}")
    pages = [{"ready_ms": row["ready_ms"], **row["pages"]} for row in rounds if row.get("pages")]
    for name in pages[0] if pages else ():
        what = {"ready_ms": "Home answers after its command", "first_page_ms": "Home's first page",
                "desktop_ms": "the desktop after signing in", "files": "files of Home's pages",
                "middle_ms": "a file of a page", "slowest_ms": "the slowest file"}[name]
        unit = "" if name == "files" else " ms"
        lines.append(f"{what}: {statistics.median(page[name] for page in pages):.0f}{unit}")
    # Each round by itself: a middle value hides the one start that a person waited for.
    for number, row in enumerate(rounds, 1):
        own = (row.get("starts") or {}).get("Home") or {}
        if "ready_ms" in row and "ms" in own:
            lines.append(f"round {number}: Home answers after {row['ready_ms']:.0f} ms, its own start took {own['ms']:.0f} "
                         f"of them; before the command {row.get('port_wait_ms', 0):.0f} ms went by until its port was free")
        lines += [f"round {number}: `elastos speed` and this gate do not agree on {wrong}"
                  for wrong in (disagreement(row) if "own_reading" in row else ())]
    return lines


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
    parser.add_argument("--release", type=Path, metavar="DIR")
    args = parser.parse_args()
    if os.environ.get("V3_BUILT") != "1" or os.environ.get("V3_BUILD") != "shipped" or os.environ.get("V3_START") != "home":
        raise SystemExit("only a shipped build that is started as a person starts Home counts: "
                         "V3_BUILD=shipped V3_START=home scripts/v3-installed-binary-acceptance.sh --perf")
    stop_with_home()
    import run
    find_browser(run)
    if not shutil.which("openssl"):  # said before the build, as a missing browser is
        raise SystemExit("this machine has no openssl program, so nobody could sign in and nothing can be measured")
    made = commit, tree, kit = made_from(run)
    if commit != os.environ["V3_COMMIT"] or not tree:
        raise SystemExit(f"the programs come from {os.environ['V3_COMMIT']} and this source is {commit}: commit first")
    within = small_machine() if os.environ.get("V3_HOME_SERVER") == "1" else []
    safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
    base = Path(os.environ["V3_WORK_ROOT"]) / "elastos-v3-acceptance" if os.environ.get("V3_WORK_ROOT") else safe
    for folder in (safe, base, args.evidence):
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="perf-", dir=base))
    os.environ.update(V3_SAFE=str(safe), V3_WORK=str(work))
    import v3home
    pages, components = standard_parts()
    v3home.PAGES = tuple(pages)
    program = Path(os.environ["V3_BIN"]) / "elastos"
    gate, installs, rounds = version(), [], []
    patience = CALM_MINUTES * 60
    machine_id = target_machine(os.environ.get("V3_HOME_SERVER", ""))
    libc = system_glibc()
    variant = os.environ.get("V3_RUNTIME") or "primary"
    turn, late = run.alone(safe, "home")
    if late:
        raise SystemExit(late)
    try:
        apps = ROOT / "release-apps" if kit and (ROOT / "release-apps").is_dir() else None
        if args.release:
            apps = work / "release-apps"
            variant = stage_release(args.release, commit, machine_id, components, apps, program.parent, system_glibc=libc)
        elif kit and (minimum := json.loads((ROOT / KIT).read_text()).get("min_glibc")) is not None:
            variant = runtime_for(libc, minimum)
            os.link(program.with_name(f"elastos-{variant}"), program)
        runtime = "sha256:" + run.digest(program)
        if not kit:
            build_fixture(work / "opening-app", os.environ)
        for number in range(ROUNDS):
            sizes, row = home_round(v3home, work / f"round-{number}", components, within, patience, apps)
            installs.append(sizes)
            patience = max(0, patience - row["calm"]["waited_s"])
            rounds.append(row)
            print(f"round {number + 1}: idle {row['idle']['total'] / MIB:.0f} MiB at load {row['load']['idle']}, "
                  f"first open {row['open_ms']:.0f} ms at load {row['load']['open']}", flush=True)
    finally:
        if turn:
            turn.close()
        run.clear(work, base)
        run.drop(program.parent)
    if made_from(run) != made:
        raise SystemExit("the source changed during the run, so nobody can tell what was measured")
    # Each installation counts. A missing copy prevents a pass, but cannot hide an oversized copy.
    budget, sizes = limits(), {}
    for name in sorted(set().union(*installs)):
        copies = [apps.get(name, 0) for apps in installs]
        largest = max(copies)
        sizes[name] = largest if largest > budget["package"] or min(copies) > 0 else 0
    measured = readings(rounds, sizes)
    helpers = measured["helper"]
    basis = ("started by Home, running the gate's own app" if helpers and all(helpers)
             else "installed, but Home ran the gate's own app without it")
    broken = [f"round {number}: {', '.join(row['not_running'])}" for number, row in enumerate(rounds, 1) if row["not_running"]]
    starts = [cold_start(row) for row in rounds]
    prepared = [f"round {number}" for number, cold in enumerate(starts, 1) if cold is False]
    not_first_open = [f"round {number}" for number, cold in enumerate(starts, 1) if cold is not True]
    busy = [str(number) for number, row in enumerate(rounds, 1) if not row["calm"]["calm"]]
    calm_open = [row.get("open_ms") or 0 for row in rounds if row["calm"]["calm"]]
    rows = judge(measured, budget, broken, room(), not_first_open, busy, calm_open)
    loads = {"package": [], "open": [row["load"]["open"] for row in rounds],
             "helper": [row["load"]["after_first_app"] for row in rounds], "idle": [row["load"]["idle"] for row in rounds]}
    receipt = {"source": {"commit": commit, "clean": True, "tree": tree}, "runtime_sha256": runtime,
               "kit": kit, "runtime": variant, "system_glibc": libc,
               "build": "shipped", "start": "home", "target_machine": machine_id,
               **gate, "machine": f"{platform.system()} {platform.machine()}, {os.cpu_count()} cores"
                                 f"{' of which Home gets the share of a home server' if within else ''}, {processor()}",
               "server": server(),
               "helper_basis": basis, "loads": loads, "results": rows, "packages": sizes, "rounds": rounds,
               "not_running": broken, "prepared_rounds": prepared, "not_first_open": not_first_open}
    (args.evidence / "perf.json").write_text(json.dumps(receipt, indent=2) + "\n")
    for name, row in rows.items():
        unit, scale = ("ms", 1) if name == "open" else ("MiB", MIB)
        spread = ", ".join(f"{value / scale:.2f}" for value in row["values"])
        beside = f"; machine load {', '.join(map(str, loads[name]))}" if loads[name] else ""
        word = "TIGHT" if row["tight"] else "ok   " if row["holds"] else "BUSY " if row["disturbed"] else "FAIL "
        print(f"{word} {name}: {spread} {unit}; limit {row['limit'] / scale:g} {unit}{beside}")
    print("\n".join(where_it_goes(rounds)))
    print("helper: " + basis)
    print("machine: " + receipt["machine"])
    print("start: a person's, of the programs that a release ships")
    others = [row["start"] for row in rounds if row["start"] != "home"]
    lost = sum(row["app_runtimes"] > 1 for row in rounds)
    if lost:
        print(f"Home started its app Runtime again in {lost} rounds")
    failed = [name for name, row in rows.items() if not (row["holds"] or row["disturbed"]) or others]
    crashes = [str(n) for n, row in enumerate(rounds, 1) if "FAIL" in row["faults"]]
    incomplete = [str(n) for n, row in enumerate(rounds, 1) if "NO RESULT" in row["faults"]]
    if crashes:
        print(f"FAILED: Home crashed in round {', '.join(crashes)}")
        raise SystemExit(1)
    if incomplete:
        print(f"NO RESULT: Home did not stop cleanly in round {', '.join(incomplete)}")
        raise SystemExit(1)
    if not whole(rounds, measured) or others:
        print("NO RESULT")
        raise SystemExit(1)
    if failed:
        why = f". Home was not whole while idle, so that reading does not count; not running in {'; '.join(broken)}" if broken else ""
        unreported = [item for item in not_first_open if item not in prepared]
        if prepared:
            why += f". The gate's own app was prepared before opening in {', '.join(prepared)}"
        if unreported:
            why += f". The gate's own app did not start a fresh worker in {', '.join(unreported)}"
        print(f"FAILED: {', '.join(failed)}{why}")
    # A Home that reads itself wrongly tells a person nothing when a limit is lost.
    apart = [str(number) for number, row in enumerate(rounds, 1) if disagreement(row, sizes)]
    if apart:
        print(f"FAILED: `elastos speed` and this gate do not agree in round {', '.join(apart)}")
    if rows["open"]["disturbed"] and not failed and not apart:
        print(f"NO RESULT for open: other programs kept this machine busy before round {', '.join(busy)}, so nobody can "
              "tell who was slow. Measure again when it is calm")
        raise SystemExit(1)
    raise SystemExit(1 if failed or apart else 0)


if __name__ == "__main__":
    main()
