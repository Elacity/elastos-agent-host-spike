#!/usr/bin/env python3
"""Run journeys against this job's installed Home; save only public proof."""
import argparse
import base64
import errno
from contextlib import ExitStack, contextmanager
import importlib.util
import hashlib
import itertools
import json
import os
import platform as host_platform
import re
import runpy
import select
import secrets
import signal
import shutil
import socket
import stat
import subprocess
import sys
import threading
import tempfile
import time
import traceback
import urllib.request
from pathlib import Path
from typing import NamedTuple

TIMING = runpy.run_path(str(Path(__file__).with_name("ci-installed-model-timing.py")))
UPSTREAM = runpy.run_path(str(Path(__file__).with_name("release-upstream-input.py")))
DISK_RESERVE_BYTES = 2 * 1024 ** 3
REPO_ROOT = Path(__file__).resolve().parents[1]
_REAL_POPEN = subprocess.Popen
MAX_INSTALL_RECEIPT_BYTES = 256 * 1024
MAX_CAPSULE_RECEIPT_BYTES = 16 * 1024 * 1024
CAPSULE_RECEIPT_SCHEMA = "elastos.source-home.managed-capsules/v1"
WASM_MAGIC = b"\x00asm"
# Helper links a real Home may hold in bin/. Any other link is refused.
IDLE_HELPER_LINKS = frozenset({
    "node", "python3", "debugfs", "turnserver", "crosvm", "vmlinux", "initrd",
    "llama-server",
})
# Native providers and Browser helpers that setup-source-home.sh installs beside
# the Home profile. A missing extra is allowed; an unclassified extra is not.
SOURCE_HOME_EXTRA_NATIVE = (
    "content-block-graph-provider",
    "custody-provider",
    "protected-content-protect-provider",
    "media-provider",
    "protected-content-decrypt-provider",
    "operator-drive-adapter",
    "availability-provider",
    "tunnel-provider",
)
SOURCE_HOME_BROWSER_BIN = (
    "browser-vm-engine-supervisor",
    "browser-vm-engine-supervisor.mjs",
    "browser-vm-control-service",
    "browser-vm-control-service.mjs",
    "browser-vm-remote-vz-launcher",
    "browser-vm-remote-vz-launcher.mjs",
    "browser-vm-local-crosvm-launcher",
    "browser-vm-local-crosvm-launcher.mjs",
    "browser-vm-prepare-rootfs-pool",
    "browser-vm-prepare-rootfs-pool.mjs",
)
SOURCE_HOME_APP_CAPSULES = (
    "home-cli", "home-gui", "home", "system", "services", "people", "browser",
    "documents", "library", "creator", "custody", "elacity-player", "elacity-reader",
    "marketplace", "archive-manager", "inbox", "assistant", "wallet",
    "wallet-metamask", "wallet-unisat", "wallet-walletconnect", "gba-emulator",
    "gba-ucity", "gba-nonogram", "chat-room",
)
CLASSIFIED_BIN_NAMES = frozenset(
    SOURCE_HOME_EXTRA_NATIVE + SOURCE_HOME_BROWSER_BIN + tuple(IDLE_HELPER_LINKS) + (
        "elastos", "shell", "kubo", "browser-vz-engine-supervisor", "llama-server",
    )
)


def bounded_text(path, limit=16384):
    with Path(path).open("rb") as source:
        value = source.read(limit + 1)
    if len(value) > limit:
        raise RuntimeError("finite journey observation exceeds its bound")
    return value.decode("utf-8")


def private_json(path, value=None):
    """Private, bounded one-owner control files; upload only the public receipt."""
    path = Path(path)
    if value is not None:
        encoded = json.dumps(value).encode()
        if len(encoded) > 65536:
            raise RuntimeError("finite journey control exceeds its bound")
        temporary = path.with_name(path.name + ".next")
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "wb") as output:
            output.write(encoded)
        os.replace(temporary, path)
        return value
    for _ in range(4):
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
        with os.fdopen(fd, "rb") as source:
            metadata = os.fstat(source.fileno())
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid() or metadata.st_mode & 0o777 != 0o600:
                raise RuntimeError("finite journey control ownership differs")
            # Atomic replacement unlinks the opened inode; read the current file.
            if metadata.st_nlink == 0:
                continue
            if metadata.st_nlink != 1:
                raise RuntimeError("finite journey control ownership differs")
            encoded = source.read(65537)
            break
    else:
        raise RuntimeError("finite journey control ownership differs")
    if len(encoded) > 65536:
        raise RuntimeError("finite journey control exceeds its bound")
    try:
        text = encoded.decode("utf-8")
    except UnicodeError as error:
        raise RuntimeError("finite journey control is unreadable") from error
    measure = perf_module()
    try:
        return measure["strict_json_loads"](text, "finite journey control")
    except measure["MeasurementError"] as error:
        raise RuntimeError("finite journey control is unreadable") from error


class NoPrivateJson:
    """No control file is waiting at this path."""


NO_PRIVATE_JSON = NoPrivateJson()


def take_private_json(path):
    """Consume a validated request object before its writer can submit the next one."""
    try:
        value = private_json(path)
    except FileNotFoundError:
        return NO_PRIVATE_JSON
    if not isinstance(value, dict):
        raise RuntimeError("finite journey control must be an object")
    os.unlink(path)
    return value


def handle_two_home_request(control, last, actions, entered, prove):
    value = take_private_json(control / "request.json")
    if value is NO_PRIVATE_JSON:
        return last
    assert (isinstance(value, dict) and set(value) == {"id", "action"}
            and type(value["id"]) is int and value["id"] == last + 1
            and value["action"] in actions)
    reply = actions[value["action"]]() or {}
    # The browser exchanges messages after the Homes have their peers back.
    if value["action"] in entered:
        prove(entered[value["action"]])
    private_json(control / "response.json", {"id": value["id"], "status": "passed", **reply})
    return value["id"]


# Error type names that may leave the runner. Any other type name (a class a
# library or a test made) is saved as "redacted".
PUBLIC_ERROR_TYPES = {
    RuntimeError: "RuntimeError", OSError: "OSError", FileNotFoundError: "FileNotFoundError",
    PermissionError: "PermissionError", ProcessLookupError: "ProcessLookupError",
    ValueError: "ValueError", KeyError: "KeyError", TypeError: "TypeError",
    AttributeError: "AttributeError", UnicodeDecodeError: "UnicodeDecodeError",
    json.JSONDecodeError: "JSONDecodeError", subprocess.SubprocessError: "SubprocessError",
    subprocess.CalledProcessError: "CalledProcessError", subprocess.TimeoutExpired: "TimeoutExpired",
}


# A kept last path part must look like a harness file (request.json,
# memory.events). Any other last part can be a user, device or key name.
KEPT_PATH_SUFFIXES = {"json", "log", "txt", "events", "max", "current", "peak", "stat", "status",
                      "service", "sock", "lock", "pid", "bin", "data", "gguf", "car", "toml", "mjs", "py", "sh"}
SECRET_NAME = r"[A-Za-z0-9_.-]*(?:token|secret|passw(?:or)?d|passphrase|api[_-]?key|private[_-]?key|credential|cookie|session|signature|auth)[A-Za-z0-9_.-]*"
# A path runs until a mark that ends a path in an error message: a quote,
# a bracket, a comma, a semicolon, a pipe, a line end, or a colon followed by
# a space or the end ("open /a b/c: denied"). Spaces inside the path stay in
# it, so a folder name with a space is redacted whole ("/Volumes/Backup Disk").
# A path that is not quoted or followed by such a mark takes the rest of the
# text with it: losing words is better than leaking a folder name.
PATH_STOP = "\\r\\n'\"`,;()\\[\\]{}<>|"
PATH_TAIL = rf"(?:[^{PATH_STOP}\s:]|:(?!\s|$)|[ \t]+(?=[^{PATH_STOP}\s:]|:(?!\s|$)))*"
PATH_START = "|".join((
    r"\bfile:/+",
    r"(?<!\S)~[A-Za-z0-9._-]*/",
    # Windows network and device paths: \\server\share, \\?\C:\..., \\.\pipe\...
    r"(?<![\w\\])\\\\(?=[^\s\\])",
    # A network path written with slashes (//server/share). A URL's "//" follows a colon.
    r"(?<![\w.:/\\-])//(?=[^/\s])",
    # A drive path with either slash (C:\Program Files, C:/Users).
    r"\b[A-Za-z]:[\\/]",
    r"(?<![\w.~<>/\\-])/(?![/\s])",
))
# The user part of a URL (scheme://user:password@host) is a credential.
URL_USERINFO = re.compile(r"\b([A-Za-z][A-Za-z0-9+.-]*://)[^\s/?#'\"`<>]*@")
# The value of a secret-named key. The key may be bare, quoted or
# JSON-escaped (token=x, "token": "x", 'password': 'p', \"token\":\"x\").
# A quoted value ends at the same quote with no backslash before it, so an
# escaped quote inside it stays redacted; with no closing quote the value
# takes the rest of the line. A bare value ends at a space, a quote, a comma,
# a semicolon or a closing bracket.
SECRET_VALUE = re.compile(
    rf"""\b({SECRET_NAME})(\\*["']?\s*[=:]\s*)"""
    r"""(?:(\\*["'])(?:.*?(?<!\\)\3|.*)|(?!(?:Bearer|Basic|Token)\s)[^\s'"`,;}\]]+)""", re.I)
REDACTIONS = (
    # Credentials after an auth scheme or a secret-named key (token=..., password: ...).
    (re.compile(r"\b(Bearer|Basic|Token)\s+(?![=:])[^\s'\",;]+", re.I), r"\1 <redacted>"),
    (SECRET_VALUE, lambda found: found[1] + found[2] + ((found[3] or "") + "<redacted>" + (found[3] or ""))),
    # A DID names a key, so a person or a device: keep only its method.
    (re.compile(r"\bdid:([a-z0-9]+):[^\s'\",;]+"), r"did:\1:<redacted>"),
    # Long hex, base64 or base58 runs: digests, keys, tokens, CIDs, unit and session ids.
    (re.compile(r"(?<![A-Za-z0-9+/=_-])(?=[A-Za-z0-9+/=_-]*[0-9])(?=[A-Za-z0-9+/=_-]*[A-Za-z])[A-Za-z0-9+/=_-]{20,}"),
     "<redacted>"),
)


def redacted_path(path):
    name = re.split(r"[/\\]", path.rstrip("/\\"))[-1]
    found = re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]{0,63}\.([A-Za-z0-9]{1,8})", name)
    return "<path>/" + name if found and found[1].lower() in KEPT_PATH_SUFFIXES else "<path>"


def redact(text, roots=()):
    """Remove local paths, home folders and token-like values from text that
    leaves the runner (receipts and CI log lines)."""
    known = set()
    for root in (*roots, os.environ.get("HOME")):
        if root:
            known.update({str(root), os.path.realpath(root)})
    try:
        known.add(str(Path.home()))
    except (KeyError, RuntimeError):
        pass
    text = URL_USERINFO.sub(r"\1<redacted>@", text)
    # Known roots first and longest first: a home or data folder may hold a space.
    for root in sorted((root.rstrip("/") for root in known if len(root.rstrip("/")) > 1), key=len, reverse=True):
        text = re.sub(re.escape(root) + rf"(?![^/\\{PATH_STOP}\s:]){PATH_TAIL}", lambda found: redacted_path(found[0]), text)
    text = re.sub(rf"(?:{PATH_START}){PATH_TAIL}", lambda found: redacted_path(found[0]), text)
    for pattern, replacement in REDACTIONS:
        text = pattern.sub(replacement, text)
    return text


def observer_failure(phase, error, roots=(), limit=480):
    """Public cause of a repair control failure. The harness writes these
    messages and no observer reads the private Runtime log; the text is still
    redacted, because an OSError names local paths. The finite observer uses
    the stricter fixed-message list below instead."""
    message = redact(" ".join(str(error).split()), roots)
    if len(message) > limit:
        message = message[:limit] + "..."
    return {"phase": phase, "type": PUBLIC_ERROR_TYPES.get(type(error), "redacted"), "message": message}


# Only fixed harness messages can leave the isolated Home. Other exception
# details can contain paths, keys or Runtime text and use one redacted message.
FINITE_OBSERVER_MESSAGES = frozenset({
    'finite journey Runtime left its unit',
    'finite journey actual Runtime identity differs',
    'finite journey cgroup membership is invalid',
    'finite journey child UID differs',
    'finite journey child escaped its finite unit',
    'finite journey child executable is outside installed artifacts',
    'finite journey control exceeds its bound',
    'finite journey control ownership differs',
    'finite journey control must be an object',
    'finite journey engine group exit is unconfirmed',
    'finite journey observed retired guard process',
    'finite journey engine parent differs',
    'finite journey engine artifact binding differs',
    'finite journey model-provider owns a child process',
    'finite journey engine stage deadline',
    'finite journey engine stage interrupted',
    'finite journey idle engine closed early',
    'finite journey kernel limits changed',
    'finite journey kernel limits differ',
    'finite journey live child identity is unavailable',
    'finite journey live child left its unit census',
    'finite journey live child observation is unavailable',
    'finite journey memory events are invalid',
    'finite journey memory events are unavailable',
    'finite journey memory exceeded its kernel boundary',
    'finite journey memory metric exceeds its bound',
    'finite journey observation exceeds its bound',
    'finite journey observed a second local engine',
    'finite journey observed an OOM event',
    'finite journey observed process bound exceeded',
    'finite journey observer deadline',
    'finite journey observer, holder or browser entered the unit',
    'finite journey outside process identity is unavailable',
    'finite journey process census differs',
    'finite journey process changed during pidfd binding',
    'finite journey process wait is unavailable',
    'finite journey process exit is unavailable',
    'finite journey process identity changed',
    'finite journey process identity is unavailable',
    'finite journey required ancestor memory bound differs',
    'finite journey requires runner UID and a 1 or 4 GiB budget',
    'finite journey requires visible cgroup v2 membership',
    'finite journey selected engine is unavailable',
    'finite journey service binding differs',
    'finite journey service observation exceeds its bound',
    'finite journey stage binding differs',
    'finite journey stage is unsupported',
    'finite journey starts with an OOM event',
})


def finite_observer_failure(phase, error, roots=()):
    message = (error.args[0] if type(error) is RuntimeError and len(error.args) == 1
               and type(error.args[0]) is str else None)
    if message not in FINITE_OBSERVER_MESSAGES:
        message = "observer detail redacted"
    # The fixed text still goes through redact(), so a message or phase added
    # later cannot carry a path or a secret value into the receipt.
    return {"phase": redact(phase, roots), "type": PUBLIC_ERROR_TYPES.get(type(error), "redacted"),
            "message": redact(message, roots)[:480]}


def failure_suffix(failure):
    return f" ({failure['phase']}: {failure['type']}: {failure['message']})" if failure else ""


def linux_process_identity(pid, proc=Path("/proc"), retained=None):
    """Bind a live process by UID, kernel start tick and executable inode."""
    directory = proc / str(pid)
    stat = bounded_text(directory / "stat", 4096)
    fields = stat[stat.rfind(")") + 2:].split()
    status = bounded_text(directory / "status")
    uid = next(line for line in status.splitlines() if line.startswith("Uid:")).split()[1:]
    if len(fields) < 20 or len(uid) != 4 or len(set(uid)) != 1:
        raise RuntimeError("finite journey process identity is unavailable")
    identity = {"pid": int(pid), "uid": int(uid[0]), "start_ticks": int(fields[19]),
                "parent": int(fields[1]), "group": int(fields[2]), "state": fields[0]}
    try:
        executable = (directory / "exe").resolve(strict=True)
        metadata = executable.stat()
        identity.update(executable=str(executable), device=metadata.st_dev, inode=metadata.st_ino)
    except FileNotFoundError:
        # A dead main thread can leave live siblings. The caller retains its
        # flags=0 pidfd and checks whole-process exit; state Z is no exit proof.
        if identity["state"] != "Z" or retained is None or not same_birth(identity, retained):
            raise
        identity.update({key: retained[key] for key in ("executable", "device", "inode")})
    return identity


def same_birth(left, right):
    return all(left.get(key) == right.get(key) for key in ("pid", "uid", "start_ticks"))


def same_process(left, right):
    return all(left.get(key) == right.get(key) for key in
               ("pid", "uid", "start_ticks", "executable", "device", "inode"))


def pidfd_exited(fd, timeout=0):
    poll = select.poll()
    poll.register(fd, select.POLLIN)
    if type(timeout) is not int or not 0 <= timeout <= 250:
        raise RuntimeError("finite journey process wait is unavailable")
    events = poll.poll(timeout)
    # Reaped processes can also report HUP. Readability still proves the
    # flags=0 pidfd's whole thread group exited; HUP alone proves no exit.
    if events not in ([], [(fd, select.POLLIN)], [(fd, select.POLLIN | select.POLLHUP)]):
        raise RuntimeError("finite journey process exit is unavailable")
    return bool(events)


def cgroup_membership(pid, proc=Path("/proc")):
    rows = bounded_text(proc / str(pid) / "cgroup", 4096).splitlines()
    if len(rows) != 1 or not rows[0].startswith("0::/"):
        raise RuntimeError("finite journey requires visible cgroup v2 membership")
    path = rows[0][3:]
    parts = path[1:].split("/") if path != "/" else []
    if len(path) > 1024 or len(parts) > 32 or any(not part or part in (".", "..") or len(part) > 255 or any(ord(c) < 32 for c in part) for part in parts):
        raise RuntimeError("finite journey cgroup membership is invalid")
    return path


def finite_memory_preflight(platform, proc=Path("/proc"), root=Path("/sys/fs/cgroup")):
    if platform != "linux" or not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
        raise RuntimeError("finite installed journey requires Linux pidfds")
    mount_text = bounded_text(proc / "self/mountinfo", 65536)
    mounts, ancestors, groups = mount_text.splitlines(), {}, 0
    if len(mounts) > 1024:
        raise RuntimeError("finite journey mount census exceeds its bound")
    def path_field(value):
        escapes = {"040": " ", "011": "\t", "012": "\n", "134": "\\"}
        if re.search(r"\\(?!040|011|012|134)", value):
            raise RuntimeError("finite journey mount path is invalid")
        return Path(re.sub(r"\\(040|011|012|134)", lambda found: escapes[found[1]], value))
    for line in mounts:
        fields = line.split()
        split = fields.index("-")
        if len(fields) > 64 or split < 6 or len(fields) != split + 4 or not fields[0].isdecimal() or not fields[1].isdecimal():
            raise RuntimeError("finite journey mount record is invalid")
        mountpoint = path_field(fields[4])
        if fields[split + 1] == "cgroup2":
            groups += 1
            if path_field(fields[3]) != Path("/") or mountpoint != root:
                raise RuntimeError("finite journey requires the global cgroup v2 mount")
        elif mountpoint == root or mountpoint.is_relative_to(root):
            raise RuntimeError("finite journey cgroup mount is covered")
        if root == mountpoint or root.is_relative_to(mountpoint):
            identity = (int(fields[0]), int(fields[1]))
            if mountpoint in ancestors or any(item[0] == identity[0] for item in ancestors.values()):
                raise RuntimeError("finite journey mount ancestry is ambiguous")
            ancestors[mountpoint] = identity
    path, visited = root, set()
    while path != Path("/"):
        if path in visited or path not in ancestors:
            raise RuntimeError("finite journey mount ancestry is hidden")
        visited.add(path)
        parent = ancestors[path][1]
        candidate = [point for point, identity in ancestors.items() if identity[0] == parent]
        if len(candidate) != 1 or candidate[0] == path or not path.is_relative_to(candidate[0]):
            raise RuntimeError("finite journey mount ancestry is hidden")
        path = candidate[0]
    if groups != 1 or path not in ancestors or len(visited) + 1 != len(ancestors):
        raise RuntimeError("finite journey requires visible global mount ancestry")
    if "memory" not in bounded_text(root / "cgroup.controllers", 4096).split():
        raise RuntimeError("finite journey requires the memory controller")
    for name in ("cgroup.type", "memory.max", "memory.current"):
        try:
            bounded_text(root / name, 128)
        except FileNotFoundError:
            continue
        raise RuntimeError("finite journey requires the visible global cgroup root")
    membership = cgroup_membership("self", proc)
    if mount_text != bounded_text(proc / "self/mountinfo", 65536) or membership != cgroup_membership("self", proc):
        raise RuntimeError("finite journey host visibility changed")
    return membership


def require_home_cgroup_procs(path):
    """Accept only an absolute home/cgroup.procs path with no query or parent segments."""
    if not isinstance(path, str) or not path or "?" in path or "#" in path:
        raise _fail("idle memory cgroup isolation failed")
    if any(part in (".", "..") for part in path.split("/")):
        raise _fail("idle memory cgroup isolation failed")
    target = Path(path)
    if (not target.is_absolute() or target.name != "cgroup.procs" or target.parent.name != "home"
            or "." in target.parts or ".." in target.parts):
        raise _fail("idle memory cgroup isolation failed")
    try:
        info = target.lstat()
    except OSError as error:
        raise _fail("idle memory cgroup isolation failed") from error
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        raise _fail("idle memory cgroup isolation failed")
    return target


def place_pid_in_home_cgroup(path, pid):
    """Write one PID into the measured Home leaf before that process allocates."""
    target = require_home_cgroup_procs(path)
    if type(pid) is not int or pid <= 0:
        raise _fail("idle memory cgroup isolation failed")
    payload = (str(pid) + "\n").encode("ascii")
    try:
        descriptor = os.open(target, os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        try:
            if os.write(descriptor, payload) != len(payload):
                raise _fail("idle memory cgroup isolation failed")
        finally:
            os.close(descriptor)
    except OSError as error:
        raise _fail("idle memory cgroup isolation failed") from error


HOME_CGROUP_WRAPPER = "\n".join((
    "import os, sys",
    "path = sys.argv[1]",
    "payload = (str(os.getpid()) + '\\n').encode('ascii')",
    "fd = os.open(path, os.O_WRONLY | getattr(os, 'O_NOFOLLOW', 0))",
    "try:",
    "    written = os.write(fd, payload)",
    "finally:",
    "    os.close(fd)",
    "if written != len(payload):",
    "    sys.exit(125)",
    "os.execv(sys.argv[2], sys.argv[2:])",
    "",
))


def runtime_unit_helper(control):
    """The unit's helper is the sole Popen/reap owner of its Runtime child."""
    payload = private_json(control / "launch.json")
    parent = linux_process_identity(payload["owner"]["pid"])
    if not same_process(parent, payload["owner"]):
        raise RuntimeError("finite journey owner changed before launch")
    owner_fd = os.pidfd_open(parent["pid"], 0)
    try:
        if not same_process(parent, linux_process_identity(parent["pid"])) or pidfd_exited(owner_fd):
            raise RuntimeError("finite journey owner is unavailable")
        installed = Path(payload["runtime"])
        if digest(installed) != payload["runtime_sha256"]:
            raise RuntimeError("finite journey Runtime bytes changed")
        stopping = threading.Event()
        releasing = threading.Event()
        def terminate(*_):
            stopping.set()
            releasing.set()
        signal.signal(signal.SIGTERM, terminate)
        signal.signal(signal.SIGINT, terminate)
        home_procs = None
        if payload.get("isolate_home") is True:
            # Helper waits 20s for isolate.json. Observer waits 30s for
            # helper-ready.json and 30s for runtime.json.
            try:
                private_json(control / "helper-ready.json", {"ready": True, "pid": os.getpid()})
                deadline = time.monotonic() + 20
                while not (control / "isolate.json").exists() and time.monotonic() < deadline:
                    if (stopping.is_set() or pidfd_exited(owner_fd)
                            or (control / "stop.json").exists()):
                        raise _fail("idle memory cgroup isolation failed")
                    time.sleep(.1)
                if not (control / "isolate.json").exists():
                    raise _fail("idle memory cgroup isolation failed")
                isolate = private_json(control / "isolate.json")
                if set(isolate) != {"home_cgroup_procs"}:
                    raise _fail("idle memory cgroup isolation failed")
                home_procs = str(require_home_cgroup_procs(isolate["home_cgroup_procs"]))
            except BaseException:
                if not (control / "runtime-stopped.json").exists():
                    private_json(control / "runtime-stopped.json", {"reaped": True})
                raise
        log = open_private_log(payload["log"])
        with log:
            command = [str(installed), "gateway", "--addr", payload["address"]]
            if home_procs is None:
                child = subprocess.Popen(command, env=payload["environment"], stdout=log, stderr=log,
                                         start_new_session=True)
            else:
                child = subprocess.Popen(
                    [sys.executable, "-c", HOME_CGROUP_WRAPPER, home_procs, *command],
                    env=payload["environment"], stdout=log, stderr=log, start_new_session=True)
                try:
                    # Place wait 5s and exec wait 5s sit inside the observer's
                    # 30s runtime.json wait.
                    deadline = time.monotonic() + 5
                    placed = False
                    while time.monotonic() < deadline:
                        try:
                            members = Path(home_procs).read_text(encoding="utf-8").split()
                        except OSError:
                            members = []
                        if str(child.pid) in members:
                            placed = True
                            break
                        if child.poll() is not None:
                            break
                        time.sleep(.05)
                    if not placed:
                        raise _fail("idle memory cgroup isolation failed")
                    exe_deadline = time.monotonic() + 5
                    ready = False
                    while time.monotonic() < exe_deadline:
                        try:
                            if Path(os.readlink("/proc/" + str(child.pid) + "/exe")).resolve() == installed.resolve():
                                ready = True
                                break
                        except OSError:
                            pass
                        if child.poll() is not None:
                            break
                        time.sleep(.05)
                    if not ready:
                        raise _fail("idle memory cgroup isolation failed")
                except BaseException:
                    if child.poll() is None:
                        child.terminate()
                        try:
                            child.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait(timeout=5)
                    raise
            try:
                identity = linux_process_identity(child.pid)
                private_json(control / "runtime.json", identity)
                deadline = time.monotonic() + 1800
                while not stopping.is_set() and time.monotonic() < deadline:
                    if (control / "stop.json").exists() or pidfd_exited(owner_fd) or child.poll() is not None:
                        break
                    stopping.wait(.1)
            finally:
                # This direct parent reserves its Popen PID until wait returns.
                if child.poll() is None:
                    child.terminate()
                try:
                    child.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)
                private_json(control / "runtime-stopped.json", {"reaped": True})
                # Hold the unit's kernel counters until its outside owner reads
                # them. systemd prunes an empty RemainAfterExit service cgroup.
                deadline = time.monotonic() + 60
                while not releasing.is_set() and time.monotonic() < deadline and not pidfd_exited(owner_fd):
                    if (control / "release.json").exists():
                        if private_json(control / "release.json") != {"release": True}:
                            raise RuntimeError("finite journey helper release differs")
                        break
                    releasing.wait(.1)
    finally:
        os.close(owner_fd)


class ExitStatusUnknown:
    """The child has stopped, but this outside observer cannot read a status."""


EXIT_STATUS_UNKNOWN = ExitStatusUnknown()


