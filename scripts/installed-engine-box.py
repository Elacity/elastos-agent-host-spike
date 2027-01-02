#!/usr/bin/env python3
"""Prove the local AI engine's box from outside, on the running processes.

The checks read what the operating system says about the live `llama-server` and
`model-provider`, then ask what those exact processes may open. They ask nothing
of the engine itself:

* Linux: `/proc`, then real system calls made in the engine's own thread through
  ptrace, so Landlock, seccomp and the network namespace give the answer.
* macOS: `ps` and `lsof`, then `sandbox_check` for the live process.

One rule decides everything. Each fact has three answers: seen and right, seen
and wrong, not seen. Only the first counts. Wrong fails at once; not seen is
tried again and in the end fails with its reason. Each stage then holds the facts
it saw against a fixed list of those it must see (`tally`).

Every refusal has a control: the same question must be answered "allowed" for
the one thing the engine needs, and every refused path must exist and open for
the harness, so a missing file never counts as a closed box.

`scripts/ci-installed-journeys.py` calls `BoxObserver` while a source Home
answers. Run directly, this file stages a disposable signed Home from built
binaries, asks its own Assistant route for a reply, and checks the box, the
refusal without namespaces, and recovery after a killed Runtime.
"""
import argparse
import base64
import contextlib
import ctypes
import fcntl
import hashlib
import json
import os
import platform
import re
import runpy
import secrets
import shutil
import signal
import socket
import stat
import string
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LINUX = sys.platform.startswith("linux")
ENGINE, PROVIDER = "engine", "model-provider"
EACCES, EPERM = 13, 1
TIMING = "ELASTOS_MODEL_TIMING_DIAGNOSTICS"


class BoxError(RuntimeError):
    """Seen and wrong. A fixed message: no path, environment value or key reaches a receipt."""


class Unsure(BoxError):
    """Not seen. This says nothing about the product."""


# Whatever stops a look before it has an answer. Never caught to go on as if it had one.
NOT_SEEN = (Unsure, OSError, ValueError, LookupError, StopIteration, subprocess.SubprocessError)
# How the system says that a process has ended. Any other error leaves it unknown.
ENDED = (ProcessLookupError, FileNotFoundError) if LINUX else (ProcessLookupError,)
PATIENCE = 20
REPLY_SECONDS = 150


def require(condition, message, error=BoxError):
    if not condition:
        raise error(message)


def reason(error):
    return str(error) if isinstance(error, BoxError) else f"the system did not answer: {type(error).__name__}"


def look(read):
    """Look again until there is an answer. Wrong is an answer, so it ends the looking."""
    deadline = time.monotonic() + PATIENCE
    while True:
        try:
            return read()
        except NOT_SEEN as error:
            if time.monotonic() > deadline:
                raise Unsure(reason(error)) from error
        time.sleep(.05)


# Each answer names its kind, and so does each list of facts to see. No number mixes two kinds.
RUNNING = "seen on the running engine and provider"
UNDER_RULES = "tried by the harness under their own rules"
ABSENT = "seen with the engine correctly absent or cleaned up"
RIGHT, ALLOWED, REFUSED = "right", "allowed", "refused"
REFUSED_RULES, GONE = "refused when tried under its own rules", "right without the engine"
KIND = {RIGHT: RUNNING, ALLOWED: RUNNING, REFUSED: RUNNING, REFUSED_RULES: UNDER_RULES, GONE: ABSENT}
KINDS = (RUNNING, UNDER_RULES, ABSENT)
# Part of the box that this harness cannot see. Every result names it, so nobody takes it for seen.
NOT_VISIBLE = {} if LINUX else {
    "no core dump": "not visible on macOS, proven on the test engine by "
                    "confined_engine_runs_with_root_cwd_and_zero_core_limit"}


def tally(facts, needed):
    """The facts that were seen against those that must be: `needed` is {name: kind}, written out, never derived."""
    missing = sorted(set(needed) - set(facts))
    require(not missing, "not seen: " + ", ".join(missing), Unsure)
    kinds = {name: KIND.get(answer) for name, answer in facts.items()}
    require(kinds == needed, "a fact is not on the list, or its answer is not of the listed kind", Unsure)
    return {"facts": dict(facts), "counts": {kind: [list(kinds.values()).count(kind), list(needed.values()).count(kind)]
                                             for kind in KINDS}}


def total(stages):
    return {kind: [sum(stage["counts"][kind][place] for stage in stages) for place in (0, 1)] for kind in KINDS}


def summary(counts):
    """One number for each kind, never one for all. Every kind must be complete."""
    parts = [f"{seen} of {needed} facts {kind}" for kind, (seen, needed) in counts.items() if seen or needed]
    require(parts and all(seen == needed for seen, needed in counts.values()), "; ".join(parts) or "nothing was seen", Unsure)
    hidden = NOT_VISIBLE if counts[RUNNING][1] else {}
    return "; ".join([*parts, *(f"{name}: {why}" for name, why in hidden.items())])


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def inside(path, parent):
    path, parent = os.path.realpath(path), os.path.realpath(parent)
    return path == parent or path.startswith(parent + "/")


# --- What the box must hold -------------------------------------------------

# The name of the folder that one Mac engine start may write its graphics code in.
GRAPHICS = "DIRHELPER_USER_DIR_SUFFIX"
OWN_GRAPHICS = "a graphics folder of its own"
USED_GRAPHICS = "its kept graphics code in use"


def graphics_folder(entries):
    """This start's own folder, or None. More than one entry is refused by check_environment."""
    names = [entry.partition("=")[2] for entry in entries if entry.startswith(GRAPHICS + "=")]
    return mac_cache() / names[0] / "com.apple.metal" if names else None


def check_graphics_folder(code):
    """A real folder and no link, the owner's and open to nobody else; so is the one inside that the engine may write in."""
    for folder in (code.parent, code):
        seen = os.lstat(folder)
        require(stat.S_ISDIR(seen.st_mode) and os.path.realpath(folder) == str(folder),
                "the engine's graphics folder is not a real folder")
        require(seen.st_uid == os.geteuid(), "the engine's graphics folder is another person's")
        require(seen.st_mode & 0o7777 == 0o700, "the engine's graphics folder is open to others")


# The services a live engine may name. macOS asks the second for the owner's user ID, which names the cache folder. It also
# answers for other user numbers, for groups and for services such as ssh, but gives no names and changes nothing.
# The service that makes folders is not among them.
COMPILER_SERVICE = "com.apple.MTLCompilerService"
MEMBERSHIP_SERVICE = "com.apple.system.opendirectoryd.membership"


def engine_rules(engine, weight, socket_path, code):
    """Every rule a Mac engine may have, in full, for its program, its model file, its socket and its one folder."""
    inner = [] if code is None else [
        f'(allow mach-lookup (global-name "{MEMBERSHIP_SERVICE}"))',
        f'(allow file-read-metadata (literal "/var") (literal "{code.parent}"))',
        f'(allow file-read* file-write-create file-write-data file-write-unlink (subpath "{code}"))',
        f'(deny file-write-create file-write-unlink (literal "{code}"))',
        "(deny file-link file-clone)"]
    above = {parent for path in (engine, engine.parent, weight, socket_path.parent) for parent in path.parents}
    return ["(version 1)", "(deny default)", "(deny network*)",
            f'(allow process-exec (literal "{engine}"))',
            f'(allow file-read* (subpath "{engine.parent}"))',
            f'(allow file-read* (literal "{weight}"))',
            f'(allow file-read* file-write* (literal "{socket_path}"))',
            f'(allow network-bind (literal "{socket_path}"))',
            f'(allow network-inbound (literal "{socket_path}"))',
            *inner,
            r'(allow file-read* (regex "^/System/Library/Extensions/AGXMetal[A-Za-z0-9_]+\\.bundle(/.*)?$"))',
            '(allow file-read* (subpath "/System/Library/Extensions/AppleParavirtGPUMetalIOGPUFamily.bundle"))',
            '(allow iokit-open-user-client (iokit-user-client-class "AGXDeviceUserClient") '
            '(iokit-user-client-class "IOSurfaceRootUserClient") (iokit-user-client-class "IOGPUDeviceUserClient"))',
            f'(allow mach-lookup (global-name "{COMPILER_SERVICE}"))',
            '(allow file-read* (subpath "/usr/lib") (subpath "/System/Library"))',
            '(allow file-read-data (literal "/"))',
            '(allow file-read* file-write-data (literal "/dev/null"))',
            '(allow file-read* (literal "/dev/urandom"))',
            "(allow sysctl-read)",
            *(f'(allow file-read-metadata (literal "{folder}"))' for folder in sorted({*above, socket_path.parent}))]


def check_engine_rules(rules, data, weight, code):
    """The live rules are exactly these, line by line. A later rule wins on macOS, so the order counts."""
    def named(pattern, what):
        found = re.findall(pattern, rules, re.MULTILINE)
        require(len(found) == 1, f"the engine's rules do not name one {what}")
        return Path(found[0])
    engine = named(r'^\(allow process-exec \(literal "([^"]*)"\)\)$', "program")
    require(engine.name == "provider" and engine.parent.parent == Path(os.path.realpath(data)) / "provider-copies",
            "the engine's program is not Home's private copy")
    bound = named(r'^\(allow network-bind \(literal "([^"]*)"\)\)$', "socket")
    require(re.fullmatch("/private/tmp/engine-bind-[A-Za-z0-9]{6}/s/engine.sock", str(bound)),
            "the engine's socket is not in Home's private folder")
    seen, wanted = rules.splitlines(), engine_rules(engine, Path(os.path.realpath(weight)), bound, code)
    require(seen == wanted, "the engine's rules are not exactly the ones it needs, in their order")


def mac_cache():
    return Path(os.path.realpath(subprocess.check_output(["getconf", "DARWIN_USER_CACHE_DIR"], text=True).strip()))


