#!/usr/bin/env python3
"""The speed measurement for a small ARM home server: one file to give away, one command, one file back.

  home-server-check.py pack DIR [--release DIR]
                                   on a Linux ARM64 machine that can build a release: makes
                                   DIR/elastos-home-server-check.run and prints its SHA-256
                                   --release takes the programs and component apps from the folder given to combine.py
  home-server-check.py run FILE    on the home server; elastos-home-server-check.run calls it

What is measured, how and against which limits is scripts/perf-gate.py alone, unchanged. A home server has no compiler,
no node and no browser, and often an older C library than the machine that made the file, so the file brings the shipped
programs, the built apps, and node and the browser with all their libraries.
Give the file that comes back to scripts/v3-acceptance/combine.py with --perf.
"""
import getpass
import gzip
import json
import os
from pathlib import Path
import platform
import re
from runpy import run_path
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
GATE = run_path(str(ROOT / "scripts/perf-gate.py"))
LIST, digest = GATE["KIT"], GATE["sha256_of"]
TARGET = "aarch64-unknown-linux-musl"
# What the gate reads of this repository. The packed file is tried on a clean machine, so a missing one is seen.
SOURCE = ("components.json", "rust-toolchain.toml", "capsules", "elastos/capsules", "elastos/perf-budgets.json",
          "elastos/crates/elastos-server/src/update_controller.rs", "scripts")
# Started through the C library that comes along: the one of the home server may be older. Chromium starts its other
# processes from its own program file, which is the loader here, so it gets this script's name for them.
BROWSER = """#!/bin/sh
here=$(cd "$(dirname "$0")" && pwd)
exec "$here/ld.so" --library-path "$here/libs" "$here/headless_shell" --no-zygote --browser-subprocess-path="$here/start" "$@"
"""
NODE = """#!/bin/sh
here=$(cd "$(dirname "$0")/../browser" && pwd)
exec "$here/ld.so" --library-path "$here/libs" "$here/node" "$@"
"""
# The ps of a small home server knows none of the words that the gate asks with.
PS = """#!/bin/sh
exec "$HOME_SERVER_PYTHON" -I "$(dirname "$0")/ps.py" "$@"
"""
PS_PY = '''"""ps -axo pid=,ppid=,args= (or command=) out of /proc, for the two callers in the speed measurement."""
from pathlib import Path
import sys

columns = sys.argv[-1].split(",")
if columns[:2] != ["pid=", "ppid="] or columns[2:] not in (["args="], ["command="]):
    raise SystemExit("this ps knows only -axo pid=,ppid=,args=")
for place in Path("/proc").glob("[0-9]*"):
    try:
        stat, words = (place / "stat").read_text(errors="replace"), (place / "cmdline").read_bytes()
    except OSError:
        continue  # it has ended
    name, rest = stat[stat.index("(") + 1:stat.rindex(")")], stat[stat.rindex(")") + 2:].split()
    # One line for each, whatever a program was started with.
    command = words.replace(b"\\0", b" ").decode(errors="replace").strip() or f"[{name}]"
    print(place.name, rest[1], "".join(letter if letter.isprintable() else " " for letter in command))
'''
FONTS = """<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig><dir>{fonts}</dir><cachedir>{cache}</cachedir></fontconfig>
"""


def write(path, text, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(mode)


def copy(source, place, mode=0o755):
    place.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, place)
    place.chmod(mode)


def libraries(*programs):
    """The loader, and every library that these programs name, by the words of ldd."""
    loader, found = None, {}
    for program in programs:
        told = subprocess.run(["ldd", str(program)], capture_output=True, text=True, check=True).stdout
        for line in told.splitlines():
            named = re.match(r"\s*(?:(\S+) => )?(\S+) \(0x[0-9a-f]+\)$", line)
            if "not found" in line:
                raise SystemExit(f"this machine itself lacks a library of {program}: {line.strip()}")
            if named and named[2].startswith("/"):
                if "/ld-linux" in named[2]:
                    loader = Path(named[2])
                else:
                    found[named[1] or Path(named[2]).name] = Path(named[2])
    if not loader:
        raise SystemExit("ldd named no loader")
    return loader, found


