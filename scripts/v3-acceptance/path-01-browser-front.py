"""Path 1: the first start of a Home, and what each of its programs can reach (CORE-2, SEC-CON-2).

CORE-2: The part of Home that talks to the browser holds no keys. Home itself still holds them. The rest of this file is
that test.
SEC-CON-2: each helper that Home starts runs in a box, which refuses it the owner's keys and what the other helpers
keep. That test is helper_boxes.py.

Home starts as a person starts it. This test opens a connection to Home as a browser does, and asks the system which
running program holds the other end of it. Then it looks into that program, from outside:
- it is not the program that has Home's keys, and nothing about Home's folder stands in its command or environment;
- which files it has open;
- Linux: the bytes of the real keys are searched in its memory. The same search must find the owner's key in Home, or
  the test says nothing. Then the living program itself is made to try what it must not be able to do;
- macOS shows no program's memory to another one. There the system is asked what the living program may do. It does not
  tell which addresses that program may reach: the program tries that itself, and Home does not start when it can.
It does so before the owner has signed in, after the owner has set the passphrase and opened Home, and once more after
this program was killed and Home has started the next one. Home must work each time, and nothing may be left at the end.

What this does not say: what the browser sends goes through this program, so it sees a session's cookie and the
passphrase while the owner types it. And Home itself, which has the keys, still runs the code of all pages.
"""
import errno
import hashlib
import os
import re
import signal
import socket
import subprocess
import sys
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
    # The same questions to Home itself. When they find nothing there, they prove nothing.
    if LINUX:
        if when != "before the owner" and "the owner's data key" not in in_memory(host, secrets):
            raise NoResult("the search does not find the owner's key in Home, which has it, so it proves nothing")
    elif not (box.macos_allowed(host, b"file-read-data", home.data / "identity/device.key")
              and box.macos_allowed(host, b"network-outbound", OTHERS_SOCKET)
              and box.macos_allowed(pid, b"network-outbound", command.split("__browser-front ")[1].split()[0])):
        raise NoResult("macOS does not name what Home and this program can do, so its answers prove nothing")
    return pid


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

        home.enrol(passphrase=False)
        home.ok("/api/auth/home/wrap-keys", {"passphrase": PASSPHRASE, "without_recovery_kit": True})
        assert not (home.data / ARCHIVE_KEY).exists(), "the passphrase left the key file where it was"
        home.opener = home.token, home.jar
        home.open_keys()
        page = home.get("/home/")
        assert page.status == 200 and "<html" in page.text.lower(), f"Home's page answers {page}"
        assert home.ok("/api/apps/home/summary")["targets"], "Home shows the owner nothing"
        assert look(home, secrets, "with the owner's Home open") == first, "Home replaced a healthy program"

        os.kill(first, signal.SIGKILL)
        assert gone(first), "the killed program is still there"
        if not home.until(lambda: answers(home), 60):
            raise AssertionError(f"Home does not answer the browser again after that program ended: {home.last_log()}")
        second = look(home, secrets, "after the first one was killed")
        assert home.ok("/api/apps/home/summary")["targets"], "the owner's session did not go on"

        home.stop()
        assert gone(second), "the program that talks to the browser outlived Home"
        assert v3home.port_is_free(home.port), "Home's port is still taken after Home has stopped"
        seen = ("its memory holds none of the five keys and it was refused every call it tried" if LINUX else
                "macOS lets it open no file of Home, start no program and reach no other program's socket")
        proven(f"another program than Home answers the browser: {seen}, before the sign-in, with Home open, and after a kill; "
               "Home itself still holds the keys")
    with case.check("SEC-CON-2") as proven:
        helper_boxes.helpers_confined(case, proven)
