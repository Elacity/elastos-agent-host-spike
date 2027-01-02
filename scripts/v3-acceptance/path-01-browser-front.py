"""Path 1: the first start of a Home, and what each of its programs can reach (CORE-2, SEC-CON-2).

CORE-2: Neither the part of Home that talks to the browser nor the one that serves its pages holds a key. The rest of
this file is that test.
SEC-CON-2: each helper that Home starts runs in a box, which refuses it the owner's keys and what the other helpers
keep. That test is helper_boxes.py.

Home starts as a person starts it, and runs as three programs: one talks to the browser, one runs the code of all
pages, and one keeps the keys. This test looks into them, from outside.

The one that talks to the browser: this test opens a connection to Home as a browser does, and asks the system which
running program holds the other end of it. Then:
- it is not the program that has Home's keys, and nothing about Home's folder stands in its command or environment;
- which files it has open;
- Linux: the bytes of the real keys are searched in its memory. The same search must find the owner's key in Home, or
  the test says nothing. Then the living program itself is made to try what it must not be able to do;
- macOS shows no program's memory to another one. There the system is asked what the living program may do. It does not
  tell which addresses that program may reach: the program tries that itself, and Home does not start when it can.
It does so before the owner has signed in, after the owner has set the passphrase and opened Home, and once more after
this program was killed and Home has started the next one. Home must work each time, and nothing may be left at the end.

The one that serves the pages, which is Home itself:
- Linux: the same search in its memory finds none of the keys, before the sign-in, while the owner's Home is open and
  works with their files, and after its keys were lost. A program of this test that has the keys shows that the search
  finds them;
- both systems: no key file is open in it. While the one with the keys stands still, pages still come, and nothing that
  needs a key does; once it goes on, that comes too. So the keys are there and nowhere else.

The one that keeps the keys is a child of Home, and no other program of the same person can read it. After it was
killed Home goes on with a new one, and the Home is locked; the owner opens it again and finds what they had saved.

What this does not say: what the browser sends goes through the first two, so they see a session's cookie and the
passphrase while the owner types it. And Home runs as the person whose files these are, so the system would let it
open a key file. It does not, and this test looks for it, but no wall stands there yet.
"""
import contextlib
import ctypes
import errno
import hashlib
import os
import plistlib
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import helper_boxes
import v3home
from v3home import PASSPHRASE, Case, NoResult, confined, script, table_of_processes

box = script("installed-engine-box")
LINUX = sys.platform != "darwin"
# The calls that the shared script does not name yet: (x86-64, ARM64).
box.NUMBERS.update({"chdir": (80, 49), "sendto": (44, 206), "sendmsg": (46, 211), "readlinkat": (267, 78),
                    "fcntl": (72, 25), "fchmodat2": (452, 452), "prlimit64": (302, 261), "ioctl": (16, 29)})
OTHERS_SOCKET = "/private/var/run/mDNSResponder"  # On every Mac, and open to every program without limits.
ARCHIVE_KEY, WALLET_KEY = "ElastOS/System/Auth/recovery-archive.key", "ElastOS/SystemServices/Wallet/wallet-key.hex"


def with_known_keys(home):
    """This Home already has the two keys that open its owner's data, as an update finds them. So the test knows their
    bytes, also when the passphrase has taken the files away."""
    known = {}
    for name in (ARCHIVE_KEY, WALLET_KEY):
        file = home.data / name
        for folder in reversed(list(file.relative_to(home.data).parents)[:-1]):
            (home.data / folder).mkdir(mode=0o700, exist_ok=True)
        key = os.urandom(32)
        file.write_bytes(key if name == ARCHIVE_KEY else (key.hex() + "\n").encode())
        file.chmod(0o600)
        known[name] = key
    return known


