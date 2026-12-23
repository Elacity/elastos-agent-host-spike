"""The worker processes of a Home, for each path that looks at them.

A Mac starts a private checked copy of the worker, so its name says nothing:
the worker is found there by the bytes it runs.
"""
import contextlib
import hashlib
from pathlib import Path
import sys
import threading
import time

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
    compiles an app is there for a tenth of a second or more, and this looks many times in that."""

    def __init__(self, home):
        self.home, self.seen, self.over = home, set(), threading.Event()
        self.before = set(workers(home))
        self.thread = threading.Thread(target=self.look, daemon=True)

    def look(self):
        programs = {}  # the bytes behind a private copy's path never change
        installed = hashlib.sha256((self.home.data / "bin" / WORKER).read_bytes()).digest()
        while not self.over.is_set():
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

    def __exit__(self, *_):
        self.over.set()
        self.thread.join(30)

    def split(self):
        """(ended, still there), of the workers that were started."""
        alive = set(workers(self.home))
        return self.seen - alive, self.seen & alive


def settled(home, quiet=3, limit=120):
    """Waits until Home compiles nothing ahead: no worker came or went for `quiet` seconds."""
    end = time.monotonic() + limit
    while time.monotonic() < end:
        with Watch(home) as watch:
            before = set(watch.before)
            time.sleep(quiet)
        if not watch.seen and set(workers(home)) == before:
            return
    raise AssertionError(f"workers still come and go after {limit} seconds")
