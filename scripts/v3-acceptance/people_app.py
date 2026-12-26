"""Home's own People app in these tests: laid out as a release lays it out, and used through its screen, as a person does."""
import base64
import json
import os
import re
import shutil
import subprocess
from pathlib import Path

from v3home import ROOT, NoResult, Outside, browser_node, one_line

NAME = "people"
IDENTITY = r"did:key:z[1-9A-HJ-NP-Za-km-z]+"


def lay_out(home, name=NAME):
    """For `home.install(edit)`: the files of the app that a release carries, built from this source, and its row.

    `name` is another app of Home that is built the same way."""
    source, place = ROOT / "capsules" / name, home.data / "capsules" / name
    if place.exists():
        return
    shutil.copytree(source / "icons", place / "icons")
    shutil.copy2(source / "capsule.json", place / "capsule.json")
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)], cwd=ROOT,
                           env=dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(place)), capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"{name} could not be built for this test: {built.stderr[-300:]}")
    rows = home.data / "components.json"
    manifest = json.loads(rows.read_text())
    manifest["external"][name] = json.loads((ROOT / "components.json").read_text())["external"][name]
    rows.write_text(json.dumps(manifest, sort_keys=True) + "\n")


def record(home, name=NAME):
    """What setup records of an app that it installs. Home opens an installed folder only with it."""
    folder, rows = (home.data / "capsules" / name).resolve(), home.data / "capsules/install-cids.json"
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], capture_output=True, text=True,
                           timeout=600, check=True).stdout.split()[-1]
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps(dict(known, **{str(folder): named})))


def words(node):
    """The text of one part of a screen."""
    spans = node.get("spans", []) + node.get("prompt", [])
    cells = [cell for row in node.get("rows", []) for cell in row]
    items = [span["text"] for item in node.get("items", []) for span in item.get("spans", [])]
    return " ".join([*(span["text"] for span in spans), node.get("text", ""), *cells, *items]).strip()


class People:
    """The app as one person of a Home has it in front of them."""

    def __init__(self, home, **start):
        self.home = home
        opened = home.ok("/api/apps/home/launch", {"target": NAME, "query": dict(start, home_origin=home.origin)})
        assert opened.get("launch_status") in (None, "launched"), f"People does not open: {one_line(opened)}"
        assert opened.get("attach_kind") == "component" and opened.get("capsule_id") == NAME and not opened.get("route"), \
            f"People is not opened as an app that Home shows itself: {one_line(opened)}"

    def shown(self):
        """The screen of now: (revision, its parts). Nothing is there until the app has drawn."""
        frame = self.home.ok(f"/api/apps/home/frame?app={NAME}")
        return frame["revision"], frame["nodes"]

    def text(self):
        return "\n".join(words(node) for node in self.shown()[1])

    def see(self, *wanted, seconds=120):
        """Wait for a screen with all of this on it. Its parts."""
        found = []

        def there():
            found[:] = self.shown()[1]
            text = "\n".join(words(node) for node in found)
            return found and all(want in text for want in wanted)
        if not self.home.until(there, seconds):
            raise NoResult(f"People never showed {wanted}: {one_line(self.text())}")
        return found

    def send(self, path, action, **more):
        """One thing the person does, on the screen they see. Home refuses it for a screen that was replaced meanwhile,
        and then the person does it again on the newer one."""
        for _ in range(20):
            revision, nodes = self.shown()
            controls = [node.get("action") for node in nodes]
            assert action in controls, f"People has no {action} on this screen: {controls}"
            reply = self.home.post(path, {"app": NAME, "revision": revision, "action": action, **more})
            if reply.status == 409 and "revision" in reply.text:
                continue
            assert reply.status in (200, 204), f"{action} answered {reply}"
            return
        raise NoResult(f"the screen of People changed all the time before {action}")

    def press(self, action, *wanted):
        self.send("/api/apps/home/press", action)
        return self.see(*wanted)

    def type(self, action, text, *wanted):
        self.send("/api/apps/home/frame/submit", action, text=text)
        return self.see(*wanted)

    def switch(self, action, on, *wanted):
        self.send("/api/apps/home/frame/change", action, value=on)
        return self.see(*wanted)

    def contacts(self):
        """Back to the list of contacts, from wherever the person is. Whoever has none yet starts with the invite."""
        def drawn():
            actions = [node.get("action") for node in self.shown()[1]]
            return "view.contacts" in actions or "view.add" in actions
        if self.home.until(drawn, 120) and "view.contacts" in [node.get("action") for node in self.shown()[1]]:
            self.press("view.contacts", "Contacts (")
        return self.see("Contacts (")

    def own_id(self):
        """The ID that People shows this person as theirs."""
        self.contacts()
        shown = [words(node) for node in self.press("view.profile", "Your ID") if node["kind"] == "code"]
        assert len(shown) == 1 and re.fullmatch(IDENTITY, shown[0]), f"People does not show the person their ID: {shown}"
        return shown[0]

    def add(self, identity, *wanted):
        self.contacts()
        self.press("view.add", "Invite someone you know")
        return self.type("add", identity, *wanted)

    def ask(self, identity):
        """Sends somebody a contact request: People says who the ID belongs to, and sends it on the second press."""
        self.add(identity, "If that is right, send the request.")
        return self.press("add.wanted", "Request sent.")

    def button_of(self, name):
        """The action that opens the contact with this name, when it is in the list."""
        found = [node["action"] for node in self.contacts()
                 if str(node.get("action")).startswith("person.") and words(node).split(" · ")[0] == name]
        return found[0] if found else None

    def remove(self, name):
        action = self.button_of(name)
        assert action, f"People does not show {name}: {one_line(self.text())}"
        self.press(action, name, "Remove")
        self.press(action.replace("person.", "remove."), "Removed from People.")


def rows(home):
    """The contacts as Home's own page knows them."""
    return home.ok("/api/apps/home/summary")["people"]["contacts"]


def connected(home):
    return [row for row in rows(home) if row["relationship"] == "connected"]


def accept(home):
    """The person accepts the contact request that waits in their Inbox."""
    inbox, found = home.open_app("inbox"), []

    def arrived():
        found[:] = re.findall(r'"(contact-accept-request:[^"]+)"', home.app("/api/apps/inbox/summary", token=inbox).text)
        return found
    if not home.until(arrived):
        raise NoResult("the contact request never reached the other person's Inbox")
    accepted = home.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=inbox)
    assert accepted.status == 200, f"the request cannot be accepted: {accepted}"


def in_browser(home, name, what, other):
    """The person `name` uses People in Home's own page, drawn in a real browser: scripts/people-installed-browser.mjs."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    home.passkey.count += 1000
    # The passkey goes through standard input: a command line can be read by others.
    person = {"name": name, "id": base64.b64encode(home.passkey.id).decode(), "key": base64.b64encode(key).decode(),
              "count": home.passkey.count}
    done = subprocess.run([node, str(ROOT / "scripts/people-installed-browser.mjs"), home.origin, what, other],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"],
                                   SMOKE_SCREENSHOTS=os.environ.get("SMOKE_SCREENSHOTS", "")),
                          input=json.dumps(person), capture_output=True, text=True, timeout=600)
    home.passkey.count += 1000  # the browser counted on from the number it was given
    home.record(home.running, f"Home's page in a browser: {what}")
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0 and f"PASS {name} {what}" in done.stdout, f"Home's page: {one_line(done.stderr or done.stdout, 1200)}"