def check_environment(entries, role, data, runtime):
    """`entries` is the live process environment as NAME=value strings, `runtime` that of its Runtime.

    Only the Runtime's own setting says that its owner asked for timings, never what the process holds."""
    for entry in filter(None, entries):
        name, _, value = entry.partition("=")
        if role == PROVIDER and entry == TIMING + "=1" and entry in runtime:
            continue
        if role == ENGINE and not LINUX and re.fullmatch(GRAPHICS + "=elastos-engine-[A-Za-z0-9]{6}", entry):
            require(len([given for given in entries if given]) == 1, "engine environment holds more than its folder's name")
            continue
        require(role == ENGINE and name == "LD_LIBRARY_PATH"
                and all(inside(part, data / "provider-copies") for part in value.split(":")),
                f"{role} environment holds a variable it was not given")


def check_files(names, role, data, weight, unix_socket=lambda name: False, graphics=None):
    """`names` are the open descriptors, as the OS names them."""
    allowed = [data / "provider-copies"]
    if role == ENGINE:
        allowed += [weight] + ([graphics] if graphics else [])
    else:
        allowed.append(data / "providers/model-provider/journal")
    for name in names:
        if name.startswith("/"):
            if name in ("/", "/dev/null", "/dev/urandom", "/dev/random"):
                continue
            require(any(inside(name, root) for root in allowed),
                    f"{role} holds an open file outside its box")
        elif name.startswith("socket:"):
            require(unix_socket(name), f"{role} holds a socket that is not a Unix socket")
        else:
            require(re.match(r"(pipe:|anon_inode:)", name), f"{role} holds an unexpected descriptor")


# --- Linux: facts from /proc ------------------------------------------------

def linux_stat(pid, proc=Path("/proc")):
    text = (proc / str(pid) / "stat").read_text()
    fields = text[text.rfind(")") + 2:].split()
    return {"parent": int(fields[1]), "start": int(fields[19]), "ended": fields[0] in "ZX"}


def linux_children(parent, proc=Path("/proc")):
    found = []
    for entry in proc.iterdir():
        if entry.name.isdigit():
            try:
                if linux_stat(entry.name, proc)["parent"] == parent:
                    found.append(int(entry.name))
            except (ProcessLookupError, FileNotFoundError):
                continue
    return found


LINUX_FACTS = {"started by the Runtime", "no child process", "the installed program", "no new privileges",
               "system-call filter", "no capabilities", "working folder", "no core dump", "environment", "open files"}


def linux_facts(pid, runtime, role, data, weight, executable_sha, proc=Path("/proc")):
    directory, facts = proc / str(pid), {}

    def fact(name, right, message):
        require(right, f"{role} {message}")
        facts[name] = RIGHT
    fact("started by the Runtime", linux_stat(pid, proc)["parent"] == runtime, "is not a direct child of the Runtime")
    fact("no child process", not linux_children(pid, proc), "owns a child process")
    fact("the installed program", sha256(directory / "exe") == executable_sha, "is not the installed binary")
    status = dict(line.split(":\t", 1) for line in (directory / "status").read_text().splitlines() if ":\t" in line)
    fact("no new privileges", status["NoNewPrivs"] == "1", "can gain privileges")
    fact("system-call filter", status["Seccomp"] == "2", "has no system-call filter")
    fact("no capabilities", int(status["CapEff"], 16) == 0, "holds a capability")
    if role == ENGINE:
        for name in ("net", "user"):
            fact(f"own {name} namespace", os.readlink(directory / "ns" / name) != os.readlink(
                proc / str(runtime) / "ns" / name), f"shares the Runtime's {name} namespace")

    def core_limit(number):
        return next(line for line in (proc / str(number) / "limits").read_text().splitlines()
                    if line.startswith("Max core file size")).split()[4:6]
    limit, most = core_limit(pid), core_limit(runtime)
    # At 0 Linux would still hand a crash to a crash program, at 1 it does not. 0 counts only where no more is allowed.
    fact("no core dump", limit == ["0" if most[1] == "0" else "1"] * 2, "may write a core dump")
    own, given = ((proc / str(number) / "environ").read_bytes().decode(errors="replace").split("\0")
                  for number in (runtime, pid))
    require(any(entry.startswith("HOME=") for entry in own), "a live process environment is not readable here", Unsure)
    check_environment(given, role, data, own)
    facts["environment"] = RIGHT
    # The engine works in the one folder that its environment names, its private library copies: there it
    # looks for the library that fits this processor. The provider works in the root folder.
    libraries = [entry.partition("=")[2] for entry in given if entry.startswith("LD_LIBRARY_PATH=")]
    fact("working folder", [os.readlink(directory / "cwd")] == (libraries if role == ENGINE else ["/"]),
         "runs in another folder")
    # A Unix socket is in the table of the network namespace that made it. The
    # listener's is the engine's own; a connection the Runtime opened to it is in
    # the Runtime's. Reading both sides of the descriptors covers a new one.
    def unix_sockets():
        return {row.split()[6] for owner in (pid, runtime)
                for row in (proc / str(owner) / "net/unix").read_text().splitlines()[1:]}
    unix = unix_sockets()
    # One that closes meanwhile stops the look: nobody saw what it was.
    names = [os.readlink(entry) for entry in (directory / "fd").iterdir()]
    require(names, "the live process descriptors are not readable", Unsure)
    unix |= unix_sockets()
    check_files(names, role, data, weight, lambda name: name[8:-1] in unix)
    facts["open files"] = RIGHT
    return facts, len(names)


# --- Linux: system calls made in the live process ---------------------------

NUMBERS = {  # name: (x86_64, aarch64)
    "openat": (257, 56), "close": (3, 57), "socket": (41, 198), "connect": (42, 203),
    "clone": (56, 220), "execve": (59, 221), "kill": (62, 129), "ptrace": (101, 117),
}
AT_FDCWD, O_DIRECTORY = -100, os.O_DIRECTORY


class LiveCalls:
    """Make system calls in one stopped thread, then put it back as it was."""
    SEIZE, INTERRUPT, DETACH, STEP, GETREGSET, SETREGSET = 0x4206, 0x4207, 17, 9, 0x4204, 0x4205
    WALL = 0x40000000

    def __init__(self, pid):
        self.pid, self.arm = pid, platform.machine() == "aarch64"
        require(self.arm or platform.machine() == "x86_64", "live system calls need x86_64 or aarch64", Unsure)
        self.words = 34 if self.arm else 27
        self.libc = ctypes.CDLL(None, use_errno=True)
        self.libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]
        self.libc.ptrace.restype = ctypes.c_long

    def ptrace(self, request, address=0, data=0):
        if self.libc.ptrace(request, self.pid, address, data) == -1:
            raise Unsure("the live process cannot be traced: errno " + str(ctypes.get_errno()))

    def wait(self):
        _, status = os.waitpid(self.pid, self.WALL)
        require(os.WIFSTOPPED(status), "the live process ended while it was checked", Unsure)
        return os.WSTOPSIG(status)

    def registers(self, values=None):
        block = (ctypes.c_uint64 * self.words)(*(values or []))
        vector = struct.pack("PN", ctypes.addressof(block), ctypes.sizeof(block))
        buffer = ctypes.create_string_buffer(vector)
        self.ptrace(self.GETREGSET if values is None else self.SETREGSET, 1, ctypes.addressof(buffer))
        return list(block)

    def __enter__(self):
        self.ptrace(self.SEIZE)
        try:
            self.ptrace(self.INTERRUPT)
            self.wait()
            self.memory = open(f"/proc/{self.pid}/mem", "r+b", buffering=0)
            self.saved = self.registers()
            code = b"\x01\x00\x00\xd4" if self.arm else b"\x0f\x05"
            maps = Path(f"/proc/{self.pid}/maps").read_text().splitlines()
            low, high = (int(value, 16) for value in
                         next(line for line in maps if line.endswith("[vdso]")).split()[0].split("-"))
            self.memory.seek(low)
            offset = self.memory.read(high - low).find(code)
            require(offset >= 0, "the live process has no system-call instruction to use", Unsure)
            self.entry = low + offset
            # Below the red zone of the stopped thread's stack.
            self.scratch = (self.saved[31 if self.arm else 19] - 16384) & ~0xf
            self.memory.seek(self.scratch)
            self.kept = self.memory.read(4096)
        except BaseException:
            self.ptrace(self.DETACH)
            raise
        return self

    def __exit__(self, *_):
        self.memory.seek(self.scratch)
        self.memory.write(self.kept)
        self.registers(self.saved)
        self.memory.close()
        self.ptrace(self.DETACH)

    def call(self, name, *arguments):
        arguments = list(arguments)
        for index, value in enumerate(arguments):
            if isinstance(value, bytes):
                require(len(value) < 4096, "probe path is too long", Unsure)
                self.memory.seek(self.scratch)
                self.memory.write(value + b"\0")
                arguments[index] = self.scratch
        arguments = [value & (2 ** 64 - 1) for value in arguments + [0] * (6 - len(arguments))]
        values = list(self.saved)
        number = NUMBERS[name][self.arm]
        if self.arm:
            values[0:6], values[8], values[32] = arguments, number, self.entry
        else:
            # user_regs_struct: r10=7 r9=8 r8=9 rax=10 rdx=12 rsi=13 rdi=14 orig_rax=15 rip=16
            for slot, value in zip((14, 13, 12, 7, 9, 8), arguments):
                values[slot] = value
            values[10], values[15], values[16] = number, 2 ** 64 - 1, self.entry
        self.registers(values)
        self.ptrace(self.STEP)
        require(self.wait() == signal.SIGTRAP, "the live process took a signal while it was checked", Unsure)
        result = self.registers()[0 if self.arm else 10]
        return result - 2 ** 64 if result >= 2 ** 63 else result

    def opens(self, path, flags=os.O_RDONLY, mode=0):
        result = self.call("openat", AT_FDCWD, os.fsencode(str(path)), flags | os.O_CLOEXEC, mode)
        if result >= 0:
            self.call("close", result)
        return result


