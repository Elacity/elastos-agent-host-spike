"""Path 13's journey again, with a real browser on Bob's installed Home: every step is a click on the page.

Not a path of the score table, because it needs a browser. Run it like a path test, with `node` on PATH and
ELASTOS_PLAYWRIGHT_MODULE set. SMOKE_SCREENSHOTS names a folder for pictures."""
import json
import os
import subprocess

import v3home
from notes_app import APP, SAVE, build
from two_homes import fixed_home, join_homes, publish
from v3home import Case

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))
CLICKS = os.path.join(v3home.ROOT, "scripts/marketplace-installed-home-browser.mjs")

with Case("CC-3") as case:
    with case.check("CC-3") as proven:
        alice, bob = fixed_home(case, "alice"), fixed_home(case, "bob")
        alice.run("capsule", "init", APP)
        app = build(alice, alice.folder / APP, "0.1.0", SAVE)
        alice.run("sign-bundle", app, "--out", alice.folder / "app.sig.json")
        join_homes(alice, bob)
        offer = publish(alice, app)
        done = subprocess.run(["node", CLICKS, bob.origin, json.dumps({
            "name": APP, "key": offer["publisher_fingerprint"], "shown": "0.1.0 write ok"})],
            capture_output=True, text=True, timeout=600, env=dict(os.environ))
        assert done.returncode == 0, f"the journey stopped: {(done.stderr or done.stdout)[-1500:]}"
        assert (bob.data / "capsules/by-cid" / offer["bundle_cid"]).is_dir(), "the app is not on Bob's Home"
        proven("in a real browser: " + done.stdout.strip().splitlines()[-1])