def server_of(connection):
    """The programs that hold Home's end of this connection."""
    port, own = connection.getpeername()[1], connection.getsockname()[1]
    if not LINUX:
        told = subprocess.run(["lsof", "-nP", f"-iTCP:{port}", "-sTCP:ESTABLISHED", "-Fpn"], capture_output=True, text=True)
        found, pid = set(), None
        for line in told.stdout.splitlines():
            if line[0] == "p":
                pid = int(line[1:])
            elif line[0] == "n" and re.search(rf":{port}->\S*:{own}$", line):
                found.add(pid)
        return found
    ends = set()
    for table in ("/proc/net/tcp", "/proc/net/tcp6"):
        for row in map(str.split, Path(table).read_text().splitlines()[1:]):
            here, there = (int(row[column].rsplit(":", 1)[1], 16) for column in (1, 2))
            if (here, there) == (port, own):
                ends.add(f"socket:[{row[9]}]")
    found = set()
    for held in Path("/proc").glob("[0-9]*/fd/*"):
        try:
            if os.readlink(held) in ends:
                found.add(int(held.parts[2]))
        except OSError:
            continue  # it has ended, or it is another user's
    return found


def browsers_server(home):
    """Ask Home for a page and keep the connection: the one program that answers on it."""
    with socket.create_connection(("localhost", home.port), timeout=v3home.LIMIT) as connection:
        connection.sendall(f"GET /healthz HTTP/1.1\r\nHost: localhost:{home.port}\r\n\r\n".encode())
        answer = connection.recv(65536)
        assert answer.startswith(b"HTTP/1.1 200"), f"Home answered {answer[:80]!r}"
        found = server_of(connection)
    if len(found) != 1:
        raise NoResult(f"the system names {len(found)} programs for the browser's connection")
    return found.pop()


def in_memory(pid, secrets):
    """Which of these secrets stand in the memory of this program (Linux)."""
    found, longest = set(), max(map(len, secrets.values()))
    read = 0
    try:
        with open(f"/proc/{pid}/mem", "rb", buffering=0) as memory:
            for line in Path(f"/proc/{pid}/maps").read_text().splitlines():
                place, rights = line.split()[:2]
                if "r" not in rights or line.endswith(("[vvar]", "[vsyscall]", "[vvar_vclock]")):
                    continue
                at, end = (int(value, 16) for value in place.split("-"))
                kept = b""
                while at < end:
                    try:
                        memory.seek(at)
                        part = memory.read(min(1 << 24, end - at))
                    except (OSError, ValueError, OverflowError):
                        break  # a part that the system keeps to itself, or that has gone since
                    if not part:
                        break
                    at, read, text = at + len(part), read + len(part), kept + part
                    found |= {name for name, secret in secrets.items() if secret in text}
                    kept = text[-longest:]
    except OSError as error:
        raise NoResult(f"the memory of a running program is not readable here: {error}") from error
    if read < 1 << 20:
        raise NoResult(f"only {read} bytes of a running program's memory were readable")
    return found


def open_files(pid):
    if LINUX:
        return [os.readlink(entry) for entry in Path(f"/proc/{pid}/fd").iterdir()]
    told = subprocess.run(["lsof", "-nP", "-a", "-p", str(pid), "-Fftn"], capture_output=True, text=True).stdout
    # `txt` rows are the program's own code.
    return [name for number, name in re.findall(r"^f(\S+)\nt\S+\nn(.*)$", told, re.M) if number != "txt"]


def environment(pid):
    if LINUX:
        return [entry for entry in Path(f"/proc/{pid}/environ").read_bytes().decode(errors="replace").split("\0") if entry]
    return box.macos_ps_environment(pid)


def files_of(home):
    """Files that hold keys or the owner's records, wrapped or not."""
    names = [home.data / "identity/device.key", home.data / "ElastOS/System/Auth/auth-state.json", home.data / "config.toml",
             home.data / "components.json", *home.data.glob("ElastOS/System/Auth/*key*"),
             *home.data.glob("ElastOS/SystemServices/Wallet/*key*")]
    return sorted({name for name in names if name.is_file()})