class FiniteRuntime:
    """Outside observer for one identity-bound transient CI service."""
    def __init__(self, home, data, address, environment, gib, platform=sys.platform, isolate_home=False,
                 runtime_log=None, census_log=None):
        self.outside_group = finite_memory_preflight(platform)
        if gib not in (1, 4) or os.getuid() == 0:
            raise RuntimeError("finite journey requires runner UID and a 1 or 4 GiB budget")
        self.home, self.data, self.gib = home, data, gib
        self.isolate_home = bool(isolate_home)
        self.home_group = None
        self.home_cgroup = None
        self.helper_group = None
        self.helper_cgroup = None
        self.budget = gib * 1024 ** 3
        self.unit = f"elastos-ci-model-{os.getpid()}-{secrets.token_hex(8)}.service"
        self.control = home / "finite-control"
        self.control.mkdir(mode=0o700)
        self.known, self.fds, self.actions = {}, {}, []
        self.metric_fds = {}
        self.stop = threading.Event()
        self.error = None
        self.failure = None
        self.census_gap = None
        self.thread = None
        self.outside = [os.getpid()]
        self.engine = None
        self.engine_members = set()
        self.last_action = 0
        self.started = time.monotonic()
        self.binding = None
        self.launch_requested = False
        self.pid = None
        self.baseline_events = None
        self.runtime_log = Path(runtime_log) if runtime_log is not None else home / "journey-runtime.private.log"
        self.census_log = Path(census_log) if census_log is not None else self.control / "census-gap.private.log"
        allowed = ("HOME", "XDG_DATA_HOME", "PATH", "TMPDIR", "LANG", "LC_ALL", "ELASTOS_MODEL_TIMING_DIAGNOSTICS")
        private_json(self.control / "launch.json", {
            "owner": linux_process_identity(os.getpid()), "runtime": str(data / "bin/elastos"),
            "runtime_sha256": digest(data / "bin/elastos"), "address": address,
            "environment": {key: environment[key] for key in allowed if key in environment},
            "log": str(self.runtime_log),
            "isolate_home": self.isolate_home,
        })

    def command(self, *args):
        result = subprocess.run(["sudo", "-n", *args], check=True, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=40)
        if len(result.stdout) > 65536:
            raise RuntimeError("finite journey service observation exceeds its bound")
        return result.stdout

    def show(self):
        text = self.command("systemctl", "show", self.unit, "--property=InvocationID,ControlGroup,MainPID,ActiveState")
        return dict(line.split("=", 1) for line in text.splitlines() if "=" in line)

    def start(self):
        self.launch_requested = True
        launch = ["systemd-run", "--quiet", "--unit=" + self.unit, "--uid=" + str(os.getuid()),
                  "--gid=" + str(os.getgid()), "--property=Type=exec", "--property=MemoryAccounting=yes",
                  "--property=MemoryMax=" + str(self.budget), "--property=MemorySwapMax=0",
                  "--property=TasksMax=512", "--property=KillMode=control-group", "--property=TimeoutStopSec=30",
                  "--property=RemainAfterExit=yes",
                  "--property=WorkingDirectory=" + str(Path.cwd())]
        if getattr(self, "isolate_home", False):
            # Delegation lets this unit become an inner node with leaf children.
            launch.append("--property=Delegate=yes")
        launch.extend((str(Path(sys.executable).resolve()), str(Path(__file__).resolve()),
                       "--runtime-unit-helper", str(self.control)))
        self.command(*launch)
        self.binding = self.show()
        if (not re.fullmatch("[0-9a-f]{32}", self.binding.get("InvocationID", "")) or self.binding.get("ActiveState") != "active"
                or self.binding.get("ControlGroup") != "/system.slice/" + self.unit):
            raise RuntimeError("finite journey service binding differs")
        self.group = Path("/sys/fs/cgroup") / self.binding["ControlGroup"].lstrip("/")
        if getattr(self, "isolate_home", False):
            # Helper waits 20s for isolate.json. This observer waits 30s for
            # helper-ready.json, then 30s for runtime.json.
            deadline = time.monotonic() + 30
            while not (self.control / "helper-ready.json").exists() and time.monotonic() < deadline:
                time.sleep(.1)
            if not (self.control / "helper-ready.json").exists():
                raise _fail("idle memory cgroup isolation failed")
            ready = private_json(self.control / "helper-ready.json")
            helper = int(self.binding["MainPID"])
            if ready != {"ready": True, "pid": helper}:
                raise _fail("idle memory cgroup isolation failed")
            self._prepare_home_cgroup()
            private_json(self.control / "isolate.json", {
                "home_cgroup_procs": str(self.home_group / "cgroup.procs"),
            })
        deadline = time.monotonic() + 30
        while not (self.control / "runtime.json").exists() and time.monotonic() < deadline:
            time.sleep(.1)
        self.runtime = private_json(self.control / "runtime.json")
        identity = linux_process_identity(self.runtime["pid"])
        if not same_process(identity, self.runtime) or identity["parent"] != int(self.binding["MainPID"]):
            raise RuntimeError("finite journey actual Runtime identity differs")
        self.pid = identity["pid"]
        if getattr(self, "isolate_home", False):
            if (self.home_group is None or self.pid not in self._cgroup_pids(self.home_group)
                    or cgroup_membership(self.pid) != self.home_cgroup):
                raise _fail("idle memory cgroup isolation failed")
        for name in ("memory.max", "memory.swap.max", "pids.max", "memory.current", "memory.peak", "memory.events", "cgroup.events"):
            self.metric_fds[name] = os.open(self.group / name, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        if (self.metric("memory.max") != str(self.budget) or self.metric("memory.swap.max") != "0"
                or self.metric("pids.max") != "512"):
            raise RuntimeError("finite journey kernel limits differ")
        ancestor = self.group
        while ancestor != Path("/sys/fs/cgroup"):
            maximum = bounded_text(ancestor / "memory.max", 128).strip()
            current = bounded_text(ancestor / "memory.current", 128).strip()
            if not current.isdecimal() or maximum != "max" and (not maximum.isdecimal() or int(maximum) < self.budget):
                raise RuntimeError("finite journey required ancestor memory bound differs")
            ancestor = ancestor.parent
        self.baseline_events = self.events()
        if self.baseline_events.get("oom", 0) or self.baseline_events.get("oom_kill", 0):
            raise RuntimeError("finite journey starts with an OOM event")
        self.observe_once()
        self.thread = threading.Thread(target=self.observe, daemon=True)
        self.thread.start()
        return self

    def _write_cgroup(self, path, text):
        payload = text if str(text).endswith("\n") else str(text) + "\n"
        try:
            descriptor = os.open(path, os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
            try:
                os.write(descriptor, payload.encode("utf-8"))
            finally:
                os.close(descriptor)
            return
        except OSError:
            pass
        result = subprocess.run(
            ["sudo", "-n", "tee", str(path)], input=payload, text=True,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=10)
        if result.returncode != 0:
            raise _fail("idle memory cgroup isolation failed")

    def _cgroup_pids(self, directory):
        measure = perf_module()
        try:
            pids = [
                measure["parse_ascii_uint"](value, "finite journey process census differs")
                for value in bounded_text(directory / "cgroup.procs", 8192).split()
            ]
        except measure["MeasurementError"] as error:
            raise RuntimeError("finite journey process census differs") from error
        if len(pids) > 512 or len(set(pids)) != len(pids) or any(pid <= 0 for pid in pids):
            raise RuntimeError("finite journey process census differs")
        return pids

    def _census_pids(self):
        pids = self._cgroup_pids(self.group)
        home_group = getattr(self, "home_group", None)
        helper_group = getattr(self, "helper_group", None)
        if home_group is not None:
            if pids:
                raise _fail("idle memory cgroup isolation failed")
            nested = self._cgroup_pids(home_group)
            helper = int(self.binding["MainPID"])
            if helper in nested:
                raise _fail("idle memory cgroup isolation failed")
            pids.extend(nested)
            if helper_group is not None:
                helper_pids = self._cgroup_pids(helper_group)
                if helper_pids != [helper]:
                    raise _fail("idle memory cgroup isolation failed")
                pids.extend(helper_pids)
        if not pids or len(pids) > 512 or len(set(pids)) != len(pids):
            raise RuntimeError("finite journey process census differs")
        return pids

    def _owned_cgroup(self, membership):
        expected = self.binding["ControlGroup"]
        home = getattr(self, "home_cgroup", None)
        helper = getattr(self, "helper_cgroup", None)
        if home:
            if membership == home or membership.startswith(home + "/"):
                return True
            return bool(helper) and (membership == helper or membership.startswith(helper + "/"))
        return membership == expected

    def _ensure_nested_cgroup(self, nested):
        try:
            nested.mkdir()
        except FileExistsError:
            if nested.is_symlink() or not nested.is_dir():
                raise _fail("idle memory cgroup isolation failed")
        except OSError:
            self.command("mkdir", str(nested))
            if nested.is_symlink() or not nested.is_dir():
                raise _fail("idle memory cgroup isolation failed")

    def _chown_cgroup(self, path):
        path = Path(path)
        try:
            os.chown(path, os.getuid(), os.getgid(), follow_symlinks=False)
            return
        except OSError:
            pass
        self.command("chown", "-h", str(os.getuid()) + ":" + str(os.getgid()), str(path))

    def _prepare_home_cgroup(self):
        """Create leaf cgroups and move the helper before Home starts.

        Home is placed in the home leaf at exec, so its allocations stay charged
        there. cgroup v2 refuses subtree controllers while the parent still holds
        processes. Limit: two move passes, then refuse.
        """
        helper = int(self.binding["MainPID"])
        home_dir = self.group / "home"
        helper_dir = self.group / "helper"
        self._ensure_nested_cgroup(home_dir)
        self._ensure_nested_cgroup(helper_dir)
        for directory in (home_dir, helper_dir):
            self._chown_cgroup(directory)
            procs = directory / "cgroup.procs"
            if procs.exists():
                self._chown_cgroup(procs)
        for _attempt in range(2):
            leftover = self._cgroup_pids(self.group)
            if any(pid != helper for pid in leftover):
                raise _fail("idle memory cgroup isolation failed")
            for pid in leftover:
                self._write_cgroup(helper_dir / "cgroup.procs", str(pid))
            if not self._cgroup_pids(self.group):
                break
        if self._cgroup_pids(self.group):
            raise _fail("idle memory cgroup isolation failed")
        # Controllers are enabled only after the unit cgroup is empty.
        self._write_cgroup(self.group / "cgroup.subtree_control", "+memory")
        self.home_group = home_dir
        self.helper_group = helper_dir
        self.home_cgroup = self.binding["ControlGroup"] + "/home"
        self.helper_cgroup = self.binding["ControlGroup"] + "/helper"
        helper_pids = self._cgroup_pids(helper_dir)
        if helper_pids != [helper] or self._cgroup_pids(home_dir):
            raise _fail("idle memory cgroup isolation failed")
        if cgroup_membership(helper) != self.helper_cgroup:
            raise _fail("idle memory cgroup isolation failed")
        current = bounded_text(home_dir / "memory.current", 128).strip()
        if not current.isdecimal():
            raise RuntimeError("cgroup memory sample is unreadable")

    def metric(self, name):
        fd = self.metric_fds[name]
        os.lseek(fd, 0, os.SEEK_SET)
        value = os.read(fd, 4097)
        if len(value) > 4096:
            raise RuntimeError("finite journey memory metric exceeds its bound")
        return value.decode().strip()

    def events(self):
        rows = [row.split() for row in self.metric("memory.events").splitlines()]
        if any(len(row) != 2 or not row[1].isdecimal() for row in rows):
            raise RuntimeError("finite journey memory events are invalid")
        result = {key: int(value) for key, value in rows}
        if len(result) != len(rows) or not {"oom", "oom_kill"}.issubset(result):
            raise RuntimeError("finite journey memory events are unavailable")
        return result

    def poll(self):
        # The helper owns the Runtime's wait, so no exit status reaches this
        # outside observer. Report the stop without inventing a code.
        return EXIT_STATUS_UNKNOWN if self.error or self.pid in self.fds and pidfd_exited(self.fds[self.pid]) else None

    def record_census_gap(self, pid, fd):
        """Capture the failed sample before cleanup, without changing its verdict."""
        if self.census_gap is not None:
            return
        observed = {"pid": pid, "sampled_at": time.monotonic()}
        directory = Path("/proc") / str(pid)
        for name, limit in (("stat", 4096), ("cmdline", 8192), ("cgroup", 4096)):
            try:
                if name == "stat":
                    text = bounded_text(directory / name, limit)
                    fields = text[text.rfind(")") + 2:].split()
                    observed.update(ppid=int(fields[1]), start_ticks=int(fields[19]), state=fields[0])
                elif name == "cmdline":
                    text = bounded_text(directory / name, limit).rstrip("\0")
                    observed[name] = text.split("\0") if text else []
                else:
                    observed[name] = cgroup_membership(pid)
            except (OSError, RuntimeError, ValueError, IndexError) as error:
                observed[name + "_error"] = PUBLIC_ERROR_TYPES.get(type(error), "redacted")
        retained = self.known.get(pid, {})
        detail = {"retained": retained.get("census_sample", {}), "observed": observed,
                  "role": retained.get("role"), "exe_sha256": retained.get("exe_sha256"),
                  "expected_cgroup": self.binding["ControlGroup"]}
        try:
            pids = self._census_pids()
            detail["expected_cgroup_procs"] = pids
        except (OSError, RuntimeError, ValueError) as error:
            detail["expected_cgroup_procs_error"] = PUBLIC_ERROR_TYPES.get(type(error), "redacted")
        parent_pid = observed.get("ppid", detail["retained"].get("ppid", retained.get("parent")))
        parent = {"pid": parent_pid}
        if parent_pid is not None and parent_pid > 0:
            try:
                if parent_pid in self.fds:
                    parent["pidfd_exited"] = pidfd_exited(self.fds[parent_pid])
                else:
                    parent_fd = os.pidfd_open(parent_pid, 0)
                    try:
                        parent["pidfd_exited"] = pidfd_exited(parent_fd)
                    finally:
                        os.close(parent_fd)
            except (OSError, RuntimeError) as error:
                parent["pidfd_error"] = PUBLIC_ERROR_TYPES.get(type(error), "redacted")
            try:
                parent["cgroup"] = cgroup_membership(parent_pid)
            except (OSError, RuntimeError, ValueError) as error:
                parent["cgroup_error"] = PUBLIC_ERROR_TYPES.get(type(error), "redacted")
        detail["parent"] = parent
        try:
            detail["pidfd_exited"] = pidfd_exited(fd)
        except (OSError, RuntimeError) as error:
            detail["pidfd_error"] = PUBLIC_ERROR_TYPES.get(type(error), "redacted")
        detail["same_start_ticks"] = (observed["start_ticks"] == retained["start_ticks"]
                                      if "start_ticks" in observed and "start_ticks" in retained else None)
        # Raw argv and non-unit cgroup names stay with the private Runtime log.
        # CI uploads JSON and PNG only; this file deliberately uses .private.log.
        try:
            private_json(getattr(self, "census_log", self.control / "census-gap.private.log"), detail)
            detail["private_capture"] = "saved"
        except (OSError, RuntimeError) as error:
            detail["private_capture"] = PUBLIC_ERROR_TYPES.get(type(error), "redacted")
        for key in ("retained", "observed", "parent"):
            sample = dict(detail[key])
            if "cmdline" in sample:
                # Only the bound executable's name and fixed harness verbs leave
                # the runner. Arbitrary positional values can contain credentials.
                executable = Path(retained.get("executable", "")).name
                sample["cmdline"] = [executable if index == 0 and Path(arg).name == executable else
                                     arg if arg in ("gateway", "init", "daemon", "--internal-local-llama-guard")
                                     else "<redacted>" for index, arg in enumerate(sample["cmdline"])]
            if "cgroup" in sample and sample["cgroup"] != self.binding["ControlGroup"]:
                sample["cgroup_sha256"] = hashlib.sha256(sample["cgroup"].encode()).hexdigest()
                sample["cgroup"] = "/" + "/".join(
                    part if re.fullmatch(r"[A-Za-z0-9_.@-]{1,64}\.(slice|scope|service|mount|socket)", part)
                    else "<name>" for part in sample["cgroup"].split("/")[1:])
            if key == "retained":
                sample.update(role=retained.get("role"), exe_sha256=retained.get("exe_sha256"))
            detail[key] = sample
        self.census_gap = detail

    def observe_once(self, require_runtime=True):
        if (self.metric("memory.max") != str(self.budget) or self.metric("memory.swap.max") != "0"
                or self.metric("pids.max") != "512"):
            raise RuntimeError("finite journey kernel limits changed")
        pids = self._census_pids()
        for pid in list(self.outside):
            try:
                membership = cgroup_membership(pid)
            except FileNotFoundError:
                # The direct owner can reap its browser between census ticks.
                # A missing leader alone is insufficient while siblings live.
                try:
                    fd = os.pidfd_open(pid, 0)
                except ProcessLookupError:
                    continue
                try:
                    if not pidfd_exited(fd):
                        raise RuntimeError("finite journey outside process identity is unavailable")
                finally:
                    os.close(fd)
                continue
            if membership == self.binding["ControlGroup"] or membership.startswith(self.binding["ControlGroup"] + "/"):
                raise RuntimeError("finite journey observer, holder or browser entered the unit")
        current = {}
        for pid in pids:
            retained = self.known.get(pid)
            try:
                identity = linux_process_identity(pid, retained=retained)
            except FileNotFoundError:
                if pid in self.fds and pidfd_exited(self.fds[pid]):
                    continue
                try:
                    fd = os.pidfd_open(pid, 0)
                except ProcessLookupError:
                    continue
                try:
                    # An exiting child loses /proc/<pid>/exe before its
                    # flags=0 pidfd reports whole-group exit. Wait out that
                    # short window once; a quiet pidfd still refuses.
                    if pidfd_exited(fd, timeout=250):
                        continue
                finally:
                    os.close(fd)
                raise RuntimeError("finite journey live child identity is unavailable")
            if identity["uid"] != os.getuid():
                raise RuntimeError("finite journey child UID differs")
            if retained and not same_birth(retained, identity):
                raise RuntimeError("finite journey process identity changed")
            if pid not in self.fds:
                if len(self.fds) >= 512:
                    raise RuntimeError("finite journey observed process bound exceeded")
                try:
                    fd = os.pidfd_open(pid, 0)
                except ProcessLookupError:
                    continue
                try:
                    if pidfd_exited(fd):
                        os.close(fd)
                        continue
                    try:
                        rebound = linux_process_identity(pid, retained=identity)
                    except FileNotFoundError:
                        if pidfd_exited(fd):
                            os.close(fd)
                            continue
                        raise
                    if not same_process(identity, rebound):
                        raise RuntimeError("finite journey process changed during pidfd binding")
                except BaseException:
                    os.close(fd)
                    raise
                self.fds[pid] = fd
            elif pidfd_exited(self.fds[pid]):
                # A reused PID cannot become another owned process under this FD.
                continue
            try:
                membership = cgroup_membership(pid)
                command = bounded_text(Path("/proc") / str(pid) / "cmdline", 8192).split("\0")
            except FileNotFoundError:
                if pidfd_exited(self.fds[pid]):
                    continue
                raise RuntimeError("finite journey live child observation is unavailable")
            if not self._owned_cgroup(membership):
                raise RuntimeError("finite journey child escaped its finite unit")
            if "--internal-local-llama-guard" in command:
                raise RuntimeError("finite journey observed retired guard process")
            executable = Path(identity["executable"])
            native = is_installed_native(executable, self.data)
            if not native and (pid != int(self.binding["MainPID"]) or executable != Path(sys.executable).resolve()):
                raise RuntimeError("finite journey child executable is outside installed artifacts")
            if retained is None or not same_process(retained, identity):
                identity["exe_sha256"] = digest(Path(identity["executable"]))
                identity["role"] = ("runtime" if pid == self.pid else
                                    "helper" if pid == int(self.binding["MainPID"]) else
                                    "model_provider" if executable == (self.data / "bin/model-provider").resolve() else
                                    "llama_server" if executable.name == "llama-server" else "other")
                self.known[pid] = identity
            self.known[pid]["census_sample"] = {
                "pid": pid, "ppid": identity["parent"], "start_ticks": identity["start_ticks"],
                "state": identity["state"], "cmdline": command, "cgroup": membership,
                "sampled_at": time.monotonic(),
            }
            current[pid] = dict(self.known[pid], parent=identity["parent"])
        for pid, fd in self.fds.items():
            if pid not in current and not pidfd_exited(fd):
                if self.exiting_outside_census(pid, fd):
                    continue
                self.record_census_gap(pid, fd)
                raise RuntimeError("finite journey live child left its unit census")
        if require_runtime and self.pid not in current:
            raise RuntimeError("finite journey Runtime left its unit")
        self.engines(current, require_runtime=require_runtime)
        memory = [self.metric(name) for name in ("memory.current", "memory.peak")]
        if any(not value.isdecimal() or int(value) > self.budget for value in memory):
            raise RuntimeError("finite journey memory exceeded its kernel boundary")
        if any(self.events().get(key, 0) != self.baseline_events.get(key, 0) for key in ("oom", "oom_kill")):
            raise RuntimeError("finite journey observed an OOM event")
        return current

    def exiting_outside_census(self, pid, fd):
        # Exited children leave cgroup.procs before their parent reaps them,
        # and the kernel drops a dying task from cgroup.procs before /proc
        # shows state Z (CI 24 Nov: llama-server in state R with an empty
        # cmdline). Bind state and birth to one stat sample; if it is not yet
        # a zombie, wait at most 250 ms on the pidfd for the exit and sample
        # once more. A live child that really left its unit does not exit in
        # that window and is still a census gap. Keep the pidfd for the
        # whole-unit exit check in finish().
        for wait_ms in (0, 250):
            if wait_ms and pidfd_exited(fd, wait_ms):
                return True
            try:
                stat = bounded_text(Path("/proc") / str(pid) / "stat", 4096)
                fields = stat[stat.rfind(")") + 2:].split()
                if fields[0] == "Z" and int(fields[19]) == self.known.get(pid, {}).get("start_ticks"):
                    return True
            except (OSError, RuntimeError, ValueError, IndexError):
                pass
        return False

    def engines(self, current, *, require_runtime=True):
        if any(row["role"] == "guard" for row in current.values()):
            raise RuntimeError("finite journey observed retired guard process")
        providers = {pid for pid, row in current.items() if row["role"] == "model_provider"}
        if any(row["parent"] in providers for row in current.values()):
            raise RuntimeError("finite journey model-provider owns a child process")
        found = [pid for pid, row in current.items() if row["role"] == "llama_server"]
        if len(found) > 1:
            raise RuntimeError("finite journey observed a second local engine")
        if found:
            row = current[found[0]]
            if require_runtime and row["parent"] != self.pid:
                raise RuntimeError("finite journey engine parent differs")
            if getattr(self, "engine_artifact", None) is None:
                self.engine_artifact = installed_engine_artifact(self.data)
            path, expected = self.engine_artifact
            # The census checks UID and cgroup membership even after Runtime reap.
            if require_runtime:
                runtime = current.get(self.pid)
                if not runtime or row["uid"] != runtime["uid"]:
                    raise RuntimeError("finite journey engine artifact binding differs")
            if (row["executable"] != str(path) or row["exe_sha256"] != expected
                    or not is_installed_native(path, self.data)):
                raise RuntimeError("finite journey engine artifact binding differs")
        return found

    def action(self, request):
        if not isinstance(request, dict) or len(self.actions) >= 16 or set(request) != {"id", "action"} or type(request["id"]) is not int or request["id"] != self.last_action + 1:
            raise RuntimeError("finite journey stage binding differs")
        action = request["action"]
        if action not in ("engine_running", "engine_stopped", "idle_stopped", "crash_engine"):
            raise RuntimeError("finite journey stage is unsupported")
        deadline = time.monotonic() + (95 if action == "idle_stopped" else 20)
        began = time.monotonic()
        group_exit_pending = False
        while time.monotonic() < deadline:
            if self.stop.is_set():
                raise RuntimeError("finite journey engine stage interrupted")
            current = self.observe_once()
            engines = self.engines(current)
            group_exit_pending = False
            if action == "engine_running" and engines:
                pid = engines[0]
                self.engine = pid
                group = current[pid]["group"]
                self.engine_members = {member for member, row in current.items() if row["group"] == group}
                break
            if action == "crash_engine":
                if engines != [self.engine] or pidfd_exited(self.fds[self.engine]):
                    raise RuntimeError("finite journey selected engine is unavailable")
                signal.pidfd_send_signal(self.fds[self.engine], signal.SIGKILL)
                break
            if action in ("engine_stopped", "idle_stopped") and not engines:
                if (self.engine is None or self.engine not in self.engine_members
                        or any(pid not in self.fds for pid in self.engine_members)):
                    raise RuntimeError("finite journey engine group exit is unconfirmed")
                # Check the selected engine before waiting for the rest of its group.
                if (action == "idle_stopped" and pidfd_exited(self.fds[self.engine])
                        and time.monotonic() - began < 50):
                    raise RuntimeError("finite journey idle engine closed early")
                group_exit_pending = any(not pidfd_exited(self.fds[pid]) for pid in self.engine_members)
                # An absent engine can precede whole-group exit. Keep observing
                # its retained handles within this action's existing deadline.
                if not group_exit_pending:
                    if action == "idle_stopped" and time.monotonic() - began < 50:
                        raise RuntimeError("finite journey idle engine closed early")
                    break
            self.stop.wait(.1)
        else:
            if group_exit_pending:
                raise RuntimeError("finite journey engine group exit is unconfirmed")
            raise RuntimeError("finite journey engine stage deadline")
        self.last_action = request["id"]
        self.actions.append({"action": action, "elapsed_seconds": round(time.monotonic() - began, 3),
                             "engine_pid": self.engine, "engine_start_ticks": self.known[self.engine]["start_ticks"]})
        private_json(self.control / "response.json", {"id": self.last_action, "status": "passed", "engine_start_ticks": self.known[self.engine]["start_ticks"], "engine_pid": self.engine})

    def runtime_exited(self):
        try:
            return self.pid in self.fds and pidfd_exited(self.fds[self.pid])
        except OSError:
            return None

    def observe(self):
        phase = "census"
        try:
            while not self.stop.is_set() and time.monotonic() - self.started < 1800:
                phase = "census"
                self.observe_once()
                phase = "stage_request"
                request = take_private_json(self.control / "request.json")
                if request is not NO_PRIVATE_JSON:
                    if isinstance(request, dict) and request.get("action") in ("engine_running", "engine_stopped", "idle_stopped", "crash_engine"):
                        phase = "stage_" + request["action"]
                    self.action(request)
                phase = "census"
                self.stop.wait(.1)
            if not self.stop.is_set():
                phase = "deadline"
                raise RuntimeError("finite journey observer deadline")
        except BaseException as error:
            # "census" with "Runtime left its unit" and runtime_exited true means
            # Runtime itself ended; other census messages name the failed check.
            self.failure = {**finite_observer_failure(phase, error, (self.home, self.data)),
                            "runtime_exited": self.runtime_exited()}
            self.error = "finite_resource_observation_failed"
            private_json(self.control / "response.json", {"id": self.last_action + 1, "status": "failed"})
            private_json(self.control / "stop.json", {"stop": True})

    def finish(self):
        runtime_exited = self.runtime_exited() if self.pid is not None else None
        self.stop.set()
        if self.thread:
            self.thread.join(timeout=3)
        record = {"limit_bytes": self.budget, "swap_limit_bytes": 0, "tasks_limit": 512,
                  "status": "failed", "cgroup_empty": False,
                  "observer_complete": self.thread is None or not self.thread.is_alive(),
                  "actions": self.actions, "outside_runtime_unit": True}
        if self.failure:
            record["observer_failure"] = self.failure
        if self.census_gap:
            record["census_gap"] = self.census_gap
        if runtime_exited:
            record["runtime_exited_before_cleanup"] = True
        phase = "unit_binding"
        try:
            if not self.launch_requested:
                return record
            current = self.show()
            if self.binding is None:
                # systemd-run may create its unit before an exec/startup fault.
                if not re.fullmatch("[0-9a-f]{32}", current.get("InvocationID", "")) or current.get("ControlGroup") != "/system.slice/" + self.unit:
                    return record
                self.binding = current
            if current.get("InvocationID") != self.binding["InvocationID"] or current.get("ControlGroup") != self.binding["ControlGroup"]:
                raise RuntimeError("finite journey unit identity changed before cleanup")
            try:
                phase = "observer_stop"
                if not record["observer_complete"]:
                    raise RuntimeError("finite journey observer did not stop before cleanup")
                phase = "runtime_reap"
                private_json(self.control / "stop.json", {"stop": True})
                deadline = time.monotonic() + 25
                while not (self.control / "runtime-stopped.json").exists() and time.monotonic() < deadline:
                    time.sleep(.1)
                reaped = private_json(self.control / "runtime-stopped.json") == {"reaped": True}
                if len(self.metric_fds) != 7 or self.baseline_events is None:
                    return record
                if not reaped:
                    raise RuntimeError("finite journey Runtime reap is unconfirmed")
                helper = int(self.binding["MainPID"])
                if self.known.get(helper, {}).get("role") != "helper" or helper not in self.fds:
                    raise RuntimeError("finite journey helper identity is unavailable")
                phase = "native_cleanup"
                # The helper remains alive while native children exit. Bind any
                # remaining child through the same census before signalling it.
                for action in (signal.SIGTERM, signal.SIGKILL):
                    current = self.observe_once(require_runtime=False)
                    native = {pid for pid in current if pid != helper}
                    if not native:
                        break
                    binding = self.show()
                    if any(binding.get(key) != self.binding[key] for key in ("InvocationID", "ControlGroup")):
                        raise RuntimeError("finite journey unit cleanup binding differs")
                    for pid in native:
                        if not pidfd_exited(self.fds[pid]):
                            try:
                                signal.pidfd_send_signal(self.fds[pid], action)
                            except ProcessLookupError:
                                if not pidfd_exited(self.fds[pid]):
                                    raise
                    deadline = time.monotonic() + (15 if action == signal.SIGTERM else 5)
                    while time.monotonic() < deadline:
                        if set(self.observe_once(require_runtime=False)) == {helper}:
                            break
                        time.sleep(.1)
                if (set(self.observe_once(require_runtime=False)) != {helper}
                        or any(not pidfd_exited(fd) for pid, fd in self.fds.items() if pid != helper)
                        or pidfd_exited(self.fds[helper])):
                    raise RuntimeError("finite journey native process exit is unconfirmed")
                phase = "kernel_snapshot"
                events = self.events()
                no_oom = all(events.get(key, 0) == self.baseline_events.get(key, 0) for key in ("oom", "oom_kill"))
                peak = int(self.metric("memory.peak"))
                if (self.metric("memory.max") != str(self.budget) or self.metric("memory.swap.max") != "0"
                        or self.metric("pids.max") != "512"):
                    raise RuntimeError("finite journey final kernel limits differ")
                record.update(memory_peak_bytes=peak, memory_events_before=self.baseline_events, memory_events_after=events,
                              runtime_reaped=reaped,
                              control_group=self.binding["ControlGroup"], native_membership_verified=True,
                              processes=[{key: row[key] for key in ("pid", "uid", "start_ticks", "exe_sha256", "role")} for row in self.known.values()],
                              actual_runtime_pid=self.pid, helper_main_pid=int(self.binding["MainPID"]))
                phase = "helper_release"
                private_json(self.control / "release.json", {"release": True})
                deadline = time.monotonic() + 5
                while not pidfd_exited(self.fds[helper]) and time.monotonic() < deadline:
                    time.sleep(.1)
                cleanup = all(pidfd_exited(fd) for fd in self.fds.values())
                binding = self.show()
                if (binding.get("InvocationID") != self.binding["InvocationID"]
                        or binding.get("ControlGroup") not in (self.binding["ControlGroup"], "")):
                    raise RuntimeError("finite journey unit identity changed after release")
                # An empty exited service can already have lost its cgroup and
                # metric files. Every observed whole process must also be gone.
                empty = not self.group.exists()
                if not empty and binding.get("ControlGroup") == self.binding["ControlGroup"]:
                    try:
                        empty = dict(row.split() for row in self.metric("cgroup.events").splitlines()).get("populated") == "0"
                    except OSError:
                        if self.group.exists():
                            raise
                        empty = True
                record.update(cgroup_empty=empty, whole_process_exit=cleanup)
            finally:
                # Stop only this bound unit. This also closes native descendants
                # if Runtime startup, UI, or the observer failed part way through.
                observed_phase, phase = phase, "unit_stop"
                binding = self.show()
                removed = (binding.get("ControlGroup") == "" and hasattr(self, "group") and not self.group.exists()
                           and all(pidfd_exited(fd) for fd in self.fds.values()))
                if (binding.get("InvocationID") != self.binding["InvocationID"]
                        or binding.get("ControlGroup") != self.binding["ControlGroup"] and not removed):
                    raise RuntimeError("finite journey unit was replaced before stop")
                self.command("systemctl", "stop", self.unit)
                phase = observed_phase
            if cleanup and empty and reaped and no_oom and peak <= self.budget and record["observer_complete"] and not self.error:
                record["status"] = "passed"
        except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError):
            record["status"] = "failed"
            record["failure_phase"] = phase
        finally:
            for fd in (*self.fds.values(), *self.metric_fds.values()):
                os.close(fd)
        return record


def finite_receipt_valid(row, gib):
    """One acceptance predicate for the uploaded finite-memory receipts."""
    if not isinstance(row, dict) or type(gib) is not int or gib not in (1, 4):
        return False
    finite = row.get("finite_memory", {})
    if not isinstance(finite, dict) or not isinstance(row.get("results"), dict):
        return False
    runtime, helper = finite.get("actual_runtime_pid"), finite.get("helper_main_pid")
    peak = finite.get("memory_peak_bytes")
    processes, actions = finite.get("processes"), finite.get("actions")
    group = finite.get("control_group")
    if (not isinstance(group, str) or not re.fullmatch(r"/system.slice/elastos-ci-model-[a-z0-9-]+\.service", group)
            or finite.get("native_membership_verified") is not True
            or any(type(value) is not int or value <= 0 for value in (runtime, helper, peak))
            or runtime == helper or not isinstance(processes, list) or not 2 <= len(processes) <= 512
            or not isinstance(actions, list) or len(actions) > 16):
        return False
    seen = {}
    for process in processes:
        if not isinstance(process, dict) or set(process) != {"pid", "uid", "start_ticks", "exe_sha256", "role"}:
            return False
        if (type(process["pid"]) is not int or process["pid"] <= 0 or process["pid"] in seen
                or type(process["uid"]) is not int or process["uid"] != os.getuid()
                or type(process["start_ticks"]) is not int or process["start_ticks"] <= 0
                or not isinstance(process["exe_sha256"], str) or not re.fullmatch("[0-9a-f]{64}", process["exe_sha256"])
                or process["role"] not in ("runtime", "helper", "model_provider", "llama_server", "other")):
            return False
        seen[process["pid"]] = process
    if (seen.get(runtime, {}).get("role") != "runtime" or seen.get(helper, {}).get("role") != "helper"
            or seen[runtime]["exe_sha256"] != row.get("installed_runtime_sha256")):
        return False
    installed_engine = row.get("installed_engine")
    if not isinstance(installed_engine, dict):
        return False
    for process in processes:
        role = process["role"]
        expected = (row.get("installed_model_provider_sha256") if role == "model_provider" else
                    installed_engine.get("executable_sha256") if role == "llama_server" else process["exe_sha256"])
        if process["exe_sha256"] != expected:
            return False
    if (finite.get("status") != "passed" or type(finite.get("limit_bytes")) is not int or finite.get("limit_bytes") != gib * 1024 ** 3
            or type(finite.get("swap_limit_bytes")) is not int or finite.get("swap_limit_bytes") != 0 or finite.get("tasks_limit") != 512
            or not all(finite.get(key) is True for key in
                       ("cgroup_empty", "whole_process_exit", "runtime_reaped", "observer_complete", "outside_runtime_unit", "browser_closed"))
            or peak > gib * 1024 ** 3):
        return False
    before, after = finite.get("memory_events_before", {}), finite.get("memory_events_after", {})
    if not isinstance(before, dict) or not isinstance(after, dict) or any(type(value.get(key)) is not int or value[key] != 0 for value in (before, after) for key in ("oom", "oom_kill")):
        return False
    for action in actions:
        if not isinstance(action, dict) or set(action) != {"action", "elapsed_seconds", "engine_pid", "engine_start_ticks"}:
            return False
        if type(action["engine_pid"]) is not int or type(action["engine_start_ticks"]) is not int:
            return False
        engine = seen.get(action["engine_pid"], {})
        if (engine.get("role") != "llama_server" or engine.get("start_ticks") != action["engine_start_ticks"]
                or type(action["elapsed_seconds"]) not in (int, float) or not 0 <= action["elapsed_seconds"] <= 100):
            return False
    if gib == 1:
        return (row.get("results", {}).get("memory_refusal") == "passed"
                and row.get("results", {}).get("finite_home_recovery") == "passed"
                and actions == []
                and not any(value.get("role") == "llama_server" for value in finite.get("processes", [])))
    return (all(row.get("results", {}).get(name) == "passed" for name in
                ("model_busy", "model_stop", "model_stop_recovery", "model_idle_release", "model_idle_recovery",
                 "model_engine_crash", "model_crash_recovery", "finite_home_recovery"))
            and [value.get("action") for value in finite.get("actions", [])] ==
                ["engine_running", "engine_stopped", "engine_running", "idle_stopped", "engine_running",
                 "engine_running", "crash_engine", "engine_stopped", "engine_running"])


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


def disk_observation(data):
    usage = os.statvfs(data)
    return {"capacity_bytes": usage.f_blocks * usage.f_frsize,
            "available_bytes": usage.f_bavail * usage.f_frsize}


def require_disk_space(data, needed=0):
    usage = disk_observation(data)
    if usage["available_bytes"] - needed < DISK_RESERVE_BYTES:
        raise RuntimeError("installed journey requires a 2 GiB free disk reserve")
    return usage


def engine_paths(data):
    measure = perf_module()
    try:
        installation = measure["read_strict_json"](
            data / "receipts/source-home-installation.json",
            MAX_INSTALL_RECEIPT_BYTES, "installation receipt")
        manifest = measure["read_strict_json"](
            data / "components.json", MAX_COMPONENT_MANIFEST_BYTES,
            "installed component manifest")
    except measure["MeasurementError"] as error:
        raise RuntimeError(str(error)) from error
    platform = installation["platform"]
    component = manifest["external"]["llama-server"]
    info = component["platforms"][platform]
    bundle = data / UPSTREAM["relative"](info["install_path"])
    return platform, component, info, bundle


def is_installed_native(path, data):
    return any(path.is_relative_to(data / name) for name in ("bin", "libexec"))


def installed_engine_artifact(data):
    _, _, info, bundle = engine_paths(data)
    return (bundle / info["binary_path"]).resolve(), engine_receipt(data)["executable_sha256"]


def engine_receipt(data):
    platform, component, info, bundle = engine_paths(data)
    path = bundle / ".elastos-engine.json"
    if not path.is_file():
        raise RuntimeError("source Home requires SETUP_SOURCE_HOME_INSTALL_LLAMA_SERVER=1 before the model journey")
    receipt = json.loads(UPSTREAM["regular"](path).read_bytes())
    assert receipt["schema"] == "elastos.local-model-engine/v2"
    assert receipt["platform"] == platform and receipt["version"] == component["version"]
    assert receipt["archive_sha256"] == info["checksum"]
    entries = receipt["entries"]
    assert isinstance(entries, list) and 0 < len(entries) <= 1024
    names = set()
    for entry in entries:
        name = entry["path"] if entry["path"] == "_elastos_object.json" else UPSTREAM["relative"](entry["path"])
        assert entry["type"] == "file" and name not in names
        names.add(name)
        assert "sha256:" + digest(UPSTREAM["regular"](bundle / name)) == entry["sha256"]
    binary = UPSTREAM["relative"](info["binary_path"])
    assert binary in names and os.access(bundle / binary, os.X_OK)
    recipes = json.loads(Path("scripts/release-upstream-recipes.json").read_bytes())["recipes"]
    recipe, = [row for row in recipes if row["component"] == "llama-server" and row["platform"] == platform]
    assert recipe["install_path"] == info["install_path"] and recipe["binary_path"] == binary
    assert recipe["root"] == "llama-" + component["version"]
    provenance = json.loads(UPSTREAM["regular"](bundle / "PROVENANCE.json").read_bytes())
    recipe_sha = hashlib.sha256(UPSTREAM["canonical"](UPSTREAM["public_recipe"](recipe))).hexdigest()
    assert provenance["recipe_sha256"] == recipe_sha
    assert provenance["upstream"] == UPSTREAM["source_record"](recipe["source"])
    return {"scope": "preinstalled source prerequisite; Runtime Use verifies this engine",
            "signed_release_on_demand_acquisition": "separate acceptance proof",
            "platform": platform, "version": component["version"],
            "archive_sha256": receipt["archive_sha256"], "recipe_sha256": recipe_sha,
            "receipt_sha256": digest(path), "executable_sha256": digest(bundle / binary)}


def process_table():
    """Fail-closed process census. Identity is pid, uid, and start time."""
    try:
        proc = _REAL_POPEN(
            ["ps", "-axww", "-o", "pid=,ppid=,uid=,lstart=,args="],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        output, _err = proc.communicate(timeout=5)
        if proc.returncode != 0:
            raise RuntimeError("process census is unreadable")
    except (OSError, subprocess.SubprocessError) as error:
        raise RuntimeError("process census is unreadable") from error
    rows = {}
    for line in output.splitlines():
        if not line.strip():
            continue
        fields = line.strip().split(None, 8)
        measure = perf_module()
        try:
            pid = measure["parse_ascii_uint"](fields[0], "process census is unreadable") if len(fields) == 9 else None
            ppid = measure["parse_ascii_uint"](fields[1], "process census is unreadable") if pid is not None else None
            uid = measure["parse_ascii_uint"](fields[2], "process census is unreadable") if pid is not None else None
        except measure["MeasurementError"] as error:
            raise RuntimeError("process census is unreadable") from error
        if pid is None:
            raise RuntimeError("process census is unreadable")
        try:
            start = measure["canonical_start"](" ".join(fields[3:8]))
        except measure["MeasurementError"] as error:
            raise RuntimeError("process census is unreadable") from error
        row = {
            "ppid": ppid,
            "uid": uid,
            "start": start,
            "command": fields[8],
        }
        if Path("/proc/self/stat").is_file():
            ticks = _linux_start_ticks(pid)
            if ticks is None:
                # A process that exited between ps and /proc is gone. A live
                # pid whose stat cannot be read still fails the census.
                if not (Path("/proc") / str(pid) / "stat").exists():
                    continue
                raise RuntimeError("process census is unreadable")
            row["start_ticks"] = ticks
        rows[pid] = row
    if os.getpid() not in rows:
        raise RuntimeError("process census is unreadable")
    return rows


def _linux_start_ticks(pid):
    """Kernel start ticks for one live PID. A missing or unreadable stat is refused."""
    try:
        text = (Path("/proc") / str(pid) / "stat").read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        return None
    close = text.rfind(")")
    fields = text[close + 2:].split() if close >= 0 else []
    if len(fields) < 20:
        return None
    try:
        return perf_module()["parse_ascii_uint"](
            fields[19], "process census is unreadable")
    except (TypeError, ValueError, perf_module()["MeasurementError"]):
        return None


def process_rows():
    """Compatibility census for journeys outside idle RAM. Prefer process_table."""
    table = process_table()
    return {pid: {"ppid": row["ppid"], "start": row["start"], "command": row["command"],
                  "uid": row["uid"]}
            for pid, row in table.items()}


def runs_installed_provider(pid, command, installed):
    """Identify an installed provider by its argv path or by /proc/<pid>/exe."""
    if command.startswith(installed):
        return True
    try:
        executable = os.readlink(Path("/proc") / str(pid) / "exe")
    except OSError as error:
        # A missing /proc entry is ENOENT or ESRCH (macOS has no /proc). EACCES/EPERM is
        # another user's process (e.g. root on a CI runner): the installed provider runs
        # as this job's user, so a process we may not inspect is never it.
        if error.errno in (errno.ENOENT, errno.ESRCH, errno.EACCES, errno.EPERM):
            return False
        raise
    return os.path.realpath(executable) == os.path.realpath(installed)


def safe_process_role(name):
    """A receipt role is a public component name. Anything else stays other."""
    if not isinstance(name, str) or name not in perf_module()["public_component_names"]():
        return "other"
    role = name.replace("-", "_")
    if re.fullmatch(r"[a-z0-9_]{1,32}", role):
        return role
    return "other"


def path_segment(command, name):
    """True when /name is a whole path token, not a prefix of a longer name."""
    needle = "/" + name
    start = 0
    while True:
        index = command.find(needle, start)
        if index < 0:
            return False
        after = index + len(needle)
        if after == len(command) or command[after].isspace():
            return True
        start = after


def installed_binary_name(command, data):
    """The installed basename of argv[0] or a sandbox-exec remainder. Arguments never name a role."""
    token = command.split(" ", 1)[0] if isinstance(command, str) else ""
    remainder = _sandbox_exec_remainder(command) if isinstance(command, str) else None
    candidates = [token]
    if remainder:
        candidates.append(remainder.split(" ", 1)[0])
    for candidate in candidates:
        for form in _path_forms(data):
            for folder in ("bin", "libexec"):
                prefix = form.rstrip("/") + "/" + folder + "/"
                if candidate.startswith(prefix):
                    name = candidate[len(prefix):]
                    if name and "/" not in name:
                        return name
        if candidate.endswith("/llama-server") or candidate == "llama-server":
            return "llama-server"
    return None


MAX_HOME_CGROUP_PIDS = 512
MAX_HOME_CGROUP_CENSUS_BYTES = 8192
MAX_SIGNING_DIAGNOSTIC_BYTES = 65536


def home_cgroup_pids(directory):
    """PIDs in the measured Home cgroup. An unreadable census is refused."""
    path = Path(directory) / "cgroup.procs"
    measure = perf_module()
    try:
        raw = measure["read_regular_bytes"](
            path, MAX_HOME_CGROUP_CENSUS_BYTES, "idle memory cgroup census")
        text = raw.decode("utf-8")
        values = text.split()
        pids = [measure["parse_ascii_uint"](value, "idle memory cgroup census is unreadable")
                for value in values]
    except RuntimeError:
        raise _fail("idle memory cgroup census is unreadable") from None
    except (OSError, UnicodeError, ValueError, KeyError) as error:
        raise _fail("idle memory cgroup census is unreadable") from error
    except Exception as error:
        if isinstance(error, measure["MeasurementError"]):
            raise _fail("idle memory cgroup census is unreadable") from error
        raise
    if (not pids or len(pids) > MAX_HOME_CGROUP_PIDS or len(set(pids)) != len(pids)
            or any(pid <= 0 for pid in pids)):
        raise _fail("idle memory cgroup census is unreadable")
    return set(pids)


def require_owned_cgroup_agreement(owned, directory):
    """Refuse a sample whose ps ownership list is not the Home cgroup census."""
    if not isinstance(owned, dict) or not owned:
        raise _fail("owned process list is empty")
    if home_cgroup_pids(directory) != set(owned):
        raise _fail("owned process list disagrees with the Home cgroup")


def match_installed_executable(pid, command, data, installed_binaries=None):
    """True when this process runs an installed Home binary, copy, or sandbox wrapper."""
    data = Path(data)
    names = list(installed_binaries) if installed_binaries is not None else []
    if not names:
        try:
            measure = perf_module()
            names = []
            for path in (data / "bin").iterdir():
                if not path.is_file():
                    continue
                name = path.name
                if (name in CLASSIFIED_BIN_NAMES
                        or name in SOURCE_HOME_EXTRA_NATIVE
                        or measure["_release_binary_name"](name)):
                    names.append(name)
        except OSError:
            names = []
    executable = _proc_executable(pid) if isinstance(pid, int) else ""
    if executable:
        real_exe = os.path.realpath(executable)
        for name in names:
            installed = data / "bin" / name
            try:
                if real_exe == os.path.realpath(installed):
                    return name
            except OSError:
                pass
        if _is_provider_copy_path(executable, data) or _is_provider_copy_path(real_exe, data):
            return "provider-copy"
        return None
    for name in names:
        installed = data / "bin" / name
        if _command_starts_with_path(command, installed):
            return name
        libexec = data / "libexec" / name
        if _command_starts_with_path(command, libexec):
            return name
    if _command_starts_with_provider_copy(command, data) is not None:
        return "provider-copy"
    remainder = _sandbox_exec_remainder(command)
    if remainder is not None:
        for name in names:
            installed = data / "bin" / name
            if _command_starts_with_path(remainder, installed):
                return name
        if _command_starts_with_provider_copy(remainder, data) is not None:
            return "provider-copy"
    for form in _path_forms(data):
        for folder in ("bin", "libexec"):
            prefix = form.rstrip("/") + "/" + folder + "/"
            token = command.split(" ", 1)[0] if isinstance(command, str) else ""
            if token.startswith(prefix) or (isinstance(command, str) and command.startswith(prefix)):
                return token[len(prefix):].split("/", 1)[0] or "other"
    return None


def _same_process_identity(latest, ident):
    if latest.get("uid") != ident.get("uid") or latest.get("start") != ident.get("start"):
        return False
    if "start_ticks" in ident or "start_ticks" in latest:
        return latest.get("start_ticks") == ident.get("start_ticks")
    return True


def owned_processes(rows, runtime_pid, data):
    owned = {}
    data = Path(data)
    provider = str(data / "bin/model-provider")
    data_forms = _path_forms(data)
    runtime_command = rows.get(runtime_pid, {}).get("command", "")
    root_owned = any(
        runtime_command.startswith(form.rstrip("/") + "/bin/elastos")
        or _command_starts_with_path(runtime_command, Path(form) / "bin/elastos")
        for form in data_forms)
    for pid, row in rows.items():
        command = row["command"]
        remainder = _sandbox_exec_remainder(command)
        provider_process = (
            runs_installed_provider(pid, command, provider)
            or _process_runs_provider(pid, command, Path(provider)))
        path_owned = (
            provider_process
            or any(command.startswith(form.rstrip("/") + "/bin/")
                   or command.startswith(form.rstrip("/") + "/libexec/")
                   for form in data_forms)
            or _command_starts_with_provider_copy(command, data) is not None
            or (remainder is not None and (
                any(remainder.startswith(form.rstrip("/") + "/bin/")
                    or remainder.startswith(form.rstrip("/") + "/libexec/")
                    for form in data_forms)
                or _command_starts_with_provider_copy(remainder, data) is not None)))
        matched_early = None
        if not path_owned:
            # argv already named an installed path. Read /proc exe only when
            # the command line does not, so a non-model provider still counts.
            matched_early = match_installed_executable(pid, command, data)
            path_owned = matched_early is not None
        parent, visited = pid, set()
        while parent in rows and parent not in visited and parent != runtime_pid:
            visited.add(parent)
            parent = rows[parent]["ppid"]
        if not path_owned and (not root_owned or parent != runtime_pid):
            continue
        matched = matched_early
        named = installed_binary_name(command, data)
        if named is None and matched not in (None, "provider-copy", "other"):
            named = matched
        # The guard re-execs model-provider, so the flag stays ahead of the executable.
        role = ("runtime" if pid == runtime_pid else
                "guard" if " --internal-local-llama-guard" in command else
                "model_provider" if provider_process else
                "llama_server" if "/llama-server" in (
                    remainder or command.split(" ", 1)[0]) else
                safe_process_role(named) if named else "other")
        owned[pid] = dict(row, role=role)
    return owned


CENSUS_ROLES = ("runtime", "model_provider", "guard", "llama_server", "other")


def process_counts(rows):
    """Named providers still count in other, so earlier receipts keep their totals."""
    counts = {role: 0 for role in CENSUS_ROLES}
    for row in rows.values():
        role = row.get("role")
        counts[role if role in counts else "other"] += 1
    return counts


def cleanup_runtime(child, data, allow_group=True):
    try:
        known = owned_processes(process_rows(), child.pid, data)
    except (OSError, ValueError, subprocess.SubprocessError):
        known = None
    before = process_counts(known or {})
    def signal_runtime_group(action):
        # poll() can reap an exited Runtime. Its former group id then needs the
        # same birth/command proof as every individual descendant before a signal.
        original = (known or {}).get(child.pid)
        if original is None or original["role"] != "runtime" or child.poll() is not None:
            return
        latest = process_rows().get(child.pid)
        if latest and latest["start"] == original["start"] and latest["command"] == original["command"]:
            try:
                if allow_group:
                    os.killpg(child.pid, action)
                else:
                    os.kill(child.pid, action)
            except ProcessLookupError:
                pass
    signal_runtime_group(signal.SIGTERM)
    try:
        child.wait(timeout=15)
    except subprocess.TimeoutExpired:
        signal_runtime_group(signal.SIGKILL)
        child.wait(timeout=5)
    if known is None:
        return {"status": "failed", "reason": "process census unavailable", "before": before}

    def survivors():
        rows = process_rows()
        current = owned_processes(rows, child.pid, data)
        # Keep observed children in scope after reparenting, with PID reuse checked.
        for pid, row in known.items():
            if pid in rows and rows[pid]["start"] == row["start"] and rows[pid]["command"] == row["command"]:
                current[pid] = dict(rows[pid], role=row["role"])
        known.update(current)
        return current

    remaining = survivors()
    for action in (signal.SIGTERM, signal.SIGKILL):
        if not remaining:
            break
        for pid, row in remaining.items():
            latest = process_rows().get(pid)
            if latest and latest["start"] == row["start"] and latest["command"] == row["command"]:
                try:
                    os.kill(pid, action)
                except ProcessLookupError:
                    pass
        deadline = time.monotonic() + 5
        while remaining and time.monotonic() < deadline:
            time.sleep(.1)
            remaining = survivors()
    return {"status": "passed" if not remaining else "failed",
            "before": before, "after": process_counts(remaining)}


def free_port(kind=socket.SOCK_STREAM):
    with socket.socket(socket.AF_INET, kind) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def wait_healthy(child, address, label, stop=None, evidence=None, probe=None):
    """Refuse a Runtime that stops before health or leaves observation.

    The message names the observed status or signal and the evidence file the
    harness already writes. Runtime output stays in its private log; it never
    reaches a CI log line, redacted or not.
    """
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline and not (stop and stop.is_set()):
        code = child.poll()
        if code is not None:
            status = (f" (exit {code})" if code >= 0 else f" (signal {-code})") if type(code) is int else ""
            raise AssertionError(f"installed {label} did not become healthy{status}"
                                 + failure_suffix(getattr(child, "failure", None))
                                 + (f"; evidence: {evidence}" if evidence else ""))
        try:
            if probe:
                if probe() == 200:
                    return
                continue
            with urllib.request.urlopen(f"http://{address}/healthz", timeout=1) as response:
                if response.status == 200:
                    return
        except (OSError, subprocess.SubprocessError):
            time.sleep(0.25)
    raise RuntimeError(f"installed {label} health deadline")


def post_json(url, body, token=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, json.dumps(body).encode(), headers)
    with urllib.request.urlopen(request, timeout=60) as response:
        return json.loads(response.read(1024 * 1024))


def serve_as_seed(data):
    """Make this data dir a seed: a node that serves publisher content (Runtime's Publisher artifacts root)."""
    path = data
    for part in ("ElastOS", "SystemServices", "Publisher", "artifacts"):
        path = path / part
        path.mkdir(mode=0o700, exist_ok=True)


def sign_fixture_install(home, data, bundle_cid_bin=None, *, package_documents=False, log_path=None):
    """Bind this journey's final component bytes to its disposable publisher."""
    command = [sys.executable, str(Path(__file__).with_name("holder-canary-fixture.py")),
               "sign-install", str(home), str(data), str(data / "bin/elastos"), "--freeze-installed"]
    if package_documents:
        command.append("--package-documents")
    if bundle_cid_bin is not None:
        command.extend(["--bundle-cid-bin", str(bundle_cid_bin)])
    try:
        subprocess.run(
            command, check=True, timeout=60,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired, OSError) as error:
        _write_signing_diagnostics(home, error, log_path=log_path)
        raise RuntimeError("fixture signing failed") from error


def _write_signing_diagnostics(home, error, log_path=None):
    """Keep signing stdout and stderr in a private log. The public cause stays fixed."""
    chunks = []
    for attr in ("stdout", "stderr", "output"):
        value = getattr(error, attr, None)
        if isinstance(value, bytes):
            chunks.append(value)
        elif isinstance(value, str):
            chunks.append(value.encode("utf-8", "replace"))
    payload = b"".join(chunks)[:MAX_SIGNING_DIAGNOSTIC_BYTES]
    if not payload:
        payload = b"fixture signing failed\n"
    path = Path(log_path) if log_path is not None else Path(home) / "fixture-signing.private.log"
    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
    try:
        descriptor = os.open(path, flags, 0o600)
    except OSError:
        return
    try:
        os.fchmod(descriptor, 0o600)
        view = memoryview(payload)
        while view:
            written = os.write(descriptor, view)
            view = view[written:]
        os.fsync(descriptor)
    except OSError:
        pass
    finally:
        os.close(descriptor)


def start_holder(home, data, consumer_data, consumer_environment, evidence=None):
    """Start the separate holder Home and name it as the consumer's one Carrier peer.

    The holder gateway starts its own Kubo with the pinned package before health.
    Production serves model packages from a seed, so the holder is one: an
    ordinary Home serves peers only files its people publish to their contacts.
    """
    environment = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(data.parent))
    serve_as_seed(data)
    subprocess.run([sys.executable, str(Path(__file__).with_name("holder-canary-fixture.py")),
                    "restrict-components", str(data), str(data / "components.json"),
                    "localhost-provider", "ipfs-provider", "kubo"], check=True, timeout=30)
    sign_fixture_install(home, data)
    installed, number = str(data / "bin/elastos"), free_port()
    with (home / "holder-runtime.private.log").open("wb") as log:
        child = subprocess.Popen([installed, "gateway", "--addr", f"127.0.0.1:{number}"], env=environment,
                                 stdout=log, stderr=log, start_new_session=True)
    try:
        wait_healthy(child, f"localhost:{number}", "holder Runtime", evidence=evidence)
        deadline = time.monotonic() + 30
        while not (data / "gateway-runtime-coords.json").is_file() and time.monotonic() < deadline:
            time.sleep(0.25)
        coords = json.loads((data / "gateway-runtime-coords.json").read_text())
        api = coords["api_url"].rstrip("/")
        token = post_json(api + "/api/auth/attach", {"secret": coords["attach_secret"], "scope": "shell"})["token"]
        ticket = post_json(api + "/api/provider/peer/get_ticket", {}, token)["data"]["ticket"]
        did = json.loads(subprocess.check_output([installed, "node", "info", "--json"], env=environment,
                                                 text=True, timeout=60))["did"]
        subprocess.run([str(consumer_data / "bin/elastos"), "node", "peer", "add", "--did", did, "--ticket", ticket, "--json"],
                       env=consumer_environment, stdout=subprocess.DEVNULL, check=True, timeout=60)
    except BaseException:
        cleanup_runtime(child, data)
        raise
    return child, {"holder_did": did, "consumer_holder_route": "operator peer store ticket"}


def consumer_root_block(data, cid):
    """Observe the package root in the consumer's Kubo blockstore after Get.

    Every piece read resolves its path through this root, and local reads are
    offline-only, so an absent root means every admitted byte came over Carrier.
    """
    blocks = data / "ipfs-repo/blocks"
    sharding = blocks / "SHARDING"
    # Runtime admits only Kubo's default flatfs layout: blocks/<next-to-last 2>/<base32 multihash>.data.
    if not sharding.is_file() or sharding.read_text().strip() != "/repo/flatfs/shard/v1/next-to-last/2":
        return "unobserved"
    encoded = cid[1:].upper()
    raw = base64.b32decode(encoded + "=" * (-len(encoded) % 8))
    if cid[0] != "b" or raw[:2] != b"\x01\x70":
        return "unobserved"
    key = base64.b32encode(raw[2:]).decode().rstrip("=")
    return "present" if (blocks / key[-3:-1] / f"{key}.data").exists() else "absent"


class RepairRuntime:
    """Own the installed Home and its one deliberate interrupted-Get restart."""
    def __init__(self, home, data, address, environment, *, provider_sha, evidence=None):
        self.home, self.data, self.address, self.environment = home, data, address, environment
        self.evidence = evidence
        self.provider_sha = provider_sha
        self.control = home / "repair-control"
        self.control.mkdir(mode=0o700)
        self.log = (home / "journey-runtime.private.log").open("wb")
        self.engine_fds = {}
        self.stop = threading.Event()
        self.launch_lock = threading.Lock()
        self.error = None
        self.failure = None
        try:
            self.launch()
            self.record = {"runtime_episodes": [self.identity()], "actions": []}
        except BaseException:
            if hasattr(self, "child"):
                cleanup_runtime(self.child, self.data)
            self.log.close()
            raise
        self.thread = threading.Thread(target=self.observe, daemon=True)
        self.thread.start()

    @property
    def pid(self):
        return self.child.pid

    def poll(self):
        return self.child.poll()

    def wait(self, timeout=None):
        return self.child.wait(timeout=timeout)

    def launch(self):
        with self.launch_lock:
            if self.stop.is_set():
                raise RuntimeError("repair journey owner is stopping")
            self.child = subprocess.Popen([str(self.data / "bin/elastos"), "gateway", "--addr", self.address],
                                          env=self.environment, stdout=self.log, stderr=self.log, start_new_session=True)
            return self.child

    def identity(self):
        row = linux_process_identity(self.child.pid)
        return {"pid": row["pid"], "start_ticks": row["start_ticks"], "exe_sha256": digest(Path(row["executable"]))}

    def engine_running(self):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and not self.stop.is_set():
            rows = owned_processes(process_rows(), self.pid, self.data)
            if any(row["role"] == "guard" for row in rows.values()):
                raise RuntimeError("repair journey observed retired guard process")
            providers = [pid for pid, row in rows.items() if row["role"] == "model_provider"]
            if any(row["ppid"] in providers for row in rows.values()):
                raise RuntimeError("repair journey model-provider owns a child process")
            engines = [pid for pid, row in rows.items() if row["role"] == "llama_server"]
            if len(engines) > 1:
                raise RuntimeError("repair journey observed a second local engine")
            if engines:
                pid, = engines
                if rows[pid]["ppid"] != self.pid:
                    raise RuntimeError("repair journey engine parent differs")
                if len(providers) != 1 or rows[providers[0]]["ppid"] != self.pid:
                    raise RuntimeError("repair journey model-provider parent differs")
                native, fds = [], {}
                try:
                    for member, role in ((pid, "llama_server"), (providers[0], "model_provider")):
                        row = linux_process_identity(member)
                        if row["uid"] != os.getuid() or row["parent"] != self.pid:
                            raise RuntimeError("repair journey native process ownership differs")
                        if member == pid:
                            fds[member] = os.pidfd_open(member, 0)
                            if pidfd_exited(fds[member]) or not same_process(row, linux_process_identity(member)):
                                raise RuntimeError("repair journey native process changed during pidfd binding")
                            path, expected = installed_engine_artifact(self.data)
                        else:
                            path = (self.data / "bin/model-provider").resolve()
                            expected = self.provider_sha
                        if (row["executable"] != str(path) or not is_installed_native(path, self.data)
                                or digest(path) != expected):
                            raise RuntimeError("repair journey native artifact binding differs")
                        latest = linux_process_identity(member)
                        if not same_process(row, latest) or latest["parent"] != self.pid:
                            raise RuntimeError("repair journey native process ownership differs")
                        native.append({"role": role, "pid": member, "start_ticks": row["start_ticks"], "exe_sha256": expected})
                except BaseException:
                    for fd in fds.values():
                        os.close(fd)
                    raise
                self.engine_fds = fds
                self.record["native_processes"] = native
                return {"engine_pid": pid, "engine_start_ticks": native[0]["start_ticks"], "runtime_owned_engine": True}
            time.sleep(.05)
        raise RuntimeError("repair journey engine deadline")

    def engine_stopped(self):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and not self.stop.is_set():
            if self.engine_fds and all(pidfd_exited(fd) for fd in self.engine_fds.values()):
                for fd in self.engine_fds.values():
                    os.close(fd)
                self.engine_fds.clear()
                return {"whole_engine_exit": True, "runtime_unchanged": self.child.poll() is None and self.identity() == self.record["runtime_episodes"][0]}
            time.sleep(.05)
        raise RuntimeError("repair journey Stop closure deadline")

    def restart_get(self):
        weights = self.data / "model-preparation/stage/weights.gguf"
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline and not self.stop.is_set():
            try:
                size = weights.lstat().st_size
                if size >= 8 * 1024 ** 2:
                    break
            except FileNotFoundError:
                pass
            time.sleep(.02)
        else:
            raise RuntimeError("repair journey partial Get deadline")
        # Popen is the direct reap owner. Only this installed Runtime is killed.
        self.child.kill()
        self.child.wait(timeout=5)
        cleanup = cleanup_runtime(self.child, self.data)
        if cleanup["status"] != "passed":
            raise RuntimeError("repair journey interrupted Home cleanup failed")
        fd = os.open(weights, os.O_RDONLY | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as source:
            metadata = os.fstat(source.fileno())
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid() or metadata.st_nlink != 1:
                raise RuntimeError("repair journey kept weights ownership differs")
            whole = metadata.st_size - metadata.st_size % 65536
            if not 0 < whole < 1117320736:
                raise RuntimeError("repair journey requires partial pinned Qwen weights")
            value = hashlib.sha256()
            remaining = whole
            while remaining:
                if self.stop.is_set():
                    raise RuntimeError("repair journey owner stopped during prefix binding")
                part = source.read(min(1024 ** 2, remaining))
                if not part:
                    raise RuntimeError("repair journey kept prefix changed")
                value.update(part)
                remaining -= len(part)
        self.kept = {"weights_bytes": whole, "weights_prefix_sha256": value.hexdigest(), "interrupted_process_cleanup": cleanup}
        self.launch()
        wait_healthy(self.child, self.address, "restarted Runtime", self.stop, evidence=self.evidence)
        self.record["runtime_episodes"].append(self.identity())
        if weights.lstat().st_size < whole:
            raise RuntimeError("repair journey restart lost its kept prefix")
        return {**self.kept, "home_restarted": True}

    def observe(self):
        previous, phase = 0, "control_request"
        try:
            while not self.stop.wait(.05):
                request = take_private_json(self.control / "request.json")
                if request is NO_PRIVATE_JSON:
                    continue
                if (not isinstance(request, dict) or set(request) != {"id", "action"}
                        or type(request["id"]) is not int or request["id"] != previous + 1
                        or len(self.record["actions"]) >= 4):
                    raise RuntimeError("repair journey control binding differs")
                action = request["action"]
                if action not in ("engine_running", "engine_stopped", "restart_get") or action in self.record["actions"]:
                    raise RuntimeError("repair journey control action differs")
                phase = "stage_" + action
                response = getattr(self, action)()
                phase = "control_request"
                previous = request["id"]
                self.record["actions"].append(action)
                private_json(self.control / "response.json", {"id": previous, "status": "passed", **response})
        except BaseException as error:
            self.failure = observer_failure(phase, error, (self.home, self.data))
            self.record["control_failure"] = self.failure
            self.error = "installed_model_repair_control_failed"
            private_json(self.control / "response.json", {"id": previous + 1, "status": "failed"})

    def finish(self):
        self.stop.set()
        self.thread.join(timeout=125)
        for fd in self.engine_fds.values():
            os.close(fd)
        self.engine_fds.clear()
        with self.launch_lock:
            result = cleanup_runtime(self.child, self.data)
            self.log.close()
        if self.thread.is_alive() or self.error:
            result["status"] = "failed"
        self.record["process_cleanup"] = result
        return result

    def retry_receipt(self, ui, expected_sha):
        operation = ui["model_repair"]["retry_operation_id"]
        if not re.fullmatch("[0-9a-f]{64}", operation):
            raise RuntimeError("repair journey Retry binding differs")
        text = bounded_text(self.home / "journey-runtime.private.log", 16 * 1024 ** 2)
        text = re.sub(r"\x1b\[[0-9;]*m", "", text)
        rows = {}
        for message, fields in (("resumed", ("completed_bytes",)), ("remaining weights read", ("completed_bytes", "weights_offset"))):
            lines = [line for line in text.splitlines() if "private model preparation " + message in line and "operation_id=" + operation in line]
            if len(lines) != 1:
                raise RuntimeError("repair journey remaining fetch evidence is incomplete")
            rows[message] = {}
            for field in fields:
                value = re.search(r"\b" + field + r"=([0-9]+)\b", lines[0])
                if value is None:
                    raise RuntimeError("repair journey remaining fetch field is incomplete")
                rows[message][field] = int(value[1])
        if (rows["remaining weights read"]["weights_offset"] != self.kept["weights_bytes"]
                or rows["resumed"]["completed_bytes"] < self.kept["weights_bytes"]
                or rows["remaining weights read"]["completed_bytes"] != rows["resumed"]["completed_bytes"]):
            raise RuntimeError("repair journey Retry restarted its retained weights")
        state = json.loads(bounded_text(self.data / "model-preparation/state.json", 8 * 1024 ** 2))
        record = next(row for row in state["records"] if row["operation_id"] == operation)
        if record["state"] != "admitted" or not re.fullmatch("[0-9a-f]{64}", record["admission_id"]):
            raise RuntimeError("repair journey final admission binding differs")
        admitted = self.data / ("model-preparation/admitted-" + record["admission_id"]) / "weights.gguf"
        value = hashlib.sha256()
        with admitted.open("rb") as source:
            remaining = self.kept["weights_bytes"]
            while remaining:
                part = source.read(min(1024 ** 2, remaining))
                if not part:
                    raise RuntimeError("repair journey admitted prefix is incomplete")
                value.update(part)
                remaining -= len(part)
        if value.hexdigest() != self.kept["weights_prefix_sha256"] or digest(admitted) != expected_sha:
            raise RuntimeError("repair journey retained or final pinned weights differ")
        return {**self.kept, "operation_id": operation, "resumed_completed_bytes": rows["resumed"]["completed_bytes"],
                "first_remaining_weights_offset": rows["remaining weights read"]["weights_offset"],
                "remaining_weights_bytes": admitted.stat().st_size - self.kept["weights_bytes"],
                "admitted_weights_sha256": expected_sha, "retained_prefix_matches_admitted": True}


def run(home, data, evidence, model=True, carrier=False, memory_gib=0, repair=False):
    if (evidence / "home-journey.json").exists() or (evidence / "home-journey.json").is_symlink():
        raise RuntimeError("installed journey requires fresh UI evidence")
    preparation_started = time.monotonic()
    evidence.mkdir(parents=True, exist_ok=True)
    installed = data / "bin/elastos"
    receipt = json.loads((data / "receipts/source-home-installation.json").read_text())
    runtime_sha = digest(installed)
    candidate = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    # Inspect the installation receipt and the installed bytes before launch.
    source_tree = subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True).strip()
    assert candidate == receipt["source"]["commit"] and source_tree == receipt["source"]["tree"]
    assert receipt["source"]["clean"] is True and receipt["runtime"]["parity"] is True
    assert runtime_sha == receipt["runtime"]["installed_sha256"].removeprefix("sha256:")
    assert receipt["runtime"]["built_sha256"] == receipt["runtime"]["installed_sha256"]
    assert "sha256:" + digest(data / "components.json") == receipt["components_sha256"]
    manifest = json.loads((data / "components.json").read_text())
    provider_checksum = manifest["external"]["model-provider"]["platforms"][receipt["platform"]]["checksum"]
    assert provider_checksum == "sha256:" + digest(data / "bin/model-provider")
    provider_sha = provider_checksum.removeprefix("sha256:")
    record = {"candidate": candidate, "source_tree": source_tree,
              "installed_runtime_sha256": runtime_sha, "installation_receipt_sha256": digest(data / "receipts/source-home-installation.json"),
              "installed_model_provider_sha256": provider_sha,
              "source_components_sha256": digest(data / "components.json"), "results": {}}
    if model:
        record["installed_engine"] = engine_receipt(data)
    else:
        _, _, _, bundle = engine_paths(data)
        absent_paths = (data / "bin/llama-server", bundle, data / "capsules/llama-server")
        assert all(not path.exists() and not path.is_symlink() for path in absent_paths)
        record["engine_absent"] = True
        record["engine_absent_after_ui"] = False
    record["disk_before"] = disk_observation(data)
    (evidence / "installed-journeys.json").write_text(json.dumps(record, indent=2) + "\n")
    require_disk_space(data)
    environment = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(data.parent),
                       ELASTOS_MODEL_TIMING_DIAGNOSTICS="1")
    inputs = Path(os.environ.get("CI_MODEL_INPUTS", str(home / "model-inputs/inputs")))
    # Package, its Kubo blocks and the admitted model cache can each own a copy.
    needed = 3 * sum(path.stat().st_size for path in inputs.iterdir() if path.is_file())
    if repair:
        needed += 3 * sum(path.stat().st_size for path in (inputs.parent / "qwen-inputs").iterdir() if path.is_file())
    require_disk_space(data, needed)
    holder = holder_data = None
    package_data = data
    if carrier:
        # Only a separate holder Home's Kubo holds the package. The consumer knows the
        # holder as one Carrier peer, so its Get reads every piece over Carrier.
        holder_home = home.parent / f"{home.name}-holder"
        holder_data = package_data = fresh_fixture(home, data, holder_home, include_engine=False)
        for owner in (holder_data, data):
            with (owner / "config.toml").open("a") as config:
                config.write(f'carrier_bind_addr = "127.0.0.1:{free_port(socket.SOCK_DGRAM)}"\n')
    subprocess.run(["node", "scripts/ci-model-package.mjs", str(package_data), str(data), str(inputs), str(evidence), *(["--model-repair"] if repair else [])],
                   env=environment, check=True)
    sign_fixture_install(home, data)
    record["fixture_package_receipt_sha256"] = digest(evidence / "package.json")
    record["fixture_components_sha256"] = digest(data / "components.json")
    cid = json.loads((evidence / "package.json").read_text())["cid"]
    require_disk_space(data)
    prior = owned_processes(process_rows(), -1, data)
    record["processes_before_launch"] = process_counts(prior)
    if prior:
        raise RuntimeError("installed journey fixture already owns running processes")
    if carrier:
        assert not (data / "ipfs-repo").exists() and not (data / "ipfs-repo").is_symlink(), "consumer Home starts without the package"
        holder, record["package_holder"] = start_holder(holder_home, holder_data, data, environment,
                                                       evidence=evidence / "installed-journeys.json")
    number = free_port()
    address = f"localhost:{number}"
    started = time.monotonic()
    record["fixture_preparation_seconds"] = round(started - preparation_started, 2)
    # Runtime logs stay private in the isolated Home; upload receipts/screenshots
    # only. A wait_healthy failure names its status and that evidence file.
    finite = None
    repair_runtime = None
    log = None
    try:
        if repair:
            repair_runtime = RepairRuntime(home, data, f"127.0.0.1:{number}", environment,
                                           provider_sha=provider_sha, evidence=evidence / "installed-journeys.json")
            child = repair_runtime
        elif memory_gib:
            finite = FiniteRuntime(home, data, f"127.0.0.1:{number}", environment, memory_gib)
            if holder:
                finite.outside.append(holder.pid)
            child = finite.start()
        else:
            log = (home / "journey-runtime.private.log").open("wb")
            child = subprocess.Popen([str(installed), "gateway", "--addr", f"127.0.0.1:{number}"], env=environment, stdout=log, stderr=log, start_new_session=True)
    except BaseException:
        if finite:
            record["finite_memory"] = finite.finish()
            record["process_cleanup"] = {"status": record["finite_memory"]["status"]}
            record["results"]["finite_memory_boundary"] = record["finite_memory"]["status"]
            (evidence / "installed-journeys.json").write_text(json.dumps(record, indent=2) + "\n")
        if holder:
            cleanup_runtime(holder, holder_data)
        raise
    try:
        wait_healthy(child, address, "Runtime", evidence=evidence / "installed-journeys.json")
        command = ["node", "scripts/ci-installed-home-journey.mjs", f"http://{address}", str(evidence), str(data)]
        if finite:
            command += ["--memory-refusal" if memory_gib == 1 else "--resource-lifecycle", str(finite.control)]
        elif repair:
            command += ["--model-repair", str(repair_runtime.control)]
        if model:
            observer = TIMING["ModelTimingObserver"](child, data, started)
            try:
                with observer:
                    if finite:
                        browser_owner = subprocess.Popen(command, env=environment)
                        finite.outside.append(browser_owner.pid)
                        try:
                            deadline = time.monotonic() + 1500
                            while browser_owner.poll() is None and time.monotonic() < deadline and not finite.error:
                                time.sleep(.1)
                            if browser_owner.poll() != 0 or finite.error:
                                raise RuntimeError("finite installed UI journey failed" + failure_suffix(finite.failure))
                        finally:
                            if browser_owner.poll() is None:
                                browser_owner.terminate()
                                try:
                                    browser_owner.wait(timeout=5)
                                except subprocess.TimeoutExpired:
                                    browser_owner.kill()
                                    browser_owner.wait(timeout=5)
                            finite.outside.remove(browser_owner.pid)
                    else:
                        subprocess.run(command, env=environment, check=True)
            finally:
                record["model_timing"] = observer.receipt()
        else:
            subprocess.run([*command, "--home-only"], env=environment, check=True)
        ui = json.loads((evidence / "home-journey.json").read_text())
        record["results"].update(ui["results"])
        if repair:
            fixture = json.loads((evidence / "package.json").read_text())
            record["model_repair"] = {**ui["model_repair"], **repair_runtime.record,
                                      "retry": repair_runtime.retry_receipt(ui, fixture["models"][1]["model_sha256"])}
            record["results"]["model_remaining_fetch"] = "passed"
        if not model:
            assert ui.get("dispatch_unavailable_reason") == "source_engine_required"
            record["dispatch_unavailable_reason"] = "source_engine_required"
            assert record["results"].get("engine_absent_refusal") == "passed"
            record["engine_absent_after_ui"] = all(not path.exists() and not path.is_symlink() for path in absent_paths)
            assert record["engine_absent_after_ui"]
            assert record["results"]["home_screenshots"] == "passed"
            record["results"]["engine_absent_home"] = "passed"
    finally:
        try:
            observer_complete = not model or record.get("model_timing", {}).get("observer_complete") is True
            if repair_runtime:
                record["process_cleanup"] = repair_runtime.finish()
                record.setdefault("model_repair", {}).update(repair_runtime.record)
            elif finite:
                record["finite_memory"] = finite.finish()
                try:
                    record["finite_memory"]["browser_closed"] = private_json(finite.control / "browser-stopped.json") == {"closed": True}
                except (OSError, ValueError, RuntimeError):
                    record["finite_memory"]["browser_closed"] = False
                if not record["finite_memory"]["browser_closed"]:
                    record["finite_memory"]["status"] = "failed"
                record["process_cleanup"] = {"status": record["finite_memory"]["status"],
                                             "before": {role: sum(row["role"] == role for row in finite.known.values())
                                                        for role in ("runtime", "model_provider", "guard", "llama_server", "other")}}
                if record["finite_memory"].get("cgroup_empty") and record["finite_memory"].get("whole_process_exit"):
                    record["process_cleanup"]["after"] = {role: 0 for role in ("runtime", "model_provider", "guard", "llama_server", "other")}
                record["results"]["finite_memory_boundary"] = record["finite_memory"]["status"]
            else:
                record["process_cleanup"] = cleanup_runtime(child, data, allow_group=observer_complete)
        except (OSError, ValueError, subprocess.SubprocessError):
            record["process_cleanup"] = {"status": "failed", "reason": "process census unavailable"}
        finally:
            if holder:
                try:
                    holder_cleanup = cleanup_runtime(holder, holder_data)
                except (OSError, ValueError, subprocess.SubprocessError):
                    holder_cleanup = {"status": "failed", "reason": "process census unavailable"}
            if log:
                log.close()
            if model:
                timing = record.setdefault("model_timing", {})
                timing["provider_stages"] = TIMING["stage_timings"](home / "journey-runtime.private.log")
                timing["acknowledgements"] = TIMING["acknowledgement_timings"](home / "journey-runtime.private.log")
                timing["durations"] = (TIMING["run_metrics"](timing["provider_stages"], timing["acknowledgements"])
                                       if sys.platform == "darwin" else
                                       {"status": "unavailable_with_confined_provider_stderr"})
                record["results"]["model_timing_observer"] = "passed" if timing.get("observer_complete") is True else "failed"
        if holder:
            record["process_cleanup"]["holder"] = holder_cleanup
            if holder_cleanup["status"] != "passed":
                record["process_cleanup"]["status"] = "failed"
        record["results"]["process_cleanup"] = record["process_cleanup"]["status"]
        record["disk_after"] = disk_observation(data)
        record["results"]["disk_reserve"] = ("passed" if record["disk_after"]["available_bytes"] >= DISK_RESERVE_BYTES else "failed")
        record["elapsed_seconds"] = round(time.monotonic() - started, 2)
        if (evidence / "home-journey.json").exists():
            ui = json.loads((evidence / "home-journey.json").read_text())
            record["results"].update(ui["results"])
        if carrier:
            admitted = record["results"].get("model_package_admission" if model else "engine_absent_refusal") == "passed"
            record["consumer_package_root_block"] = consumer_root_block(data, cid)
            record["results"]["carrier_get"] = ("passed" if admitted and record["consumer_package_root_block"] == "absent"
                                                else "failed")
        if not model:
            record["results"]["engine_absent_refusal"] = (
                "passed" if record.get("dispatch_unavailable_reason") == "source_engine_required"
                and record["engine_absent_after_ui"] and record["results"].get("engine_absent_refusal") == "passed"
                and record["process_cleanup"].get("before", {}).get("llama_server") == 0
                else "failed")
            record["results"]["engine_absent_home"] = "passed" if record["engine_absent_after_ui"] else "failed"
        (evidence / "installed-journeys.json").write_text(json.dumps(record, indent=2) + "\n")

    if record["process_cleanup"]["status"] != "passed":
        raise RuntimeError("installed journey left owned processes running")
    if not model and record["results"]["engine_absent_refusal"] != "passed":
        raise RuntimeError("installed engine-absence refusal proof is incomplete")
    if carrier and record["results"]["carrier_get"] != "passed":
        raise RuntimeError("installed Get did not prove Carrier-only package delivery")
    if model and record["results"]["model_timing_observer"] != "passed":
        raise RuntimeError("installed timing observer did not stop")
    if memory_gib and not finite_receipt_valid(record, memory_gib):
        raise RuntimeError("installed finite-memory journey proof is incomplete")
    if repair and any(record["results"].get(name) != "passed" for name in ("model_stop_get_different", "model_interrupted_get_retry", "model_remaining_fetch")):
        raise RuntimeError("installed model repair journey proof is incomplete")
    require_disk_space(data)
    if model and sys.platform == "darwin" and record["model_timing"]["durations"]["status"] != "complete":
        raise RuntimeError("installed reply timing evidence is incomplete")