LINUX_CALLS = {"write in the Home folder", "run another program", "open an IPv4 socket", "open an IPv6 datagram socket",
               "start another process", "signal another process", "trace another process"}


def linux_probe(pid, role, allowed, refused, folder):
    """Refusals by the running process, each beside the control that is allowed."""
    results = {}
    with LiveCalls(pid) as live:
        for name, path in allowed.items():
            require(live.opens(path) >= 0, f"{role} cannot open what it needs: {name}")
            results["open " + name] = "allowed"
        for name, path in refused.items():
            flags = O_DIRECTORY if Path(path).is_dir() else 0
            require(live.opens(path, flags) == -EACCES, f"{role} can open {name}")
            results["open " + name] = "refused"
        target = Path(folder) / f"box-probe-{uuid.uuid4().hex}"
        written = live.opens(target, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        target.unlink(missing_ok=True)
        require(written == -EACCES, f"{role} can write in the Home folder")
        results["write in the Home folder"] = "refused"
        # A file that is no program: an open box answers ENOEXEC and runs nothing.
        program = Path(folder) / f"box-program-{uuid.uuid4().hex}"
        with open(program, "xb") as file:
            file.write(b"not a program")
            os.fchmod(file.fileno(), 0o700)
        try:
            require(live.call("execve", os.fsencode(str(program)), 0, 0) == -EACCES, f"{role} can run another program")
        finally:
            program.unlink()
        results["run another program"] = "refused"
        # Arguments are chosen so that a missing filter answers with another
        # error and changes nothing: an invalid clone, no target.
        calls = {
            "open an IPv4 socket": ("socket", socket.AF_INET, socket.SOCK_STREAM, 0),
            "open an IPv6 datagram socket": ("socket", socket.AF_INET6, socket.SOCK_DGRAM, 0),
            "start another process": ("clone", 0x800, 0, 0, 0, 0),
            "signal another process": ("kill", os.getpid(), 0),
            "trace another process": ("ptrace", 0x4206, 2 ** 30, 0, 0),
            "connect a socket": ("connect", -1, 0, 0),
        }
        if role == PROVIDER:
            calls["open a Unix socket"] = ("socket", socket.AF_UNIX, socket.SOCK_STREAM, 0)
        for name, call in calls.items():
            result = live.call(*call)
            if call[0] == "socket" and result >= 0:
                live.call("close", result)
            require(result == -EACCES, f"{role} can {name}")
            results[name] = "refused"
    return results


# --- macOS: facts from ps and lsof, answers from sandbox_check --------------

def libproc(call, *arguments, size):
    """One question to the kernel. An empty answer counts only without an error."""
    buffer = ctypes.create_string_buffer(size)
    ctypes.set_errno(0)
    length = getattr(ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True), call)(*arguments, buffer, size)
    if length <= 0 and ctypes.get_errno():
        raise OSError(ctypes.get_errno(), "the kernel did not answer")  # ESRCH is a ProcessLookupError
    require(0 <= length < size, "the kernel's answer is not complete", Unsure)
    return buffer.raw[:length]


def macos_children(parent):
    return [pid for pid, in struct.iter_unpack("<i", libproc("proc_listpids", 6, parent, size=4 * 16384)) if pid]


def macos_stat(pid):
    """From `struct proc_bsdinfo`: 136 bytes, one more so that a full answer is not taken for a cut one."""
    info = libproc("proc_pidinfo", pid, 3, ctypes.c_uint64(0), size=137)
    require(len(info) == 136, "the kernel's answer is not complete", Unsure)
    return {"parent": struct.unpack_from("<I", info, 16)[0], "start": struct.unpack_from("<QQ", info, 120),
            "ended": struct.unpack_from("<I", info, 4)[0] == 5}


def macos_command(pid):
    return subprocess.check_output(["ps", "-ww", "-o", "command=", "-p", str(pid)], text=True, timeout=10,
                                   env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"}).strip()


def macos_executable(pid):
    """The file the kernel runs for this process, whatever its arguments say."""
    path = libproc("proc_pidpath", pid, size=4096)
    require(path, "the live process has no readable program file", Unsure)
    return os.fsdecode(path)


IMAGES = {}


def image_digest(pid):
    """The digest of the file the kernel runs. One unchanged file is read once."""
    path = macos_executable(pid)
    info = os.stat(path)
    key = (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)
    if key not in IMAGES:
        IMAGES[key] = sha256(path)
    return IMAGES[key]


def macos_environment(text, command):
    """`ps -E` prints the environment after the command."""
    require(text.startswith(command), "the live process changed while it was read", Unsure)
    return text[len(command):].split()


def macos_lsof(text):
    """Field output: one `f` line starts a descriptor, then `t` type, `D` device, `i` inode and `n` name."""
    names = {"t": "type", "D": "device", "i": "inode", "n": "name"}
    rows, current = [], {}
    for line in text.splitlines():
        if line[:1] == "f":
            current = {"fd": line[1:], "type": "", "device": "", "inode": "", "name": ""}
            rows.append(current)
        elif line[:1] in names and current:
            current[names[line[0]]] = line[1:]
    require(any(row["fd"] == "cwd" for row in rows) and all(row["type"] for row in rows),
            "the live process descriptors are not readable", Unsure)
    return rows


def macos_descriptor_numbers(pid):
    """The kernel's own list of open descriptors, to hold the one from lsof against."""
    held = {number for number, _ in struct.iter_unpack("<iI", libproc("proc_pidinfo", pid, 1, ctypes.c_uint64(0), size=8 * 8192))}
    require(held, "the kernel's list of descriptors is not readable", Unsure)
    return held


def macos_listed(pid):
    listed = subprocess.run(["lsof", "-nP", "-w", "-p", str(pid), "-FftDin"], text=True, timeout=20, check=True,
                            stdout=subprocess.PIPE, env={"PATH": "/usr/sbin:/usr/bin:/bin", "LC_ALL": "C"}).stdout
    return macos_lsof(listed)


def macos_open_files(pid):
    """Every open descriptor: the kernel names the same ones before and after lsof described them."""
    before, rows = macos_descriptor_numbers(pid), macos_listed(pid)
    require(before == macos_descriptor_numbers(pid) == {int(row["fd"]) for row in rows if row["fd"].isdigit()},
            "the list of open files is incomplete", Unsure)
    return rows


def regular_file(row):
    """Which file this is, not only what it is called. None unless it is a regular file."""
    file = row["device"], row["inode"], row["name"]
    return file if row["type"] == "REG" and all(file) else None


def macos_descriptors(rows, role, data, weight, engine_socket, timing_log=None, graphics=None):
    """`timing_log` is the Runtime's own log, which the model provider writes to when its owner asks for timings."""
    names = []
    for row in rows:
        if row["fd"] == "cwd":
            require(row["name"] == "/", f"{role} runs outside the root folder")
        elif row["fd"] in ("txt", "rtd"):
            continue  # mapped code: the executable check and the profile cover it
        elif role == PROVIDER and row["fd"] == "2" and timing_log and regular_file(row) == timing_log:
            continue
        elif row["type"] in ("IPv4", "IPv6"):
            raise BoxError(f"{role} holds a socket that is not a Unix socket")
        elif row["type"] == "unix":
            bound = row["name"].startswith("/")
            require(role == PROVIDER or not bound or row["name"] == str(engine_socket),
                    "engine holds a Unix socket that is not its own")
        elif row["type"] in ("REG", "DIR", "CHR"):
            names.append(row["name"])
        else:
            require(row["type"] in ("PIPE", "KQUEUE", "SEMA", "PSXSHM", "NPOLICY"),
                    f"{role} holds an unexpected descriptor")
    check_files(names, role, data, weight, graphics=graphics)
    return len(rows)


def macos_allowed(pid, operation, path=None, kind=1):
    """`kind` is what `path` names: 1 a file, 2 a system service."""
    library = ctypes.CDLL("/usr/lib/libsandbox.1.dylib")
    check = library.sandbox_check
    check.argtypes, check.restype = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int], ctypes.c_int
    no_report = 0x40000000
    if path is None:
        answer = check(pid, operation, no_report)
    else:
        answer = check(pid, operation, no_report | kind, ctypes.c_char_p(os.fsencode(str(path))))
    require(answer in (0, 1), "macOS did not answer for the live process", Unsure)
    return answer == 0