def headless_browser(library):
    """The browser of exactly this library's version, where its installer puts it."""
    versions = {row["name"]: row["revision"] for row in json.loads((library / "browsers.json").read_text())["browsers"]}
    cache = Path(os.environ.get("PLAYWRIGHT_BROWSERS_PATH") or Path.home() / ".cache/ms-playwright")
    found = sorted((cache / f"chromium_headless_shell-{versions['chromium-headless-shell']}").glob("*/headless_shell"))
    if not found:
        raise SystemExit("the browser of this machine's browser library is not installed: playwright install chromium")
    return found[0]


def add_browser(kit, node, module):
    """Node, the browser, its library, and what the two need of a system: loader, libraries and one font."""
    browser = Path(module).resolve().parent
    library = next((place for place in (browser, browser.parent / "playwright-core", browser / "node_modules/playwright-core")
                    if (place / "browsers.json").is_file()), None)
    if not library:
        raise SystemExit(f"{module} is no browser library that this script knows")
    program = headless_browser(library)
    place = kit / "browser"
    shutil.copytree(program.parent, place)
    copy(Path(node).resolve(), place / "node")
    loader, needed = libraries(program, place / "node")
    copy(loader, place / "ld.so")
    # These are loaded while the browser runs, so ldd does not name them.
    keys = needed["libnss3.so"].parent
    for name in ("libsoftokn3.so", "libfreebl3.so", "libfreeblpriv3.so", "libnssckbi.so"):
        source = next((path for path in (keys / name, keys / "nss" / name) if path.is_file()), None)
        if source:
            needed[name] = source
    for name in ("libsoftokn3.so", "libfreeblpriv3.so"):
        if name not in needed:
            raise SystemExit(f"this machine has no {name}, and the browser needs it")
    for name, source in needed.items():
        copy(source.resolve(), place / "libs" / name)
    write(place / "start", BROWSER, 0o755)
    write(kit / "tools/node", NODE, 0o755)
    shutil.copytree(library, kit / "browser/library", ignore=shutil.ignore_patterns("*.map"))
    fonts = {path.name: path for path in Path("/usr/share/fonts").rglob("*.ttf")}
    font = next((fonts[name] for name in ("DejaVuSans.ttf", "LiberationSans-Regular.ttf") if name in fonts), None)
    if not font:
        raise SystemExit("this machine has neither DejaVu Sans nor Liberation Sans, and the browser needs one font")
    copy(font, kit / "fonts" / font.name, 0o644)


def pack(out, release=None):
    if f"{platform.system()} {platform.machine()}" != "Linux aarch64":
        raise SystemExit("make this file on a Linux ARM64 machine: it brings programs of that system")
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    os.environ.update(V3_BUILT="1", V3_BUILD="shipped")
    import run
    import v3home
    commit = run.source(ROOT)
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise SystemExit(f"nobody could tell later what was measured: {commit}. Commit first")
    node, module = run.node_program(), run.browser_module(ROOT)
    if not node or not module:
        raise SystemExit("this machine has no node or no browser library, and the file has to bring both")
    target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target").absolute()
    settings = dict(os.environ, CARGO_TARGET_DIR=str(target))
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as folder:
        kit, programs = Path(folder) / "kit", Path(folder) / "programs.tar"
        kit.mkdir()
        components = GATE["standard_parts"]()[1]
        minimum = None
        if release:
            minimum = GATE["stage_release"](release, commit, "Linux-aarch64", components, kit / "release-apps",
                                            kit / "bin", pack=True)
        else:
            # The programs of a release, built and listed by the runner itself.
            subprocess.run(["bash", str(ROOT / "scripts/v3-installed-binary-acceptance.sh"), "--perf", "--build-only",
                            "--hand-on", str(programs)], env=settings, cwd=ROOT, check=True)
            with tarfile.open(programs) as archive:
                for member in archive.getmembers():
                    if member.name.startswith("programs/") and member.isfile():
                        place = kit / "bin" / Path(member.name).name
                        place.parent.mkdir(exist_ok=True)
                        with archive.extractfile(member) as packed, place.open("wb") as file:
                            shutil.copyfileobj(packed, file)
                        place.chmod(0o755)
            programs.unlink()
        # This helper of the measurement is no part of a release; here it may not need this machine's C library.
        subprocess.run(["cargo", "build", "--locked", "--release", "--target", TARGET, "-p", "elastos-bundle-identity",
                        "--bin", "bundle-cid"], cwd=ROOT / "elastos", env=settings, check=True)
        copy(target / TARGET / "release/bundle-cid", kit / "bin/bundle-cid")
        (kit / "stand-in").mkdir()
        subprocess.run(["cc", "-static", "-x", "c", "-o", str(kit / "stand-in/kubo"), '-DLABEL="stand-in"', '-DSAYS=""', "-"],
                       input=v3home.KUBO, text=True, check=True)
        source = Path(folder) / "source.tar"
        subprocess.run(["git", "archive", "--output", str(source), commit, "--", *SOURCE], cwd=ROOT, check=True)
        with tarfile.open(source) as archive:
            archive.extractall(kit, filter="data") if hasattr(tarfile, "data_filter") else archive.extractall(kit)
        source.unlink()
        GATE["build_fixture"](kit / "opening-app", settings)
        if not release:
            for source_dir in GATE["app_sources"](components).values():
                subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source_dir)],
                               env=settings, cwd=ROOT, check=True)
                entry = json.loads((source_dir / "capsule.json").read_text())["entrypoint"]
                copy(source_dir / entry, kit / source_dir.relative_to(ROOT) / entry, 0o644)
        add_browser(kit, node, module)
        write(kit / "tools/ps", PS, 0o755)
        write(kit / "tools/ps.py", PS_PY)
        if run.source(ROOT) != commit:
            raise SystemExit("the source changed while the file was made, so nobody could tell later what was measured")
        tree = subprocess.run(["git", "rev-parse", f"{commit}^{{tree}}"], cwd=ROOT, capture_output=True, text=True, check=True)
        files = {path.relative_to(kit).as_posix(): digest(path) for path in sorted(kit.rglob("*")) if path.is_file()}
        runtime = "primary" if release else settings.get("V3_RUNTIME") or "primary"
        write(kit / LIST, json.dumps({"commit": commit, "tree": tree.stdout.strip(), "files": files,
                                      "runtime": runtime, "min_glibc": minimum}, indent=1) + "\n")
        made = out / "elastos-home-server-check.run"
        bundle(kit, made)
        print(f"{digest(made)}  {made}")
        print(f"commit {commit}, list of its files {digest(kit / LIST)}, {made.stat().st_size / 1024 / 1024:.0f} MiB")


