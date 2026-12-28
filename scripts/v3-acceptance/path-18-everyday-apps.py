"""Path 18: the everyday apps are sealed apps and not web pages any more (APP-3).

Library, Marketplace, Assistant and System, with sharing inside System. Two people's Homes: Alice's is started as a
person starts it, Bob's beside it. Everything that a sealed app does is tried in full first. An app that is still a web
page keeps the check NOT CONNECTED, by its name, so this cannot pass before all of them are moved.
"""
import base64
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

import people_app
import v3home
from app_workers import lasting
from notes_app import NOTES_APP
from two_homes import fixed_home, join_homes
from v3home import ROOT, Case, NoResult, NotConnected, Outside, confined, edit_manifest, one_line

APPS = {"library": "Library", "marketplace": "Marketplace", "assistant": "Assistant", "system": "System"}
SHARING, NAME = "services", "localhost://services/offers"
STRANGER = "sharing-reader"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, *APPS, SHARING)))


def build_sharing(home):
    """Sharing from this source, built and recorded the way setup does it."""
    source, name = ROOT / "capsules" / SHARING, f"{SHARING}.component.wasm"
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"Sharing could not be built for this test: {built.stderr[-300:]}")
    shutil.copy2(source / name, home.data / "capsules" / SHARING / name)


def a_home(case, name):
    """An installed Home with a fixed address and with the sealed apps in its release."""
    home = fixed_home(case, name, lambda home: (build_sharing(home), people_app.lay_out(home)))
    people_app.record(home, SHARING)
    people_app.record(home)
    return home


class Sharing:
    """The Sharing app of one Home, used as its person uses it: by what the buttons say."""

    def __init__(self, home, view="mine"):
        self.home = home
        self.open(view)

    def open(self, view):
        """What System's two buttons do. The app has no address, and its token is nowhere in the answer."""
        # It may run already, and then its last page stands there until it has drawn the one that is asked for.
        self.before = self.home.ok(f"/api/apps/home/frame?app={SHARING}")["revision"]
        opened = self.home.ok("/api/apps/home/launch",
                              {"target": SHARING, "query": {"home_origin": self.home.origin, "view": view}})
        assert opened["attach_kind"] == "component" and opened["route"] == "" and "home_token" not in json.dumps(opened), \
            f"Sharing opens as something else than a sealed app: {one_line(opened)}"
        assert opened.get("launch_status") in (None, "", "launched"), f"Sharing does not start: {one_line(opened)}"
        self.id = opened["capsule_id"]
        assert self.id == SHARING, f"Sharing runs under another name: {self.id}"
        return self.read("What you share" if view == "mine" else "What your contacts share")

    def read(self, want, seconds=v3home.LIMIT):
        """The screen once it says `want` and nothing is going on any more. The one from before the last press or opening
        is no answer to it, whatever it says: a press on it comes too late."""
        seen = []

        def there():
            screen = self.home.ok(f"/api/apps/home/frame?app={self.id}")
            self.screen, text = screen, json.dumps(screen["nodes"], ensure_ascii=False)
            seen[:] = [text]
            return screen["revision"] > self.before and want in text and "One moment" not in text

        if not self.home.until(there, seconds):
            raise NoResult(f"Sharing never says {want!r}: {one_line(seen[0], 1500)}")
        return seen[0]

    def buttons(self):
        """{what the person reads: the action}, for buttons and for those that ask first."""
        return {"".join(span["text"] for span in node["spans"]): node["action"]
                for node in self.screen["nodes"] if node["kind"] in ("button", "modal-confirm")}

    def press(self, label, want):
        shown = self.buttons()
        assert label in shown, f"Sharing has no button {label!r}, only {sorted(shown)}"
        self.before = self.screen["revision"]
        self.home.press(self.id, shown[label], self.before)
        return self.read(want)


def in_no_list(home):
    """Sharing is a part of System: not in the launcher, not in Marketplace, and its old page is gone."""
    listed = [row["target"] for row in home.ok("/api/apps/home/summary")["targets"]]
    assert "system" in listed and SHARING not in listed, f"the launcher shows Sharing beside System: {listed}"
    catalog = home.app("/api/apps/marketplace/capsules", token=home.open_app("marketplace"))
    assert catalog.status == 200, f"Marketplace does not answer: {catalog}"
    names = re.findall(r'"name":\s*"([a-z0-9-]+)"', catalog.text)
    assert SHARING not in names, "Marketplace offers Sharing as an app of its own"
    for path in (f"/apps/{SHARING}", f"/apps/{SHARING}/", f"/apps/{SHARING}/index.html", f"/apps/{SHARING}/services.js"):
        page = home.get(path)
        assert page.status == 404 and page.text == f"web_projection_removed: {SHARING}", f"{path} answered {page}"
    for path, body in (("summary", None), ("offers", {"offer_id": "local:provider:model", "section": "mine", "selected": True})):
        reply = home.app(f"/api/apps/services/{path}", body)
        assert reply.status in (404, 405), f"the old page's address /api/apps/services/{path} answered {reply}"