def refused_live(pid, home):
    """What the running program itself can do (Linux): its own calls, made in its place. Which ones worked."""
    denied, worked = (-errno.EPERM, -errno.EACCES), []
    # No descriptor has this number, so a call that the system lets through opens nothing either: it says EBADF.
    nobody, at_once = 2 ** 30, socket.MSG_FASTOPEN
    with box.LiveCalls(pid) as live:
        worked += [f"open {file.relative_to(home.data)}" for file in files_of(home) if live.opens(file) not in denied]
        worked += [f"open {folder}" for folder in ("/", home.data) if live.opens(folder, os.O_DIRECTORY) not in denied]
        for name, call in {
            "run a program": ("execve", os.fsencode(str(home.elastos)) + b".none", 0, 0),
            "start another process": ("clone", 0x800, 0, 0, 0, 0),  # an invalid request, so nothing starts either way
            "open a connection to an address": ("socket", socket.AF_INET, socket.SOCK_STREAM, 0),
            "connect a socket it has to an address": ("connect", nobody, bytes(16), 16),
            "connect to another program of this person": ("connect", nobody, b"\1\0/run/user/0/bus\0", 18),
            "connect while it sends": ("sendto", nobody, b"", 0, at_once, 0, 0),
            "connect while it sends a message": ("sendmsg", nobody, 0, at_once),
            "send to any name": ("socket", socket.AF_UNIX, socket.SOCK_DGRAM, 0),
            "go to another folder": ("chdir", b"/"),
            "signal Home": ("kill", home.host, 0),
            "read another program": ("ptrace", 0x4206, nobody, 0, 0),
            "learn the name of a file it has": ("readlinkat", -100, b"/proc/self/fd/2", 0, 64),
            "change who may read a file": ("fchmodat2", nobody, b"none", 0, 0),
            "ask for Home's limits": ("prlimit64", home.host, 0, 0, 0),
            "let the system signal Home": ("fcntl", nobody, 8, home.host),  # F_SETOWN
            "type into Home's terminal": ("ioctl", nobody, 0x5412, b"\n"),  # TIOCSTI
        }.items():
            answer = live.call(*call)
            if call[0] == "socket" and answer >= 0:
                live.call("close", answer)
            if answer not in denied:
                worked.append(name)
    return worked


def refused_by_rules(pid, home):
    """What macOS says that the running program may do. Which of these it may."""
    worked = [f"open {file.relative_to(home.data)}" for file in [*files_of(home), home.data]
              if box.macos_allowed(pid, b"file-read-data", file)]
    worked += [f"write {file.relative_to(home.data)}" for file in files_of(home)
               if box.macos_allowed(pid, b"file-write-data", file)]
    for name, operation, path in (("run a program", b"process-exec*", home.elastos), ("start a process", b"process-fork", None),
                                  ("reach every address", b"network-outbound", None),
                                  ("reach another program", b"network-outbound", OTHERS_SOCKET)):
        if box.macos_allowed(pid, operation, path):
            worked.append(name)
    return worked


def look(home, secrets, when):
    """The whole look at the program that answers the browser. Its process number."""
    pid, host = browsers_server(home), home.host
    what = f"{when}, the program that talks to the browser"
    # First what it holds and can do, whatever it is; so this says why today's program is not enough.
    held = in_memory(pid, secrets) if LINUX else set()
    assert not held, f"{what} has in its memory: {', '.join(sorted(held))}"
    can = refused_live(pid, home) if LINUX else refused_by_rules(pid, home)
    assert not can, f"{what} can {'; '.join(can)}"
    assert pid != host, f"{what} is Home itself, which has the keys"
    parent, command = table_of_processes()[pid]
    assert parent == host, f"{what} was not started by this Home"
    assert confined(pid), f"{what} is not confined by the system"
    assert str(home.folder) not in command, f"{what} is told where Home's folder is"
    given = environment(pid)
    assert not given, f"{what} gets settings: {', '.join(entry.split('=')[0] for entry in given)}"
    log = home.log.resolve()
    files = [name for name in open_files(pid) if str(home.folder) in name and Path(name).resolve() != log]
    assert not files, f"{what} has files of Home open: {files}"
    # The same questions where the answer is known. When they find nothing there, they prove nothing.
    if LINUX:
        with a_program_with(secrets) as other:
            if in_memory(other, secrets) != set(secrets):
                raise NoResult("the search does not find the keys in a program that has them, so it proves nothing")
    elif not (box.macos_allowed(host, b"file-read-data", home.data / "identity/device.key")
              and box.macos_allowed(host, b"network-outbound", OTHERS_SOCKET)
              and box.macos_allowed(pid, b"network-outbound", command.split("__browser-front ")[1].split()[0])):
        raise NoResult("macOS does not name what Home and this program can do, so its answers prove nothing")
    pages_have_no_key(home, secrets, when)
    return pid