def _refuse_fixture_symlinks(data, include_engine):
    """Refuse links in the trees the idle journey copies, except the engine link."""
    data = Path(data)
    allowed = set()
    if include_engine:
        allowed.add(data / "bin/llama-server")
    bindir = data / "bin"
    if bindir.is_dir() and not bindir.is_symlink():
        for helper in IDLE_HELPER_LINKS:
            allowed.add(bindir / helper)
    components = data / "components.json"
    if components.is_symlink():
        raise _fail("installed component manifest is unreadable")
    for name in ("bin", "capsules", "receipts"):
        root = data / name
        if not root.exists():
            continue
        if root.is_symlink():
            raise _fail("installed Home component holds a link")
        for directory, dirnames, filenames in os.walk(root, followlinks=False):
            for entry in (*dirnames, *filenames):
                path = Path(directory) / entry
                if path in allowed:
                    continue
                if path.is_symlink():
                    raise _fail("installed Home component holds a link")


def fresh_fixture(home, data, destination, include_engine=True):
    """Copy installed code and receipts; each run owns all mutable Home state."""
    engine_bundle = None
    if include_engine:
        _, _, _, engine_bundle = engine_paths(data)
        excluded = set()
    else:
        excluded = {data / "bin/llama-server", data / "capsules/llama-server"}
        try:
            _, _, _, engine_bundle = engine_paths(data)
            excluded.add(engine_bundle)
        except (KeyError, OSError, RuntimeError, TypeError, ValueError):
            engine_bundle = None
    def ignore(directory, names):
        return [name for name in names if Path(directory) / name in excluded]
    immutable = ("bin", "capsules", "libexec", "receipts", "scripts")
    needed = 0
    for name in immutable:
        root = data / name
        if not root.exists():
            continue
        for path in root.rglob("*"):
            if path.is_symlink() or not path.is_file():
                continue
            if any(parent in excluded for parent in (path, *path.parents)):
                continue
            needed += path.lstat().st_size
    require_disk_space(data, needed)
    destination.mkdir(mode=0o700, parents=True, exist_ok=False)
    target = destination / data.relative_to(home)
    target.mkdir(mode=0o700, parents=True)
    for name in immutable:
        if (data / name).exists():
            shutil.copytree(data / name, target / name, symlinks=True, ignore=ignore)
    link = target / "bin/llama-server"
    if include_engine and link.is_symlink():
        _, _, info, _ = engine_paths(data)
        assert (data / "bin/llama-server").resolve() == engine_bundle / info["binary_path"]
        link.unlink()
        link.symlink_to(target / info["install_path"] / info["binary_path"])
    measure = perf_module()
    raw = measure["read_regular_bytes"](
        data / "components.json", MAX_COMPONENT_MANIFEST_BYTES, "installed component manifest")
    (target / "components.json").write_bytes(raw)
    (target / "config.toml").write_text("dev_mode = true\ntrusted_keys = []\n")
    return target


