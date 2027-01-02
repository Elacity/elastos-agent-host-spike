"""Path 18: the everyday apps are sealed apps and not web pages any more (APP-3).

Library, Marketplace, Assistant and System, with sharing inside System. Two people's Homes: Alice's is started as a
person starts it, Bob's beside it. Everything that a sealed app does is tried in full first. An app that is still a web
page keeps the check NOT CONNECTED, by its name, so this cannot pass before all of them are moved.
"""
import json
import os
import re
import shutil
import subprocess
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlencode

import people_app
import v3home
from app_interfaces import refused_ask
from app_workers import lasting
from large_screen import Page
from notes_app import NOTES_APP
from page_clicks import click_through
from system_app import System, said
from two_homes import fixed_home, join_homes
from v3home import ROOT, Case, NoResult, NotConnected, Outside, confined, edit_manifest, one_line, script, unmarked

APPS = {"library": "Library", "marketplace": "Marketplace", "assistant": "Assistant", "system": "System"}
SHARING, NAME = "services", "localhost://services/offers"
STRANGER = "sharing-reader"
MODEL = "Engine box"  # as path 14 names it
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, *APPS, "inbox")))


PACKED = {}  # the first Home packs each app; the second one gets the same bytes


def pack(home, name):
    """The app as the release packs it, without selecting an alternate package."""
    out = home.folder / "packed" / name
    out.parent.mkdir(exist_ok=True)
    stage = 'source scripts/publish-release.sh; src=$(resolve_capsule_dir "$1"); stage_wasm_capsule "$1" "$src" "$2"'
    built = subprocess.run(["bash", "-ec", stage, "stage", name, str(out)],
                           env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"{name} could not be packaged: {built.stderr[-300:]}")
    manifest = json.loads((out / "capsule.json").read_text())
    if manifest.get("execution") != "component" or (out / "browser").exists():
        raise NotConnected(f"The default package of {name} still has a web page")
    return out


def stage_apps(home):
    """Use the release defaults."""
    people_app.lay_out(home)
    for name in (*APPS, "inbox"):
        if name not in PACKED:
            PACKED[name] = pack(home, name)
        place = home.data / "capsules" / name
        # The test installer copies the pages that some apps still have in the source. Inbox has none.
        if place.exists():
            shutil.rmtree(place)
        shutil.copytree(PACKED[name], place)


def with_a_model(home):
    """The engine and the small model of path 14. Whoever lends an AI model has one, and the other person chooses it by name."""
    inputs = Path(os.environ["V3_SAFE"]) / "inputs"
    files = [Path(os.environ.get(variable) or inputs / name) for variable, name in (
        ("V3_ENGINE_ARCHIVE", "llama-server.tar.gz"), ("V3_ENGINE_MODEL", "model.gguf"))]
    for file in files:
        if not file.is_file():
            raise Outside("tool", f"{file.name} is not on this machine, so nobody here has an AI model to lend")
    box = script("installed-engine-box")
    try:
        entry, _ = box.add_engine(home.data, *files)
    except box.BoxError as wrong:
        raise NoResult(wrong) from wrong
    components = json.loads((home.data / "components.json").read_text())
    components["external"]["llama-server"] = entry
    (home.data / "components.json").write_text(json.dumps(components, sort_keys=True) + "\n")


def a_home(case, name, lends_a_model=False):
    """An installed Home with a fixed address and the four apps and Inbox."""
    def edit(home):
        stage_apps(home)
        if lends_a_model:
            with_a_model(home)
    home = fixed_home(case, name, edit)
    for app in (*APPS, "inbox", "people"):
        people_app.record(home, app)
    return home


