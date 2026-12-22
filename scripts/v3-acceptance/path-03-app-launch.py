"""Path 3: app launch in the key-free worker (CORE-3)."""
import json

from v3home import Case, NotConnected

with Case("CORE-3") as case:
    home = case.home().install().start()
    home.enrol()
    _, bundle = home.new_app()
    accepted, cid = home.install_app(bundle)
    with case.check("CORE-3"):
        assert accepted, f"the app was refused: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the app does not start: {launched}"
        screen = home.frame(launched.json["id"], "Presses: 0")
        home.press(launched.json["id"], "increment", screen["revision"])
        home.frame(launched.json["id"], "Presses: 1")
        if "elastos-component-worker" not in json.loads((home.data / "components.json").read_text())["external"]:
            raise NotConnected("the app starts and answers a press, but the worker program is not installed")
        raise NotConnected("the worker program is installed; the CORE-3 owner adds the test: this very app runs in "
                           "its own confined worker, stops when that worker is killed, and Home stays up")
