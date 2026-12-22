"""Path 3: app launch in the key-free worker (CORE-3).

The shared v3-acceptance runner supplies v3home and takes this branch's file.
A Mac starts a private checked copy of the worker, so its name says nothing:
the worker is found there by the bytes it runs.
"""
import hashlib
import json
import os
from pathlib import Path
import runpy
import signal
import sys
import urllib.request

from v3home import Case, NoResult, NotConnected, confined

WORKER = "elastos-component-worker"
facts = runpy.run_path(str(Path(__file__).resolve().parents[1] / "app_worker_facts.py"))


def workers(home):
    """{pid: command} of the processes that run this Home's installed worker."""
    installed = home.data / "bin" / WORKER
    if not installed.is_file():
        return {}
    digest = hashlib.sha256(installed.read_bytes()).digest()
    found = {}
    for pid, command in home.children():
        if sys.platform != "darwin":
            if command.startswith(str(home.data)) and command.endswith(f"/bin/{WORKER}"):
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


def page_press(home, app, revision):
    """The request Home's own page sends when a person presses the button."""
    return home.post("/api/apps/home/press", {"app": app, "revision": revision, "action": "increment"})


def recorded(home, app):
    """(status, cause) of one app, from the Runtime below the gateway that runs it."""
    coords = json.loads((home.data / "home-runtime-coords.json").read_text())

    def ask(path, body=None, token=None):
        headers = {"Content-Type": "application/json", **({"Authorization": "Bearer " + token} if token else {})}
        request = urllib.request.Request(coords["api_url"].rstrip("/") + path, headers=headers,
                                         data=None if body is None else json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(request, timeout=30) as reply:
            return json.load(reply)

    token = ask("/api/auth/attach", {"secret": coords["attach_secret"], "scope": "shell"})["token"]
    row, = [row for row in ask("/api/capsules", token=token)["capsules"] if row["id"] == app]
    return row["status"], row.get("cause")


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
            return app, press(app, home.frame(app, "Presses: 0"), "Presses: 1")

        def press(app, screen, want):
            """The app's own process gets the press and presents a later screen."""
            pressed = page_press(home, app, screen["revision"])
            assert pressed.status == 204, f"the press answered {pressed}"
            later = home.frame(app, want)
            assert later["revision"] > screen["revision"], "the press did not bring a later screen"
            return later

        first, last_screen = start()
        if not workers(home):
            listed = WORKER in json.loads((home.data / "components.json").read_text())["external"]
            raise NotConnected("the app starts and answers a press, but no worker process exists"
                               + ("" if listed else f"; {WORKER} is not even installed"))
        # Only the first app runs, so this process is the first app's.
        lost = one_new(home, ())
        second, screen = start()
        kept = one_new(home, (lost,))
        assert first != second, "the second launch gave the first app again"
        digest = hashlib.sha256((home.data / "bin" / WORKER).read_bytes()).hexdigest()
        for pid in (lost, kept):
            assert confined(pid) is True, "an app's worker process is not confined by the operating system"
        try:
            seen = facts["look"]({"the first app": lost, "the second app": kept}, home.data, digest)
        except facts["NotSeen"] as unseen:
            raise NoResult(f"not seen: {unseen}") from unseen

        os.kill(lost, signal.SIGKILL)
        assert home.until(lambda: lost not in dict(home.children()), 60), "the killed worker is still there"

        def ended():
            reply = home.get(f"/api/apps/home/frame?app={first}")
            assert reply.status == 200, f"asking for the lost app's screen answered {reply}"
            return reply.json["nodes"] == []

        assert home.until(ended, 60), "the app whose worker was killed still shows its screen"
        assert home.until(lambda: recorded(home, first)[0] != "running", 60), "Home still calls the lost app running"
        assert recorded(home, first) == ("failed", "abnormal worker exit"), "Home does not record how the app ended"
        refused = page_press(home, first, last_screen["revision"])
        assert refused.status == 409, f"a press on the lost app answered {refused}"
        assert recorded(home, second)[0] == "running", "the other app ended too"
        # The other app is alive: its guest answers one more press.
        press(second, screen, "Presses: 2")
        assert set(workers(home)) == {kept}, "the other app's worker process changed"
        assert home.get("/healthz").status == 200, "Home stopped when an app's worker was killed"
        proven("each app runs in its own confined worker under elastos gateway; killing one app's worker "
               "ends that app only, and the other app still answers a press. Seen: " + facts["report"](seen))
