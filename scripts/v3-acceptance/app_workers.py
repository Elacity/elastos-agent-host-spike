"""The worker processes of a Home, for each path that looks at them.

A Mac starts a private checked copy of the worker, so its name says nothing:
the worker is found there by the bytes it runs.
"""
import contextlib
import ctypes
import hashlib
import json
import os
from pathlib import Path
import sys
import threading
import time
import urllib.request

from v3home import NoResult, table_of_processes

WORKER = "elastos-component-worker"


def workers(home, program=WORKER):
    """{pid: command} of the processes that run this Home's installed worker, or another installed program."""
    installed = home.data / "bin" / program
    if not installed.is_file():
        return {}
    digest = hashlib.sha256(installed.read_bytes()).digest()
    found = {}
    for pid, command in home.children():
        if sys.platform != "darwin":
            if command.startswith(str(home.data)) and command.endswith(f"/bin/{program}"):
                found[pid] = command
            continue
        try:
            if hashlib.sha256(Path(command).read_bytes()).digest() == digest:
                found[pid] = command
        except OSError:
            pass  # It ended, or the command has arguments and is another program.
    return found


def quick_children(parent):
    """[(pid, program)] of the processes below this one, asked from the system itself: a thousandth of a second, where
    `ps` takes a twentieth on a busy computer. A process that is just starting still has the name of its parent."""
    found, parents = [], [parent]
    system = ctypes.CDLL(None) if sys.platform == "darwin" else None
    for one in parents:
        if system:
            room = (ctypes.c_int * 4096)()
            size = system.proc_listpids(6, one, room, ctypes.sizeof(room))  # 6: by the parent
            pids = [pid for pid in room[:max(size, 0) // ctypes.sizeof(ctypes.c_int)] if pid]
        else:
            pids = []
            with contextlib.suppress(OSError):  # that process has ended
                for thread in os.listdir(f"/proc/{one}/task"):
                    with contextlib.suppress(OSError):  # that thread has ended
                        pids += map(int, Path(f"/proc/{one}/task/{thread}/children").read_text().split())
        for pid in pids:
            parents.append(pid)
            with contextlib.suppress(OSError):
                if system:
                    name = ctypes.create_string_buffer(4096)
                    if system.proc_pidpath(pid, name, 4096) > 0:
                        found.append((pid, os.fsdecode(name.value)))
                else:
                    words = Path(f"/proc/{pid}/cmdline").read_bytes().rstrip(b"\0").split(b"\0")
                    found.append((pid, os.fsdecode(b" ".join(words))))
    return found


class Watch:
    """Every worker process that lives while this is open, also one that ends soon. A worker that compiles an app is
    there for a tenth of a second or more. One that only tries an app which is compiled already is there for less, so
    besides the full look at all processes this looks at Home's own ones every few thousandths of a second.

    A look that broke is no "nothing was started". Nor is one that has not begun: the first look reads the programs that
    run already, which takes a second on a busy computer, so whoever opens this waits for it."""

    def __init__(self, home):
        self.home, self.seen, self.over = home, set(), threading.Event()
        self.broke = None
        self.before = set(workers(home))
        self.begun = [threading.Event(), threading.Event()]
        self.threads = [threading.Thread(target=self.look, args=looking, daemon=True) for looking in (
            (home.children, 0, self.begun[0]),
            (lambda: quick_children(home.process.pid) if home.process else [], 0.002, self.begun[1]))]

    def look(self, children, pause, begun):
        try:
            self.look_until_over(children, pause, begun)
        except Exception as why:  # noqa: BLE001 - told by the thread that waits for this one
            self.broke = why
        finally:
            begun.set()

    def look_until_over(self, children, pause, begun):
        programs = {}  # the bytes behind a private copy's path never change
        worker = self.home.data / "bin" / WORKER
        if not worker.is_file():
            return  # as workers() says: a program that is not installed runs nowhere, and the path tells that
        size, installed = worker.stat().st_size, hashlib.sha256(worker.read_bytes()).digest()
        last = False
        while not last:
            last = self.over.wait(pause)  # one look more at the end: who is there then was seen
            for pid, command in children():
                if pid in self.seen or pid in self.before:
                    continue
                if sys.platform != "darwin":
                    # With what it was told behind its name, or without.
                    if command.startswith(str(self.home.data)) and f"/bin/{WORKER} " in command + " ":
                        self.seen.add(pid)
                    continue
                with contextlib.suppress(OSError):
                    if command not in programs:
                        same = Path(command).stat().st_size == size
                        programs[command] = same and hashlib.sha256(Path(command).read_bytes()).digest() == installed
                    if programs[command]:
                        self.seen.add(pid)
            begun.set()

    def __enter__(self):
        for thread in self.threads:
            thread.start()
        if not all(begun.wait(30) for begun in self.begun) or self.broke:
            raise NoResult(f"the look at the worker processes did not begin: {self.broke or 'it takes over 30 seconds'}")
        return self

    def __exit__(self, failed, *_):
        self.over.set()
        for thread in self.threads:
            thread.join(30)
        if not failed and (self.broke or any(thread.is_alive() for thread in self.threads)):
            raise NoResult(f"the look at the worker processes did not end: {self.broke or 'it takes over 30 seconds'}")

    def split(self):
        """(ended, still there), of the workers that were started. Also asked while this is open, and then a look that
        broke must not read as "none came"."""
        if self.broke:
            raise NoResult(f"the look at the worker processes broke: {self.broke}")
        alive = set(workers(self.home))
        return self.seen - alive, self.seen & alive


def apps(home):
    """The apps on the list of the Runtime that runs them, below the gateway. While Home has no such Runtime, none run."""
    place = home.data / "home-runtime-coords.json"
    coords = json.loads(place.read_text()) if place.is_file() else {}
    if coords.get("pid") not in dict(home.children()):
        return []

    def ask(path, body=None, token=None):
        headers = {"Content-Type": "application/json", **({"Authorization": "Bearer " + token} if token else {})}
        request = urllib.request.Request(coords["api_url"].rstrip("/") + path, headers=headers,
                                         data=None if body is None else json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(request, timeout=30) as reply:
            return json.load(reply)

    token = ask("/api/auth/attach", {"secret": coords["attach_secret"], "scope": "shell"})["token"]
    return ask("/api/capsules", token=token)["capsules"]


def agents(home):
    """The workers that run agents: Home itself starts them. Those of apps, such as the Inbox where the owner answers an
    agent, stand below the Runtime for apps, and so do those that compile an app ahead."""
    rows = table_of_processes()
    return {pid for pid in workers(home) if rows.get(pid, (0, ""))[0] == home.host}


def lasting(home, limit=120):
    """The workers that run apps. Home compiles other apps ahead after a sign-in and after each app that opens, in
    workers that look the same and end by themselves. So this waits until there are as many as apps run on their
    Runtime's list. The worker of an agent is Home's own child and on no such list: it counts as it is."""
    found, told = {}, ""

    def only_apps():
        nonlocal found, told
        found, rows = workers(home), table_of_processes()
        below = [pid for pid in found if rows.get(pid, (0, ""))[0] != home.host]
        try:
            listed = apps(home)
        except (OSError, ValueError) as error:  # the Runtime starts or ends: nobody knows yet what runs
            told = f"the list of apps cannot be read: {error}"
            return False
        run, half = ([row["name"] for row in listed if row["status"] == status] for status in ("running", "starting"))
        told = f"{len(below)} workers for the apps {run}" + (f", and {half} still start" if half else "")
        # While an app starts, its place can be held by a worker that only compiles it and ends.
        return not half and len(below) == len(run) and set(workers(home)) == set(found)

    assert home.until(only_apps, limit), f"after {limit:.0f} seconds not each app has one worker and no other is there: {told}"
    return found


def settled(home, quiet=3, limit=120):
    """Waits until Home compiles nothing ahead: only apps have workers, and none came or went for `quiet` seconds."""
    end = time.monotonic() + limit
    while time.monotonic() < end:
        before = set(lasting(home, end - time.monotonic()))
        with Watch(home) as watch:
            time.sleep(quiet)
        if not watch.seen and watch.before == set(workers(home)) == before:
            return
    raise AssertionError(f"workers still come and go after {limit} seconds")


def runtime_for_apps(home):
    """Waits until the second process of Home, which runs the apps, answers. Home's page asks for it after a sign-in and
    does not wait. It starts its own helpers first and only then writes where it answers, so now they are there too."""
    place = home.data / "home-runtime-coords.json"

    def answers():
        assert home.process.poll() is None, f"Home stopped: {home.last_log()}"
        try:
            facts = json.loads(place.read_text())
            if facts["pid"] not in dict(home.children()):
                return False  # the file of an earlier one
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            with opener.open(facts["api_url"] + "/api/health", timeout=30) as reply:
                return reply.status == 200
        except (OSError, ValueError, KeyError):
            return False
    if not home.until(answers):
        raise NoResult(f"the Runtime for apps did not answer: {home.last_log()}")
