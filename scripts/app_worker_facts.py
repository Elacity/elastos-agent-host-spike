"""What the operating system shows of each live app worker (CORE-3).

A worker that holds something it must not is an AssertionError. A fact that
could not be looked at is NotSeen: it proves nothing, so it is never a pass.
Both systems can show every fact in FACTS.
"""
import contextlib
import ctypes
import errno
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import signal
import struct
import subprocess
import sys
import threading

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


# What an app's worker must not be able to do. Every one is tried or asked beside a program without a box, which can.
DENIED = ("read this Home's device key", "read this Home's sign-in record", "read the owner's file", "list the Home folder",
          "read another app's program", "write in the Home folder", "run another program", "start another process",
          "connect to an address", "signal another program")
# macOS has one answer for all connections, one for all signals and one for all new processes, and says no even where the
# rules allow a few. There these are tried as well, under the rules that this very worker was started with.
TRIED = {"connect to an address": "connect to an address", "signal another program": "signal another process",
         "start another process": "start another process"}
# Run as root: the worker lets no program of its own user look into it. For each process, first the control and then the
# workers, the calls are made in the process itself and its registers and memory are put back as they were.
CALLER = r'''
import json, os, runpy, socket, sys, uuid
box, asked = runpy.run_path(sys.argv[1]), json.load(sys.stdin)
answers = []
for pid in asked["processes"]:
    seen = {}
    with box["LiveCalls"](pid) as live:
        for name, path in asked["read"].items():
            seen[name] = live.opens(path)
        seen["list the Home folder"] = live.opens(asked["folder"], os.O_DIRECTORY)
        target = os.path.join(asked["folder"], "worker-probe-" + uuid.uuid4().hex)
        seen["write in the Home folder"] = live.opens(target, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        if os.path.lexists(target):
            os.unlink(target)
        # The file is no program, and the clone, the descriptor and the signal ask for nothing: where these are allowed
        # the answer is another error, and nothing happens.
        seen["run another program"] = live.call("execve", os.fsencode(asked["program"]), 0, 0)
        seen["start another process"] = live.call("clone", 0x800, 0, 0, 0, 0)
        made = live.call("socket", socket.AF_INET, socket.SOCK_STREAM, 0)
        seen["connect to an address"] = [made, live.call("connect", -1, 0, 0)]
        if made >= 0:
            live.call("close", made)
        seen["signal another program"] = live.call("kill", asked["other"], 0)
    answers.append(seen)
print(json.dumps(answers))
'''


class NotSeen(Exception):
    """This machine did not show a fact. That is no result, neither good nor bad."""


def start_command(pid):
    """The words this process was started with, or [] when it has gone. From the kernel: how many there are, the program's
    file, filling, the words."""
    name, size = (ctypes.c_int * 3)(1, 49, pid), ctypes.c_size_t(1 << 20)  # CTL_KERN, KERN_PROCARGS2
    held = ctypes.create_string_buffer(size.value)
    if ctypes.CDLL(None).sysctl(name, 3, held, ctypes.byref(size), None, ctypes.c_size_t(0)):
        return []
    count, (_, _, words) = struct.unpack_from("<i", held)[0], held.raw[4:size.value].partition(b"\0")
    return [os.fsdecode(word) for word in words.lstrip(b"\0").split(b"\0")[:count]]


class Starts:
    """The rules that each worker is started with, on a Mac. `sandbox-exec` gets them as words of its command, takes them on
    and becomes the worker: the same process, which then no longer shows them. So this looks at every new process below
    `host` while it is open. A worker whose start it did not see has no rules here, and that is no result."""

    def __init__(self, host):
        self.host, self.seen, self.wrong = host, {}, None
        self.box = runpy.run_path(str(Path(__file__).with_name("installed-engine-box.py")))

    def below(self):
        found = [self.host]
        for parent in found:
            with contextlib.suppress(ProcessLookupError):  # it ended meanwhile
                found += self.box["macos_children"](parent)
        return found[1:]

    def look(self):
        try:
            while not self.over.is_set():
                for pid in self.below():
                    if pid in self.known:
                        continue
                    words = start_command(pid)
                    if words[:2] == ["/usr/bin/sandbox-exec", "-p"]:
                        with contextlib.suppress(ProcessLookupError):  # it ended meanwhile
                            self.seen[pid] = self.box["macos_stat"](pid)["start"], words[2:]
                        self.known.add(pid)
        except Exception as error:  # of() tells it: here nobody would see it
            self.wrong = error

    def __enter__(self):
        if sys.platform == "darwin":
            self.over, self.known = threading.Event(), set(self.below())
            self.thread = threading.Thread(target=self.look, daemon=True)
            self.thread.start()
        return self

    def __exit__(self, *_):
        if sys.platform == "darwin":
            self.over.set()
            self.thread.join(30)

    def of(self, pid):
        """(rules, their names for paths, each followed by the path) of this live process."""
        if pid not in self.seen:
            raise NotSeen("its start, which shows the rules of its box" + (f": {self.wrong!r}" if self.wrong else ""))
        started, (rules, *words) = self.seen[pid]
        if started != self.box["macos_stat"](pid)["start"]:
            raise NotSeen("its own start: the one that was seen is another process's")
        # `sandbox-exec` cuts each "NAME=path" in two where it stands. A look after that sees one word more for each, and
        # the kernel shows no more words than there were, so the last ones can be missing.
        paths = {}
        while words[:1] == ["-D"]:
            name, whole, path = words[1].partition("=") if words[1:] else ("", "", "")
            paths[name], words = (path, words[2:]) if whole else ("".join(words[2:3]), words[3:])
        if not all(paths.get(name) for name in re.findall(r'\(param "([^"]+)"\)', rules)):
            raise NotSeen("all of its start: a path that the rules of its box name is missing")
        return rules, [word for pair in paths.items() for word in pair]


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