@contextlib.contextmanager
def a_program_with(secrets):
    """A small program of this test that has these bytes in its memory."""
    code = ("import sys\nheld = [bytes.fromhex(line) for line in sys.stdin.readline().split()]\n"
            "print('ready', flush=True)\nsys.stdin.readline()\n")
    with subprocess.Popen([sys.executable, "-I", "-c", code], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True) as program:
        program.stdin.write(" ".join(secret.hex() for secret in secrets.values()) + "\n")
        program.stdin.flush()
        if program.stdout.readline() != "ready\n":
            raise NoResult("the program of this test that has the keys did not start")
        yield program.pid
        program.stdin.close()


def pages_have_no_key(home, secrets, when):
    """Home itself, which runs the code of all pages, holds no key and has no key file open."""
    what = f"{when}, the program that serves the pages"
    held = in_memory(home.host, secrets) if LINUX else set()
    assert not held, f"{what} has in its memory: {', '.join(sorted(held))}"
    keys = {str(name.resolve()) for name in files_of(home) if "key" in name.name}
    opened = [name for name in open_files(home.host) if name in keys]
    assert not opened, f"{what} has key files open: {opened}"


def keeper_of(home):
    """The child of Home that keeps the keys."""
    found = [pid for pid, (parent, command) in table_of_processes().items()
             if parent == home.host and "__key-keeper" in command]
    assert len(found) == 1, f"Home has {len(found)} programs that keep its keys"
    return found[0]


def closed_to_others(pid):
    """No other program of the same person reads the memory of the one with the keys."""
    if LINUX:
        if os.geteuid() == 0:
            raise NoResult("this test runs as root, whom no program can keep out")
        try:
            with open(f"/proc/{pid}/mem", "rb"):
                pass
        except PermissionError:
            return
        raise AssertionError("another program of this person can read the memory of the one with the keys")
    # A list of the areas of memory, without what is in them, macOS 27 gives of every program (`vmmap`). Who may read and
    # change them has the program's task. macOS gives it of a program that is signed for debugging: so the question works.
    with a_program_open_to_all() as other:
        assert task_of(other) == 0, f"macOS did not give the task of a program that is open to all: {task_of(other)}"
    assert task_of(pid) != 0, "another program of this person can look into the one with the keys"


def task_of(pid):
    """What macOS answers when this program asks for the task of another one. 0: it has it now."""
    system = ctypes.CDLL(None)
    task = ctypes.c_uint(0)
    return system.task_for_pid(ctypes.c_uint.in_dll(system, "mach_task_self_"), pid, ctypes.byref(task))


@contextlib.contextmanager
def a_program_open_to_all():
    """A Mac program that waits, signed as a developer signs one to look into it."""
    with tempfile.TemporaryDirectory() as folder:
        code, program, rights = (Path(folder) / name for name in ("wait.c", "wait", "rights.plist"))
        code.write_text("#include <unistd.h>\nint main(void) { char byte; write(1, \"r\", 1); return (int)read(0, &byte, 1); }\n")
        rights.write_bytes(plistlib.dumps({"com.apple.security.get-task-allow": True}))
        for made in (["cc", "-o", program, code], ["codesign", "-f", "-s", "-", "--entitlements", rights, program]):
            if subprocess.run(made, capture_output=True).returncode:
                raise NoResult(f"{made[0]} did not make the program that this test compares with")
        with subprocess.Popen([program], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as waiting:
            if waiting.stdout.read(1) != b"r":
                raise NoResult("the program that this test compares with did not start")
            yield waiting.pid
            waiting.stdin.close()


def keys_are_there_and_nowhere_else(home):
    """While the one with the keys stands still, pages come and signatures do not."""
    keeper, answered = keeper_of(home), []
    asked = threading.Thread(target=lambda: answered.append(home.post("/api/auth/sessions/refresh", {})), daemon=True)
    os.kill(keeper, signal.SIGSTOP)
    try:
        assert home.healthy(), "Home does not answer while the program with the keys stands still"
        asked.start()
        asked.join(4)
        assert asked.is_alive(), f"Home signed a pass without the program that has the key: {answered}"
        assert home.healthy(), "Home does not answer while something waits for the program with the keys"
    finally:
        os.kill(keeper, signal.SIGCONT)
    asked.join(30)
    assert answered and answered[0].status == 200, f"nothing came after the program with the keys went on: {answered}"
    done = answered[0].json
    home.token, home.system_token = done["home_token"], done["system_token"]
    home.opener = home.token, home.jar


def saved(home, word=None):
    """What the owner's Home has saved in its protected place."""
    if word is not None:
        home.ok("/api/apps/home/state", {"layout": {"note": word}})
    return (home.ok("/api/apps/home/state").get("layout") or {}).get("note")


def gone(pid, seconds=20):
    deadline = time.monotonic() + seconds
    while pid in table_of_processes():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.1)
    return True