def bundle(kit, made):
    """The script of one command, and behind its last line the packed folder. No name of who made it goes along."""
    script = (ROOT / "scripts/home-server-check.sh").read_text()
    script = script.replace("@LINES@", str(script.count("\n") + 1))

    def nobody(info):
        info.uid = info.gid = info.mtime = 0
        info.uname = info.gname = ""
        return info
    with made.open("wb") as file:
        file.write(script.encode())
        with gzip.GzipFile(filename="", fileobj=file, mode="wb", mtime=0) as packed, \
                tarfile.open(fileobj=packed, mode="w|") as archive:
            for path in sorted(kit.iterdir()):
                archive.add(path, path.name, filter=nobody)
    made.chmod(0o755)


def without_names(text):
    """What went wrong, without a folder, a person or a computer in it: this text goes to somebody else."""
    text = " ".join(re.sub(r"\x1b\[[0-9;]*m", "", text).split())
    text = re.sub(r"(?<![\w.:])~?(?:/[^\s/:'\",;)]+)+/?", "(a folder)", text)
    for name in {socket.gethostname(), socket.gethostname().split(".")[0], getpass.getuser()}:
        if name:
            text = re.sub(rf"(?<!\w){re.escape(name)}(?!\w)", "(a name)", text)
    return text[-600:]


def say(text):
    """For whoever is there. When the connection to the home server breaks, the measurement goes on without a reader."""
    try:
        print(text, flush=True)
    except OSError:
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())


def stopped(*_):
    raise KeyboardInterrupt


def run_here(result):
    """Measure this computer and write the one file, whatever happens."""
    told = {"result": "NO RESULT", "why": "The check was stopped before its end.", "server": GATE["server"](),
            "system": f"{platform.system()} {platform.machine()}"}
    try:
        told = measure(told)
    except KeyboardInterrupt:
        pass
    except Exception as error:  # noqa: BLE001 - whoever has the computer cannot repair it, so the file says what happened
        told["why"] = without_names(f"{type(error).__name__}: {error}")
    code = told.pop("_gate_code", 0 if "rounds" in told else 1)
    result.write_text(json.dumps(told, indent=2) + "\n")
    if "rounds" not in told:
        say(f"\nNothing was measured: {told['why']}")
    say(f"\nDone. Please send this one file back:\n  {result}")
    return code if "rounds" in told and code >= 0 else 1