def prepare_documents_fixture(home, data, destination):
    """Keep the source receipt intact and sign Documents only in its journey copy."""
    copied = fresh_fixture(home, data, destination, include_engine=False)
    receipt = json.loads((copied / "receipts/source-home-installation.json").read_text())
    assert receipt["components_sha256"] == "sha256:" + digest(copied / "components.json")
    sign_fixture_install(destination, copied, package_documents=True)
    return copied


def installed_message_identity(data, repo=None):
    """Use the same source/installed byte boundary as the other installed journeys."""
    receipt = json.loads((data / "receipts/source-home-installation.json").read_text())
    candidate = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True, cwd=repo).strip()
    tree = subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True, cwd=repo).strip()
    runtime = digest(data / "bin/elastos")
    assert receipt["source"]["commit"] == candidate and receipt["source"]["tree"] == tree
    assert receipt["source"]["clean"] is True and receipt["runtime"]["parity"] is True
    assert receipt["runtime"]["built_sha256"] == receipt["runtime"]["installed_sha256"] == "sha256:" + runtime
    assert receipt["components_sha256"] == "sha256:" + digest(data / "components.json")
    capsules = data / "receipts/source-home-capsules.json"
    assert receipt["source_home_capsule_metadata_receipt_sha256"] == "sha256:" + digest(capsules)
    manifest = json.loads((data / "components.json").read_text())
    for name in ("home", "home-gui", "people", "inbox", "chat-room"):
        entry = manifest["capsules"][name]
        installed = data / "capsules" / name
        assert "sha256:" + digest(installed / entry["entrypoint"]) == entry["entrypoint_sha256"]
        for asset in entry["browser_assets"]:
            assert "sha256:" + digest(installed / asset["path"]) == asset["sha256"]
    return {"candidate": candidate, "source_tree": tree, "installed_runtime_sha256": runtime,
            "source_components_sha256": digest(data / "components.json"),
            "installation_receipt_sha256": digest(data / "receipts/source-home-installation.json")}