class Sharing(System):
    """System opens its Sharing section on the screen that Home draws."""

    def __init__(self, home, **start):
        super().__init__(home, settings="sharing", **start)
        self.read("What you share")
        self.read("What your contacts share")

    def read(self, words):
        self.wait(lambda: words in unmarked(self.text()) and "One moment" not in self.text(), words)
        return unmarked(self.text())

    def shared(self, thing, on):
        """Find the switch by its label, even when Home lists the offers in another order."""
        seen = {}

        def ready():
            seen.clear()
            for name, element in self.windows[0]["elements"].items():
                if not name.startswith("mine."):
                    continue
                toggle = element["body"].get("toggle")
                if toggle:
                    seen[toggle["label"]] = f"enabled={toggle['enabled']} on={toggle['on']}"
                if toggle and toggle["label"] == thing and toggle["enabled"] and toggle["on"] is on:
                    return name
            return None
        try:
            self.wait(ready, f"{thing} shared={on}")
        except NoResult as why:
            raise NoResult(f"{thing} never had shared={on}. What this Home offers to share: {seen or 'nothing'}") from why
        return ready()

    def share(self, thing):
        self.switch(self.shared(thing, False), True)
        self.read(f"Your contacts can now ask for: {thing}.")
        self.shared(thing, True)

    def contact(self, name):
        found = []

        def there():
            """The rows come after the window, and they come anew each time that somebody opens it."""
            found[:] = [row for row in self.rows("people") if unmarked(said(row["cells"][0])) == name]
            return found
        self.wait(there, f"the contact {name}")
        assert len(found) == 1, f"Sharing shows {len(found)} contacts named {name}"
        self.did({"row_opened": ["people", found[0]["key"]]})
        self.read(f"You can ask {name} for this.")

    def request_button(self, thing):
        """A model is requested by name. Its list can expire while Bob answers."""
        if thing == "AI model":
            label = f"Ask for: {MODEL}"
            if label not in self.text():
                self.press("See the AI models")
        else:
            label = f"Ask for the {thing}"

        refreshing = False

        def ready():
            nonlocal refreshing
            buttons = (it["body"]["button"] for it in self.windows[0]["elements"].values() if "button" in it["body"])
            if any(button["label"] == label and button["enabled"] for button in buttons):
                return True
            if thing == "AI model":
                text = self.text()
                if "One moment" in text:
                    return False
                if "did not reach" in text or "Home could not do this. Try again." in text:
                    self.press("See the AI models")
                elif refreshing or "has not answered yet" in text:
                    # Look again clears the message. Keep reading the same request until Bob answers.
                    refreshing = True
                    self.press("Look again")
            return False
        self.wait(ready, label)
        return label


def in_no_list(home):
    """Sharing is a part of System: not in the launcher, not in Marketplace, and its old page is gone."""
    listed = [row["target"] for row in home.ok("/api/apps/home/summary")["targets"]]
    assert "system" in listed and SHARING not in listed, f"the launcher shows Sharing beside System: {listed}"
    catalog = home.app("/api/apps/marketplace/capsules", token=home.open_app("marketplace"))
    assert catalog.status == 200, f"Marketplace does not answer: {catalog}"
    names = re.findall(r'"name":\s*"([a-z0-9-]+)"', catalog.text)
    assert SHARING not in names, "Marketplace offers Sharing as an app of its own"
    # What others publish is an empty list here. The apps of this Home are another one.
    names = [row["name"] for row in home.ok("/api/capsules/catalog")["capsules"]]
    assert "system" in names and SHARING not in names, f"Home lists Sharing as an app of its own: {names}"
    for path in (f"/apps/{SHARING}", f"/apps/{SHARING}/", f"/apps/{SHARING}/index.html", f"/apps/{SHARING}/services.js"):
        page = home.get(path)
        assert page.status == 404 and page.text == f"web_projection_removed: {SHARING}", f"{path} answered {page}"
    for path, body in (("summary", None), ("offers", {"offer_id": "local:provider:model", "section": "mine", "selected": True})):
        reply = home.app(f"/api/apps/services/{path}", body)
        assert reply.status in (404, 405), f"the old page's address /api/apps/services/{path} answered {reply}"


def share_and_stop(home, thing):
    """The person shares one thing and stops again, and what they chose is still so after a new start of Home."""
    app = Sharing(home)
    app.shared(thing, False)
    text = unmarked(app.text())
    for word in ("internet", "network", "carrier", "did:"):
        assert word not in text.lower(), f"Sharing says {word!r}: {one_line(text)}"
    # A process that gets another installed app ready ends by itself. The one of Sharing stays.
    found = lasting(home)
    assert len(found) == 1, f"Sharing runs in {len(found)} worker processes, not in one of its own: {found}"
    assert confined(next(iter(found))) is True, "the process that runs Sharing is not confined by the operating system"
    app.share(thing)
    # A fresh opening of the single System window must keep the same worker and choice.
    again = Sharing(home, open_run=app.run)
    assert again.run == app.run and set(lasting(home)) == set(found), "opening Sharing starts a second System"
    again.shared(thing, True)
    home.stop()
    home.start()
    app = Sharing(home)
    app.switch(app.shared(thing, True), False)
    app.read("Your contacts can no longer start to use it.")
    dialogs = [it for it in app.windows[0]["elements"].values() if "dialog" in it["body"]]
    assert len(dialogs) == 1, "System must ask once before sharing stops"
    assert app.body("question")["title"] == f"Stop sharing {thing}?"
    assert app.body("question")["confirm"] == "Stop sharing"
    app.did({"confirmed": "question"})
    app.read(f"No longer shared: {thing}.")
    app.shared(thing, False)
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
        refused_ask(cid, NAME)
        return "an app of somebody else that names the sharing list is not even installed"
    launched = home.launch(cid)
    assert launched.status == 200, f"the other app does not start, so nothing is proven about it: {launched}"
    shown = json.dumps(home.frame(launched.json["id"], "stranger")["nodes"])
    assert "request refused" in shown and "only the app that comes with this Home can ask for this" in shown, \
        f"another app got further: {one_line(shown)}"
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


