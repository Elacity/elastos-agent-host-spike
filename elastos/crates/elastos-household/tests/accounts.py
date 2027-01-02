#!/usr/bin/env python3
"""A household whose places have system accounts of their own, on a real Linux.

  accounts.py <household-try>

It needs no sudo: it makes a user namespace, where this user is the system and owns many account numbers. The start
gets those rights, and the test asks the kernel what is left of them. Without such a namespace it ends with 2 and says
that nothing was checked. A run that checks nothing is never a pass.
"""
import contextlib
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

FIRST, LIMIT = 60600, 120
NEEDS = ("unshare", "newuidmap", "setpriv")


def free_ports():
    for first in range(24000 + os.getpid() % 100 * 60, 32000, 60):
        with contextlib.suppress(OSError):
            for port in range(first, first + 40):
                with contextlib.closing(socket.socket()) as probe:
                    probe.bind(("127.0.0.1", port))
            return first
    raise SystemExit("no free ports")


# One browser for everybody here: a new Home opens the first time only where its person confirmed the paper.
BROWSER = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor())


def ask(port, path, body=None):
    """(status, answer) as the page of this port gets it."""
    head = {"Content-Type": "application/json", "X-Elastos-Household": "1"}
    sent = urllib.request.Request(f"http://localhost:{port}{path}", headers=head,
                                  data=None if body is None else json.dumps(body).encode())
    try:
        with BROWSER.open(sent, timeout=LIMIT) as answer:
            return answer.status, json.loads(answer.read())
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def done(answer):
    assert answer[0] == 200, answer
    return answer[1]


def until(what, holds):
    end = time.monotonic() + LIMIT
    while not holds():
        assert time.monotonic() < end, f"this did not happen: {what}"
        time.sleep(0.05)


def listen(start, limit=LIMIT):
    """What a start says until it is open or ends. One that does neither in time is ended, and the check fails."""
    late, said = threading.Event(), []
    clock = threading.Timer(limit, lambda: (late.set(), start.kill()))
    clock.start()
    try:
        for line in start.stdout:
            said.append(line)
            if "Ctrl+C" in line:
                break
    finally:
        clock.cancel()
    assert not late.is_set(), f"the start was not open after {limit} seconds. It said: {said}"
    return said


def family(pid):
    """This process and everything it started: {pid: words of its command}."""
    parents, words = {}, {}
    for entry in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            status = (entry / "stat").read_text()
            parents[int(entry.name)] = int(status.rsplit(")", 1)[1].split()[1])
            words[int(entry.name)] = (entry / "cmdline").read_bytes().decode().split("\0")[:-1]
    found = [pid]
    for one in found:
        found += [child for child, parent in parents.items() if parent == one]
    return {one: words[one] for one in found if one in words}


def threads(pid):
    for status in Path(f"/proc/{pid}/task").glob("*/status"):
        yield dict(line.split(":", 1) for line in status.read_text().splitlines() if ":" in line)


def lowered(pid, account, name):
    """The kernel says that no thread of this process has another account or a single right of the system."""
    count = 0
    for facts in threads(pid):
        for row in ("Uid", "Gid"):
            assert facts[row].split() == [str(account)] * 4, f"{name}: {row} is {facts[row].split()}, not {account}"
        assert not facts["Groups"].split(), f"{name} still has the groups {facts['Groups']}"
        for row in ("CapInh", "CapPrm", "CapEff", "CapAmb"):
            assert int(facts[row], 16) == 0, f"{name} still has rights: {row} {facts[row]}"
        count += 1
    assert count, f"{name} is gone"
    if name != "the start":  # the start runs no other program after this
        assert all(facts["NoNewPrivs"].strip() == "1" for facts in threads(pid)), f"{name} could get rights back"


def tried_as(account, *command):
    """What a program with this account can do. The exit code: 0 says that it worked."""
    lower = ["setpriv", f"--reuid={account}", f"--regid={account}", "--clear-groups", "--"]
    return subprocess.run([*lower, *map(str, command)], capture_output=True, text=True, cwd="/").returncode


class House:
    STARTS = []

    def __init__(self, program, folder, port, *more):
        command = [program, "--folder", folder, "--port", str(port), "--places", "4", *more]
        self.start = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.STARTS.append(self.start)
        self.said, self.port = listen(self.start), port
        if not any("Ctrl+C" in line for line in self.said):
            self.refused = self.start.stderr.read()

    @property
    def code(self):
        return re.search(r"^ +((?:[A-Z2-9]{5}-){4}[A-Z2-9]{5})$", "".join(self.said), re.M).group(1)

    def move_in(self, name, invitation):
        port = int(invitation["address"].rstrip("/").rsplit(":", 1)[1])
        words = f"the passphrase of {name}"
        paper = done(ask(port, "/api/move-in", {"code": invitation["code"], "name": name, "passphrase": words}))["paper"]
        done(ask(port, "/api/paper/written", {"text": paper[-5:]}))
        until(f"the Home of {name} answers", lambda: done(ask(port, "/api/state"))["home"]["ready"])
        done(ask(port + 20, "/api/open", {"text": words}))
        return port, words

    def stop(self):
        parts = family(self.start.pid)
        self.start.send_signal(signal.SIGTERM)
        assert self.start.wait(LIMIT) == 0, self.start.stderr.read()
        until("every program of the household ends", lambda: not any(Path(f"/proc/{pid}").exists() for pid in parts))