class InstalledBuild(NamedTuple):
    """One installed source Home that fixtures are copied from."""
    name: str
    home: Path
    data: Path
    repo: Path
    identity: dict


def installed_build(name, home, data, repo="."):
    """Bind an installed Home to the checkout its installation receipt names."""
    home, data, repo = (Path(path).resolve() for path in (home, data, repo))
    return InstalledBuild(name, home, data, repo, installed_message_identity(data, repo))


class Owner(NamedTuple):
    """One running Home in an arrangement: a private copy of its build."""
    home: Path
    data: Path
    api: str
    carrier: str
    build: InstalledBuild


def remove_message_fixture(root):
    """Remove only this fresh, process-free fixture; never follow a root/parent link."""
    root = Path(os.path.abspath(root))
    for path in (root, *root.parents):
        assert stat.S_ISDIR(path.lstat().st_mode) and not path.is_symlink()
    assert not any(row["command"].startswith(str(root) + "/") for row in process_rows().values())
    shutil.rmtree(root)


# The 10-minute CI step reserves 360 s for work, 195 s for process cleanup of
# four Homes, and 30 s for disk/removal/receipt operations: 585 s, with 15 s
# runner margin.
class MessageDeadline(BaseException):
    """A phase deadline survives recoverable OS/network error handlers."""


@contextmanager
def message_timeout(seconds):
    def expired(_signum, _frame):
        raise MessageDeadline("two-Home phase deadline")
    started = time.monotonic()
    previous = signal.signal(signal.SIGALRM, expired)
    timer = signal.setitimer(signal.ITIMER_REAL, 0)
    signal.setitimer(signal.ITIMER_REAL, min(seconds, timer[0]) if timer[0] else seconds)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
        if timer[0]:
            signal.setitimer(signal.ITIMER_REAL, max(.001, timer[0] - (time.monotonic() - started)), timer[1])


class MessageTermination(BaseException):
    """SIGTERM enters the same clean-up as Ctrl-C."""


@contextmanager
def message_termination():
    def terminated(_signum, _frame):
        raise MessageTermination("two-Home journey received SIGTERM")
    previous = signal.signal(signal.SIGTERM, terminated)
    try:
        yield
    finally:
        signal.signal(signal.SIGTERM, previous)


def remember_message_processes(child, known, marker=None):
    rows = {pid: row for pid, row in process_rows().items()
            if not row["command"].endswith(" <defunct>")}
    roots = {pid for pid, old in known.items() if pid in rows
             and all(rows[pid][key] == old[key] for key in ("start", "command"))}
    if not known and child.pid in rows and child.poll() is None:
        roots.add(child.pid)
    # Chromium has its own process group. Its unique fixture argument also
    # identifies it if Node exits before the next descendant census.
    if marker:
        roots.update(pid for pid, row in rows.items() if re.search(r"(?<!\S)" + re.escape(marker) + r"(?!\S)", row["command"]))
    for pid, row in rows.items():
        parent, visited = pid, set()
        while parent in rows and parent not in roots and parent not in visited:
            visited.add(parent)
            parent = rows[parent]["ppid"]
        if parent in roots:
            known[pid] = row
    return {pid: row for pid, row in known.items() if pid in rows
            and all(rows[pid][key] == row[key] for key in ("start", "command"))}


def stop_message_processes(child, known, marker=None, grace=5, killed=3):
    """Bounded TERM/KILL census, retaining detached children across reparenting."""
    remaining = remember_message_processes(child, known, marker)
    for action, seconds in ((signal.SIGTERM, grace), (signal.SIGKILL, killed)):
        current = process_rows()
        for pid, row in remaining.items():
            latest = current.get(pid)
            if latest and all(latest[key] == row[key] for key in ("start", "command")):
                try:
                    os.kill(pid, action)
                except ProcessLookupError:
                    pass
        end = time.monotonic() + seconds
        while remaining and time.monotonic() < end:
            child.poll()  # Reap our child before checking the census.
            time.sleep(min(1, max(0, end - time.monotonic())))
            remaining = remember_message_processes(child, known, marker)
        if not remaining:
            break
    assert not remaining, "two-Home observer process survived cleanup"


def finish_message_fixture(root, data, evidence, record, children, fixtures, stop, browser, known, started):
    """Attempt every cleanup and save the failure receipt before raising."""
    failures = []
    def attempt(label, action, seconds):
        try:
            with message_timeout(seconds):
                action()
            return True
        except BaseException as error:
            failures.append(observer_failure(label, error, [str(root)]))
            return False
    if browser:
        attempt("browser_cleanup", lambda: stop_message_processes(
            browser, known, "--two-home-fixture=" + str(root / "control")), 15)
    for name in list(children):
        child = children[name]
        if not attempt("stop_" + name, lambda: stop(name), 35):
            # A failed Runtime census/stop still gets an independent PID-bound
            # attempt, then the next Home is stopped regardless of its result.
            attempt("fallback_" + name, lambda: stop_message_processes(
                child, owned_processes(process_rows(), child.pid, fixtures[name].data)), 10)
    def remove_and_measure():
        attempt("disk_reserve", lambda: record.update(disk_after=require_disk_space(data)), 5)
        if attempt("fixture_removal", lambda: remove_message_fixture(root), 20):
            record["fixture_removed"] = True
    with message_timeout(30):
        remove_and_measure()
        if failures:
            record["cleanup_failures"] = failures
            record["status"] = "failed"
        record["elapsed_seconds"] = round(time.monotonic() - started, 2)
        (evidence / "installed-journeys.json").write_text(json.dumps(record, indent=2) + "\n")
    if failures:
        raise RuntimeError("two-Home cleanup failed; see installed journey receipt")