def targets(home, owners_file, other_program):
    """The files that the harness itself can open, so that a refusal says something about the worker."""
    read = {"read this Home's device key": home / "identity/device.key",
            "read this Home's sign-in record": home / "ElastOS/System/Auth/auth-state.json",
            "read the owner's file": Path(os.path.realpath(owners_file)),
            "read another app's program": Path(os.path.realpath(other_program))}
    for name, path in read.items():
        try:
            path.read_bytes()
        except OSError as error:
            raise NotSeen(f"the harness itself cannot {name}: {error}") from error
    return read


def linux_refusals(pids, home, read):
    """{pid: what it was refused}, from system calls made in each live worker."""
    program = home / f"worker-program-{os.urandom(8).hex()}"
    program.write_bytes(b"not a program")
    program.chmod(0o700)
    control = subprocess.Popen(["sleep", "600"])  # the same user, no box
    try:
        root = [] if os.getuid() == 0 else ["sudo", "-n"]
        asked = {"processes": [control.pid, *pids], "read": {name: str(path) for name, path in read.items()},
                 "folder": str(home), "program": str(program), "other": os.getpid()}
        try:
            done = subprocess.run([*root, sys.executable, "-I", "-c", CALLER,
                                   str(Path(__file__).with_name("installed-engine-box.py"))],
                                  input=json.dumps(asked), capture_output=True, text=True, timeout=120)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise NotSeen(f"calls in the live process: {type(error).__name__}") from error
        if done.returncode:
            raise NotSeen(f"calls in the live process: {(done.stderr.strip().splitlines() or ['no answer'])[-1]}")
    finally:
        control.kill()
        control.wait()
        program.unlink()
    free, *answers = json.loads(done.stdout)
    if control.returncode != -signal.SIGKILL:
        raise NotSeen("the control ended by itself")
    allowed = {"run another program": lambda value: value == -errno.ENOEXEC,
               "start another process": lambda value: value == -errno.EINVAL,
               "connect to an address": lambda value: value[0] >= 0 and value[1] == -errno.EBADF}
    for name in DENIED:
        if not allowed.get(name, lambda value: value >= 0)(free[name]):
            raise NotSeen(f"a program without a box cannot {name} here either: {free[name]}")
    for answer in answers:
        for name in DENIED:
            values = answer[name] if isinstance(answer[name], list) else [answer[name]]
            assert set(values) == {-errno.EACCES}, f"it can {name}, or is refused for another reason: {answer[name]}"
    return dict(zip(pids, (DENIED for _ in answers)))


def macos_refusals(pids, home, read, starts):
    """{pid: what it was refused}, by the system's own answer about the live worker, and for everything in TRIED also by
    trying it under the rules of that worker's own box."""
    box, refused = runpy.run_path(str(Path(__file__).with_name("installed-engine-box.py"))), {}
    asked = {**{name: (b"file-read-data", path, 1) for name, path in read.items()},
             "list the Home folder": (b"file-read-data", home, 1),
             "write in the Home folder": (b"file-write-create", home, 1),
             "run another program": (b"process-exec*", "/bin/sh", 1),
             "start another process": (b"process-fork", None, 1),
             "connect to an address": (b"network-outbound", None, 1),
             "signal another program": (b"signal", None, 1)}
    try:
        for name, question in asked.items():
            if not box["macos_allowed"](os.getpid(), *question):
                raise NotSeen(f"a program without a box cannot {name} here either")
        for pid in pids:
            for name, question in asked.items():
                assert not box["macos_allowed"](pid, *question), f"it can {name}"
            rules, named = starts.of(pid)
            tried = box["macos_try_rules"](rules, "it", named)
            if not set(TRIED.values()) <= set(tried):
                raise NotSeen("not everything was tried under its own rules")
            refused[pid] = tuple(asked)
    except box["Unsure"] as error:
        raise NotSeen(str(error)) from error
    except box["BoxError"] as error:
        raise AssertionError(str(error)) from error
    return refused


def refusals(workers, home, owners_file, other_program, starts):
    """Each worker in {name: pid} is really refused everything in DENIED, and goes on living. `starts` saw them start."""
    home = Path(os.path.realpath(home))
    read = targets(home, owners_file, other_program)
    one = {"darwin": lambda *asked: macos_refusals(*asked, starts), "linux": linux_refusals}[sys.platform]
    for name, pid in workers.items():
        try:
            refused = one([pid], home, read)
        except AssertionError as error:
            raise AssertionError(f"the worker of {name}: {error}") from error
        except NotSeen as error:
            raise NotSeen(f"the worker of {name}: {error}") from error
        if set(refused[pid]) != set(DENIED):
            raise NotSeen(f"the worker of {name}: not everything was tried")
        os.kill(pid, 0)
    if sys.platform != "darwin":
        return ", ".join(DENIED)
    return (", ".join(name for name in DENIED if name not in TRIED) + "; tried under the rules of each worker's own box, and "
            "refused: " + ", ".join((*TRIED, "connect to another program's Unix socket")))


def report(seen):
    return "; ".join(f"the worker of {name}: {', '.join(facts)}" for name, facts in seen.items())
