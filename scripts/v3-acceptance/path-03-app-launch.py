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


def one_new(home, known):
    """The one worker process that is not in `known`."""
    fresh = set(workers(home)) - set(known)
    assert len(fresh) == 1, f"one more app has {len(fresh)} more worker processes"
    return fresh.pop()


# `start()` runs `elastos gateway`, as people do.
with Case("CORE-3") as case:
    home = case.home().install().start()
    home.enrol()
    _, bundle = home.new_app()
    accepted, cid = home.install_app(bundle)
    with case.check("CORE-3") as proven:
        assert accepted, f"the app was refused: {cid}"
        assert not workers(home), "a worker process exists before any app"

        def start():
            launched = home.launch(cid)
            assert launched.status == 200, f"the app does not start: {launched}"
            app = launched.json["id"]
            home.press(app, "increment", home.frame(app, "Presses: 0")["revision"])
            return app, home.frame(app, "Presses: 1")

        first, _ = start()
        if not workers(home):
            listed = WORKER in json.loads((home.data / "components.json").read_text())["external"]
            raise NotConnected("the app starts and answers a press, but no worker process exists"
                               + ("" if listed else f"; {WORKER} is not even installed"))
        # Only the first app runs, so this process is the first app's.
        lost = one_new(home, ())
        second, screen = start()
        kept = one_new(home, (lost,))
        assert first != second, "the second launch gave the first app again"
        for pid in (lost, kept):
            assert confined(pid) is True, "an app's worker process is not confined by the operating system"

        os.kill(lost, signal.SIGKILL)
        home.until(lambda: lost not in dict(home.children()))

        def gone():
            reply = home.get(f"/api/apps/home/frame?app={first}")
            return reply.status != 200 or not reply.json.get("nodes")

        home.until(gone)
        # The other app is alive: its guest answers one more press.
        home.press(second, "increment", screen["revision"])
        home.frame(second, "Presses: 2")
        assert set(workers(home)) == {kept}, "the other app's worker process changed"
        assert home.get("/healthz").status == 200, "Home stopped when an app's worker was killed"
        proven("each app runs in its own confined worker under elastos gateway; killing one app's worker "
               "ends that app only, and the other app still answers a press")