NODE = "community"  # the bootstrap role; every other role is a member Home
TICKET_MAX_LENGTH = 16384
MESSAGE_NETWORKS = {
    "same-host": {
        "environment": {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"},
        "bind_host": "127.0.0.1", "browser_host": "localhost", "ticket_transport": "Ip",
        "launches": {"community": 3, "a": 1, "b": 2, "c": 1},
    },
    "two-nat": {
        "environment": {"ELASTOS_CARRIER_NETWORK": "relay", "ELASTOS_CARRIER_MDNS": "0"},
        "bind_host": None, "browser_host": "localhost", "ticket_transport": "Relay",
        "launches": {"community": 3, "a": 1, "b": 2, "c": 1},
    },
    "forced-relay": {
        "environment": {"ELASTOS_CARRIER_NETWORK": "relay", "ELASTOS_CARRIER_MDNS": "0"},
        "bind_host": None, "browser_host": "localhost", "ticket_transport": "Relay",
        "launches": {"community": 3, "a": 1, "b": 2, "c": 1},
    },
    "relay-to-direct": {
        "environment": {"ELASTOS_CARRIER_NETWORK": "relay", "ELASTOS_CARRIER_MDNS": "0"},
        "bind_host": None, "browser_host": "localhost", "ticket_transport": "Relay",
        "launches": {"community": 3, "a": 1, "b": 2, "c": 1},
    },
}


class Transition(NamedTuple):
    """A control action and the Homes that must prove themselves after it."""
    name: str
    action: "str | None"  # None: the journey's own first launch
    homes: tuple


MESSAGE_TRANSITIONS = (
    Transition("start", None, (NODE, "a", "b")),
    Transition("node_restart", "restart_community", (NODE, "a", "b")),
    Transition("fresh_home", "start_c", (NODE, "a", "b", "c")),
    Transition("restart_b", "start_b", (NODE, "a", "b", "c")),
)


def message_endpoints_valid(homes, observations, arrangement, relay=None):
    settings = MESSAGE_NETWORKS.get(arrangement)
    if settings is None:
        return False
    addresses = {home.get("home"): home.get("carrier_bind_address", "") for home in homes}
    if set(addresses) != set(settings["launches"]):
        return False
    for address in addresses.values():
        host, _, port = address.rpartition(":")
        expected = settings["bind_host"] or {"community": "203.0.113.1", "a": "10.0.1.2", "b": "10.0.2.2", "c": "10.0.2.2"}[
            next(name for name, value in addresses.items() if value == address)]
        if host != expected or not port.isdecimal() or not 0 < int(port) < 65536:
            return False
    counts = dict.fromkeys(settings["launches"], 0)
    for observation in observations:
        name = observation.get("home")
        if name not in addresses:
            return False
        observed = observation.get("ticket_addresses", [])
        if arrangement == "same-host":
            if observed != [{settings["ticket_transport"]: addresses[name]}]:
                return False
        elif not relay or not observed or not any(addr.get("Relay") == relay for addr in observed):
            return False
        counts[name] += 1
    return counts == settings["launches"]


def carrier_ticket(owner, topology=None, name=None):
    """The Home's own Carrier Provider ticket, read through that Home's own
    attach secret. The secret and the token stay inside this call."""
    coordinates = json.loads(bounded_text(owner.data / "gateway-runtime-coords.json"))
    api = coordinates["api_url"].rstrip("/")
    post = (lambda url, body, token=None: topology.http_json(name, url, body, token)) if topology else post_json
    token = post(api + "/api/auth/attach", {"secret": coordinates["attach_secret"], "scope": "shell"})["token"]
    ticket = post(api + "/api/provider/peer/get_ticket", {}, token)["data"]["ticket"]
    assert 0 < len(ticket) <= TICKET_MAX_LENGTH
    return ticket


def transition_homes(transition, children, observe):
    """Liveness comes from each owned process itself. The Carrier observation
    comes from the Home's own Provider, which answers once the Home is healthy,
    so only a live Home is asked and no poll is needed."""
    alive = {name: name in children and children[name].poll() is None for name in transition.homes}
    return {name: {"alive": alive[name], "carrier_ticket_length": observe(name) if alive[name] else None}
            for name in transition.homes}


def transition_evidence_valid(row):
    """After every transition each Home runs and its own Carrier Provider
    answers, every member read every other member's fresh post, and one direct
    message arrived, each with its exact text."""
    fresh = []
    for transition in MESSAGE_TRANSITIONS:
        evidence = row.get("transitions", {}).get(transition.name, {})
        homes = evidence.get("homes", {})
        if set(homes) != set(transition.homes) or not all(
                home.get("alive") is True and type(home.get("carrier_ticket_length")) is int
                and 0 < home["carrier_ticket_length"] <= TICKET_MAX_LENGTH
                for home in homes.values()):
            return False
        posts, direct = evidence.get("community", []), evidence.get("direct", {})
        pairs = {(post.get("from"), post.get("to")) for post in posts}
        members = [name for name in transition.homes if name != NODE]
        if pairs != set(itertools.permutations(members, 2)) or (direct.get("from"), direct.get("to")) not in pairs:
            return False
        if not all(isinstance(item.get("sent"), str) and item["sent"] and item.get("received") == item["sent"]
                   for item in (*posts, direct)):
            return False
        texts = {post["from"]: post["sent"] for post in posts}
        if any(post["sent"] != texts[post["from"]] for post in posts):
            return False
        reverse = evidence.get("reverse", {})
        if not isinstance(reverse.get("sent"), str) or not reverse["sent"] or reverse.get("received") != reverse["sent"]:
            return False
        fresh += [*texts.values(), direct["sent"], reverse["sent"]]
    return len(set(fresh)) == len(fresh)


def two_home_receipt_valid(row, identity, network_arrangement="same-host", node_identity=None):
    """``identity`` is the Home build; the node build is the same one unless named."""
    node_identity = node_identity or identity
    if row.get("network_arrangement") != network_arrangement or network_arrangement not in MESSAGE_NETWORKS:
        return False
    if any(row.get(key) != value for key, value in identity.items()) or row.get("node_identity") != node_identity:
        return False
    launches = MESSAGE_NETWORKS[network_arrangement]["launches"]
    homes = row.get("homes", [])
    cleanup = row.get("process_cleanup", [])
    return (row.get("status") == "passed" and "failure" not in row and "browser_failure" not in row
            and row.get("fixture_removed") is True and len(homes) == len(launches)
            and {home.get("home") for home in homes} == set(launches)
            and all(home.get("installed_runtime_sha256") == (node_identity if home.get("home") == NODE else identity)[
                "installed_runtime_sha256"] for home in homes)
            and len(cleanup) == sum(launches.values())
            and all(item.get("status") == "passed" and item.get("after")
                    and sum(item["after"].values()) == 0 for item in cleanup)
            and row.get("browser_cross_home_http_requests") == 0
            and message_endpoints_valid(homes, row.get("direct_endpoint_observations", []), network_arrangement, row.get("meeting_point", {}).get("origin"))
            and all(row.get("results", {}).get(name) == "passed" for name in (
                "community_post", "direct_received", "sender_delivered", "offline_pending", "restart_delivery"))
            and all(row.get("negative_controls", {}).get(name, {}).get("assertion_rejected") is True
                    for name in ("sender_delivered",))
            and row["negative_controls"]["sender_delivered"].get("api_state") == "pending"
            and row["negative_controls"]["sender_delivered"].get("ui_detail") == "Sending"
            and (network_arrangement != "relay-to-direct" or set(row.get("promotion_candidates", {})) == {"a", "b"})
            and (network_arrangement != "relay-to-direct" or all(
                observation.get("endpoint_id") == row.get("promotion_candidates", {}).get(observation.get("home"))
                for observation in row.get("direct_endpoint_observations", []) if observation.get("home") in ("a", "b")))
            and (network_arrangement == "same-host" or
                 bool(row.get("route_observations")) and
                 all(route in {"direct", "relay"} for route in row["route_observations"]) and
                 (network_arrangement != "forced-relay" or set(row["route_observations"]) == {"relay"}) and
                 (network_arrangement != "relay-to-direct" or row["route_observations"][0] == "relay" and "direct" in row["route_observations"][1:]))
            and (network_arrangement != "two-nat" or row.get("discovery_packets", 0) > 0)
            and (network_arrangement != "two-nat" or row.get("automatic_direct") is True)
            and (network_arrangement == "same-host" or (
                row.get("all_carrier_paths_blocked") is True and
                row.get("results", {}).get("visible_failure") == "passed" and
                row.get("delivery_warning_count") in (1, 2) and
                row.get("visible_failure", {}).get("reason") == "peer_unreachable" and
                row.get("visible_failure", {}).get("ui_detail") == "Unconfirmed" and
                row.get("visible_failure", {}).get("retry_same_message") is True and
                row.get("visible_failure", {}).get("b_alive") is True and
                row.get("visible_failure", {}).get("b_health") == 200 and
                row.get("visible_failure", {}).get("dropped_packets", 0) > 0 and
                row.get("results", {}).get("network_recovery") == "passed" and
                0 < row.get("visible_failure", {}).get("elapsed_ms", 0) < 110000))
            and transition_evidence_valid(row))


def observe_delivery_warnings(path, interval, blocking):
    """Measure warnings only while this journey blocks the Carrier paths."""
    log = bounded_text(path, 4 * 1024 * 1024)
    if blocking:
        interval["start"] = len(log)
    else:
        interval["delivery_warning_count"] = len(re.findall(
            r'direct delivery is unconfirmed; Home will retry', log[interval["start"]:]))


@message_termination()
def two_home_messages(home_build, evidence, network="same-host", fixture_root=None, node_build=None, bundle_cid_bin=None):
    """Installed Community and Direct journey. Topology belongs to setup, not assertions.

    The Community node runs ``node_build`` and every other Home runs
    ``home_build``; one build serves both unless a mixed-version run names two.
    """
    if network not in MESSAGE_NETWORKS:
        raise RuntimeError("unsupported two-Home network arrangement")
    settings = MESSAGE_NETWORKS[network]
    node_build = node_build or home_build
    data = home_build.data
    evidence.mkdir(parents=True, exist_ok=False)
    root = fixture_root or home_build.home.parent / "two-home-message-fixture"
    # Fresh immutable copies; source fixtures never copy identity or user data.
    require_disk_space(data)
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    control = root / "control"
    control.mkdir(mode=0o700)
    record = dict(home_build.identity, node_identity=node_build.identity, network_arrangement=network, results={},
                  homes=[], negative_controls={}, direct_endpoint_observations=[], transitions={})
    children, fixtures, browser = {}, {}, None
    browser_processes = {}
    topology, relay_url, relay_identity = None, None, None
    cleanup = []
    started = time.monotonic()
    # Explicit environment excludes ambient relay, public-network and provider overrides.
    def environment(owner):
        selection = dict(settings["environment"])
        compiled = topology and os.environ.get("ELASTOS_RELAY_FIXTURE_RELEASE") == "1"
        if compiled:
            selection.pop("ELASTOS_CARRIER_NETWORK")
        return {"PATH": os.environ["PATH"], "HOME": str(owner.home), "XDG_DATA_HOME": str(owner.data.parent),
                **selection, "ELASTOS_QUIET_RUNTIME_NOTICES": "1",
                "RUST_LOG": "warn,elastos_carrier_path=debug",
                **({"ELASTOS_RELAY_URL": relay_url, "ELASTOS_RELAY_SPKI_SHA256": relay_identity} if relay_url and not compiled else {})}
    def launch(name):
        assert name not in children, "Home already has an owned Runtime"
        owner = fixtures[name]
        with (owner.home / "runtime.private.log").open("ab") as log:
            child = subprocess.Popen([*(topology.prefix(name) if topology else []), str(owner.data / "bin/elastos"), "gateway", "--addr", owner.api],
                                     env=environment(owner), stdout=log, stderr=log, start_new_session=True)
        children[name] = child
        probe = (lambda: topology.http_json(name, f"http://{owner.api}/healthz", health=True)) if topology else None
        wait_healthy(child, owner.api, "two-Home " + name, probe=probe)
        ticket = carrier_ticket(owner, topology, name)
        decoded = json.loads(base64.b32decode(ticket.upper() + "=" * (-len(ticket) % 8)))
        endpoints = decoded["endpoints"]
        assert len(endpoints) == 1, "fixture ticket must describe one installed Home"
        if name in record.get("promotion_candidates", {}):
            assert endpoints[0]["id"] == record["promotion_candidates"][name], "operator hint identity differs from the actual Home"
        observed = endpoints[0]["addrs"]
        if topology:
            assert any(addr.get("Relay") == relay_url for addr in observed), "ticket lacks the real fixture relay"
        else:
            assert observed == [{settings["ticket_transport"]: owner.carrier}], "ticket differs from configured Carrier address"
        record["direct_endpoint_observations"].append({"home": name, "ticket_addresses": observed, "endpoint_id": endpoints[0]["id"]})
    def seed_promotion_routes():
        # A mapping-availability fixture, not a second discovery system. Seed
        # operator-owned direct candidates while UDP is still blocked; the live
        # connection must first use relay and later select the opened path.
        identities = {}
        for name in ("a", "b"):
            owner = fixtures[name]
            result = subprocess.run([str(owner.data / "bin/elastos"), "identity", "show"],
                env=environment(owner), check=True, capture_output=True, text=True, timeout=30)
            did = next(line.split(":", 1)[1].strip() for line in result.stdout.splitlines() if line.startswith("DID:"))
            assert did.startswith("did:key:z") and len(did) < 128
            alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
            number = 0
            for character in did[9:]:
                number = number * 58 + alphabet.index(character)
            decoded = number.to_bytes((number.bit_length() + 7) // 8, "big")
            assert decoded[:2] == bytes([0xed, 1]) and len(decoded) == 34
            identities[name] = (did, decoded[2:].hex())
        for name, peer in (("a", "b"), ("b", "a")):
            did, endpoint = identities[peer]
            port = fixtures[peer].carrier.rsplit(":", 1)[1]
            encoded = {"topic":None, "endpoints":[{"id":endpoint, "addrs":[
                {"Ip":topology.router_ips[peer] + ":" + port}, {"Relay":relay_url}]}]}
            ticket = base64.b32encode(json.dumps(encoded).encode()).decode().rstrip("=").lower()
            owner = fixtures[name]
            subprocess.run([str(owner.data / "bin/elastos"), "node", "peer", "add", "--did", did,
                "--ticket", ticket, "--json"], env=environment(owner), check=True,
                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=30)
        record["promotion_candidates"] = {name: endpoint for name, (_, endpoint) in identities.items()}

    def promote():
        topology.promote({name: (owner.home, owner.data, owner.api, owner.carrier) for name, owner in fixtures.items()})
        record["promotion_setup"] = "opened UDP NAT mappings for existing local operator route hints"

    def stop(name):
        child = children[name]
        with message_timeout(35):
            row = cleanup_runtime(child, fixtures[name].data, allow_group=False)
        cleanup.append(dict(row, home=name))
        assert row["status"] == "passed", "two-Home process cleanup failed"
        del children[name]
    def configure(*arguments):
        owner = fixtures[NODE]
        with (root / "configuration.private.log").open("ab") as log:
            subprocess.run([str(owner.data / "bin/elastos"), "collaboration-config", *map(str, arguments)],
                           env=environment(owner), stdout=log, stderr=log, check=True, timeout=60)
    def stage(name):
        build = node_build if name == NODE else home_build
        destination = root / name
        copied = fresh_fixture(build.home, build.data, destination, include_engine=False)
        assert installed_message_identity(copied, build.repo) == build.identity
        # Native providers start only from a signed release digest, also in dev_mode.
        sign_fixture_install(destination, copied, bundle_cid_bin=bundle_cid_bin)
        bind_host = topology.home_ips[name] if topology else settings["bind_host"]
        carrier_port = topology.free_port(name, socket.SOCK_DGRAM) if topology else free_port(socket.SOCK_DGRAM)
        carrier = f"{bind_host}:{carrier_port}"
        with (copied / "config.toml").open("a") as config:
            config.write(f'carrier_bind_addr = "{carrier}"\n')
            if topology and name == NODE:
                config.write('gateway_public_publisher_bootstrap = true\n')
                config.write(f'carrier_relay_bind_addr = "203.0.113.1:{urllib.parse.urlsplit(relay_url).port}"\n')
                config.write(f'carrier_relay_tls_cert = "{root / "relay.crt"}"\n')
                config.write(f'carrier_relay_tls_key = "{root / "relay.key"}"\n')
                config.write('carrier_relay_discovery_bind_addr = "203.0.113.1:7842"\n')
        api_port = topology.free_port(name, socket.SOCK_STREAM) if topology else free_port()
        fixtures[name] = Owner(destination, copied, f"127.0.0.1:{api_port}", carrier, build)
        record["homes"].append({"home": name, "installed_runtime_sha256": digest(copied / "bin/elastos"),
                                "carrier_bind_address": carrier})
    def admit(name):
        target = fixtures[name].data / "collaboration-network-v1.json"
        shutil.copy2(root / "network.json", target)
        target.chmod(0o600)
    def base(name):
        return f"http://{settings['browser_host']}:" + fixtures[name].api.rsplit(":", 1)[1]
    def prove(transition):
        homes = transition_homes(transition, children, lambda name: len(carrier_ticket(fixtures[name], topology, name)))
        record["transitions"].setdefault(transition.name, {})["homes"] = homes
        for name, home in homes.items():
            assert home["alive"], f"two-Home {name} is not running after {transition.name}"
            assert home["carrier_ticket_length"], \
                f"two-Home {name} Carrier Provider answered no ticket after {transition.name}"
    def require_running():
        for name, child in children.items():
            assert child.poll() is None, f"two-Home {name} exited during the journey"
    def restart_node():
        stop(NODE)
        launch(NODE)
    def start_fresh_home():
        stage("c")
        admit("c")
        launch("c")
        return {"base": base("c")}
    actions = {"stop_b": lambda: stop("b"), "start_b": lambda: launch("b"),
               "restart_community": restart_node, "start_c": start_fresh_home}
    def observe_blocked():
        assert topology and children["b"].poll() is None
        observation = {"b_alive": True, "b_health": topology.http_json("b", f"http://{fixtures['b'].api}/healthz", health=True), "dropped_packets": topology.blocked_packets()}
        assert observation["b_health"] == 200 and observation["dropped_packets"] > 0
        record["all_carrier_paths_blocked"] = True
        return {"observation": observation}
    warning_interval = {}
    def block_paths(blocking):
        observe_delivery_warnings(fixtures["a"].home / "runtime.private.log", warning_interval, blocking)
        topology.block_paths(blocking)
    actions.update(promote=promote, block_paths=lambda: block_paths(True),
                   unblock_paths=lambda: block_paths(False), observe_blocked=observe_blocked)
    start, *later = MESSAGE_TRANSITIONS
    entered = {transition.action: transition for transition in later}
    try:
        with message_timeout(900):
            if network != "same-host":
                topology = runpy.run_path(str(Path(__file__).with_name("ci-two-nat-network.py")))["MessageNetwork"](network)
                topology.home_ips["c"] = topology.home_ips["b"]
                topology.names["c"] = topology.names["b"]
                relay_url = os.environ.get("ELASTOS_RELAY_FIXTURE_URL", f"https://203.0.113.1:{free_port()}/")
                certificate, key = root / "relay.crt", root / "relay.key"
                if os.environ.get("ELASTOS_RELAY_FIXTURE_RELEASE") == "1":
                    shutil.copyfile(os.environ["ELASTOS_RELAY_FIXTURE_CERT"], certificate)
                    shutil.copyfile(os.environ["ELASTOS_RELAY_FIXTURE_KEY"], key)
                    record["relay_selection"] = "compiled_release_default"
                else:
                    subprocess.run(["openssl", "req", "-x509", "-newkey", "ed25519", "-nodes", "-keyout", str(key),
                        "-out", str(certificate), "-days", "1", "-subj", "/CN=carrier-fixture", "-addext", "subjectAltName=IP:203.0.113.1"],
                        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=20)
                    record["relay_selection"] = "explicit_source"
                key.chmod(0o600)
                relay_identity = certificate_spki_sha256(certificate)
                record["meeting_point"] = {"origin": relay_url, "spki_sha256": [relay_identity]}
            for name in (NODE, "a", "b"):
                stage(name)
            if network == "relay-to-direct":
                seed_promotion_routes()
            launch(NODE)
            configure("create-authority-key", "--key", root / "authority.key")
            configure("export-local-bootstrap-receipt", "--data-root", fixtures[NODE].data,
                      "--runtime-kind", "gateway", "--output", root / "bootstrap.json")
            configure("generate-initial", "--authority-key", root / "authority.key", "--network-id", "ci.two-home",
                      "--conversation-id", "community", "--bootstrap-peer", root / "bootstrap.json", "--output", root / "network.json")
            configure("verify", "--input", root / "network.json")
            stop(NODE)
            for name in fixtures:
                admit(name)
            for name in fixtures:
                launch(name)
            prove(start)
            browser_environment = dict(os.environ)
            if topology:
                browser_environment["ELASTOS_TWO_HOME_NAMESPACES"] = json.dumps([topology.names[name] for name in ("a", "b", "c")])
                browser_environment["ELASTOS_TWO_HOME_FAILURE_CHECK"] = "1"
                if network == "relay-to-direct":
                    browser_environment["ELASTOS_TWO_HOME_PROMOTION"] = "1"
            with (root / "browser.private.log").open("wb") as log:
                browser = subprocess.Popen(["node", str(Path(__file__).with_name("ci-installed-two-home-journey.mjs")),
                                            base("a"), base("b"), str(evidence), str(control), settings["browser_host"]],
                                           env=browser_environment, stdout=log, stderr=log, start_new_session=True)
            last, next_census = 0, 0
            while browser.poll() is None:
                # A Home that exits between transitions fails the journey at once,
                # even when the other Homes could finish their exchange without it.
                require_running()
                if time.monotonic() >= next_census:
                    remember_message_processes(browser, browser_processes, "--two-home-fixture=" + str(control))
                    next_census = time.monotonic() + 1
                last = handle_two_home_request(control, last, actions, entered, prove)
                time.sleep(.1)
            observed = json.loads((evidence / "two-home-ui.json").read_text())
            for name, exchange in observed.pop("exchanges", {}).items():
                record["transitions"].setdefault(name, {}).update(exchange)
            record.update(observed)
            if browser.returncode and (control / "error.private.txt").exists():
                record["browser_failure"] = redact((control / "error.private.txt").read_text(), [str(root)])[:1200]
            assert browser.returncode == 0, "installed two-Home browser journey failed"
            require_running()
            assert all(record["results"].get(name) == "passed" for name in (
                "community_post", "direct_received", "sender_delivered", "offline_pending", "restart_delivery"))
            assert all(record["negative_controls"].get(name, {}).get("assertion_rejected") is True
                       for name in ("sender_delivered",))
            if topology:
                # Only observations made by the actual signed-DM provider path
                # enter this receipt. Relay configuration supplies no route proof.
                log = bounded_text(fixtures["a"].home / "runtime.private.log", 4 * 1024 * 1024)
                log = re.sub(r"\x1b\[[0-9;]*m", "", log)
                record["route_observations"] = re.findall(
                    r'route="?(direct|relay)"?[^\n]*provider=collaboration-direct', log)
                assert record["route_observations"], "signed-DM selected-path observation is missing"
                if network == "forced-relay":
                    assert set(record["route_observations"]) == {"relay"}, "forced relay used a direct path"
                if network == "relay-to-direct":
                    assert record["route_observations"][0] == "relay" and "direct" in record["route_observations"][1:], "Carrier did not promote the actual DM route"
                assert record["results"].get("visible_failure") == "passed"
                record["delivery_warning_count"] = warning_interval["delivery_warning_count"]
                assert 1 <= record["delivery_warning_count"] <= 2, \
                    f"blocked interval warn log must be present and rate limited: {record['delivery_warning_count']}"
                record["discovery_packets"] = topology.discovery_packets()
                if network == "forced-relay":
                    assert record["discovery_packets"] == 0, "forced relay allowed Home discovery UDP"
                if network == "two-nat":
                    assert record["discovery_packets"] > 0, "HTTPS fixture did not exercise Home address discovery"
                    assert "direct" in record["route_observations"], "automatic direct path was not observed"
                    record["automatic_direct"] = True
            assert transition_evidence_valid(record), "two-Home transition evidence is incomplete"
    except BaseException as error:
        record["failure"] = observer_failure("two_home_messages", error, [str(root), str(home_build.home), str(node_build.home)])
        raise
    finally:
        record["process_cleanup"] = cleanup
        try:
            finish_message_fixture(root, data, evidence, record, children, fixtures, stop, browser, browser_processes, started)
        finally:
            if topology:
                topology.close()


def repeat(home, data, evidence, count):
    if count != 3:
        raise RuntimeError("Mac timing series requires three fresh journeys")
    failures = 0
    fixture_root = home.parent / "reply-repeat-homes"
    fixture_root.mkdir(exist_ok=False)
    for index in range(1, count + 1):
        run_home = fixture_root / f"run-{index}"
        run_evidence = evidence / f"run-{index}"
        run_evidence.mkdir(exist_ok=False)
        # Copy only installed immutable artifacts, never identity/trust, model
        # provider journal, engine processes, passkeys or IPFS mutable state.
        run_data = fresh_fixture(home, data, run_home)
        try:
            run(run_home, run_data, run_evidence)
        except (RuntimeError, AssertionError, subprocess.CalledProcessError):
            failures += 1
    if failures:
        raise RuntimeError(f"{failures} installed Mac timing journeys failed")


def certificate_spki_sha256(certificate):
    public = subprocess.run(["openssl", "x509", "-in", str(certificate), "-pubkey", "-noout"],
                            check=True, capture_output=True, timeout=10).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public,
                         check=True, capture_output=True, timeout=10).stdout
    return hashlib.sha256(der).hexdigest()


MESSAGE_CAPSULES = ("home", "home-gui", "people", "inbox", "chat-room", "system")


def stage_runtime_input(source, destination):
    # Cargo's uplifted Linux executable has a deps/ hardlink. Match the source
    # installer's private-copy procedure while keeping its single-link gate.
    shutil.copyfile(source, destination)
    destination.chmod(0o700)
    digest = runpy.run_path(str(Path(__file__).with_name("ci-installed-journeys.py")))["digest"]
    assert digest(source) == digest(destination), "Runtime input copy changed its bytes"
    return destination


def prepare_assets(root, data, binary):
    journey = runpy.run_path(str(root / "scripts/ci-installed-journeys.py"))
    names = MESSAGE_CAPSULES
    manifest = json.loads((root / "components.json").read_text())
    shutil.copy2(binary, data / "bin/localhost-provider")
    native = manifest["external"]["localhost-provider"]["platforms"]["linux-amd64"]
    native["checksum"] = "sha256:" + journey["digest"](binary)
    native["size"] = binary.stat().st_size
    manifest["capsules"] = {name: entry for name, entry in manifest["capsules"].items() if name in names}
    manifest["profiles"]["source-home"] = {"components": ["localhost-provider", *names]}
    (data / "components.json").write_text(json.dumps(manifest))
    for name in names:
        shutil.copytree(root / "capsules" / name, data / "capsules" / name,
                        ignore=shutil.ignore_patterns("target", "node_modules", ".git", ".DS_Store"))
    capsule_args = [arg for name in names for arg in ("--capsule", name)]
    subprocess.run(["python3", "scripts/stamp-source-home-capsule-metadata.py", "--components", str(data / "components.json"),
                    "--data-dir", str(data), "--root", str(root), "--platform", "linux-amd64",
                    "--managed-state", str(data / "receipts/source-home-capsules.json"), *capsule_args], check=True, timeout=60)



_PERF = None
# Playwright rejects --user-data-dir on chromium.launch. The persistent context
# owns that directory itself, and the profile path still shows in the process list.
PASSKEY_REGISTRATION = """
import { createRequire } from "node:module";
const { chromium } = createRequire(process.env.PERF_PLAYWRIGHT_PACKAGE)("playwright");
const context = await chromium.launchPersistentContext(process.argv[3], {
  headless: true,
  args: [process.argv[4]],
});
try {
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  }});
  const completed = page.waitForResponse((response) => response.url().endsWith("/api/auth/passkey/register/complete"));
  const opened = await page.goto(process.argv[2] + "/home/", { waitUntil: "domcontentloaded" });
  if (!opened || !opened.ok()) throw new Error("passkey registration failed");
  await page.locator("#home-unlock-name").fill("Idle sample");
  await page.locator("#home-unlock-primary").click();
  if (!(await completed).ok()) throw new Error("passkey registration failed");
  await page.waitForFunction(() => document.body.dataset.homeStatus === "ready" && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
} finally {
  await context.close();
}
"""

# Passkey node: 180s. Process-group stop and detached-browser stop: 5s per signal
# (SIGTERM then SIGKILL, 20s worst case across both). Browser-exit wait: 5s.
# Every stop and exit wait is shorter than the 180s registration deadline.
PASSKEY_REGISTRATION_S = 180
PASSKEY_GROUP_STOP_S = 5
BROWSER_EXIT_WAIT_S = 5

# The providers a signed Home starts and then leaves running at idle.
# browser-engine-adapter starts only where the Runtime has a browser engine.
IDLE_PROVIDERS = (
    "did-provider",
    "object-provider",
    "webspace-provider",
    "ipfs-provider",
    "model-provider",
    "chain-provider",
    "net-provider",
    "exit-provider",
    "wallet-provider",
)
IDLE_BROWSER_PROVIDER = "browser-engine-adapter"
IDLE_BROWSER_PLATFORMS = ("darwin-arm64", "linux-arm64")
INSTALL_PLATFORM = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")


def idle_provider_names(platform):
    names = list(IDLE_PROVIDERS)
    if platform in IDLE_BROWSER_PLATFORMS:
        names.append(IDLE_BROWSER_PROVIDER)
    return names


def git_rev(revision):
    try:
        value = subprocess.check_output(
            ["git", "-C", str(REPO_ROOT), "rev-parse", revision],
            text=True, timeout=10).strip()
    except (OSError, subprocess.SubprocessError) as error:
        raise _fail("idle memory journey candidate is unreadable") from error
    if not re.fullmatch(r"[0-9a-f]{40,64}", value):
        raise _fail("idle memory journey candidate is unreadable")
    return value


MAX_BUDGET_BYTES = 64 * 1024


def git_show(revision, path):
    if (not isinstance(revision, str) or not re.fullmatch(r"[0-9a-f]{40,64}", revision)
            or path != "elastos/perf-budgets.json"):
        raise _fail("performance budget is unreadable")
    try:
        raw = subprocess.check_output(
            ["git", "-C", str(REPO_ROOT), "show", f"{revision}:{path}"], timeout=10)
    except (OSError, subprocess.SubprocessError) as error:
        raise _fail("performance budget is unreadable") from error
    if not isinstance(raw, (bytes, bytearray)) or not raw or len(raw) > MAX_BUDGET_BYTES:
        raise _fail("performance budget is unreadable")
    return bytes(raw)


def require_candidate_idle_budget(candidate, working_path=None):
    """Read the idle-RAM budget from the candidate tree and refuse a drifted working copy."""
    blob = git_show(candidate, "elastos/perf-budgets.json")
    path = Path(working_path) if working_path is not None else Path(__file__).resolve().parents[1] / "elastos" / "perf-budgets.json"
    measure = perf_module()
    try:
        working = measure["read_regular_bytes"](
            path, MAX_BUDGET_BYTES, "performance budget file")
    except measure["MeasurementError"] as error:
        raise _fail("performance budget file is unreadable") from error
    if working != blob:
        raise _fail("performance budget does not match this candidate")
    try:
        text = blob.decode("utf-8")
    except UnicodeError as error:
        raise _fail("performance budget file is unreadable") from error
    measure = perf_module()
    try:
        return measure["home_idle_budget_bytes"](text=text), text
    except measure["MeasurementError"] as error:
        raise _fail(str(error)) from error


def idle_os_name():
    """The OS whose Runtime launch path this journey uses. Tests pin this."""
    return sys.platform


def idle_sample_identity(row, os_name):
    """Census-to-sampler identity. Linux binds start ticks; Darwin binds lstart."""
    if not isinstance(row, dict) or "uid" not in row:
        raise _fail("owned process memory sample is missing")
    measure = perf_module()
    try:
        if os_name == "linux":
            return measure["canonical_pid_identity"](
                row["uid"], row.get("start"),
                start_ticks=row.get("start_ticks"), platform="linux")
        return measure["canonical_pid_identity"](
            row["uid"], row.get("start"), platform="darwin")
    except measure["MeasurementError"] as error:
        raise _fail("owned process memory sample is missing") from error


def open_private_log(path):
    """Create or replace a private evidence log. A leftover log is truncated."""
    path = Path(path)
    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
    try:
        descriptor = os.open(path, flags, 0o600)
    except OSError as error:
        raise _fail("idle memory journey failed") from error
    return os.fdopen(descriptor, "wb")


def host_install_platform(sys_platform=None, machine=None):
    os_name = sys.platform if sys_platform is None else sys_platform
    arch = (host_platform.machine() if machine is None else str(machine)).lower()
    if os_name == "linux" and arch in ("x86_64", "amd64"):
        return "linux-amd64"
    if os_name == "linux" and arch in ("aarch64", "arm64"):
        return "linux-arm64"
    if os_name == "darwin" and arch in ("arm64", "aarch64"):
        return "darwin-arm64"
    raise _fail("idle memory journey is unavailable on this platform")


IDLE_INSTALL_SCHEMA = "elastos.source-home.installation-receipt/v1"
IDLE_INSTALL_KEYS = frozenset({
    "schema",
    "source",
    "runtime",
    "components_sha256",
    "source_home_capsule_metadata_receipt_sha256",
    "platform",
    "installation_time_utc",
})
IDLE_INSTALL_SOURCE_KEYS = frozenset({"commit", "tree", "clean"})
IDLE_INSTALL_RUNTIME_KEYS = frozenset({"built_sha256", "installed_sha256", "parity"})


def require_idle_installation(installation, candidate, tree, components_sha256, expected_platform=None,
                              capsules_sha256=None):
    """The receipt must name this checkout, a clean tree, and this host's platform."""
    measure = perf_module()
    host = host_install_platform() if expected_platform is None else expected_platform
    try:
        return measure["validate_installation_receipt"](
            installation, candidate=candidate, tree=tree,
            components_sha256=components_sha256, capsules_sha256=capsules_sha256,
            expected_platform=host)
    except measure["PublicFailure"] as error:
        raise _fail(str(error)) from error


IDLE_BINARY_LIMIT = 2 * 1024 * 1024 * 1024
_PROVIDER_COPY_SUFFIX = re.compile(r"/provider-copies/elastos-provider-[A-Za-z0-9]{6}/provider")


def _bounded_path(command, path):
    """True when path is one whole argument, even if the path contains spaces."""
    if not path or not isinstance(command, str):
        return False
    start = 0
    while True:
        index = command.find(path, start)
        if index < 0:
            return False
        end = index + len(path)
        before = index == 0 or command[index - 1].isspace()
        after = end == len(command) or command[end].isspace()
        if before and after:
            return True
        start = index + 1


def _path_forms(path):
    forms = []
    text = os.fspath(path)
    if text:
        forms.append(text)
    try:
        real = os.path.realpath(path)
    except OSError:
        real = ""
    if real and real not in forms:
        forms.append(real)
    return forms


def _command_starts_with_path(command, target):
    """True when target is the executable at argv[0], even if it contains spaces."""
    if not isinstance(command, str):
        return False
    token = command.split(" ", 1)[0]
    token_forms = {token} if token else set()
    if token:
        try:
            token_forms.add(os.path.realpath(token))
        except OSError:
            pass
    for form in _path_forms(target):
        if not form:
            continue
        if form in token_forms:
            return True
        if command == form or (command.startswith(form) and command[len(form)].isspace()):
            return True
    return False


_SANDBOX_DEFINE_KEY_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*=")
_SANDBOX_OPTION_LIMIT = 256
_SANDBOX_PATH_SPLITS_LIMIT = 32


def _skip_sandbox_sexprs(command, pos):
    """Advance past one or more balanced Seatbelt S-expressions."""
    if pos >= len(command) or command[pos] != "(":
        return None
    consumed = False
    while pos < len(command):
        while pos < len(command) and command[pos].isspace():
            pos += 1
        if pos < len(command) and command[pos] == ";":
            newline = command.find("\n", pos)
            if newline < 0:
                return None
            pos = newline + 1
            continue
        if pos >= len(command) or command[pos] != "(":
            break
        depth = 0
        in_string = False
        escaped = False
        while pos < len(command):
            ch = command[pos]
            pos += 1
            if in_string:
                if escaped:
                    escaped = False
                elif ch == "\\":
                    escaped = True
                elif ch == '"':
                    in_string = False
            elif ch == '"':
                in_string = True
            elif ch == ";":
                newline = command.find("\n", pos)
                if newline < 0:
                    return None
                pos = newline + 1
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    consumed = True
                    break
        if depth != 0 or in_string:
            return None
        if pos < len(command) and not command[pos].isspace():
            return None
    return pos if consumed else None


def _consume_sandbox_path(command, pos):
    """Advance past a sandbox-exec path argument, allowing spaces only for existing paths."""
    if pos >= len(command) or command[pos].isspace():
        return None
    end = pos
    while end < len(command) and not command[end].isspace():
        end += 1
    if command[pos] != "/":
        return end
    candidates = [end]
    cursor = end
    while cursor < len(command) and len(candidates) < _SANDBOX_PATH_SPLITS_LIMIT:
        while cursor < len(command) and command[cursor].isspace():
            cursor += 1
        if cursor >= len(command):
            break
        if (command.startswith(("--", "-p", "-f", "-n"), cursor)
                and (cursor + 2 == len(command) or command[cursor + 2].isspace())):
            break
        if (command.startswith("-D", cursor)
                and (cursor + 2 == len(command)
                     or command[cursor + 2].isspace()
                     or _SANDBOX_DEFINE_KEY_RE.match(command, cursor + 2) is not None)):
            break
        while cursor < len(command) and not command[cursor].isspace():
            cursor += 1
        candidates.append(cursor)
    for candidate_end in reversed(candidates):
        if os.path.exists(command[pos:candidate_end]):
            return candidate_end
    return end


def _sandbox_exec_remainder(command):
    """Return the command substring starting at sandbox-exec's executed binary."""
    if not isinstance(command, str):
        return None
    for prefix in ("/usr/bin/sandbox-exec", "sandbox-exec"):
        if command.startswith(prefix) and len(command) > len(prefix) and command[len(prefix)].isspace():
            pos = len(prefix) + 1
            break
    else:
        return None
    for _ in range(_SANDBOX_OPTION_LIMIT):
        while pos < len(command) and command[pos].isspace():
            pos += 1
        if pos >= len(command):
            return None
        if command.startswith("--", pos) and (pos + 2 == len(command) or command[pos + 2].isspace()):
            pos += 2
            while pos < len(command) and command[pos].isspace():
                pos += 1
            return command[pos:] if pos < len(command) else None
        if not command.startswith("-", pos):
            return command[pos:]
        if command.startswith("-p", pos) and pos + 2 < len(command) and command[pos + 2].isspace():
            pos += 2
            while pos < len(command) and command[pos].isspace():
                pos += 1
            pos = _skip_sandbox_sexprs(command, pos)
            if pos is None:
                return None
            continue
        if command.startswith("-D", pos) and pos + 2 < len(command):
            if command[pos + 2].isspace():
                pos += 2
                while pos < len(command) and command[pos].isspace():
                    pos += 1
            else:
                pos += 2
            match = _SANDBOX_DEFINE_KEY_RE.match(command, pos)
            if match is None:
                return None
            pos = _consume_sandbox_path(command, match.end())
            if pos is None:
                return None
            continue
        if command.startswith("-f", pos) and pos + 2 < len(command) and command[pos + 2].isspace():
            pos += 2
            while pos < len(command) and command[pos].isspace():
                pos += 1
            pos = _consume_sandbox_path(command, pos)
            if pos is None:
                return None
            continue
        if command.startswith("-n", pos) and pos + 2 < len(command) and command[pos + 2].isspace():
            pos += 2
            while pos < len(command) and command[pos].isspace():
                pos += 1
            if pos >= len(command):
                return None
            while pos < len(command) and not command[pos].isspace():
                pos += 1
            continue
        return None
    return None


def _is_provider_copy_path(path, data):
    if not isinstance(path, str) or not path:
        return False
    candidates = _path_forms(path)
    for root in _path_forms(data):
        pattern = re.compile(re.escape(root) + _PROVIDER_COPY_SUFFIX.pattern + r"\Z")
        if any(pattern.fullmatch(candidate) for candidate in candidates):
            return True
    return False


def _command_starts_with_provider_copy(command, data):
    if not isinstance(command, str):
        return None
    for root in _path_forms(data):
        pattern = re.compile(re.escape(root) + _PROVIDER_COPY_SUFFIX.pattern)
        match = pattern.match(command)
        if match is None:
            continue
        end = match.end()
        if end == len(command) or command[end].isspace():
            return match.group(0)
    return None


def _regular_sha256(path):
    """Hash a regular file. A symlink or an unreadable file has no digest."""
    try:
        info = Path(path).lstat()
    except OSError:
        return None
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        return None
    if info.st_size <= 0 or info.st_size > IDLE_BINARY_LIMIT:
        return None
    flags = os.O_RDONLY
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        descriptor = os.open(path, flags)
    except OSError:
        return None
    try:
        digest = hashlib.sha256()
        remaining = info.st_size
        while remaining:
            chunk = os.read(descriptor, min(1024 * 1024, remaining))
            if not chunk:
                return None
            digest.update(chunk)
            remaining -= len(chunk)
        return digest.hexdigest()
    except OSError:
        return None
    finally:
        os.close(descriptor)


def _proc_executable(pid):
    try:
        executable = os.readlink(Path("/proc") / str(pid) / "exe")
    except OSError as error:
        if error.errno in (errno.ENOENT, errno.ESRCH, errno.EACCES, errno.EPERM):
            return ""
        raise
    return executable


def _process_runs_provider(pid, command, installed):
    """Check /proc/<pid>/exe first; fall back to argv[0] or sandbox-exec provider copy."""
    data = Path(installed).parent.parent
    executable = _proc_executable(pid)
    if executable:
        try:
            if os.path.realpath(executable) == os.path.realpath(installed):
                return True
        except OSError as error:
            if error.errno not in (errno.ENOENT, errno.ESRCH, errno.EACCES, errno.EPERM):
                raise
        if _is_provider_copy_path(executable, data):
            expected = _regular_sha256(installed)
            if expected is not None and _regular_sha256(executable) == expected:
                return True
        return False
    if _command_starts_with_path(command, installed):
        return True
    direct_copy = _command_starts_with_provider_copy(command, data)
    if direct_copy is not None:
        expected = _regular_sha256(installed)
        return expected is not None and _regular_sha256(direct_copy) == expected
    sandbox_remainder = _sandbox_exec_remainder(command)
    if sandbox_remainder is not None:
        if _command_starts_with_path(sandbox_remainder, installed):
            return True
        sandbox_copy = _command_starts_with_provider_copy(sandbox_remainder, data)
        if sandbox_copy is not None:
            expected = _regular_sha256(installed)
            return expected is not None and _regular_sha256(sandbox_copy) == expected
    return False


def require_idle_providers(owned, data, platform):
    """A sample that is missing an installed provider is not this Home's idle memory."""
    if not isinstance(owned, dict) or not owned:
        raise _fail("owned process list is empty")
    missing = []
    stopped = []
    claimed = set()
    for name in idle_provider_names(platform):
        binary = Path(data) / "bin" / name
        try:
            info = binary.lstat()
        except OSError:
            missing.append(name)
            continue
        if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
            missing.append(name)
            continue
        running = False
        for pid, row in owned.items():
            if pid in claimed or not isinstance(row, dict):
                continue
            command = row.get("command", "")
            if not isinstance(command, str):
                continue
            if _process_runs_provider(pid, command, binary):
                row["role"] = safe_process_role(name)
                claimed.add(pid)
                running = True
                break
        if not running:
            stopped.append(name)
    if missing:
        raise _fail("installed provider is missing: " + ", ".join(missing))
    if stopped:
        raise _fail("installed provider did not start: " + ", ".join(stopped))


MAX_COMPONENT_MANIFEST_BYTES = 16 * 1024 * 1024
HOME_COMPONENT_NAME = re.compile(r"[a-z0-9]+(?:-[a-z0-9]+)*")


# Native file headers: ELF, then Mach-O 32/64 in both byte orders, then fat Mach-O.
NATIVE_MAGIC = (b"\x7fELF", b"\xfe\xed\xfa\xce", b"\xfe\xed\xfa\xcf", b"\xce\xfa\xed\xfe",
                b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf")
# Home-profile bin/ executables that are not Cargo builds. Each is checked for
# presence only, by name, so a new non-Cargo component needs a decision here.
PRESENCE_ONLY_NATIVE = {"kubo": "Go build from its pinned source"}
MAX_COMPONENT_FILES = 200000


def _public_missing(names):
    public = perf_module()["public_component_names"]()
    listed = [name for name in names if name in public]
    if listed and len(listed) == len(names):
        return "installed Home component is missing: " + ", ".join(listed)
    return "installed Home component is missing"


def _component_executables(data, relative, name):
    """Every native or WASM executable inside one installed capsule tree, keyed by path."""
    found, count = {}, 0
    top = Path(data) / relative
    public = name in perf_module()["public_component_names"]()
    for directory, dirnames, filenames in os.walk(top, followlinks=False):
        for entry in (*dirnames, *filenames):
            path = Path(directory) / entry
            try:
                mode = path.lstat().st_mode
            except OSError as error:
                raise _fail("installed Home component is unreadable") from error
            if stat.S_ISLNK(mode):
                if public:
                    raise _fail(f"installed Home component holds a link: {name}")
                raise _fail("installed Home component holds a link")
            if entry in dirnames:
                continue
            count += 1
            if count > MAX_COMPONENT_FILES or not stat.S_ISREG(mode):
                raise _fail("installed Home component is unreadable")
            try:
                with path.open("rb") as handle:
                    head = handle.read(4)
            except OSError as error:
                raise _fail("installed Home component is unreadable") from error
            if head in NATIVE_MAGIC or head == WASM_MAGIC:
                found[path.relative_to(Path(data)).as_posix()] = name
    return found


def home_installation_binaries(data, platform, measure):
    """Refuse a Home missing any Home-profile component; return its native bin/ names."""
    return home_installation_inventory(data, platform, measure)[0]


def _repo_home_components(measure, repo_root=None):
    root = Path(repo_root) if repo_root is not None else REPO_ROOT
    try:
        manifest = measure["read_strict_json"](
            root / "components.json", MAX_COMPONENT_MANIFEST_BYTES, "component manifest")
    except measure["MeasurementError"] as error:
        raise _fail("component manifest is unreadable") from error
    profiles = manifest.get("profiles") if isinstance(manifest, dict) else None
    profile = profiles.get("home") if isinstance(profiles, dict) else None
    names = profile.get("components") if isinstance(profile, dict) else None
    if not isinstance(names, list) or not names:
        raise _fail("installed component manifest has no Home profile")
    if len(names) != len(set(names)):
        raise _fail("installed component manifest is invalid")
    return names, manifest


def _manifest_component(manifest, name):
    """Find a component by its manifest name or by its bin/ install path."""
    external = manifest.get("external") if isinstance(manifest, dict) else None
    if not isinstance(external, dict):
        return None
    component = external.get(name)
    if isinstance(component, dict):
        return component
    wanted = f"bin/{name}"
    for candidate in external.values():
        if not isinstance(candidate, dict):
            continue
        if candidate.get("install_path") == wanted:
            return candidate
        platforms = candidate.get("platforms")
        if isinstance(platforms, dict):
            for slot in platforms.values():
                if isinstance(slot, dict) and slot.get("install_path") == wanted:
                    return candidate
    return None


def _recorded_checksum(manifest, name, platform):
    component = _manifest_component(manifest, name)
    platforms = component.get("platforms") if isinstance(component, dict) else None
    entry = None
    if isinstance(platforms, dict):
        entry = platforms.get(platform, platforms.get("*"))
    checksum = entry.get("checksum") if isinstance(entry, dict) else None
    if isinstance(checksum, str) and checksum.startswith("sha256:"):
        return checksum
    if isinstance(component, dict):
        checksum = component.get("checksum")
        if isinstance(checksum, str) and checksum.startswith("sha256:"):
            return checksum
    return None


def _require_recorded_checksum(path, manifest, name, platform):
    checksum = _recorded_checksum(manifest, name, platform)
    if checksum is None:
        return
    digest_hex = _regular_sha256(path)
    if digest_hex is None or "sha256:" + digest_hex != checksum:
        raise _fail("installed binary does not match its receipt")


def _capsule_receipt_names(data, measure):
    path = Path(data) / "receipts/source-home-capsules.json"
    if not path.exists():
        return []
    try:
        parsed = measure["read_strict_json"](
            path, MAX_CAPSULE_RECEIPT_BYTES, "installation receipt")
    except measure["MeasurementError"] as error:
        raise _fail("installation receipt is unreadable") from error
    names = parsed.get("capsules") if isinstance(parsed, dict) else None
    if not isinstance(names, list):
        return []
    return [name for name in names if isinstance(name, str)]


def require_capsule_receipt_list(parsed):
    """The capsule writer emits a unique list of managed capsule names."""
    if not isinstance(parsed, dict) or parsed.get("schema") != CAPSULE_RECEIPT_SCHEMA:
        raise _fail("installation receipt does not match this candidate")
    names = parsed.get("capsules")
    if not isinstance(names, list) or not names:
        raise _fail("installation receipt does not match this candidate")
    seen = set()
    for name in names:
        if (not isinstance(name, str) or len(name) > 64
                or not HOME_COMPONENT_NAME.fullmatch(name) or name in seen):
            raise _fail("installation receipt does not match this candidate")
        seen.add(name)
    return names


def _declared_capsule_executables(data, manifest):
    declared = {"capsules/home-cli/bin/home-cli": "home-cli"}
    capsules = manifest.get("capsules") if isinstance(manifest, dict) else None
    if isinstance(capsules, dict):
        for name, entry in capsules.items():
            if not isinstance(name, str) or not isinstance(entry, dict):
                continue
            entrypoint = entry.get("entrypoint")
            if isinstance(entrypoint, str) and entrypoint:
                declared[f"capsules/{name}/{entrypoint}"] = name
            assets = entry.get("browser_assets")
            if isinstance(assets, list):
                for asset in assets:
                    relative = asset.get("path") if isinstance(asset, dict) else None
                    if isinstance(relative, str) and relative:
                        declared[f"capsules/{name}/{relative}"] = name
    kubo = Path(data) / "capsules/kubo/ipfs"
    if kubo.is_file() and not kubo.is_symlink():
        declared["capsules/kubo/ipfs"] = "kubo"
    return declared


def _scan_capsule_tree(data, relative, name, declared, executables):
    found = _component_executables(data, relative, name)
    for path, owner in found.items():
        if path not in declared:
            raise _fail("installed Home holds an unclassified binary")
        executables[path] = owner


def home_installation_inventory(data, platform, measure, repo_root=None):
    """Refuse an incomplete Home. Return its bin/ executables and every native
    executable found inside its capsule trees (path -> component name)."""
    data = Path(data)
    try:
        manifest = measure["read_strict_json"](
            data / "components.json", MAX_COMPONENT_MANIFEST_BYTES,
            "installed component manifest")
    except measure["MeasurementError"] as error:
        raise _fail(str(error) if "repeats a key" in str(error)
                           else "installed component manifest is unreadable") from error
    repo_names, _repo_manifest = _repo_home_components(measure, repo_root)
    profiles = manifest.get("profiles") if isinstance(manifest, dict) else None
    profile = profiles.get("home") if isinstance(profiles, dict) else None
    names = profile.get("components") if isinstance(profile, dict) else None
    external = manifest.get("external") if isinstance(manifest, dict) else None
    if not isinstance(names, list) or not names or not isinstance(external, dict):
        raise _fail("installed component manifest has no Home profile")
    if len(names) != len(set(names)):
        raise _fail("installed component manifest is invalid")
    if names != repo_names:
        raise _fail("installed component manifest is invalid")
    missing, native, executables = [], [], {}
    declared_executables = _declared_capsule_executables(data, manifest)
    public = measure["public_component_names"]()
    for name in names:
        if not isinstance(name, str) or len(name) > 64 or not HOME_COMPONENT_NAME.fullmatch(name):
            raise _fail("installed component manifest is invalid")
        component = external.get(name)
        platforms = component.get("platforms") if isinstance(component, dict) else None
        entry = None
        if isinstance(platforms, dict):
            entry = platforms.get(platform, platforms.get("*"))
        relative = entry.get("install_path", component.get("install_path")) if isinstance(entry, dict) else None
        if (not isinstance(relative, str) or not relative or relative.startswith("/")
                or any(part in ("", ".", "..") for part in relative.split("/"))):
            raise _fail("installed component manifest is invalid")
        is_binary = relative == f"bin/{name}"
        target = data / relative
        try:
            mode = target.lstat().st_mode
        except OSError:
            missing.append(name)
            continue
        if stat.S_ISLNK(mode) or not (stat.S_ISREG(mode) if is_binary else stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
            missing.append(name)
            continue
        if is_binary:
            if not measure["_release_binary_name"](name) and name not in PRESENCE_ONLY_NATIVE:
                if name in public:
                    raise _fail(f"installed Home component has no release check: {name}")
                raise _fail("installed Home component has no release check")
            checksum = entry.get("checksum") if isinstance(entry, dict) else None
            if isinstance(checksum, str) and checksum.startswith("sha256:"):
                digest_hex = _regular_sha256(target)
                if digest_hex is None or "sha256:" + digest_hex != checksum:
                    raise _fail("installed binary does not match its receipt")
            native.append(name)
        elif stat.S_ISDIR(mode):
            capsule_json = target / "capsule.json"
            try:
                capsule_mode = capsule_json.lstat().st_mode
            except OSError:
                missing.append(name)
                continue
            if stat.S_ISLNK(capsule_mode) or not stat.S_ISREG(capsule_mode):
                if name in public:
                    raise _fail(f"installed Home component holds a link: {name}")
                raise _fail("installed Home component holds a link")
            try:
                capsule_meta = measure["read_strict_json"](
                    capsule_json, MAX_COMPONENT_MANIFEST_BYTES, "installed component manifest")
            except measure["MeasurementError"] as error:
                raise _fail("installed Home component is unreadable") from error
            if not isinstance(capsule_meta, dict) or capsule_meta.get("name") != name:
                raise _fail("installed Home component is unreadable")
            if name == "home-cli":
                cli = target / "bin/home-cli"
                try:
                    cli_mode = cli.lstat().st_mode
                except OSError:
                    missing.append(name)
                    continue
                if stat.S_ISLNK(cli_mode) or not stat.S_ISREG(cli_mode):
                    missing.append(name)
                    continue
                executables["capsules/home-cli/bin/home-cli"] = "home-cli"
            _scan_capsule_tree(data, relative, name, declared_executables, executables)
    scanned = set()
    for name in names:
        component = external.get(name)
        platforms = component.get("platforms") if isinstance(component, dict) else None
        entry = None
        if isinstance(platforms, dict):
            entry = platforms.get(platform, platforms.get("*"))
        relative = entry.get("install_path", component.get("install_path")) if isinstance(entry, dict) else None
        if isinstance(relative, str) and relative.startswith("capsules/"):
            scanned.add(name)
    for name in list(SOURCE_HOME_APP_CAPSULES) + _capsule_receipt_names(data, measure):
        if name in scanned or name in ("android-runtime", "android-open-golf"):
            continue
        relative = f"capsules/{name}"
        target = data / relative
        if not target.exists():
            continue
        if target.is_symlink() or not target.is_dir():
            raise _fail("installed Home component holds a link")
        scanned.add(name)
        _scan_capsule_tree(data, relative, name, declared_executables, executables)
    kubo_ipfs = data / "capsules/kubo/ipfs"
    if kubo_ipfs.is_file() and not kubo_ipfs.is_symlink():
        if "capsules/kubo/ipfs" not in declared_executables:
            raise _fail("installed Home holds an unclassified binary")
        executables["capsules/kubo/ipfs"] = "kubo"
    for name in SOURCE_HOME_EXTRA_NATIVE:
        target = data / "bin" / name
        try:
            mode = target.lstat().st_mode
        except OSError:
            continue
        if stat.S_ISLNK(mode) or not stat.S_ISREG(mode):
            raise _fail("installed Home holds an unclassified binary")
        _require_recorded_checksum(target, manifest, name, platform)
        if name not in native:
            native.append(name)
    if platform in IDLE_BROWSER_PLATFORMS:
        supervisor = data / "bin/browser-vz-engine-supervisor"
        try:
            mode = supervisor.lstat().st_mode
        except OSError:
            missing.append("browser-vz-engine-supervisor")
        else:
            if stat.S_ISLNK(mode) or not stat.S_ISREG(mode):
                missing.append("browser-vz-engine-supervisor")
            else:
                _require_recorded_checksum(
                    supervisor, manifest, "browser-vz-engine-supervisor", platform)
                native.append("browser-vz-engine-supervisor")
    for name in SOURCE_HOME_BROWSER_BIN:
        target = data / "bin" / name
        try:
            mode = target.lstat().st_mode
        except OSError:
            continue
        if stat.S_ISLNK(mode) or not stat.S_ISREG(mode):
            raise _fail("installed Home holds an unclassified binary")
        _require_recorded_checksum(target, manifest, name, platform)
    if missing:
        raise _fail(_public_missing(missing))
    return native, executables


class VerifiedHome(NamedTuple):
    platform: str
    candidate: str
    tree: str
    binary_sha256: str
    components_sha256: str
    capsules_sha256: str
    native: tuple
    executables: dict
    artifacts: dict
    installation: dict


def _hash_regular(path, measure, subject):
    try:
        raw_digest = measure["_file_sha256"](path)
    except measure["MeasurementError"] as error:
        raise _fail(str(error) if str(error) else f"{subject} is unreadable") from error
    return raw_digest


def _refuse_source_links(data):
    data = Path(data)
    components = data / "components.json"
    if components.is_symlink():
        raise _fail("installed component manifest is unreadable")
    for name in ("bin", "capsules", "receipts"):
        root = data / name
        if not root.exists():
            continue
        if root.is_symlink():
            raise _fail("installed Home component holds a link")
        for directory, dirnames, filenames in os.walk(root, followlinks=False):
            for entry in (*dirnames, *filenames):
                path = Path(directory) / entry
                if path.is_symlink() and path.name not in IDLE_HELPER_LINKS:
                    raise _fail("installed Home component holds a link")


def _verify_stamped_capsules(data, manifest, measure):
    capsules = manifest.get("capsules") if isinstance(manifest, dict) else None
    if not isinstance(capsules, dict):
        raise _fail("installed Home component is unreadable")
    for name, entry in capsules.items():
        if not isinstance(entry, dict) or "entrypoint_sha256" not in entry:
            continue
        if not isinstance(name, str) or not HOME_COMPONENT_NAME.fullmatch(name):
            raise _fail("installed component manifest is invalid")
        installed = Path(data) / "capsules" / name
        entrypoint = entry.get("entrypoint")
        expected = entry.get("entrypoint_sha256")
        size = entry.get("entrypoint_size")
        if (not isinstance(entrypoint, str) or not entrypoint
                or any(part in ("", ".", "..") for part in entrypoint.split("/"))
                or not isinstance(expected, str) or not expected.startswith("sha256:")
                or type(size) is not int or size < 0):
            raise _fail("installed Home component is unreadable")
        path = installed / entrypoint
        digest_value = _hash_regular(path, measure, "installed Home component")
        if digest_value != expected:
            raise _fail("installed Home component is unreadable")
        try:
            actual_size = path.lstat().st_size
        except OSError as error:
            raise _fail("installed Home component is unreadable") from error
        if actual_size != size:
            raise _fail("installed Home component is unreadable")
        assets = entry.get("browser_assets")
        if assets is None:
            assets = []
        if not isinstance(assets, list):
            raise _fail("installed Home component is unreadable")
        for asset in assets:
            if not isinstance(asset, dict):
                raise _fail("installed Home component is unreadable")
            relative = asset.get("path")
            asset_hash = asset.get("sha256")
            asset_size = asset.get("size")
            if (not isinstance(relative, str) or not relative
                    or any(part in ("", ".", "..") for part in relative.split("/"))
                    or not isinstance(asset_hash, str) or type(asset_size) is not int):
                raise _fail("installed Home component is unreadable")
            asset_path = installed / relative
            if _hash_regular(asset_path, measure, "installed Home component") != asset_hash:
                raise _fail("installed Home component is unreadable")
            try:
                if asset_path.lstat().st_size != asset_size:
                    raise _fail("installed Home component is unreadable")
            except OSError as error:
                raise _fail("installed Home component is unreadable") from error
        capsule_json = installed / "capsule.json"
        try:
            declared = measure["read_strict_json"](
                capsule_json, MAX_COMPONENT_MANIFEST_BYTES, "installed component manifest")
        except measure["MeasurementError"] as error:
            raise _fail("installed Home component is unreadable") from error
        if not isinstance(declared, dict) or declared.get("name") != name:
            raise _fail("installed Home component is unreadable")


def verify_installed_home(source_data, platform, candidate, tree, repo_root, release_gate, measure):
    """Verify the source Home before any copy or re-sign."""
    data = Path(source_data)
    _refuse_source_links(data)
    try:
        installation = measure["read_strict_json"](
            data / "receipts/source-home-installation.json",
            MAX_INSTALL_RECEIPT_BYTES, "installation receipt")
    except measure["MeasurementError"] as error:
        text = str(error)
        if "repeats a key" in text:
            raise _fail(text) from error
        raise _fail("installation receipt is unreadable") from error
    try:
        components_raw = measure["read_regular_bytes"](
            data / "components.json", MAX_COMPONENT_MANIFEST_BYTES,
            "installed component manifest")
        manifest = measure["strict_json_loads"](
            components_raw.decode("utf-8"), "installed component manifest")
    except (UnicodeError, measure["MeasurementError"]) as error:
        text = str(error)
        if "repeats a key" in text:
            raise _fail(text) from error
        raise _fail("installed component manifest is unreadable") from error
    try:
        capsules_raw = measure["read_regular_bytes"](
            data / "receipts/source-home-capsules.json",
            MAX_CAPSULE_RECEIPT_BYTES, "installation receipt")
    except measure["MeasurementError"] as error:
        raise _fail("installation receipt is unreadable") from error
    components_sha256 = "sha256:" + hashlib.sha256(components_raw).hexdigest()
    capsules_sha256 = "sha256:" + hashlib.sha256(capsules_raw).hexdigest()
    try:
        capsules_receipt = measure["strict_json_loads"](
            capsules_raw.decode("utf-8"), "installation receipt")
    except (UnicodeError, measure["MeasurementError"]) as error:
        raise _fail("installation receipt is unreadable") from error
    require_capsule_receipt_list(capsules_receipt)
    host = platform if platform is not None else host_install_platform()
    try:
        bound = measure["validate_installation_receipt"](
            installation, candidate=candidate, tree=tree,
            components_sha256=components_sha256, capsules_sha256=capsules_sha256,
            expected_platform=host)
        binary = measure["runtime_sha256"](data / "bin/elastos", installation)
    except measure["PublicFailure"] as error:
        raise _fail(str(error)) from error
    native, executables = home_installation_inventory(data, bound, measure, repo_root)
    _verify_stamped_capsules(data, manifest, measure)
    artifacts = {}
    for name in native:
        artifacts[name] = measure["_file_sha256"](data / "bin" / name)
    artifacts["elastos"] = binary
    for name in SOURCE_HOME_BROWSER_BIN:
        helper = data / "bin" / name
        if helper.is_file() and not helper.is_symlink():
            artifacts[name] = measure["_file_sha256"](helper)
    for relative in executables:
        artifacts[relative] = measure["_file_sha256"](data / relative)
    bindir = data / "bin"
    try:
        entries = list(bindir.iterdir())
    except OSError as error:
        raise _fail("installed binary is unreadable") from error
    classified = set(artifacts) | CLASSIFIED_BIN_NAMES
    for path in entries:
        if path.is_symlink():
            if path.name not in IDLE_HELPER_LINKS and path.name not in classified:
                raise _fail("installed Home holds an unclassified binary")
            continue
        if path.is_file() and path.name not in classified:
            raise _fail("installed Home holds an unclassified binary")
    if release_gate:
        try:
            measure["assert_release_binaries"](
                data, required_binaries=tuple(native), executables=executables,
                artifacts=artifacts)
        except measure["MeasurementError"] as error:
            raise _fail(str(error)) from error
    return VerifiedHome(
        platform=bound, candidate=candidate, tree=tree, binary_sha256=binary,
        components_sha256=components_sha256, capsules_sha256=capsules_sha256,
        native=tuple(native), executables=dict(executables), artifacts=artifacts,
        installation=installation)


def perf_module():
    global _PERF
    if _PERF is None:
        _PERF = runpy.run_path(str(Path(__file__).with_name("perf_measure.py")))
    return _PERF


def _fail(sentence):
    """A public idle-RAM failure. Shared callers still see a RuntimeError."""
    return perf_module()["PublicFailure"].fixed(sentence)


def perf_idle_ram_journey(sample_bytes=None, budgets_path=None, home=None, data=None, evidence=None, release_gate=False):
    measure = perf_module()
    if sample_bytes is not None:
        return measure["evaluate_idle_sample"](sample_bytes, budgets_path)
    if home is None or data is None or evidence is None:
        raise _fail("idle memory journey needs an installed Home")
    run_perf_idle_ram(Path(home), Path(data), Path(evidence), release_gate, measure)


JOURNEY_HANDLERS = {"perf-idle-ram": perf_idle_ram_journey}


_PASSKEY_MARKER_RE = re.compile(r"--elastos-idle-passkey=[0-9a-f]{32}")


def _browser_process_rows():
    try:
        rows = process_table()
    except RuntimeError as error:
        raise _fail("the browser process could not be checked") from error
    if os.getpid() not in rows:
        raise _fail("the browser process could not be checked")
    return rows


# A process is the same process while its pid, UID and start time hold.
# Chromium rewrites its own command line, so the command is never identity.
BROWSER_IDENTITY = ("uid", "start")


def _same_browser_process(row, old):
    return all(row.get(key) == old.get(key) for key in BROWSER_IDENTITY)


def _defunct(command):
    return command == "<defunct>" or command.endswith(" <defunct>")


def _protected_pids(rows):
    protected = {0, 1, os.getpid()}
    parent = os.getpid()
    while parent in rows:
        next_parent = rows[parent]["ppid"]
        if next_parent in protected:
            break
        protected.add(next_parent)
        parent = next_parent
    return protected


def _remember_owned_browser_processes(known, *, owner_proc=None, marker=None, rows=None):
    """Track only same-UID processes proved owned by this passkey registration harness."""
    all_rows = _browser_process_rows() if rows is None else rows
    # The census always holds this harness. Without it, an empty or partial
    # census would prove nothing about the browser.
    if not isinstance(all_rows, dict) or os.getpid() not in all_rows:
        raise _fail("the browser process could not be checked")
    protected = _protected_pids(all_rows)
    uid = os.geteuid()
    live = {pid: row for pid, row in all_rows.items()
            if pid not in protected and row.get("uid") == uid
            and not _defunct(row["command"])}
    roots = {pid for pid, old in known.items() if pid in live and _same_browser_process(live[pid], old)}
    if owner_proc is not None and owner_proc.poll() is None and owner_proc.pid in live:
        roots.add(owner_proc.pid)
    if isinstance(marker, str) and _PASSKEY_MARKER_RE.fullmatch(marker):
        roots.update(
            pid for pid, row in live.items()
            if _bounded_path(row["command"], marker))
    for pid, row in live.items():
        parent, visited = pid, set()
        while parent in live and parent not in roots and parent not in visited:
            visited.add(parent)
            parent = live[parent]["ppid"]
        if parent in roots:
            known[pid] = row
    return {pid: row for pid, row in known.items() if pid in live and _same_browser_process(live[pid], row)}


def stop_owned_browser_processes(known, *, marker=None, wait_s=None):
    """Stop only browser processes proved owned by this registration harness."""
    if wait_s is None:
        wait_s = PASSKEY_GROUP_STOP_S
    remaining = _remember_owned_browser_processes(known, marker=marker)
    if not remaining:
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        current = _browser_process_rows()
        for pid, row in list(remaining.items()):
            latest = current.get(pid)
            if latest and _same_browser_process(latest, row):
                try:
                    os.kill(pid, sig)
                except OSError:
                    pass
        deadline = time.monotonic() + wait_s
        while remaining and time.monotonic() < deadline:
            time.sleep(0.05)
            remaining = _remember_owned_browser_processes(known, marker=marker)
        if not remaining:
            return
    if remaining:
        raise _fail("the browser process is still running")


def stop_process_group(proc, wait_s=None):
    """Kill the node session and every child in its group. Limit: 2 * wait_s seconds."""
    if proc is None:
        return
    if wait_s is None:
        wait_s = PASSKEY_GROUP_STOP_S
    pid = proc.pid
    if not isinstance(pid, int) or pid <= 1:
        return
    # poll() reaps an exited leader. Its former group id can then be reused, so
    # never killpg after the owner is gone. Remaining owned browsers are stopped
    # by pid, start time, and command in stop_owned_browser_processes.
    if proc.poll() is not None:
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        if proc.poll() is not None:
            return
        try:
            os.killpg(pid, sig)
        except OSError:
            break
        deadline = time.monotonic() + wait_s
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                return
            time.sleep(0.05)
    try:
        proc.wait(timeout=wait_s)
    except subprocess.TimeoutExpired:
        pass


def register_configured_home(home, browse, environment, profile, tracker=None, diagnostics=None):
    script = home / "idle-passkey.private.mjs"
    package = Path(__file__).resolve().parents[1] / "elastos/tools/browser-playwright-engine/package.json"
    script.write_text(PASSKEY_REGISTRATION)
    marker = f"--elastos-idle-passkey={secrets.token_hex(16)}"
    env = dict(environment, PERF_PLAYWRIGHT_PACKAGE=str(package))
    proc = None
    owned_browser = tracker.browser_known if tracker is not None else {}
    if tracker is not None:
        tracker.browser_marker = marker
    registration_error = None
    log_path = (diagnostics.path("idle-passkey.private.log")
                if diagnostics is not None else home / "idle-passkey.private.log")
    try:
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(log_path, flags, 0o600)
        with os.fdopen(descriptor, "wb") as handle:
            proc = subprocess.Popen(
                ["node", str(script), f"http://{browse}", str(profile), marker],
                env=env, stdout=handle, stderr=handle, start_new_session=True)
            if tracker is not None and proc is not None:
                tracker.note_browser_owner(proc)
            deadline = time.monotonic() + PASSKEY_REGISTRATION_S
            while True:
                _remember_owned_browser_processes(owned_browser, owner_proc=proc, marker=marker)
                returncode = proc.poll()
                if returncode is not None:
                    break
                if time.monotonic() >= deadline:
                    raise _fail("passkey registration failed")
                time.sleep(0.1)
        if returncode != 0:
            raise _fail("passkey registration failed")
    except Exception as error:
        registration_error = error
    finally:
        census_error = None
        if proc is not None:
            try:
                _remember_owned_browser_processes(owned_browser, owner_proc=proc, marker=marker)
            except RuntimeError as error:
                census_error = error
        stop_process_group(proc)
        try:
            stop_owned_browser_processes(owned_browser, marker=marker)
        except RuntimeError as error:
            if registration_error is None:
                registration_error = error
        finally:
            script.unlink(missing_ok=True)
        if census_error is not None and registration_error is None:
            registration_error = census_error
    deadline = time.monotonic() + BROWSER_EXIT_WAIT_S
    while time.monotonic() < deadline and _remember_owned_browser_processes(owned_browser, marker=marker):
        time.sleep(0.2)
    if _remember_owned_browser_processes(owned_browser, marker=marker):
        raise _fail("the browser process is still running")
    if registration_error is not None:
        raise registration_error
    return owned_browser, marker


def _write_json_atomic(path, payload):
    encoded = (json.dumps(payload, indent=2) + "\n").encode("utf-8")
    fd, tmp_name = tempfile.mkstemp(prefix="." + path.name + ".", dir=path.parent)
    tmp_path = Path(tmp_name)
    try:
        os.fchmod(fd, 0o600)
        view = memoryview(encoded)
        while view:
            written = os.write(fd, view)
            view = view[written:]
        os.fsync(fd)
        os.close(fd)
        fd = -1
        os.replace(tmp_path, path)
    except Exception:
        if fd >= 0:
            os.close(fd)
        tmp_path.unlink(missing_ok=True)
        raise


class CleanupResult(NamedTuple):
    passed: bool
    cause: object


class PrivateDiagnostics:
    """Private logs live under evidence/, never inside the disposable Home."""

    NAMES = (
        "perf-idle-ram.private.log",
        "fixture-signing.private.log",
        "idle-runtime.private.log",
        "idle-passkey.private.log",
        "journey-runtime.private.log",
        "census-gap.private.log",
    )

    def __init__(self, evidence_dir):
        self.evidence = Path(evidence_dir)
        self.evidence.mkdir(parents=True, exist_ok=True)

    def path(self, name):
        if name not in self.NAMES:
            raise _fail("idle memory journey failed")
        return self.evidence / name

    def write(self, name, payload):
        path = self.path(name)
        if isinstance(payload, str):
            payload = payload.encode("utf-8", "replace")
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(path, flags, 0o600)
        try:
            os.fchmod(descriptor, 0o600)
            view = memoryview(payload)
            while view:
                written = os.write(descriptor, view)
                view = view[written:]
            os.fsync(descriptor)
        finally:
            os.close(descriptor)

    def write_traceback(self, error):
        text = "".join(traceback.format_exception(type(error), error, error.__traceback__))
        self.write("perf-idle-ram.private.log", text)


class ProcessTracker:
    """Monotonic ownership of Runtime, providers, and passkey browsers."""

    def __init__(self, data, runtime_pid=None, finite=None, browser_marker=None):
        self.data = Path(data)
        self.runtime_pid = runtime_pid
        self.finite = finite
        self.browser_marker = browser_marker
        self.runtime_known = {}
        self.browser_known = {}
        self.child = None
        self.census_failed = False

    def _census(self):
        try:
            return process_table()
        except RuntimeError:
            self.census_failed = True
            raise

    def note_browser_owner(self, proc):
        if proc is None or not isinstance(getattr(proc, "pid", None), int):
            return
        rows = self._census()
        row = rows.get(proc.pid)
        if row is not None:
            self.browser_known[proc.pid] = row
        if self.finite is not None and proc.pid not in self.finite.outside:
            self.finite.outside.append(proc.pid)

    def observe_home(self, platform):
        if self.finite is not None and self.finite.error:
            raise _fail("idle memory journey lost its process accounting")
        try:
            rows = self._census()
        except RuntimeError as error:
            raise _fail("process census is unreadable") from error
        if _remember_owned_browser_processes(
                self.browser_known, marker=self.browser_marker, rows=rows):
            raise _fail("the browser process is still running")
        owned = {pid: row for pid, row in owned_processes(rows, self.runtime_pid, self.data).items()
                 if pid != os.getpid() and not _defunct(row.get("command", ""))}
        for pid, row in owned.items():
            ident = {
                "uid": row.get("uid"), "start": row.get("start"), "role": row.get("role"),
            }
            if "start_ticks" in row:
                ident["start_ticks"] = row.get("start_ticks")
            self.runtime_known[pid] = ident
        if self.finite is not None:
            measured = getattr(self.finite, "home_group", None)
            if measured is None:
                raise _fail("idle memory cgroup isolation failed")
            require_owned_cgroup_agreement(owned, measured)
        require_idle_providers(owned, self.data, platform)
        if self.runtime_pid not in owned:
            raise _fail("owned process list is missing the runtime")
        return owned

    def teardown(self):
        cause = None
        try:
            if self.finite is not None:
                stopped = self.finite.finish()
                if not isinstance(stopped, dict) or stopped.get("status") != "passed":
                    cause = RuntimeError("idle memory journey did not stop cleanly")
            elif self.child is not None:
                stopped = cleanup_runtime(self.child, self.data)
                if not isinstance(stopped, dict) or stopped.get("status") != "passed":
                    cause = RuntimeError("idle memory journey did not stop cleanly")
        except Exception:
            cause = RuntimeError("idle memory journey did not stop cleanly")
        try:
            rows = self._census()
        except RuntimeError:
            return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
        survivors = []
        for pid, ident in list(self.runtime_known.items()):
            latest = rows.get(pid)
            if (latest and _same_process_identity(latest, ident)
                    and not _defunct(latest.get("command", ""))):
                survivors.append(pid)
        try:
            discovered = owned_processes(rows, self.runtime_pid or 0, self.data)
        except RuntimeError:
            self.census_failed = True
            return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
        for pid, row in discovered.items():
            latest = rows.get(pid)
            if latest is None or _defunct(latest.get("command", "")):
                continue
            ident = self.runtime_known.get(pid)
            if ident is None:
                recorded = {
                    "uid": latest.get("uid"), "start": latest.get("start"),
                    "role": row.get("role"),
                }
                if "start_ticks" in latest:
                    recorded["start_ticks"] = latest.get("start_ticks")
                self.runtime_known[pid] = recorded
                survivors.append(pid)
            elif not _same_process_identity(latest, ident):
                continue
        try:
            browsers = _remember_owned_browser_processes(
                self.browser_known, marker=self.browser_marker)
        except RuntimeError:
            self.census_failed = True
            return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
        if survivors or browsers:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                try:
                    current = self._census()
                except RuntimeError:
                    return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
                for pid in list(survivors):
                    latest = current.get(pid)
                    ident = self.runtime_known.get(pid, {})
                    if latest and _same_process_identity(latest, ident):
                        try:
                            os.kill(pid, sig)
                        except OSError:
                            pass
                try:
                    stop_owned_browser_processes(self.browser_known, marker=self.browser_marker)
                except RuntimeError:
                    pass
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    time.sleep(0.05)
                    try:
                        current = self._census()
                    except RuntimeError:
                        return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
                    survivors = [
                        pid for pid, ident in self.runtime_known.items()
                        if pid in current
                        and _same_process_identity(current[pid], ident)
                        and not _defunct(current[pid].get("command", ""))
                    ]
                    browsers = _remember_owned_browser_processes(
                        self.browser_known, marker=self.browser_marker)
                    if not survivors and not browsers:
                        break
            if survivors or browsers:
                return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
        if cause is not None:
            return CleanupResult(False, cause)
        if self.census_failed:
            return CleanupResult(False, RuntimeError("idle memory journey did not stop cleanly"))
        return CleanupResult(True, None)


# macOS maps /var, /tmp and /etc to /private. Those aliases are not fixture links.
_SYSTEM_PATH_ALIASES = frozenset({Path("/var"), Path("/tmp"), Path("/etc")})


def remove_fixture(destination):
    """Remove a fixture only when it and every parent are real directories."""
    destination = Path(destination)
    current = destination
    while True:
        try:
            info = current.lstat()
        except OSError as error:
            raise _fail("idle memory journey did not stop cleanly") from error
        if current == destination and (
                stat.S_ISLNK(info.st_mode) or not stat.S_ISDIR(info.st_mode)):
            raise _fail("idle memory journey did not stop cleanly")
        if current != destination and stat.S_ISLNK(info.st_mode):
            if current not in _SYSTEM_PATH_ALIASES:
                raise _fail("idle memory journey did not stop cleanly")
        elif current != destination and not stat.S_ISDIR(info.st_mode):
            raise _fail("idle memory journey did not stop cleanly")
        if current.parent == current:
            break
        current = current.parent
    shutil.rmtree(destination)


def _as_public_failure(error):
    measure = perf_module()
    PublicFailure = measure["PublicFailure"]
    if isinstance(error, PublicFailure):
        return error
    return PublicFailure.fixed("idle memory journey failed")


def _idle_failure_cause(error):
    return str(_as_public_failure(error))


def _idle_failure_receipt(cause, cleanup_passed, candidate=None, platform=None, binary=None):
    measure = perf_module()
    return measure["build_idle_receipt"](
        sample_receipt=None, release_gate=False, release_verified=False,
        cleanup_result={"passed": cleanup_passed},
        failure=measure["PublicFailure"].fixed(cause),
        candidate=candidate, platform=platform, binary_sha256=binary)


def run_perf_idle_ram(home, data, evidence, release_gate, measure):
    evidence = Path(evidence)
    diagnostics = None
    receipt_path = evidence / "perf-idle-ram.json"
    destination = Path(home).parent / ("idle-ram-home-" + secrets.token_hex(16))
    owned_fixture = False
    candidate = platform = binary = None
    finite = child = log = receipt = failure = None
    budget_text = None
    tracker = ProcessTracker(data)
    cleanup_result = CleanupResult(True, None)
    release_verified = False
    fixture_ready = False
    source_data = Path(data)
    source_home = Path(home)
    try:
        evidence.mkdir(parents=True, exist_ok=True)
        diagnostics = PrivateDiagnostics(evidence)
        if receipt_path.is_symlink() or receipt_path.exists():
            if receipt_path.is_dir() and not receipt_path.is_symlink():
                raise measure["PublicFailure"].fixed("idle memory evidence path is a directory")
            receipt_path.unlink()
        try:
            require_disk_space(evidence)
        except RuntimeError as error:
            if str(error) == "installed journey requires a 2 GiB free disk reserve":
                raise _fail("installed journey requires a 2 GiB free disk reserve") from error
            raise
        if destination.exists() or destination.is_symlink():
            raise _fail("idle memory journey requires a fresh Home")
        owned_fixture = True
        candidate = git_rev("HEAD")
        tree = git_rev("HEAD^{tree}")
        verified = verify_installed_home(
            source_data, host_install_platform(), candidate, tree, REPO_ROOT,
            release_gate, measure)
        platform = verified.platform
        binary = verified.binary_sha256
        _budget_bytes, budget_text = require_candidate_idle_budget(candidate)
        _refuse_fixture_symlinks(source_data, False)
        try:
            data = fresh_fixture(source_home, source_data, destination, include_engine=False)
        except measure["MeasurementError"] as error:
            raise _fail(str(error)) from error
        except RuntimeError as error:
            if str(error) == "installed journey requires a 2 GiB free disk reserve":
                raise _fail("installed journey requires a 2 GiB free disk reserve") from error
            raise
        except OSError as error:
            filename = getattr(error, "filename", None)
            name = Path(filename).name if filename is not None else ""
            if name == "components.json":
                raise _fail("installed component manifest is unreadable") from error
            if name == "source-home-installation.json":
                raise _fail("installation receipt is unreadable") from error
            raise
        home = destination
        fixture_ready = True
        tracker.data = Path(data)
        copied = verify_installed_home(
            data, platform, candidate, tree, REPO_ROOT, release_gate, measure)
        if (copied.binary_sha256 != verified.binary_sha256
                or copied.components_sha256 != verified.components_sha256
                or copied.capsules_sha256 != verified.capsules_sha256
                or copied.artifacts != verified.artifacts):
            raise _fail("installation receipt does not match this candidate")
        release_verified = bool(release_gate)
        try:
            sign_fixture_install(
                home, data, log_path=diagnostics.path("fixture-signing.private.log"))
        except RuntimeError as error:
            if str(error) == "fixture signing failed":
                raise _fail("fixture signing failed") from error
            raise
        number = free_port()
        address, browse = f"127.0.0.1:{number}", f"localhost:{number}"
        environment = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(data.parent))
        if idle_os_name() == "linux":
            finite = FiniteRuntime(
                home, data, address, environment, 4, isolate_home=True,
                runtime_log=diagnostics.path("journey-runtime.private.log"),
                census_log=diagnostics.path("census-gap.private.log"))
            tracker.finite = finite
            child = finite.start()
        elif idle_os_name() == "darwin":
            log_path = diagnostics.path("idle-runtime.private.log")
            log = open_private_log(log_path)
            child = subprocess.Popen([str(data / "bin/elastos"), "gateway", "--addr", address],
                                     env=environment, stdout=log, stderr=log, start_new_session=True)
        else:
            raise _fail("idle memory journey is unavailable on this operating system")
        tracker.child = child
        tracker.runtime_pid = finite.pid if finite is not None else child.pid
        try:
            wait_healthy(child, browse, "Home", evidence=receipt_path)
        except (AssertionError, RuntimeError) as error:
            if isinstance(error, measure["PublicFailure"]):
                raise
            text = str(error)
            matched = re.search(r"\((exit -?[0-9]+|signal [0-9]+)\)", text)
            if "did not become healthy" in text:
                status = matched.group(1) if matched else None
                raise (measure["PublicFailure"].for_health(status) if status
                       else _fail("installed Home did not become healthy")) from error
            if "health deadline" in text:
                raise _fail("installed Home health deadline") from error
            raise
        profile = home / "idle-browser-profile"
        profile.mkdir(mode=0o700)
        register_configured_home(
            home, browse, environment, profile, tracker=tracker, diagnostics=diagnostics)
        samples = []
        for delay in (5, 1, 1):
            time.sleep(delay)
            owned = tracker.observe_home(platform)
            if finite is not None and finite.error:
                raise _fail("idle memory journey lost its process accounting")
            cgroup_bytes = None
            if finite is not None:
                measured = finite.home_group
                cgroup = measure["read_cgroup_memory"](measured)
                if cgroup is None:
                    raise _fail("cgroup memory sample is unreadable")
                cgroup_bytes = cgroup["current_bytes"]

            def read_pid(pid, owned=owned):
                row = owned.get(pid, {})
                identity = idle_sample_identity(row, idle_os_name()) if row else None
                sample = measure["sample_process"]
                try:
                    return sample(pid, identity=identity)
                except TypeError:
                    return sample(pid)

            samples.append(measure["collect_sample"](owned, read_pid, cgroup_bytes))
            if finite is not None and finite.error:
                raise _fail("idle memory journey lost its process accounting")
        receipt = measure["judge_samples"](
            samples, candidate=candidate, platform=platform, binary_sha256=binary,
            require_cgroup=finite is not None, budgets_text=budget_text)
        if finite is not None and finite.error:
            raise _fail("idle memory journey lost its process accounting")
    except BaseException as error:
        if diagnostics is not None:
            try:
                diagnostics.write_traceback(error)
            except OSError:
                pass
        failure = _as_public_failure(error)
        if isinstance(error, (KeyboardInterrupt, SystemExit)):
            failure = _as_public_failure(error)
    finally:
        # Teardown scans tracker.data. Until the copy exists that path is the
        # source Home, whose live processes this journey does not own.
        if fixture_ready or child is not None or finite is not None:
            cleanup_result = tracker.teardown()
        if log is not None:
            log.close()
        if owned_fixture and (destination.exists() or destination.is_symlink()):
            if cleanup_result.passed:
                try:
                    remove_fixture(destination)
                except Exception:
                    cleanup_result = CleanupResult(
                        False, RuntimeError("idle memory journey did not stop cleanly"))
        try:
            receipt = measure["build_idle_receipt"](
                sample_receipt=receipt, release_gate=release_gate,
                release_verified=release_verified, cleanup_result=cleanup_result,
                failure=failure, candidate=candidate, platform=platform, binary_sha256=binary)
            if evidence.is_dir() and not evidence.is_symlink():
                _write_json_atomic(receipt_path, receipt)
        except BaseException as error:
            if failure is None:
                failure = _as_public_failure(error)
    if failure is not None:
        raise failure
    if not cleanup_result.passed:
        raise measure["PublicFailure"].fixed("idle memory journey did not stop cleanly")
    if receipt is None or not receipt["pass"]:
        cause = None if receipt is None else receipt.get("cause")
        raise measure["PublicFailure"].fixed(cause or "idle memory journey failed")


def require_message_receipt(path):
    if not path.is_file():
        raise RuntimeError("installed message journey has no receipt")
    with path.open("rb") as stream:
        encoded = stream.read(1024 * 1024 + 1)
    if len(encoded) > 1024 * 1024:
        raise RuntimeError("installed message receipt exceeds its bound")
    return json.loads(encoded)


def two_home_message_matrix(arguments, platform=sys.platform):
    parser = argparse.ArgumentParser()
    parser.add_argument("--evidence-dir", type=Path)
    args = parser.parse_args(arguments)
    if platform != "linux":
        raise RuntimeError("the two-network arrangements require Linux namespaces")
    root = Path.cwd().resolve()
    journey = runpy.run_path(str(root / "scripts/ci-installed-journeys.py"))
    journey["require_disk_space"](root, 10 * 1024 ** 3)
    # Fresh stable storage outside the checkout; no existing Home is consulted.
    work = Path(tempfile.mkdtemp(prefix="carrier-journey-", dir=Path.home()))
    home = work / "source"
    data = home / ".local/share/elastos"
    data.mkdir(parents=True, mode=0o700)
    (data / "bin").mkdir(mode=0o700)
    (data / "receipts").mkdir(mode=0o700)
    try:
        # One disposable signed-build input pair serves the complete matrix.
        # Runtime receives neither a client URL nor a client pin in its environment.
        certificate, key = work / "relay.crt", work / "relay.key"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ed25519", "-nodes", "-keyout", str(key),
            "-out", str(certificate), "-days", "1", "-subj", "/CN=carrier-release-fixture", "-addext", "subjectAltName=IP:203.0.113.1"],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=20)
        key.chmod(0o600)
        pin = certificate_spki_sha256(certificate)
        origin = "https://203.0.113.1:4433/"
        build_environment = dict(os.environ, ELASTOS_RELEASE_RELAY_URL=origin)
        # The isolated fixture supplies a disposable repository pin for the build,
        # then restores the reviewed source before installation and identity checks.
        pin_path = root / "carrier-relay-spki-sha256.txt"
        original_pins = pin_path.read_bytes()
        try:
            pin_path.write_text(pin + "\n")
            subprocess.run(["cargo", "build", "--locked", "--release", "-p", "elastos-server", "-p", "localhost-provider"],
                           cwd=root / "elastos", env=build_environment, check=True, timeout=1800)
        finally:
            pin_path.write_bytes(original_pins)
        target = Path(os.environ.get("CARGO_TARGET_DIR", str(root / "elastos/target")))
        if not target.is_absolute():
            target = root / "elastos" / target
        prepare_assets(root, data, target / "release/localhost-provider")
        runtime_input = stage_runtime_input(target / "release/elastos", work / "runtime-input")
        subprocess.run(["python3", "scripts/install-source-home-runtime.py", "--source-root", str(root), "--data-dir", str(data),
                        "--built-runtime", str(runtime_input), "--platform", "linux-amd64"],
                       check=True, timeout=60)
        fixture_environment = dict(os.environ, ELASTOS_RELAY_FIXTURE_RELEASE="1", ELASTOS_RELAY_FIXTURE_URL=origin,
                                   ELASTOS_RELAY_FIXTURE_CERT=str(certificate), ELASTOS_RELAY_FIXTURE_KEY=str(key))
        setup = 'set -eu; mount --make-rprivate /; mount -t tmpfs tmpfs /run; mkdir /run/netns; ip link set lo up; exec "$@"'
        arrangements = ("two-nat", "forced-relay", "relay-to-direct", "same-host")
        identity = journey["installed_message_identity"](data)
        records = {}
        spec = importlib.util.spec_from_file_location("matrix_fixture_records", root / "scripts/release-fixture-records.py")
        fixture_records = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixture_records)
        with ExitStack() as stack:
            staged_helper = fixture_records.bundle_helper(cleanup=stack.callback, parent=work)
            for arrangement in arrangements:
                evidence = work / ("evidence-" + arrangement)
                command = ["unshare", "--user", "--map-root-user", "--mount", "--net", "sh", "-c", setup, "journey",
                           "python3", "scripts/ci-installed-journeys.py", str(home), str(data), str(evidence),
                           "--two-home-messages", "--network-arrangement", arrangement,
                           "--bundle-cid-bin", str(staged_helper)]
                result = subprocess.run(command, env=fixture_environment, timeout=1020, check=False)
                receipt_path = evidence / "installed-journeys.json"
                record = {}
                if result.returncode == 0 or receipt_path.exists():
                    record = require_message_receipt(receipt_path)
                    print(json.dumps({key: record.get(key) for key in (
                        "candidate", "source_tree", "installed_runtime_sha256", "network_arrangement", "relay_selection", "results",
                        "route_observations", "meeting_point", "discovery_packets", "automatic_direct", "transitions", "visible_failure",
                        "delivery_warning_count", "all_carrier_paths_blocked", "promotion_setup", "status", "failure", "browser_failure",
                        "registration_refusals", "process_cleanup", "fixture_removed")}), flush=True)
                    if result.returncode == 0:
                        assert journey["two_home_receipt_valid"](record, journey["installed_message_identity"](data), arrangement), "installed relay receipt failed its complete acceptance guard"
                        if arrangement != "same-host":
                            assert record["relay_selection"] == "compiled_release_default"
                records[arrangement] = record
                if result.returncode:
                    raise RuntimeError("installed message journey failed: " + arrangement)
                if args.evidence_dir:
                    destination = args.evidence_dir.resolve() / arrangement
                    destination.mkdir(mode=0o700, parents=True, exist_ok=True)
                    for name in ("installed-journeys.json", "two-home-ui.json", "direct-unconfirmed-desktop.png", "direct-unconfirmed-phone.png"):
                        if (evidence / name).is_file():
                            shutil.copy2(evidence / name, destination / name)
                print("installed message journey: PASS " + arrangement, flush=True)
        if args.evidence_dir:
            summary = {"identity": identity, "arrangements": records, "fixture_spki_sha256": pin}
            (args.evidence_dir / "matrix.json").write_text(json.dumps(summary, indent=2) + "\n")
    finally:
        # The shared removal guard checks parent links and live fixture processes.
        journey["remove_message_fixture"](work)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--two-home-matrix"]:
        two_home_message_matrix(sys.argv[2:])
        raise SystemExit(0)
    if len(sys.argv) == 3 and sys.argv[1] == "--runtime-unit-helper":
        runtime_unit_helper(Path(sys.argv[2]).resolve())
        raise SystemExit(0)
    parser = argparse.ArgumentParser()
    parser.add_argument("home", type=Path)
    parser.add_argument("data", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--repeat", type=int, choices=[3])
    parser.add_argument("--home-only", action="store_true")
    # One reply Get from a separate holder Home over Carrier; other runs use a same-Home package.
    parser.add_argument("--carrier-get", action="store_true")
    parser.add_argument("--finite-memory", type=int, choices=[1, 4])
    parser.add_argument("--model-repair", action="store_true", help="real Stop, Get different model and interrupted Get/Home restart/Retry")
    parser.add_argument("--perf-idle-ram", action="store_true")
    parser.add_argument("--release-gate", action="store_true")
    parser.add_argument("--two-home-messages", action="store_true")
    parser.add_argument("--network-arrangement", choices=MESSAGE_NETWORKS.keys(), default="same-host")
    parser.add_argument("--bundle-cid-bin", type=Path)
    parser.add_argument("--two-home-root", type=Path, help="fresh disposable fixture path")
    # A mixed-version run names a second installed Home for the Community node.
    parser.add_argument("--node-home", type=Path)
    parser.add_argument("--node-data", type=Path)
    parser.add_argument("--node-repo", type=Path, help="checkout the node Home was installed from")
    args = parser.parse_args()
    if args.perf_idle_ram:
        if any((args.repeat, args.home_only, args.carrier_get, args.finite_memory,
                args.model_repair, args.two_home_messages)):
            parser.error("idle memory is a separate installed journey")
        evidence_dir = args.evidence.resolve()
        try:
            perf_idle_ram_journey(home=args.home.resolve(), data=args.data.resolve(),
                                  evidence=evidence_dir, release_gate=args.release_gate)
        except SystemExit:
            raise
        except BaseException as error:
            try:
                evidence_dir.mkdir(parents=True, exist_ok=True)
                private = evidence_dir / "perf-idle-ram.private.log"
                if not private.exists():
                    PrivateDiagnostics(evidence_dir).write_traceback(error)
            except OSError:
                pass
            print(_idle_failure_cause(error), file=sys.stderr)
            raise SystemExit(1)
        raise SystemExit(0)
    if args.release_gate:
        parser.error("idle memory is a separate installed journey")
    if args.two_home_messages:
        if args.repeat or args.home_only or args.carrier_get or args.finite_memory or args.model_repair:
            parser.error("two-Home messages is a separate installed journey")
        node = (args.node_home, args.node_data, args.node_repo)
        if any(node) and not all(node):
            parser.error("a node build needs --node-home, --node-data and --node-repo")
        two_home_messages(installed_build("home", args.home, args.data), args.evidence.resolve(),
                          args.network_arrangement, args.two_home_root,
                          installed_build("node", *node) if all(node) else None,
                          bundle_cid_bin=args.bundle_cid_bin)
        raise SystemExit(0)
    if args.model_repair and (sys.platform != "linux" or args.home_only or args.repeat or args.finite_memory):
        parser.error("--model-repair proves one production Linux Home with two signed models")
    if args.home_only and args.repeat:
        parser.error("--home-only has one engine-absent Home")
    if args.carrier_get and (args.home_only or args.repeat):
        parser.error("--carrier-get proves one reply Get")
    if args.finite_memory and (sys.platform != "linux" or args.home_only or args.repeat
                              or args.finite_memory == 1 and args.carrier_get):
        parser.error("--finite-memory proves Linux 1 GiB refusal or 4 GiB lifecycle")
    operation = repeat if args.repeat else run
    arguments = [args.home.resolve(), args.data.resolve(), args.evidence.resolve()]
    if args.repeat:
        arguments.append(args.repeat)
    elif args.home_only:
        home, data, evidence = arguments
        destination = home.parent / "engine-absent-home"
        arguments = [destination, fresh_fixture(home, data, destination, include_engine=False), evidence, False]
    else:
        home, data, evidence = arguments
        destination = home.parent / ("model-repair-home" if args.model_repair else "memory-refusal-home" if args.finite_memory == 1 else "reply-home")
        arguments = [destination, fresh_fixture(home, data, destination), evidence, True, args.carrier_get or args.model_repair, args.finite_memory or 0, args.model_repair]
    operation(*arguments)
