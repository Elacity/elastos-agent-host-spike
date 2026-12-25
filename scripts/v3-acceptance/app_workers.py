"""The worker processes of a Home, for each path that looks at them.

A Mac starts a private checked copy of the worker, so its name says nothing:
the worker is found there by the bytes it runs.
"""
import contextlib
import hashlib
import json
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


class Watch:
    """Every worker process that lives while this is open, also one that ends soon: a worker that
    compiles an app is there for a tenth of a second or more, and this looks many times in that.

    One look takes time: it lists the processes first. So the last one begins after the end, or a worker that was
    started during the look before would be missed. A look that broke is no "nothing was started"."""

    def __init__(self, home):
        self.home, self.seen, self.over = home, set(), threading.Event()
        self.broke = None
        self.before = set(workers(home))
        self.thread = threading.Thread(target=self.look, daemon=True)

    def look(self):
        try:
            self.look_until_over()
        except Exception as why:  # noqa: BLE001 - told by the thread that waits for this one
            self.broke = why

    def look_until_over(self):
        programs, last = {}, False  # the bytes behind a private copy's path never change
        worker = self.home.data / "bin" / WORKER
        if not worker.is_file():
            return  # as workers() says: a program that is not installed runs nowhere, and the path tells that
        installed = hashlib.sha256(worker.read_bytes()).digest()
        while not last:
            last = self.over.is_set()  # one whole look after the end: the last worker may have come during the one before
            for pid, command in self.home.children():
                if pid in self.seen or pid in self.before:
                    continue
                if sys.platform != "darwin":
                    if command.startswith(str(self.home.data)) and command.endswith(f"/bin/{WORKER}"):
                        self.seen.add(pid)
                    continue
                with contextlib.suppress(OSError):
                    if command not in programs:
                        programs[command] = hashlib.sha256(Path(command).read_bytes()).digest()
                    if programs[command] == installed:
                        self.seen.add(pid)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, failed, *_):
        self.over.set()
        self.thread.join(30)
        if not failed and (self.broke or self.thread.is_alive()):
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
