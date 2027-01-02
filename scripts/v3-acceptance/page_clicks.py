"""Real clicks in Home's own page, in a real browser, as the owner of an installed Home."""
import base64
import json
import os
import subprocess
from contextlib import contextmanager
from pathlib import Path

import v3home
from v3home import ROOT, Outside, one_line


def click_through(home, script, passes, *args):
    """Runs one of the browser scripts, which use scripts/lib/installed-home-browser.mjs. It says PASS `passes` times."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    home.passkey.count += 1000
    owner = {"name": "Alice", "id": base64.b64encode(home.passkey.id).decode(),
             "key": base64.b64encode(key).decode(), "count": home.passkey.count}
    seen = {name: os.environ[name] for name in ("SMOKE_SCREENSHOTS",) if name in os.environ}  # for a person who looks
    done = subprocess.run([node, str(ROOT / "scripts" / script), home.origin, *map(str, args)],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"], **seen),
                          input=json.dumps(owner), capture_output=True, text=True, timeout=600)
    home.record(home.running, "Home's page in a browser")
    home.passkey.count += 1000
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"Home's page: {one_line(done.stderr, 1500)}"
    assert done.stdout.count("PASS ") == passes, f"not every part was tried: {one_line(done.stdout)}"


@contextmanager
def visitor(home, script, *names):
    """Somebody who has no sign-in to this Home, in a browser script that says PASS once. The test beside it goes on, and
    waits for the script at the end."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at the page for guests")
    seen = {each: os.environ[each] for each in ("SMOKE_SCREENSHOTS",) if each in os.environ}  # for a person who looks
    going = subprocess.Popen([node, str(ROOT / "scripts" / script), home.origin, *names],
                             env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"], **seen),
                             stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    beside = ""
    try:
        try:
            yield
        except AssertionError as error:
            # Only for want of one of these visitors: then their browser, when it has ended, says why. Any other failure is one of its own.
            if not str(error).startswith(tuple(f"no {name} in " for name in names)) or going.poll() is None:
                raise
            out, err = going.communicate(timeout=60)
            if going.returncode == 0 and "BROWSER DID NOT START" not in err:
                raise
            beside = f". The test beside it: {one_line(error)}"
        else:
            out, err = going.communicate(timeout=600)
    finally:
        if going.poll() is None:
            going.kill()
            going.communicate()
    home.record(home.running, "a page of this Home in a visitor's browser")
    if "BROWSER DID NOT START" in err:
        raise Outside("tool", f"the browser for tests did not start: {one_line(err)}")
    assert going.returncode == 0, f"the page for guests: {one_line(err, 1500)}{beside}"
    assert out.count("PASS ") == 1, f"not every part was tried: {one_line(out)}"
