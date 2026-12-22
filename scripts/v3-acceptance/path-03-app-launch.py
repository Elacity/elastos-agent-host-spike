"""Path 3: app launch in the key-free worker (CORE-3).

The shared v3-acceptance runner supplies v3home and takes this branch's file.
A Mac starts a private checked copy of the worker, so its name says nothing:
the worker is found there by the bytes it runs.
"""
import hashlib
import json
import os
from pathlib import Path
import signal
import sys

from v3home import Case, NotConnected, confined

WORKER = "elastos-component-worker"


def workers(home):
    """{pid: command} of the processes that run this Home's installed worker."""
    installed = home.data / "bin" / WORKER
    if not installed.is_file():
        return {}
    digest = hashlib.sha256(installed.read_bytes()).digest()
    found = {}
    for pid, command in home.children():
        if sys.platform != "darwin":
            if command.split(" ")[0].endswith(f"/bin/{WORKER}"):
                found[pid] = command
            continue
        try:
            if hashlib.sha256(Path(command).read_bytes()).digest() == digest:
                found[pid] = command
        except OSError:
            pass  # It ended, or the command has arguments and is another program.
    return found


with Case("CORE-3") as case:
    home = case.home().install().start()
    home.enrol()
    _, bundle = home.new_app()
    signed, signature = home.sign(bundle)
    home.trust_publisher(signed)
    accepted, cid = home.stage(bundle, signature)
    with case.check("CORE-3") as proven:
        assert accepted, f"the app was refused: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the app does not start: {launched}"
        app = launched.json["id"]
        screen = home.frame(app, "Presses: 0")
        home.press(app, "increment", screen["revision"])
        home.frame(app, "Presses: 1")
        running = workers(home)
        if not running:
            listed = WORKER in json.loads((home.data / "components.json").read_text())["external"]
            raise NotConnected("the app starts and answers a press, but no worker process exists"
                               + ("" if listed else f"; {WORKER} is not even installed"))
        assert len(running) == 1, f"one app has {len(running)} worker processes"
        pid, = running
        assert confined(pid) is True, "the app's worker process is not confined by the operating system"
        os.kill(pid, signal.SIGKILL)
        home.until(lambda: pid not in dict(home.children()))
        assert home.get("/healthz").status == 200, "Home stopped when the app's worker was killed"
        again = home.launch(cid)
        assert again.status == 200, f"the app does not start again after its worker was killed: {again}"
        home.frame(again.json["id"], "Presses: 0")
        assert set(workers(home)) - {pid}, "the app came back without a worker process"
        proven("the app runs in its own confined worker; killing the worker leaves Home running")
