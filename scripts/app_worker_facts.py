"""What the operating system shows of one live app worker (CORE-3).

look() raises AssertionError when the worker holds something it must not. It
returns the facts that were seen, and those this machine cannot show, each with
the test that proves it another way. An unreadable answer is never a pass.
"""
import ctypes
import json
import os
from pathlib import Path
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
    "environment": open(root + "/environ", "rb").read().decode(errors="replace").split("\0"),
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


def check_environment(entries, home):
    for entry in filter(None, entries):
        held = [word for word in (str(home), "ELASTOS_", "HOME=", "KEY", "TOKEN", "SECRET") if word in entry]
        assert not held, f"the worker's environment holds {entry.split('=')[0]}"


def linux(pid, home, digest, unshown):
    seen = []
    for name in ("environ", "fd"):
        try:
            os.listdir(f"/proc/{pid}/{name}") if name == "fd" else Path(f"/proc/{pid}/{name}").read_bytes()
        except PermissionError:
            continue
        assert not os.getuid(), f"another program of this user can read the worker's {name}"
    seen.append("no program of this user can look into it")
    read = subprocess.run([*([] if os.getuid() == 0 else ["sudo", "-n"]), sys.executable, "-I", "-c", READER, str(pid)],
                          capture_output=True, text=True, timeout=30)
    if read.returncode:
        return seen, {"open files, environment and program": unshown}
    shown = json.loads(read.stdout)
    assert shown["program"] == digest, "it is not the installed worker program"
    assert shown["filter"] == ["2", "1", 0], "it has no system-call filter, or can gain rights"
    files = shown["files"]
    assert set(files) == {"0", "1", "2"}, f"it holds other open files than its three: {files}"
    assert all(name.startswith("pipe:") or name == "/dev/null" for name in files.values()), f"it holds a file: {files}"
    check_environment(shown["environment"], home)
    return seen + ["the installed program", "system-call filter, no new rights, no capabilities",
                   "three open files, all pipes", "an environment with nothing of this Home"], {}


def macos(pid, home, digest, _unshown):
    listed = subprocess.run(["lsof", "-nP", "-a", "-p", str(pid), "-d", "0-9999", "-Fftn"],
                            capture_output=True, text=True, timeout=30).stdout.splitlines()
    files = {}
    for line in listed:
        if line[0] == "f":
            number = line[1:]
        elif line[0] == "t":
            files[number] = line[1:]
        elif line[0] == "n" and files.get(number) == "CHR":
            files[number] = line[1:]
    assert set(files) == {"0", "1", "2"}, f"it holds other open files than its three: {files}"
    assert set(files.values()) <= {"PIPE", "/dev/null"}, f"it holds a file: {files}"
    # This process is shown the same way, so an empty answer means empty.
    shown = [subprocess.run(["ps", "-Eww", "-o", "command=", "-p", str(one)], capture_output=True, text=True,
                            timeout=30).stdout for one in (os.getpid(), pid)]
    assert "PATH=" in shown[0] and shown[1].strip(), "macOS does not show environments here"
    command = subprocess.run(["ps", "-ww", "-o", "command=", "-p", str(pid)], capture_output=True, text=True,
                             timeout=30).stdout.strip()
    assert shown[1].startswith(command), "the process changed while it was read"
    check_environment(shown[1][len(command):].split(), home)
    tried = subprocess.run([sys.executable, "-I", "-c", ATTACH, str(pid)], capture_output=True, timeout=30)
    assert tried.returncode == -signal.SIGSEGV, "a debugger is not refused"
    os.kill(pid, 0)  # The attempt did not harm it.
    boxed = ctypes.CDLL("/usr/lib/libSystem.B.dylib").sandbox_check
    boxed.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
    assert boxed(pid, None, 0) == 1, "it is not in a sandbox"
    return ["the installed program", "a sandbox", "three open files, all pipes",
            "an environment with nothing of this Home", "a debugger is refused (tried)"], {}


def look(pid, home, digest):
    """`digest` is of the installed worker. On a Mac the caller found `pid` by it."""
    unshown = ("not visible to this user, proven by "
               "provider_worker_plant_cannot_read_home_key_foreign_app_or_inherited_fd")
    return (macos if sys.platform == "darwin" else linux)(pid, home, digest, unshown)