def open_to_others(place, top=Path("/")):
    """The first folder on the way to this one that another account may change, or None. Home's programs start only where
    nobody else can put others in their place; the gate asks the same, but in words for whoever wrote it."""
    for folder in (*reversed(place.parents), place):
        if folder.is_relative_to(top) and folder != top:
            facts = folder.stat()
            if facts.st_uid not in (0, os.getuid()) or facts.st_mode & 0o022:
                return folder
    return None


def measure(told):
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    kit = json.loads((ROOT / LIST).read_text())
    told["kit"] = digest(ROOT / LIST)
    os.environ.update(V3_TREE=str(ROOT))
    import v3home
    if not v3home.port_is_free(v3home.PERSON_PORT):
        return dict(told, why="Home already runs on this computer, or another program uses its port 8090. Stop it yourself, "
                              "then run the command again. Nothing was changed.")
    changeable = open_to_others(ROOT)
    if changeable:
        say(f"\nThis folder can be changed by other accounts: {changeable}")
        return dict(told, why="Other accounts of this computer may change a folder in which your home folder lies, and Home's "
                              "programs start only where nobody else can change them. Run the command from an account whose "
                              "home folder only you can change. Nothing was changed.")
    say("Measuring. Home starts five times, each time new and empty, and goes away again.\n"
        "Please leave the computer alone until this has ended. When it is busy, the check waits for up to 30 minutes.\n"
        "When your connection breaks, the check goes on, and its file lies in this folder afterwards.")
    settings = {name: os.environ[name] for name in ("HOME", "LANG", "USER", "LOGNAME", "TMPDIR") if name in os.environ}
    settings.update(PATH=f"{ROOT / 'tools'}:{os.environ.get('PATH', '/usr/bin:/bin')}", HOME_SERVER_PYTHON=sys.executable,
                    V3_BUILT="1", V3_BUILD="shipped", V3_START="home", V3_COMMIT=kit["commit"], V3_TREE=str(ROOT),
                    V3_RUNTIME=kit.get("runtime", "primary"),
                    V3_BIN=str(ROOT / "bin"), V3_REAL_HOME=os.environ["HOME"], V3_KUBO=str(ROOT / "stand-in/kubo"),
                    ELASTOS_PLAYWRIGHT_MODULE=str(ROOT / "browser/library/index.js"), BRAVE_BIN=str(ROOT / "browser/start"),
                    RUNNER_TEMP=str(ROOT))  # the Homes too go away with the unpacked folder
    with tempfile.TemporaryDirectory(dir=ROOT) as folder:
        settings["FONTCONFIG_FILE"], lines = f"{folder}/fonts.conf", []
        write(Path(folder) / "fonts.conf", FONTS.format(fonts=ROOT / "fonts", cache=f"{folder}/fonts"))
        # In a session of its own: Ctrl-C and the end of the terminal reach only this program, which tells the gate.
        with subprocess.Popen([sys.executable, "-I", str(ROOT / "scripts/perf-gate.py"), folder], env=settings, text=True,
                              errors="replace", stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              start_new_session=True) as gate:
            try:
                for line in gate.stdout:
                    lines.append(line)
                    if re.match(r"round |waiting: |ok |TIGHT |BUSY |FAIL|NO RESULT", line):
                        say(line.rstrip("\n"))
            except KeyboardInterrupt:
                # Home's programs lie in the folder that goes away next, so the gate ends Home first.
                for number in (signal.SIGINT, signal.SIGTERM):
                    signal.signal(number, signal.SIG_IGN)
                gate.terminate()
                say("Stopping Home. This takes a moment.")
                gate.communicate()
                raise
        receipt = Path(folder) / "perf.json"
        if not receipt.is_file():
            return dict(told, why=without_names("".join(lines[-1:]) or "The measurement said nothing."))
        # The receipt is written even when the gate has no result. Its exit code is the verdict.
        return dict(json.loads(receipt.read_text()), kit=told["kit"], _gate_code=gate.returncode)


def main(words):
    if len(words) == 4 and words[0] == "pack" and words[2] == "--release":
        return pack(Path(words[1]).absolute(), Path(words[3]).absolute())
    if len(words) != 2 or words[0] not in ("pack", "run"):
        raise SystemExit(__doc__)
    place = Path(words[1]).absolute()
    if words[0] == "pack":
        return pack(place)
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, stopped)
    return run_here(place)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
