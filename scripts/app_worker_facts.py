"""What the operating system shows of each live app worker (CORE-3).

A worker that holds something it must not is an AssertionError. A fact that
could not be looked at is NotSeen: it proves nothing, so it is never a pass.
Both systems can show every fact in FACTS.
"""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys

# Read as root: the worker refuses inspection by its own user.
READER = r'''
import hashlib, json, os, sys
root = "/proc/" + sys.argv[1]
status = dict(line.split(":\t", 1) for line in open(root + "/status").read().splitlines() if ":\t" in line)
print(json.dumps({
    "files": {name: os.readlink(root + "/fd/" + name) for name in os.listdir(root + "/fd")},
    "environment": open(root + "/environ", "rb").read().decode(errors="replace"),
    "program": hashlib.sha256(open(root + "/exe", "rb").read()).hexdigest(),
    "filter": [status["Seccomp"], status["NoNewPrivs"], int(status["CapEff"], 16)],
}))
'''
# macOS ends a program that attaches to a process which refuses it. To any
# other process of this user the answer is an error, and both live on.
ATTACH = r'''
import ctypes, sys
C = ctypes.CDLL(None)
if C.ptrace(14, int(sys.argv[1]), None, 0) == 0:
    C.ptrace(11, int(sys.argv[1]), None, 0)
'''


FACTS = {
    "linux": ("the installed program", "a system-call filter, no new rights and no capabilities",
              "three open files, all pipes", "an environment with nothing of this Home",
              "no program of this user can look into it"),
    "darwin": ("the installed program", "a sandbox", "three open files, all pipes",
               "an environment with nothing of this Home", "a debugger is refused (tried)"),
}


class NotSeen(Exception):
    """This machine did not show a fact. That is no result, neither good nor bad."""


def run(what, *command):
    """The output of a look. A look that fails has shown nothing."""
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise NotSeen(f"{what}: {type(error).__name__}") from error
    if done.returncode or not done.stdout.strip():
        said = done.stderr.strip().splitlines()
        raise NotSeen(f"{what}: {said[-1] if said else 'no answer'}")
    return done.stdout


def check_files(files):
    assert set(files) == {"0", "1", "2"}, f"it holds other open files than its three: {files}"
    assert all(re.match(r"(pipe:|PIPE$|/dev/null$)", name) for name in files.values()), f"it holds a file: {files}"


def check_environment(text, home):
    """The whole text at once: a folder's name may hold a space."""
    held = [word for word in (str(home), "ELASTOS_", "HOME=", "KEY", "TOKEN", "SECRET") if word in text]
    assert not held, f"its environment holds {held}"


def linux(pid, home, digest):
    root = [] if os.getuid() == 0 else ["sudo", "-n"]
    shown = json.loads(run("reading it as root", *root, sys.executable, "-I", "-c", READER, str(pid)))
    assert shown["program"] == digest, "it is not the installed worker program"
    assert shown["filter"] == ["2", "1", 0], "it has no system-call filter, or can gain rights"
    check_files(shown["files"])
    check_environment(shown["environment"], home)
    if os.getuid() == 0:
        raise NotSeen("run this as an ordinary user: root can look into every process")
    for look in (lambda: os.listdir(f"/proc/{pid}/fd"), Path(f"/proc/{pid}/environ").read_bytes):
        try:
            look()
        except PermissionError:
            continue
        raise AssertionError("another program of this user can look into it")
    return FACTS["linux"]


def macos(pid, home, digest):
    program = Path(run("its program", "ps", "-ww", "-o", "command=", "-p", str(pid)).strip())
    assert hashlib.sha256(program.read_bytes()).hexdigest() == digest, "it is not the installed worker program"
    files, listed = {}, run("its open files", "lsof", "-nP", "-a", "-p", str(pid), "-d", "0-9999", "-Fftn")
    for line in listed.splitlines():
        if line[0] == "f":
            number = line[1:]
        elif line[0] == "t" or (line[0] == "n" and files.get(number) == "CHR"):
            files[number] = line[1:]
    check_files(files)
    # This program is shown the same way, so an empty answer means empty.
    if "PATH=" not in run("an environment", "ps", "-Eww", "-o", "command=", "-p", str(os.getpid())):
        raise NotSeen("macOS does not show environments here")
    shown = run("its environment", "ps", "-Eww", "-o", "command=", "-p", str(pid)).strip()
    if not shown.startswith(str(program)):
        raise NotSeen("the process changed while it was read")
    check_environment(shown[len(str(program)):], home)
    boxed = ctypes.CDLL("/usr/lib/libSystem.B.dylib").sandbox_check
    boxed.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
    answer = boxed(pid, None, 0)
    if answer < 0:
        raise NotSeen("its sandbox: it has gone")
    assert answer == 1, "it is not in a sandbox"
    tried = subprocess.run([sys.executable, "-I", "-c", ATTACH, str(pid)], capture_output=True, timeout=30)
    assert tried.returncode == -signal.SIGSEGV, "a debugger is not refused"
    os.kill(pid, 0)  # The attempt did not harm it.
    return FACTS["darwin"]


def look(workers, home, digest, one=None):
    """{name: facts} of every worker in {name: pid}. Each is looked at by itself,
    and one with a fault, or with a fact missing, is named."""
    one, seen = one or {"darwin": macos, "linux": linux}[sys.platform], {}
    for name, pid in workers.items():
        try:
            seen[name] = tuple(one(pid, home, digest))
        except AssertionError as error:
            raise AssertionError(f"the worker of {name}: {error}") from error
        except NotSeen as error:
            raise NotSeen(f"the worker of {name}: {error}") from error
        missing = set(FACTS[sys.platform]) - set(seen[name])
        if missing:
            raise NotSeen(f"the worker of {name}: {', '.join(sorted(missing))}")
    return seen


def report(seen):
    return "; ".join(f"the worker of {name}: {', '.join(facts)}" for name, facts in seen.items())