def macos_ps_environment(pid):
    command = macos_command(pid)
    text = subprocess.check_output(["ps", "-wwE", "-o", "command=", "-p", str(pid)], text=True, timeout=10,
                                   env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"}).strip()
    return macos_environment(text, command)


MACOS_FACTS = {"started by the Runtime's watcher", "the watcher is the Runtime", "no child process", "the installed program",
               "environment",
               "root folder", "open files"}


def macos_facts(pid, runtime, role, data, weight, engine_socket, executable_sha):
    watcher, facts = macos_stat(pid)["parent"], {}

    def fact(name, right, message):
        require(right, f"{role} {message}")
        facts[name] = RIGHT
    fact("started by the Runtime's watcher", macos_stat(watcher)["parent"] == runtime, "is not started by the Runtime's watcher")
    fact("the watcher is the Runtime", image_digest(watcher) == image_digest(runtime),
         "is started by a program that is not the Runtime")
    fact("no child process", not macos_children(pid), "owns a child process")
    fact("the installed program", image_digest(pid) == executable_sha, "is not the installed binary")
    # The Runtime's own environment is readable the same way, so an empty answer means empty.
    own, timing_log = macos_ps_environment(runtime), None
    require(any(entry.startswith("HOME=") for entry in own), "macOS does not show a live process environment here", Unsure)
    given = macos_ps_environment(pid)
    check_environment(given, role, data, own)
    facts["environment"] = RIGHT
    if TIMING + "=1" in own:
        timing_log = next(regular_file(row) for row in macos_listed(runtime) if row["fd"] == "2")
    opened = macos_open_files(pid)
    count = macos_descriptors(opened, role, data, weight, engine_socket, timing_log, graphics_folder(given))
    if graphics_folder(given):
        check_graphics_folder(graphics_folder(given))
        facts[OWN_GRAPHICS] = RIGHT
        # Runtime makes the folder and its files. Only an engine that found them has the compiled code open.
        require(any(row["type"] == "REG" and row["fd"].isdigit() and Path(row["name"]).name == "libraries.data"
                    and inside(row["name"], graphics_folder(given)) for row in opened),
                "engine does not use its graphics folder")
        facts[USED_GRAPHICS] = RIGHT
    facts["root folder"] = facts["open files"] = RIGHT
    return facts, count


def macos_live_rules(watcher):
    """The Seatbelt rules the watcher gave the live process, from the watcher's own start data."""
    text = subprocess.check_output(["ps", "-wwE", "-o", "command=", "-p", str(watcher)], text=True, timeout=10,
                                   env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"})
    _, found, rest = text.partition(" ELASTOS_CHILD_WATCH=")
    require(found, "the watcher's start data is not readable", Unsure)
    arguments = [bytes(value) for value in json.JSONDecoder().raw_decode(rest)[0][3]]
    require(arguments[0] == b"-p", "the watcher's start data has no rules", Unsure)
    return arguments[1].decode()


# macOS answers "refused" about another process even where its rules allow some
# connections or signals. So a child of the harness tries them, before and after it
# takes on the live process's own rules.
TRY_UNDER_RULES = """
import ctypes, json, os, socket, sys
rules, port, unix_path, other = sys.stdin.read(), int(sys.argv[1]), sys.argv[2], int(sys.argv[3])
named = [part.encode() for part in sys.argv[4:]]
def connect(family, address):
    with socket.socket(family) as client:
        client.connect(address)
def fork():
    child = os.fork()
    if child == 0:
        os._exit(0)
    os.waitpid(child, 0)
def tries():
    results = {}
    for name, call in (("connect to an address", lambda: connect(socket.AF_INET, ("127.0.0.1", port))),
                       ("connect to another program's Unix socket", lambda: connect(socket.AF_UNIX, unix_path)),
                       ("signal another process", lambda: os.kill(other, 0)), ("start another process", fork)):
        try:
            call()
            results[name] = "allowed"
        except PermissionError:
            results[name] = "refused"
        except OSError as error:
            results[name] = f"errno {error.errno}"
    return results
before, error = tries(), ctypes.c_char_p()
take_on = ctypes.CDLL("/usr/lib/libsandbox.1.dylib").sandbox_init_with_parameters
if take_on(rules.encode(), ctypes.c_uint64(0), (ctypes.c_char_p * (len(named) + 1))(*named), ctypes.byref(error)):
    sys.exit("the rules did not apply")
print(json.dumps([before, tries()]))
"""


def macos_try_rules(rules, role, named=()):
    """`named` are the names that the rules use for paths, each followed by its path."""
    with tempfile.TemporaryDirectory(dir="/tmp") as folder, socket.socket() as address, \
            socket.socket(socket.AF_UNIX) as unix:
        address.bind(("127.0.0.1", 0))
        unix.bind(folder + "/s")
        for listener in (address, unix):
            listener.listen(8)
        reply = subprocess.run([sys.executable, "-I", "-c", TRY_UNDER_RULES, str(address.getsockname()[1]), folder + "/s",
                                str(os.getpid()), *named], input=rules, text=True, stdout=subprocess.PIPE, timeout=20)
    require(reply.returncode == 0, "the live process's rules could not be tried", Unsure)
    before, after = json.loads(reply.stdout)
    require(set(before.values()) == {"allowed"}, "the harness cannot make these calls itself, so it cannot judge", Unsure)
    for name, answer in after.items():
        require(answer == "refused", f"{role} can {name}")
    return {name: REFUSED_RULES for name in after}


MACOS_CALLS = {"write in the Home folder", "run another program", "be allowed another process", "ask the Keychain service"}
MACOS_TRIES = {"start another process", "connect to an address", "connect to another program's Unix socket",
               "signal another process"}


def macos_probe(pid, role, allowed, refused, folder):
    results = {}

    def refuse(name, operation, path=None, kind=1):
        # The same question about this unboxed harness must answer "allowed":
        # macOS also says no for a path that does not exist.
        require(macos_allowed(os.getpid(), operation, path, kind),
                "the harness itself is refused, so it cannot judge: " + name, Unsure)
        require(not macos_allowed(pid, operation, path, kind), f"{role} can {name}")
        results[name] = "refused"
    for name, path in allowed.items():
        require(macos_allowed(pid, b"file-read-data", path), f"{role} cannot open what it needs: {name}")
        results["open " + name] = "allowed"
    for name, path in refused.items():
        refuse("open " + name, b"file-read-data", path)
    refuse("write in the Home folder", b"file-write-create", folder)
    refuse("run another program", b"process-exec*", "/bin/sh")
    refuse("be allowed another process", b"process-fork")
    refuse("ask the Keychain service", b"mach-lookup", "com.apple.SecurityServer", 2)
    rules = macos_live_rules(macos_stat(pid)["parent"])
    if role == ENGINE:
        code = graphics_folder(macos_ps_environment(pid))
        check_engine_rules(rules, folder, allowed["its model file"], code)
        results["do anything that is not in its short list of rules"] = "refused"
        refuse("have macOS make a folder", b"mach-lookup", "com.apple.bsd.dirhelper", 2)
        if code:
            refuse("change a mode in its graphics folder", b"file-write-mode", code)
            refuse("write beside its graphics folder", b"file-write-create", code.parent)
            refuse("put a link in the place of its graphics folder", b"file-write-unlink", code)
            # Every Mac program that draws has this folder. A Mac where none has run yet gets an empty one.
            shared = mac_cache() / code.name
            shared.mkdir(mode=0o700, exist_ok=True)
            refuse("open the shared graphics folder", b"file-read-data", shared)
            refuse("write in the shared graphics folder", b"file-write-create", shared)
    return {**results, **macos_try_rules(rules, role)}


# --- One check for both systems ---------------------------------------------

# A Home that keeps no stored key, or no settings of its own, lacks these.
OPTIONAL = {"the model provider's settings", "the stored keys folder", "a stored key", "a file beside the model"}
CLOSED_PATHS = OPTIONAL | {"the Home's device key", "the sign-in record", "the installed components", "the Home folder",
                           "the owner's home folder", "the system account list", "the system shell"}


ENGINE_CALLS = {"do anything that is not in its short list of rules", "have macOS make a folder"}
GRAPHICS_CALLS = {"change a mode in its graphics folder", "write beside its graphics folder",
                  "put a link in the place of its graphics folder",
                  "open the shared graphics folder", "write in the shared graphics folder"}


def needed_facts(role, asked, absent=(), graphics=False):
    """What must be seen of one process. `absent` names optional files that this Home does not have."""
    needed = set(LINUX_FACTS if LINUX else MACOS_FACTS)
    if LINUX and role == ENGINE:
        needed |= {"own net namespace", "own user namespace"}
    needed |= {OWN_GRAPHICS, USED_GRAPHICS} if graphics else set()
    if asked:
        needed |= LINUX_CALLS if LINUX else MACOS_CALLS | (GRAPHICS_CALLS if graphics else set())
        needed |= ENGINE_CALLS if role == ENGINE and not LINUX else set()
        needed |= {"open " + name for name in CLOSED_PATHS - set(absent)}
        needed.add("open its model file" if role == ENGINE else "open its journal")
        if role == PROVIDER:
            needed.add("open the model file")
        if LINUX:
            needed.add("connect a socket")
        if LINUX and role == PROVIDER:
            needed.add("open a Unix socket")
    return {**dict.fromkeys(needed, RUNNING), **dict.fromkeys(MACOS_TRIES if asked and not LINUX else (), UNDER_RULES)}


def refused_paths(data, weight, role, complete):
    """Files a boxed process must not open, and the names of those not there.

    The harness opens each one first. Only the `OPTIONAL` ones may be absent, and
    none may when `complete`; the receipt names every one that was not asked.
    """
    secrets_folder = data / "providers/model-provider/secrets"
    candidates = {
        "the Home's device key": data / "identity/device.key",
        "the sign-in record": data / "ElastOS/System/Auth/auth-state.json",
        "the model provider's settings": data / "providers/model-provider/config.json",
        "the stored keys folder": secrets_folder,
        "a stored key": next(iter(sorted(secrets_folder.glob("*"))), secrets_folder / "none"),
        "the installed components": data / "components.json",
        "the Home folder": data,
        "the owner's home folder": Path.home(),
        "the system account list": Path("/etc/passwd"),
        "the system shell": Path("/bin/sh"),
        "a file beside the model": weight.with_name("box-neighbour"),
    }
    if role == PROVIDER:
        candidates["the model file"] = weight
    refused, absent = {}, []
    for name, path in candidates.items():
        try:
            os.close(os.open(path, os.O_RDONLY))
            refused[name] = path
        except OSError as error:
            # Only the system's own "no such file" says that a file is absent.
            require(isinstance(error, FileNotFoundError) and name in OPTIONAL and not complete,
                    f"the harness itself cannot open {name}", Unsure)
            absent.append(name)
    return refused, absent


def is_key_keeper(pid):
    """Home's key keeper lets no other program read it, also not one of the same person. Its command says what it is."""
    return Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[1:2] == [b"__key-keeper"]


def find_boxed(runtime, engine_sha, provider_sha):
    """Return {role: pid}, the engine's weight and its socket.

    A process is known by the digest of the file the kernel runs, not its name. One
    that cannot be identified could be a second engine, so then nothing was seen.
    Only the key keeper cannot be, and a Home has one.
    """
    wanted, found, command, keepers = {engine_sha: ENGINE, provider_sha: PROVIDER}, {}, None, 0
    # On macOS the Runtime's watcher stands between.
    candidates = linux_children(runtime) if LINUX else [
        pid for watcher in macos_children(runtime) for pid in macos_children(watcher)]
    for pid in candidates:
        try:
            role = wanted.get(sha256(f"/proc/{pid}/exe") if LINUX else image_digest(pid))
            if role == ENGINE:
                command = (Path(f"/proc/{pid}/cmdline").read_bytes().decode().replace("\0", " ") if LINUX
                           else macos_command(pid))
        except ENDED:
            continue
        except PermissionError:
            if not (LINUX and keepers == 0 and is_key_keeper(pid)):
                raise
            keepers += 1
            continue
        if role:
            require(role not in found, f"two {role} processes run")
            found[role] = pid
    match = re.search(r" -m (.+) --host (/\S+/engine-bind-[^/ ]+/s/engine\.sock) ", command or "")
    require(set(found) == {ENGINE, PROVIDER} and match and Path(match[2]).exists(),
            "engine and provider were not seen running together", Unsure)
    return found, Path(match[1]), Path(match[2])


def identity(pid):
    """What stays the same while a process lives."""
    seen = (linux_stat if LINUX else macos_stat)(pid)
    if seen["ended"]:
        raise ProcessLookupError("the process has ended")
    return seen


def check_box(runtime, data, engine_sha, provider_sha, roles=(ENGINE, PROVIDER), complete=False):
    """Check the live engine and provider.

    Both are read; the processes in `roles` are also asked what they may open.
    """
    data = Path(os.path.realpath(data))
    found, weight, bound = find_boxed(runtime, engine_sha, provider_sha)
    receipt = {}
    for role, pid in found.items():
        before, absent = identity(pid), []
        try:
            executable_sha = {ENGINE: engine_sha, PROVIDER: provider_sha}[role]
            if LINUX:
                facts, count = linux_facts(pid, runtime, role, data, weight, executable_sha)
            else:
                facts, count = macos_facts(pid, runtime, role, data, weight, bound, executable_sha)
            if role in roles:
                allowed = {"its model file": weight} if role == ENGINE else {
                    "its journal": data / "providers/model-provider/journal"}
                refused, absent = refused_paths(data, weight, role, complete)
                facts.update((linux_probe if LINUX else macos_probe)(pid, role, allowed, refused, data))
        except NOT_SEEN:
            raise
        except BoxError:
            # A process that is ending can look wrong. The verdict stands only if it is still the same one.
            require(identity(pid) == before, f"{role} changed while it was read", Unsure)
            raise
        require(identity(pid) == before, f"{role} changed while it was read", Unsure)
        graphics = OWN_GRAPHICS in facts
        receipt[role] = {**tally(facts, needed_facts(role, role in roles, absent, graphics)), "open_descriptors": count,
                         **({"kept_graphics_code": graphics} if role == ENGINE else {}),
                         "not_present": absent, "not_visible": NOT_VISIBLE}
    return {**receipt, "counts": total(receipt.values())}


NO_ANSWER = "no answer was growing"


def answers(data):
    """{run id: (it is running, how many pieces its answer has)}, from the model provider's own journal."""
    found = {}
    for path in (Path(data) / "providers/model-provider/journal/runs").glob("sha256-*.json"):
        run = json.loads(path.read_text())
        found[run["run_id"]] = run["status"] == "running", sum(event["kind"] == "text_delta" for event in run["events"])
    return found


def during_an_answer(data, read, prompt=None, given_up=lambda: False):
    """Read while an answer grows: it had words before, was still running after, and then got more words.

    `prompt` is the run id that was sent; without it any one prompt will do, the same one throughout.
    A prompt also counts as running while its model still loads. That is not enough here.
    """
    def wait_for(found):
        while not found():
            require(not given_up(), NO_ANSWER, Unsure)
            time.sleep(.01)

    def begun():
        now = {name: state for name, state in answers(data).items() if prompt in (None, name)}
        require(any(running for running, _ in now.values()), NO_ANSWER, Unsure)
        return {name for name, (running, pieces) in now.items() if running and pieces}
    wait_for(begun)
    before = begun()
    receipt = read()
    now = answers(data)
    still = {name: now[name][1] for name in before if now[name][0]}
    require(still, "the answer ended before the box was read", Unsure)

    def grown():
        now = answers(data)
        if any(now[name][1] > pieces for name, pieces in still.items()):
            return True
        require(any(now[name][0] for name in still), "the answer did not grow after the box was read", Unsure)
        return False
    wait_for(grown)
    return receipt


def socket_folders(runtime):
    """The Runtime's two private socket folders, the engine's and the broker's, by the lock file open in each."""
    folders = held_folders(runtime)
    require({folder.name.rsplit("-", 1)[0] for folder in folders} == {"engine-bind", "em"},
            "the Runtime's private socket folders are not readable", Unsure)
    return folders


def held_folders(runtime):
    """Finding both is the answer, so other descriptors may come and go meanwhile."""
    if LINUX:
        names = []
        for entry in Path(f"/proc/{runtime}/fd").iterdir():
            try:
                names.append(os.readlink(entry))
            except FileNotFoundError:
                continue  # closed since the folder was listed
    else:
        names = [row["name"] for row in macos_listed(runtime)]
    return {Path(name).parent for name in names if re.search(r"/(engine-bind|em)-[^/]+/\.copy-live\.lock$", name)}


def private_copies(data):
    """Everything in the folder: a file left behind counts as well as a folder."""
    copies = data / "provider-copies"
    return list(copies.iterdir()) if copies.exists() else []


class BoxObserver:
    """Watch one Home and check the box while one of its answers grows."""
    def __init__(self, child, data, engine_sha, provider_sha, roles=(ENGINE, PROVIDER), done=None):
        """`done` is a file this leaves once it has an answer, good or bad."""
        self.child, self.data, self.arguments = child, Path(data), (data, engine_sha, provider_sha, roles)
        self.done = done
        self.folders = set()
        self.receipt, self.error, self.stop = None, None, threading.Event()
        self.unread = NO_ANSWER
        self.thread = threading.Thread(target=self.watch, daemon=True)

    def watch(self):
        while not self.stop.wait(.05):
            try:
                self.receipt, self.folders = during_an_answer(self.data, lambda: (
                    check_box(self.child.pid, *self.arguments), socket_folders(self.child.pid)), given_up=self.stop.is_set)
                return self.finish()
            except NOT_SEEN as error:
                # No answer: look again. The last reason that says more than "no prompt" is kept.
                self.unread = reason(error) if reason(error) != NO_ANSWER else self.unread
            except BoxError as error:
                self.error = str(error)
                return self.finish()

    def finish(self):
        if self.done:
            Path(self.done).touch()

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stop.set()
        self.thread.join(60)

    def cleared(self):
        """After Home stopped: its engine and broker folders and private copies are gone."""
        return bool(self.folders) and not any(folder.exists() for folder in self.folders) and not private_copies(self.data)

    def result(self):
        if self.receipt:
            return {"status": "passed", "during_an_answer": True, **self.receipt}
        return {"status": "failed", "reason": self.error or self.unread}


# --- A disposable signed Home from built binaries ---------------------------

STAGE = "a15r-installed-journey.py"
PLATFORMS = {("Darwin", "arm64"): "darwin-arm64", ("Linux", "x86_64"): "linux-amd64",
             ("Linux", "aarch64"): "linux-arm64"}
OFFER = "model:engine-box"
WORKER = "elastos-component-worker"  # each app runs in one of its own
# Home's own page, and the app that asks the model, each from the folder that a release takes it from.
APPS = {"home": "capsules/home", "assistant": "capsules/assistant/sealed"}


def install_engine(archive, bundle, recipe):
    """Unpack the engine and write the v2 receipt that the Runtime verifies."""
    bundle.mkdir(parents=True)
    entries = []
    with tarfile.open(archive, "r:gz") as original:
        for member in original.getmembers():
            name = member.name.removeprefix("./").removeprefix(recipe["root"] + "/")
            if member.isdir() or name == member.name:
                continue
            require(".." not in Path(name).parts and not name.startswith("/"), "engine archive path is unsafe")
            source = original.extractfile(member)  # follows links inside the archive
            require(source is not None, "engine archive member is not a file")
            target = bundle / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(source.read())
            target.chmod(0o500 if member.mode & 0o111 else 0o400)
            entries.append({"path": name, "sha256": "sha256:" + sha256(target), "type": "file"})
    receipt = {"schema": "elastos.local-model-engine/v2", "version": recipe["root"].removeprefix("llama-"),
               "platform": recipe["platform"], "archive_sha256": "sha256:" + sha256(archive),
               "entries": sorted(entries, key=lambda row: row["path"])}
    (bundle / ".elastos-engine.json").write_text(json.dumps(receipt, sort_keys=True) + "\n")
    (bundle / ".elastos-engine.json").chmod(0o400)
    for folder in sorted((p for p in bundle.rglob("*") if p.is_dir()), reverse=True):
        folder.chmod(0o500)
    bundle.chmod(0o500)


def add_engine(data, archive, model, unpinned=False):
    """Install the engine with one model in an unsigned Home, as its owner's settings name them.

    Returns its components.json entry and what was installed."""
    helper = runpy.run_path(str(ROOT / "scripts" / STAGE))
    key_platform = PLATFORMS[(platform.system(), platform.machine())]
    recipes = json.loads((ROOT / "scripts/release-upstream-recipes.json").read_text())["recipes"]
    recipe = next(r for r in recipes if r["component"] == "llama-server" and r["platform"] == key_platform)
    pinned = recipe["source"]["checksum"] == "sha256:" + sha256(archive)
    require(pinned or unpinned, "the engine archive is not the pinned one")
    bundle = data / recipe["install_path"]
    install_engine(archive, bundle, recipe)
    engine = bundle / recipe["binary_path"]

    models = data / "engine-box-model"
    models.mkdir(mode=0o700)
    weight = models / "weights.gguf"
    shutil.copy2(model, weight)
    weight.chmod(0o400)
    (models / "box-neighbour").write_text("not the engine's\n")
    policy = {"concurrency_limit": 1, "input_bytes_limit": 32768, "inline_output_bytes_limit": 65536,
              "event_bytes_limit": 32768, "runtime_ms_limit": 120000, "retention_secs": 3600,
              "cancel_settlement_timeout_ms": 15000}
    offer = {"id": OFFER, "title": "Engine box", "operation": "text.generate", "enabled": True,
             "input_modalities": ["text/plain"], "output_modalities": ["text/plain"], "policy": policy,
             "adapter": {"kind": "local_llama_cpp_text",
                         "engine": {"path": os.path.realpath(engine), "sha256": "sha256:" + sha256(engine)},
                         "model": {"path": os.path.realpath(weight), "sha256": "sha256:" + sha256(weight)},
                         "settings": {"context_size": 4096, "parallel": 1, "threads": 4, "batch_threads": 4,
                                      "gpu_layers": 99 if not LINUX else 0, "health_timeout_ms": 120000,
                                      "shutdown_timeout_ms": 15000, "enable_thinking": False}}}
    root = data / "providers/model-provider"
    root.mkdir(parents=True, mode=0o700)
    (data / "providers").chmod(0o700)
    helper["write_bytes"](root / "config.json", helper["canonical"]({"offers": [offer]}), 0o600)
    (root / "secrets").mkdir(mode=0o700)
    helper["write_bytes"](root / "secrets/box-canary", b"secret-canary", 0o600)

    source = json.loads((ROOT / "components.json").read_text())["external"]["llama-server"]
    info = {key: recipe[key] for key in ("extract_path", "install_path", "binary_path")}
    info.update(checksum="sha256:" + sha256(archive), size=archive.stat().st_size)
    return ({**source, "version": recipe["root"].removeprefix("llama-"), "platforms": {key_platform: info}},
            {"engine_archive_pinned": pinned, "engine_sha256": sha256(engine), "model_sha256": sha256(weight)})


def plant_manifest(data):
    """After signing, someone with access to the Home folder changes the model provider's
    manifest. Home must refuse to start that provider. Returns how to undo the change."""
    planted = json.loads((ROOT / "capsules/model-provider/capsule.json").read_text())
    # A manifest in good form that allows one file more: only its content tells it from the signed one.
    planted["permissions"]["confinement"]["rights"][0]["rules"].append('(allow file-read* (literal "/etc/hosts"))')
    folder = data / "capsules" / PROVIDER
    rights = folder.stat().st_mode & 0o7777 if folder.is_dir() else None
    folder.mkdir(exist_ok=True)
    folder.chmod(0o755)
    path, aside = folder / "capsule.json", data.parent / f"{PROVIDER}-capsule.json"
    signed = path.is_file()
    if signed:
        path.rename(aside)  # the same file comes back, with its rights
    path.write_text(json.dumps(planted))

    def undo():
        path.unlink()
        if signed:
            aside.rename(path)
        if rights is None:
            folder.rmdir()
        else:
            folder.chmod(rights)
    return undo


def lay_out(source, place):
    """As a release packs it: a page whole, and a program with its manifest and its pictures."""
    card = json.loads((source / "capsule.json").read_text())
    if card.get("execution") != "component":
        shutil.copytree(source, place)
        return
    require((source / card["entrypoint"]).is_file(),
            f"{card['name']} is not built: run scripts/build-component-capsule.sh {source.relative_to(ROOT)}")
    place.mkdir(parents=True)
    for part in ("capsule.json", card["entrypoint"]):
        shutil.copy2(source / part, place / part)
    shutil.copytree(source / card["icon"], place / card["icon"])


def stage(arguments, home, data):
    helper = runpy.run_path(str(ROOT / "scripts" / STAGE))
    key_platform = PLATFORMS[(platform.system(), platform.machine())]
    data.mkdir(parents=True, mode=0o700)
    (data / "bin").mkdir()
    for name in ("elastos", WORKER, "localhost-provider", "did-provider", PROVIDER):
        shutil.copy2(arguments.binaries / name, data / "bin" / name)
        (data / "bin" / name).chmod(0o755)
    for app, folder in APPS.items():
        lay_out(ROOT / folder, data / "capsules" / app)
    (data / "capsules/did-provider").mkdir()
    shutil.copy2(ROOT / "capsules/did-provider/capsule.json", data / "capsules/did-provider/capsule.json")
    llama_server, installed = add_engine(data, arguments.engine, arguments.model, arguments.unpinned_engine)

    def component(name, provides=None):
        binary = data / "bin" / name
        # The name in the release gives the program its signed record.
        info = {"release_path": f"{name}-{key_platform}", "install_path": f"bin/{name}",
                "checksum": "sha256:" + sha256(binary),
                "size": binary.stat().st_size}
        entry = {"version": "0.1.0", "install_path": f"bin/{name}", "description": name, "platforms": {key_platform: info}}
        if provides:
            entry["provider_runtime"] = {"role": "provider", "substrate": "native", "provides": provides,
                                         "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider"}
        return entry

    external = {WORKER: component(WORKER), "localhost-provider": component("localhost-provider", "localhost://*"),
                "did-provider": component("did-provider", "localhost://did/*"),
                PROVIDER: component(PROVIDER, "localhost://model/*")}
    for app in APPS:
        external[app] = {"version": "0.1.0", "install_path": f"capsules/{app}", "description": app,
                         "platforms": {key_platform: {"install_path": f"capsules/{app}"}}}
    external["llama-server"] = llama_server
    manifest = data / "components.json"
    manifest.write_text(json.dumps({"schema": "elastos.components/v1", "external": external,
                                    "capsules": {}, "profiles": {}}, sort_keys=True) + "\n")

    # The fixture signer packages the apps, signs one release and forgets its key.
    signer = runpy.run_path(str(ROOT / "scripts/holder-canary-fixture.py"))
    records = signer["fixture_records_module"]()
    runtime, environment = data / "bin/elastos", helper["home_env"](home)
    environment["XDG_DATA_HOME"] = str(data.parent)
    built = arguments.binaries / "bundle-cid"
    bundle_cid = records.stage_bundle_helper(built) if built.is_file() else None
    signer["sign_install"](home, data, runtime, lambda _: environment, freeze_installed=True, bundle_cid_bin=bundle_cid)
    version = helper["run"]([str(runtime), "--version"], environment, home).decode().strip().removeprefix("elastos ")
    private_port = 'carrier_bind_addr = "127.0.0.1:0"\n'
    (data / "config.toml").write_text(private_port)
    tail = data.relative_to(home)
    for label in ("home", "identity", "chat"):
        child = data / "managed-runtimes" / label / "home" / tail
        child.mkdir(parents=True)
        (child / "config.toml").write_text(private_port)
    return environment, installed["engine_sha256"], {**installed, "version": version, "runtime_sha256": sha256(runtime),
                                                     "model_provider_sha256": sha256(data / "bin" / PROVIDER)}


# --- The owner's own route to a reply ---------------------------------------

def b64(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


class Home:
    def __init__(self, data, environment, log, wrapper=()):
        self.port = runpy.run_path(str(Path(__file__).with_name("fixture_port.py")))["own_port"]()
        self.origin, self.cookies, self.token = f"http://localhost:{self.port}", {}, None
        self.data, self.environment, self.log, self.wrapper = data, environment, log, wrapper
        self.child = None

    def start(self):
        with open(self.log, "ab") as log:
            self.child = subprocess.Popen([*self.wrapper, str(self.data / "bin/elastos"), "gateway", "--addr",
                                           f"127.0.0.1:{self.port}"], env=self.environment, cwd=self.data,
                                          stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            require(self.child.poll() is None, "Home stopped while starting")
            try:
                if self.call("GET", "/healthz")[0] == 200:
                    return
            except OSError:
                pass
            time.sleep(.3)
        raise Unsure("Home did not become healthy")

    def call(self, method, path, body=None, token=None):
        app = path.startswith("/api/provider/")
        headers = {"origin": "null"} if app else {
            "origin": self.origin, "sec-fetch-site": "same-origin", "referer": self.origin + "/home/"}
        if token:
            headers["x-elastos-home-token"] = token
        if self.cookies and not app:
            headers["cookie"] = "; ".join(f"{name}={value}" for name, value in self.cookies.items())
        if body is not None:
            headers["content-type"], body = "application/json", json.dumps(body).encode()
        request = urllib.request.Request(self.origin + path, method=method, headers=headers, data=body)
        try:
            reply = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=150)
        except urllib.error.HTTPError as error:
            reply = error
        for cookie in reply.headers.get_all("set-cookie") or []:
            name, _, value = cookie.split(";")[0].partition("=")
            self.cookies[name] = value
        text = reply.read()
        try:
            return reply.status, json.loads(text or b"null")
        except ValueError:
            return reply.status, text.decode(errors="replace")

    def enroll(self):
        """Create the owner's passkey. The key pair is this throwaway Home's."""
        intent = {"purpose": "create", "public_name": "Engine Box"}
        status, begun = self.call("POST", "/api/auth/passkey/register/begin", {"intent": intent})
        require(status == 200, f"passkey setup was refused with {status}: {begun}")
        options = begun["options"]["publicKey"]
        # The public half of P-256's generator is a valid key; nothing signs with it.
        x = bytes.fromhex("6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296")
        y = bytes.fromhex("4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5")
        credential = os.urandom(16)
        key = b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20" + x + b"\x22\x58\x20" + y
        record = (hashlib.sha256(options["rp"]["id"].encode()).digest() + b"\x45" + bytes(4) + bytes(16)
                  + struct.pack(">H", len(credential)) + credential + key)
        attestation = (b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58" + bytes([len(record)]) + record)
        client = json.dumps({"type": "webauthn.create", "challenge": options["challenge"], "origin": self.origin}).encode()
        status, done = self.call("POST", "/api/auth/passkey/register/complete", {
            "ceremony_id": begun["ceremony_id"], "intent": intent,
            "response": {"id": b64(credential), "rawId": b64(credential), "type": "public-key",
                         "response": {"clientDataJson": b64(client), "attestationObject": b64(attestation)}}})
        require(status == 200 and done.get("home_token"), f"passkey setup did not finish: {status}: {done}")
        status, launched = self.call("POST", "/api/apps/home/launch", {"target": "assistant"}, done["home_token"])
        # Home draws Assistant itself, so its right to ask has no address around it.
        self.token = launched.get("app_token") if isinstance(launched, dict) else None
        require(status == 200 and self.token, f"Assistant did not open: {status}: {launched}")

    @staticmethod
    def request():
        return f"model-v1:{int(time.time() * 1000)}:{uuid.uuid4()}"

    def model(self, operation, body):
        return self.call("POST", f"/api/provider/model/{operation}", body, self.token)

    def send(self, prompt, tokens=1024):
        body = {"offer_id": OFFER, "operation": "text.generate",
                "request_id": self.request(),
                "input": {"schema": "elastos.model.input.text/v1", "prompt": prompt, "max_output_tokens": tokens}}
        status, created = self.model("runs_create", body)
        require(status == 200 and created.get("status") == "ok", f"the prompt was refused with {status}: {created}")
        return created["data"]["run_id"]

    def state(self, run):
        """The run's terminal record, or None while it is going on."""
        status, reply = self.model("runs_get", {"run_id": run, "request_id": self.request()})
        require(status == 200 and reply.get("status") == "ok", f"the run cannot be read: {status}: {reply}")
        return reply["data"].get("terminal")

    def finish(self, run, timeout=REPLY_SECONDS):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            terminal = self.state(run)
            if terminal:
                return terminal
            time.sleep(.2)
        raise Unsure("the reply did not finish")


def is_static(path):
    """A static ELF names no program interpreter (PT_INTERP, type 3)."""
    data = Path(path).read_bytes()
    if data[:5] != b"\x7fELF\x02":
        return False
    offset, size, count = struct.unpack_from("<Q", data, 32)[0], *struct.unpack_from("<HH", data, 54)
    return all(struct.unpack_from("<I", data, offset + index * size)[0] != 3 for index in range(count))


def alive(pid, birth):
    try:
        return identity(pid)["start"] == birth
    except ENDED:
        return False


def wait_until(condition, message):
    """`message` says what is wrong if the condition stays false. A look that failed is not "false"."""
    deadline = time.monotonic() + PATIENCE
    while True:
        unseen = None
        try:
            if condition():
                return
        except NOT_SEEN as error:
            unseen = error
        if time.monotonic() > deadline:
            raise Unsure(reason(unseen)) if unseen else BoxError(message)
        time.sleep(.1)


def engine_processes(data):
    """Any engine of this Home, boxed or not, by the bundle or private copy it runs."""
    data = Path(os.path.realpath(data))
    output = subprocess.check_output(["ps", "-axwwo", "pid=,command="], text=True, errors="replace", timeout=10)
    rows = dict(line.split(None, 1) for line in output.splitlines() if len(line.split(None, 1)) == 2)
    require(str(os.getpid()) in rows, "the process list is incomplete", Unsure)
    return [line for line in rows.values()
            if "engine.sock" in line and str(data) in line or line.startswith(str(data / "libexec"))]


PROMPTS = 8


def reply_text(terminal):
    """The completed reply's own words, by the rule the Assistant uses."""
    output = terminal.get("output")
    require(terminal.get("status") == "completed", f"the reply did not complete: {terminal}")
    text = output.get("text") if isinstance(output, dict) and output.get("schema") == "elastos.model.output.text/v1" else ""
    require(isinstance(text, str) and text.strip(), "the reply is empty")
    return text.strip()


# A fast engine must still be at work when the box was read.
LONG_PROMPT = "Write a very long and detailed novel about a lighthouse keeper. Begin with chapter one and keep writing."


def answer(server, engine_sha, provider_sha):
    """Check the box while an answer grows, and again on the idle engine.

    A fast answer can end before the box was read; then the next one is watched.
    """
    def read():
        return check_box(server.child.pid, server.data, engine_sha, provider_sha, complete=True)
    receipt, why = None, NO_ANSWER
    for attempt in range(1, PROMPTS + 1):
        run, deadline = server.send(LONG_PROMPT), time.monotonic() + REPLY_SECONDS
        while receipt is None and time.monotonic() < deadline and server.state(run) is None:
            try:
                receipt = during_an_answer(server.data, read, run, lambda: (
                    time.monotonic() > deadline or server.child.poll() is not None))
            except NOT_SEEN as error:
                why = reason(error) if reason(error) != NO_ANSWER else why
        text = reply_text(server.finish(run))
        if receipt:
            break
    require(receipt, "the box was not read while an answer grew: " + why, Unsure)
    idle = look(read)
    return {**receipt, "prompts": attempt, "idle": idle, "reply_characters": len(text), "counts": total([receipt, idle])}


def first_word(server):
    """Seconds from a sent prompt to its first word. The answer is read to its end."""
    sent = time.monotonic()
    run = server.send(LONG_PROMPT)
    while time.monotonic() < sent + REPLY_SECONDS:
        if answers(server.data).get(run, (True, 0))[1]:
            seconds = round(time.monotonic() - sent, 2)
            reply_text(server.finish(run))
            return seconds
        require(server.state(run) is None, "the prompt ended without a word")
        time.sleep(.02)
    raise Unsure("no word came")


KEPT_FACTS = dict.fromkeys({"nothing was kept before the first engine ended", "the first start had no folder",
                            "one start's folder went away with its engine", "the kept code did not change"}, ABSENT)


def kept_graphics(server, engine_sha, provider_sha):
    """macOS: after the idle release Runtime keeps the engine's compiled graphics code, and the next starts use copies."""
    def kept():
        return {entry.name: sha256(entry) for entry in (server.data / "engine-graphics").glob("*")}

    def engine():
        return find_boxed(server.child.pid, engine_sha, provider_sha)[0][ENGINE]

    def released(pid):
        deadline = time.monotonic() + 90  # the provider lets an unused engine go after a minute
        while alive(*pid):
            require(time.monotonic() < deadline, "the unused engine was not released", Unsure)
            time.sleep(.2)
    facts, seconds = {}, []
    require(not kept(), "graphics code was kept before an engine ended")
    facts["nothing was kept before the first engine ended"] = GONE
    pid = look(engine)
    require(graphics_folder(macos_ps_environment(pid)) is None, "the first start had kept graphics code")
    facts["the first start had no folder"] = GONE
    released((pid, identity(pid)["start"]))
    deadline = time.monotonic() + 120
    while not any(re.fullmatch("[0-9a-f]{64}-[0-9a-f]{64}", name) for name in kept()):
        require(time.monotonic() < deadline, "no graphics code was kept")
        time.sleep(.5)
    before, folders = kept(), set()
    for _ in range(2):
        seconds.append(first_word(server))
        pid = look(engine)
        folder = graphics_folder(macos_ps_environment(pid))
        require(folder and folder.is_dir() and folder not in folders, "a later start had no fresh folder")
        folders.add(folder)
        receipt = answer(server, engine_sha, provider_sha)
        require(receipt[ENGINE]["kept_graphics_code"], "the checked engine had no folder")
        released((pid, identity(pid)["start"]))
        wait_until(lambda: not folder.parent.exists(), "a start's folder outlived its engine")
    facts["one start's folder went away with its engine"] = GONE
    require(kept() == before, "a start changed the kept graphics code")
    facts["the kept code did not change"] = GONE
    own = tally(facts, KEPT_FACTS)
    return {**receipt, **own, "counts": total([receipt, own]), "first_word_seconds": seconds}


@contextlib.contextmanager
def other_home_folder(live):
    """A socket folder as another Home leaves it: the Runtime's own name, modes and lock."""
    alphabet = string.ascii_letters + string.digits
    folder = Path("/tmp").resolve() / ("engine-bind-" + "".join(secrets.choice(alphabet) for _ in range(6)))
    folder.mkdir(mode=0o700)
    lock_path = folder / ".copy-live.lock"
    try:
        with open(lock_path, "xb") as lock:
            os.fchmod(lock.fileno(), 0o600)
            if live:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield folder
    finally:
        lock_path.unlink(missing_ok=True)
        with contextlib.suppress(FileNotFoundError):
            folder.rmdir()


ALL_ENDED = "engine, provider and any watcher ended"
RECOVERY_FACTS = dict.fromkeys({ALL_ENDED, "the killed Runtime left its folders", "the next start cleared them",
                  "a dead Home's folder was cleared", "a live Home's folder was kept"}, ABSENT)


def loaded(server, engine_sha, provider_sha):
    """The live engine and provider, on macOS their watchers too, with their births, and the two socket folders."""
    found = find_boxed(server.child.pid, engine_sha, provider_sha)[0]
    pids, folders = set(found.values()), set(socket_folders(server.child.pid))
    if not LINUX:
        # The engine's own graphics folder, if this start had one, has to go the same way.
        code = graphics_folder(macos_ps_environment(found[ENGINE]))
        folders |= {code.parent} if code else set()
        pids |= {macos_stat(pid)["parent"] for pid in pids}
        require(len(pids) == 4 and server.child.pid not in pids, "the two watchers were not seen", Unsure)
    return {pid: identity(pid)["start"] for pid in pids}, folders


def kill_and_recover(server, engine_sha, provider_sha):
    """SIGKILL the Runtime: its children end, and the next start clears up."""
    births, folders = look(lambda: loaded(server, engine_sha, provider_sha))
    facts = {}
    # The dead twin differs only by its lock. Its removal shows that the live one
    # was considered and kept, not skipped for its name or mode.
    with other_home_folder(live=True) as live, other_home_folder(live=False) as dead:
        server.child.kill()
        server.child.wait(PATIENCE)
        wait_until(lambda: not any(alive(pid, start) for pid, start in births.items()),
                   "the engine, the provider or a watcher outlived a killed Runtime")
        facts[ALL_ENDED] = GONE
        if not all(folder.is_dir() for folder in folders):
            # This Home is down, so nobody but another Home can have taken the dead twin away as well.
            for _ in range(20):
                require(dead.exists(), "another Home cleaned up first, repeat", Unsure)
                time.sleep(.1)
            raise Unsure("the killed Runtime left no folder, so recovery proves nothing")
        facts["the killed Runtime left its folders"] = GONE
        server.start()
        wait_until(lambda: not any(folder.exists() for folder in folders),
                   "the next start left a dead Runtime's socket folder")
        facts["the next start cleared them"] = GONE
        wait_until(lambda: not dead.exists(), "the next start left another dead Home's socket folder")
        facts["a dead Home's folder was cleared"] = GONE
        require((live / ".copy-live.lock").is_file(), "the next start removed a live Home's socket folder")
        facts["a live Home's folder was kept"] = GONE
    return tally(facts, RECOVERY_FACTS)


STOP_FACTS = dict.fromkeys({"no engine is left", "no private copy is left"}, ABSENT)
LOADED_STOP_FACTS = {**STOP_FACTS, "engine and provider were loaded": RUNNING, "a private copy was in use": RUNNING,
                     ALL_ENDED: ABSENT, "both socket folders are gone": ABSENT}


def stop_clean(server, engine_sha, provider_sha, with_engine=True):
    """Stop Home as its owner does. `with_engine`: first see all that must be gone afterwards."""
    facts = {}
    if with_engine:
        births, folders = look(lambda: loaded(server, engine_sha, provider_sha))
        # The same looks that find nothing later must find something now.
        look(lambda: require(engine_processes(server.data), "the loaded engine is not in the process list", Unsure))
        facts["engine and provider were loaded"] = RIGHT
        look(lambda: require(private_copies(server.data), "the private copy in use was not found", Unsure))
        facts["a private copy was in use"] = RIGHT
    server.child.terminate()
    server.child.wait(PATIENCE + 10)
    if with_engine:
        wait_until(lambda: not any(alive(pid, start) for pid, start in births.items()),
                   "the engine, the provider or a watcher outlived Home")
        facts[ALL_ENDED] = GONE
        require(not any(folder.exists() for folder in folders), "Home left a private socket folder")
        facts["both socket folders are gone"] = GONE
    wait_until(lambda: not engine_processes(server.data), "an engine outlived Home")
    facts["no engine is left"] = GONE
    require(not private_copies(server.data), "Home left a private copy")
    facts["no private copy is left"] = GONE
    return tally(facts, LOADED_STOP_FACTS if with_engine else STOP_FACTS)


class EngineWatch(threading.Thread):
    """Look for an engine without a pause, and keep when each look was."""
    def __init__(self, data):
        super().__init__(daemon=True)
        self.data, self.looks, self.error, self.stop = data, [], None, threading.Event()

    def run(self):
        while not self.stop.is_set():
            began = time.monotonic()
            try:
                require(not engine_processes(self.data), "an engine ran without a private namespace")
            except NOT_SEEN:
                continue  # it does not count as a look
            except BoxError as error:
                self.error = error
                return
            self.looks.append((began, time.monotonic()))

    def saw(self, after, before=float("inf")):
        if self.error:
            raise self.error
        return any(began >= after and ended <= before for began, ended in list(self.looks))


REFUSAL_FACTS = dict.fromkeys({"no engine before the prompt", "no engine while Home answered", "no engine after the refusal",
                 "the prompt failed", "the refusal names the cause", "Home goes on"}, ABSENT)


def refuse_without_namespaces(server):
    """Home works, the local model refuses by name, and no engine ever runs."""
    server.start()
    server.enroll()
    facts = {}
    for _ in range(PROMPTS):  # a refusal can come before one look at the process list has ended
        watch, began = EngineWatch(server.data), time.monotonic()
        watch.start()
        try:
            look(lambda: require(watch.saw(began), "the process list was not read before the prompt", Unsure))
            facts["no engine before the prompt"] = GONE
            sent = time.monotonic()
            terminal = server.finish(server.send("Hello"))
            ended = time.monotonic()
            look(lambda: require(watch.saw(ended), "the process list was not read after the refusal", Unsure))
            facts["no engine after the refusal"] = GONE
        finally:
            watch.stop.set()
            watch.join(20)
        require(terminal.get("status") == "failed", "a prompt was answered without a private namespace")
        facts["the prompt failed"] = GONE
        require("namespaces" in json.dumps(terminal), f"the refusal does not name the cause: {terminal}")
        facts["the refusal names the cause"] = GONE
        if watch.saw(sent, ended):
            facts["no engine while Home answered"] = GONE
            break
    require(server.call("GET", "/healthz")[0] == 200, "the refusal stopped Home")
    facts["Home goes on"] = GONE
    return {**tally(facts, REFUSAL_FACTS), "looks": len(watch.looks), "names_apparmor": "AppArmor" in json.dumps(terminal),
            "terminal": terminal}


# Ubuntu's own profile for a program it does not trust with namespaces. The
# machine setting moves programs into it; aa-exec does so for this Home alone.
STOCK_PROFILE = ("aa-exec", "-p", "unprivileged_userns", "--")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binaries", type=Path, required=True, help="folder with the built release binaries")
    parser.add_argument("--engine", type=Path, required=True, help="llama-server archive already on this machine")
    parser.add_argument("--unpinned-engine", action="store_true", help="accept another build of the pinned version")
    parser.add_argument("--model", type=Path, required=True, help="GGUF file already on this machine")
    parser.add_argument("--home", type=Path, required=True, help="new folder for the throwaway Home; keep the path short")
    parser.add_argument("--no-namespaces", choices=("profile", "machine"), help="Ubuntu: prove the refusal instead, "
                        "for this Home under the stock AppArmor profile, or as this machine's setting already refuses")
    parser.add_argument("--require-static", action="store_true", help="the Runtime and provider must be static binaries")
    parser.add_argument("--remove-home", action="store_true", help="delete the throwaway Home this run created; the "
                        "default keeps it, so a shared machine loses nothing to a wrong path")
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args()
    # Home refuses installed files that a group may write, as it should.
    os.umask(0o022)
    home = arguments.home.absolute()
    home.mkdir(mode=0o700)
    home = home.resolve()
    scratch = home / "t"
    scratch.mkdir(mode=0o700)
    require(len(str(scratch)) < 70, "the throwaway Home path is too long for a Unix socket")
    data = home / (".local/share/elastos" if LINUX else "Library/Application Support/elastos")
    record = {"schema": "elastos.installed-engine-box/v1", "platform": platform.platform(), "status": "failed",
              "machine": platform.machine(), "started_at": int(time.time())}
    server = None
    try:
        environment, engine_sha, record["installed"] = stage(arguments, home, data)
        record["installed"]["static"] = all(is_static(data / "bin" / name) for name in ("elastos", PROVIDER))
        require(record["installed"]["static"] or not arguments.require_static, "the release binaries are not static")
        environment["TMPDIR"] = str(scratch)
        # Two things the engine must never see, set on the Runtime itself.
        environment.update(ELASTOS_BOX_CANARY="secret-canary", OPENAI_API_KEY="secret-canary")
        wrapper = STOCK_PROFILE if arguments.no_namespaces == "profile" else ()
        server = Home(data, environment, home / "home.private.log", wrapper)
        provider_sha = record["installed"]["model_provider_sha256"]
        if arguments.no_namespaces:
            record["refusal"] = refuse_without_namespaces(server)
            require(arguments.no_namespaces == "profile" or record["refusal"]["names_apparmor"],
                    "the refusal does not name AppArmor")
        else:
            server.start()
            server.enroll()
            record["first_word_seconds"] = first_word(server)
            record["box"] = answer(server, engine_sha, provider_sha)
            if not LINUX:
                record["kept_graphics"] = kept_graphics(server, engine_sha, provider_sha)
                record["box_with_kept_graphics"] = answer(server, engine_sha, provider_sha)
            # The second start also asks the model provider for timings, as the installed journey does.
            environment[TIMING] = "1"
            record["killed_runtime"] = kill_and_recover(server, engine_sha, provider_sha)
            record["box_after_restart"] = answer(server, engine_sha, provider_sha)
        record["stopped"] = stop_clean(server, engine_sha, provider_sha, not arguments.no_namespaces)
        require(not list(scratch.glob("em-*")), "Home left a broker socket folder")
        stages = [record[name] for name in (("refusal", "stopped") if arguments.no_namespaces else
                                            ("box", *(() if LINUX else ("kept_graphics", "box_with_kept_graphics")),
                                             "killed_runtime", "box_after_restart", "stopped"))]
        record["counts"] = total(stages)
        record["summary"] = summary(record["counts"])
        record["status"] = "passed"
    except (BoxError, *NOT_SEEN) as error:
        record["reason"] = reason(error)
    finally:
        if server and server.child and server.child.poll() is None:
            os.killpg(server.child.pid, signal.SIGKILL)
            server.child.wait(20)
        # Before the folder goes: a folder that cannot be deleted takes no result with it.
        arguments.out.write_text(json.dumps(record, indent=2) + "\n")
        if arguments.remove_home:
            # mkdir above refuses an existing folder, so this one is ours. The
            # installed engine folders are read-only.
            for folder, _, _ in os.walk(home):
                os.chmod(folder, 0o700)
            shutil.rmtree(home)
        print(json.dumps(record, indent=2))
        if home.exists():
            print(f"The throwaway Home stays in {home}", file=sys.stderr)
    return 0 if record["status"] == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