def lent_things(home):
    """What a person can lend here, and the app that uses it. A release for Intel Linux has no Browser Engine of its own."""
    engine = json.loads((ROOT / "components.json").read_text())["external"]["browser-vm-image"]["platforms"]
    return ("Browser Engine", "Browser") if home.platform_key() in engine else ("AI model", "Assistant")


def ask_and_answer(alice, bob):
    """Alice asks Bob for his Browser Engine, or his AI model where a Home has no engine. He shares it, says yes in Inbox,
    and she reads his answer."""
    thing, used_in = lent_things(bob)
    lent = Sharing(bob)
    lent.share(thing)
    if thing != "Browser Engine":
        assert "Browser Engine" not in unmarked(lent.text()).split("What your contacts share")[0], \
            "System offers to lend a Browser Engine that this release does not have"
    asking = Sharing(alice)
    asking.contact("Bob")
    asking.press(asking.request_button(thing))
    asking.read("You asked. Bob has not answered yet.")
    cursor = alice.ok("/api/apps/home/events?wait_ms=0")["cursor"]
    inbox_action(bob, "service-approve-request", f"Alice's request for the {thing}")

    def answered():
        nonlocal cursor
        news = alice.ok("/api/apps/home/events?" + urlencode({"wait_ms": 0, "cursor": cursor}))
        cursor = news["cursor"]
        if any(event["scope"] == "services" for event in news["events"]):
            reply = asking.ask("say", [{"changed": {"service": "settings"}}])
            assert reply.status == 200, f"System did not receive the change: {reply}"
        asking.look()
        return f"Bob said yes. Use it in {used_in}." in unmarked(asking.text())

    if not alice.until(answered):
        raise NoResult("Bob's yes never reached Alice's Home")
    asking.press(f"Remove the {thing}")
    asking.read(f"Remove the {thing} of Bob?")
    asking.did({"confirmed": "question"})
    # A named model can still be offered while Bob's answer stands.
    assert f"Remove the {thing}" not in asking.read("Removed."), f"Bob's {thing} is still in use"
    asking.request_button(thing)


def still_web_pages(home):
    """The apps of this check that Home still opens as a web page."""
    found = []
    controls = {"library": "files", "marketplace": "places", "assistant": "question", "system": "sections"}
    for name, title in APPS.items():
        opened = home.ok("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})
        assert opened.get("launch_status") in (None, "", "launched"), f"{title} failed to start"
        if not v3home.drawn(opened):
            found.append(title)
            continue
        page = Page(SimpleNamespace(home=home), name, opened)
        page.does({"window_shown": "wide"})
        if not home.until(lambda: page.look() and page.body(controls[name])[0]):
            raise NoResult(f"{title} never showed {controls[name]}")
        if name != "system":
            script = {"library": "src/app.js", "marketplace": "marketplace.js", "assistant": "home-agent.js"}[name]
            for path in ("", "index.html", script):
                assert home.get(f"/apps/{name}/{path}").status == 404, f"{title} still serves {path or 'its page'}"
    return found


with Case("APP-3") as case:
    with case.check("APP-3") as proven:
        alice = a_home(case, "alice")
        bob = a_home(case, "bob", lends_a_model=lent_things(alice)[0] == "AI model")
        join_homes(alice, bob)
        alice.enrol("Alice")
        bob.enrol("Bob")
        # Check Sharing's single worker before opening Marketplace for the catalogue.
        share_and_stop(alice, "AI model")
        in_no_list(alice)
        refused = another_app_cannot(alice)
        become_contacts(alice, bob)
        ask_and_answer(alice, bob)
        # The same from Home's own page, in a real browser: System, Sharing, share, stop.
        click_through(alice, "sharing-installed-home-browser.mjs", 2)
        done = ("System shows Sharing in its own confined process. The owner "
                "shares and stops sharing, it stays so after a new start, a contact asks, the other person says yes in "
                f"Inbox and the answer arrives, with real clicks too; {refused}; its old page is gone")
        pages = still_web_pages(alice)
        if pages:
            raise NotConnected(f"{', '.join(pages)} still open as web pages. {done}")
        proven(f"{done}. Library, Marketplace, Assistant and System each showed their own controls.")