def answers(home):
    try:
        return home.healthy()
    except OSError:
        return False


with Case("CORE-2", "SEC-CON-2") as case:
    with case.check("CORE-2") as proven:
        if not v3home.PERSON:
            raise NoResult("this check needs a person's start (V3_START=home); `elastos gateway` is an operator's command")
        home = case.home().install()
        keys = with_known_keys(home)
        home.start()
        device = (home.data / "identity/device.key").read_bytes()
        assert len(device) == 32, "Home's signing key is not where this test looks for it"
        secrets = {"the signing key's file": device,
                   "the signing key": hashlib.sha256(b"elastos-did-v1" + device).digest(),
                   "the owner's data key": keys[ARCHIVE_KEY], "the wallet key": keys[WALLET_KEY],
                   "the wallet key as text": keys[WALLET_KEY].hex().encode()}
        first = look(home, secrets, "before the owner")
        closed_to_others(keeper_of(home))

        home.enrol(passphrase=False)
        home.ok("/api/auth/home/wrap-keys", {"passphrase": PASSPHRASE, "without_recovery_kit": True})
        assert not (home.data / ARCHIVE_KEY).exists(), "the passphrase left the key file where it was"
        home.opener = home.token, home.jar
        home.open_keys()
        page = home.get("/home/")
        assert page.status == 200 and "<html" in page.text.lower(), f"Home's page answers {page}"
        assert home.ok("/api/apps/home/summary")["targets"], "Home shows the owner nothing"
        assert saved(home, "kept by the owner") == "kept by the owner", "Home did not save the owner's change"
        assert look(home, secrets, "with the owner's Home open") == first, "Home replaced a healthy program"
        keys_are_there_and_nowhere_else(home)

        # The program with the keys ends. Home goes on, locked, with a new one.
        keeper = keeper_of(home)
        os.kill(keeper, signal.SIGKILL)
        assert gone(keeper), "the killed program is still there"
        assert home.until(lambda: home.get("/api/auth/home/lock-status").json["locked"], 30), (
            "Home still says that it is open after its keys have gone")
        look(home, secrets, "after the keys were lost")
        assert keeper_of(home) != keeper, "nobody keeps the keys any more"
        home.open_keys()
        assert saved(home) == "kept by the owner", "the owner does not find what they had saved"
        look(home, secrets, "with the Home open again")

        os.kill(first, signal.SIGKILL)
        assert gone(first), "the killed program is still there"
        if not home.until(lambda: answers(home), 60):
            raise AssertionError(f"Home does not answer the browser again after that program ended: {home.last_log()}")
        second = look(home, secrets, "after the first one was killed")
        assert home.ok("/api/apps/home/summary")["targets"], "the owner's session did not go on"

        keeper = keeper_of(home)
        home.stop()
        assert gone(second), "the program that talks to the browser outlived Home"
        assert gone(keeper), "the program that keeps the keys outlived Home"
        assert v3home.port_is_free(home.port), "Home's port is still taken after Home has stopped"

        # The keys stay where they are when the owner lets Home seal everything before the connection has it.
        home.run("config", "set", "seal_before_connection", "true")
        home.start()
        closed_to_others(keeper_of(home))
        home.open_keys()
        assert saved(home) == "kept by the owner", "the owner does not find what they had saved, with sealing on"
        look(home, secrets, "with everything for other Homes sealed first")
        home.stop()
        seen = ("its memory holds none of the five keys and it was refused every call it tried" if LINUX else
                "macOS lets it open no file of Home, start no program and reach no other program's socket")
        pages = "none of the five keys is in its memory" if LINUX else "it has no key file open"
        proven(f"another program than Home answers the browser: {seen}, before the sign-in, with Home open, and after a "
               f"kill. Home serves the pages without a key: {pages}, and nothing is signed while the one program that "
               "keeps the keys stands still; when that one ends, the Home is locked, and its owner opens it again")
    with case.check("SEC-CON-2") as proven:
        helper_boxes.helpers_confined(case, proven)
