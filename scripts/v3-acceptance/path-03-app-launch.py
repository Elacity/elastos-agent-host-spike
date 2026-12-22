"""Path 3: app launch in the key-free worker (CORE-3)."""
import json
import os
import signal

from v3home import Case, NoResult, NotConnected, confined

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
        workers = [pid for pid, command in home.children() if "elastos-component-worker" in command]
        if not workers:
            installed = "elastos-component-worker" in json.loads(
                (home.data / "components.json").read_text())["external"]
            raise NotConnected("the app starts and answers a press, but it runs inside the Runtime process; "
                               + ("no worker process exists" if installed else
                                  "elastos-component-worker is not even installed"))
        loose = [pid for pid in workers if confined(pid) is not True]
        assert not loose, "the app's worker process is not confined by the operating system"
        os.kill(workers[0], signal.SIGKILL)
        if not home.until(lambda: workers[0] not in dict(home.children())):
            raise NoResult("the stopped worker did not go away")
        assert home.get("/healthz").status == 200, "Home stopped when the app's worker was killed"
        again = home.launch(cid)
        assert again.status == 200, f"the app does not start again after its worker was killed: {again}"
        home.frame(again.json["id"], "Presses: 0")
        proven("the app runs in its own confined worker; killing the worker leaves Home running")