def check(program, base):
    # It ends by itself, so that this check also ends when the limit is gone.
    try:
        listen(subprocess.Popen(["sleep", "20"], stdout=subprocess.PIPE, text=True), 0.2)
    except AssertionError:
        pass
    else:
        raise AssertionError("a start that never opens is waited for")

    port, folder = free_ports(), base / "house"
    # An account that somebody has is not given away. Number 1000 or the like is the person who runs this test.
    taken = next(line.split(":")[2] for line in Path("/etc/passwd").read_text().splitlines() if line.split(":")[2] != "0")
    refused = House(program, base / "other", port, "--first-account", taken)
    assert refused.start.wait(LIMIT) and "already belongs to" in refused.refused, refused.refused

    house = House(program, folder, port)
    assert "rights of the system are given up" in "".join(house.said), house.said
    invite = {"code": house.code, "stay": "resident"}
    anna = house.move_in("Anna", done(ask(port, "/api/setup/invite", dict(invite, name="Anna"))))
    ben = house.move_in("Ben", done(ask(port, "/api/setup/invite", dict(invite, name="Ben"))))
    done(ask(port, "/api/setup/finish", {"code": house.code}))
    assert done(ask(port, "/api/state"))["own_accounts"] is True

    # What the kernel says about every program of the household.
    parts, keepers = family(house.start.pid), {}
    lowered(house.start.pid, FIRST, "the start")
    for pid, words in parts.items():
        name = words[1] if len(words) > 1 else ""
        if name == "door":
            lowered(pid, FIRST, "the door")
        elif name == "keep":
            account = next(iter(threads(pid)))["Uid"].split()[0]
            keepers[int(account) - FIRST] = pid
            lowered(pid, int(account), f"keeper {account}")
        elif name == "notebook":
            place = int(Path(words[2]).parent.name)
            lowered(pid, FIRST + place, f"the Home of place {place}")
    assert sorted(keepers) == [1, 2, 3, 4], keepers
    assert sum(words[1:2] == ["notebook"] for words in parts.values()) == 2

    # Anna set the computer up. With her own account she reaches nothing of Ben, and neither does the door.
    own, other = folder / "places/1", folder / "places/2"
    assert tried_as(FIRST + 1, "cat", own / "card.json") == 0, "the attempt itself works at her own place"
    for account in (FIRST, FIRST + 1, FIRST + 3):
        for command in (["cat", other / "card.json"], ["ls", other], ["cat", other / "home/notes.json"],
                        ["touch", other / "x"], ["rm", "-rf", other / "home"], ["mv", other, folder / "gone"],
                        ["cat", f"/proc/{keepers[2]}/environ"], ["head", "-c", "1", f"/proc/{keepers[2]}/mem"],
                        ["kill", "-0", keepers[2]]):
            assert tried_as(account, *command), f"account {account} can do {command}"
    assert tried_as(FIRST + 1, "cat", folder / "record/household.json"), "a place reads the record of the door"
    for account in (FIRST, FIRST + 1):
        assert tried_as(account, "touch", folder / "program/household-try"), "somebody can change the program"
    assert (other / "home/notes.json").is_file()

    # Somebody comes later. Nobody has the rights of the system any more, and nobody needs them.
    want = {"do": "invite", "name": "Dora", "stay": "guest"}
    dora = house.move_in("Dora", done(ask(anna[0], "/api/decide", {"passphrase": anna[1], "want": want})))
    lowered(next(pid for pid, words in family(house.start.pid).items()
                 if words[1:3] == ["notebook", str(folder / "places/3/home")]), FIRST + 3, "the Home of Dora")
    done(ask(dora[0], "/api/pack", {"text": dora[1]}))
    packed = done(ask(dora[0], "/api/state"))["packed"]
    with BROWSER.open(f"http://localhost:{dora[0]}{packed['address']}", timeout=LIMIT) as answer:
        assert len(answer.read()) == packed["size"]
    done(ask(dora[0], "/api/leave", {"passphrase": dora[1], "saved_file": packed["address"]}))
    assert not any((folder / "places/3").iterdir())
    house.stop()

    # The next start finds everything as it was.
    house = House(program, folder, port)
    until("Ben's Home answers", lambda: done(ask(ben[0], "/api/state"))["home"]["ready"])
    done(ask(ben[0] + 20, "/api/open", {"text": ben[1]}))
    house.stop()
    print("accounts: every program gave the rights of the system up, and no place reaches another one")


def main():
    program = str(Path(sys.argv[1]).resolve())
    if os.environ.get("HOUSEHOLD_ACCOUNTS") != "inside":
        missing = [tool for tool in NEEDS if not shutil.which(tool)]
        inside = ["unshare", "--user", "--map-root-user", "--map-auto"]
        if missing or subprocess.run([*inside, "true"], capture_output=True).returncode:
            print(f"accounts: NOTHING WAS CHECKED. This needs Linux with user namespaces ({missing or 'refused here'})")
            return 2
        return subprocess.run([*inside, sys.executable, *sys.argv], env=dict(os.environ, HOUSEHOLD_ACCOUNTS="inside")).returncode
    base = Path(tempfile.mkdtemp(prefix="household-accounts-"))
    base.chmod(0o711)
    try:
        # The program lies where every account can start it, as an installed one does.
        program = shutil.copy(program, base)
        check(program, base)
    finally:
        for start in House.STARTS:  # after a failure one may still run; its parts end with it
            if start.poll() is None:
                start.kill()
                start.wait()
        shutil.rmtree(base)
    return 0


if __name__ == "__main__":
    sys.exit(main())