def share_and_stop(home, thing):
    """The person shares one thing and stops again, and what they chose is still so after a new start of Home."""
    app = Sharing(home)
    text = app.read(f"{thing}: not shared")
    for word in ("internet", "network", "carrier", "did:"):
        assert word not in text.lower(), f"Sharing says {word!r}: {one_line(text)}"
    found = lasting(home)
    assert len(found) == 1, f"Sharing runs in {len(found)} worker processes, not in one of its own"
    assert confined(next(iter(found))) is True, "the process that runs Sharing is not confined by the operating system"
    first = app.id
    app.press(f"Share: {thing}", f"{thing}: shared")
    # Opened once more it is the same running app, and it looks at the list again.
    app.open("mine")
    assert app.id == first and len(lasting(home)) == 1, "opening Sharing once more starts a second one"
    app.read(f"{thing}: shared")
    home.stop()
    home.start()
    app = Sharing(home)
    app.read(f"{thing}: shared")
    ending = [node for node in app.screen["nodes"] if node["kind"] == "modal-confirm"]
    assert len(ending) == 1 and "can no longer start to use it" in json.dumps(ending), "nobody is asked before sharing ends"
    app.press(f"Stop sharing: {thing}", f"{thing}: not shared")
    return app


def another_app_cannot(home):
    """An app that another person made asks for the same list. Home says no at once, and nobody finds a card for it."""
    home.run("capsule", "init", STRANGER)
    project = home.folder / STRANGER
    code = NOTES_APP  # it speaks the interface packages one by one, as the starter does
    for name, value in (("NOTE", NAME), ("ACTION", "read"), ("PARAMS", "{}"), ("VERSION", "stranger")):
        code = code.replace(name, value)
    (project / "src/lib.rs").write_text(code)
    edit_manifest(project, asks=[{"resource": NAME, "actions": ["read", "write"]}])
    home.build_app(project)
    accepted, cid = home.install_app(project / "dist/bundle", STRANGER)
    if not accepted:
        return "an app of somebody else that names the sharing list is not even installed"
    launched = home.launch(cid)
    assert launched.status == 200, f"the other app does not start, so nothing is proven about it: {launched}"
    shown = json.dumps(home.frame(launched.json["id"], "stranger")["nodes"])
    assert "request refused" in shown and "only the Sharing app" in shown, f"another app got further: {one_line(shown)}"
    inbox = home.app("/api/apps/inbox/summary", token=home.open_app("inbox")).text
    assert NAME not in inbox, "Inbox asks the owner to give another app the sharing list"
    return "an app of somebody else that asks for the sharing list is refused at once"


def inbox_action(home, kind, what):
    """Wait until Inbox has such an entry, and answer yes to it."""
    inbox, found = home.open_app("inbox"), []

    def arrived():
        found[:] = re.findall(rf'"({kind}:[^"]+)"', home.app("/api/apps/inbox/summary", token=inbox).text)
        if not found:
            inbox_again[0] = home.open_app("inbox")  # Inbox looks for new requests when it is opened
        return found

    inbox_again = [inbox]
    if not home.until(arrived):
        raise NoResult(f"{what} never reached Inbox")
    done = home.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=inbox_again[0])
    assert done.status == 200, f"Inbox cannot say yes to {what}: {done}"


def become_contacts(alice, bob):
    """Alice adds Bob in People, and Bob accepts in Inbox."""
    people_app.People(alice).ask(people_app.People(bob).own_id())
    inbox_action(bob, "contact-accept-request", "Alice's wish to be a contact")
    for home in (alice, bob):
        if not home.until(lambda: people_app.connected(home)):
            raise NoResult("the two people never became contacts")


def ask_and_answer(alice, bob):
    """Alice asks Bob for his Browser Engine. He shares it, says yes in Inbox, and she reads his answer."""
    lent = Sharing(bob)
    lent.press("Share: Browser Engine", "Browser Engine: shared")
    asking = Sharing(alice, "people")
    asking.press("Bob", "You can ask Bob for this.")
    asking.press("Ask for: Browser Engine", "You asked. Bob has not answered yet.")
    inbox_action(bob, "service-approve-request", "Alice's request for the Browser Engine")

    def answered():
        asking.press("Look again", "Browser Engine")
        return "Bob said yes. Use it in Browser." in json.dumps(asking.screen["nodes"])

    if not alice.until(answered):
        raise NoResult("Bob's yes never reached Alice's Home")
    asking.press("Remove: Browser Engine", "Removed.")
    asking.read("Ask for: Browser Engine")


def in_the_page(home):
    """The same in Home's own page, in a real browser: System, Sharing, share, stop."""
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
    done = subprocess.run([node, str(ROOT / "scripts/sharing-installed-home-browser.mjs"), home.origin],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"], **seen),
                          input=json.dumps(owner), capture_output=True, text=True, timeout=600)
    home.record(home.running, "Home's page in a browser")
    home.passkey.count += 1000
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"Home's page: {one_line(done.stderr, 1500)}"
    assert done.stdout.count("PASS ") == 2, f"not every size was tried: {one_line(done.stdout)}"


def still_web_pages(home):
    """The apps of this check that Home still opens as a web page."""
    found = []
    for name, title in APPS.items():
        opened = home.ok("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})
        if opened["attach_kind"] != "component" or home.get(f"/apps/{name}/").status != 404:
            found.append(title)
    return found


with Case("APP-3") as case:
    with case.check("APP-3") as proven:
        alice, bob = a_home(case, "alice"), a_home(case, "bob")
        join_homes(alice, bob)
        alice.enrol("Alice")
        bob.enrol("Bob")
        in_no_list(alice)
        share_and_stop(alice, "AI model")
        refused = another_app_cannot(alice)
        become_contacts(alice, bob)
        ask_and_answer(alice, bob)
        in_the_page(alice)
        done = ("Sharing is a sealed app in a confined process of its own, which System opens and no list shows: the owner "
                "shares and stops sharing, it stays so after a new start, a contact asks, the other person says yes in "
                f"Inbox and the answer arrives, with real clicks too; {refused}; its old page is gone")
        pages = still_web_pages(alice)
        if pages:
            raise NotConnected(f"{', '.join(pages)} still open as web pages. {done}")
        proven(done)
