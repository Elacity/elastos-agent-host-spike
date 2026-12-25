"""Path 19: Wallet, Browser, games and Home's views are sealed apps, and Home's page is only their window (APP-4).

The check speaks of eight apps, two games, one retired helper program and Home's own page. This test asks for all of it
and gives one answer. What is moved so far is Home's Terminal view: an owner and a guest use it in an installed Home,
with the requests that Home's own page sends, and then the owner does it in Home's page, in a real browser at two sizes.
While one of the other apps is still a page of the old kind, the answer is NOT CONNECTED, and it names them.
"""
import base64
import copy
import http.cookiejar
import json
import os
import subprocess
from pathlib import Path

import people_app
import terminal_view
import v3home
from app_workers import lasting
from terminal_view import VIEW
from v3home import ROOT, Case, NotConnected, Outside, browser_node, confined, one_line

EIGHT = ("wallet", "wallet-walletconnect", "wallet-metamask", "wallet-unisat", "browser", "gba-emulator", "home-gui",
         "home-cli")
GAMES = ("gba-ucity", "gba-nonogram")
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, *EIGHT, *GAMES)))
# What Home's page puts into an app's screen to open something, and what it never lets an app say.
OPEN, DESKTOP, SIGN_OUT = "home.open.", "home.view.home-gui", "home.sign-out"


# -- an installed Home -------------------------------------------------------------------------------
def build(home):
    """The Terminal view and People, and a release without the old `shell` program."""
    terminal_view.lay_out(home)
    people_app.lay_out(home)
    manifest = json.loads((home.data / "components.json").read_text())
    manifest["external"].pop("shell", None)
    (home.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
    (home.data / "bin/shell").unlink(missing_ok=True)


class Person:
    """One person in one window of this Home."""

    def __init__(self, home, name):
        self.home, self.name = copy.copy(home), name
        self.home.jar, self.home.token = http.cookiejar.CookieJar(), ""
        self.home.enrol(name)

    def for_browser(self):
        """This person's passkey, for the browser's own authenticator."""
        key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(self.home.passkey.path)],
                             check=True, capture_output=True).stdout
        self.home.passkey.count += 1000
        return {"name": self.name, "id": base64.b64encode(self.home.passkey.id).decode(),
                "key": base64.b64encode(key).decode(), "count": self.home.passkey.count}

    # What Home's page does with a view.
    def choose_view(self, name):
        shown = self.home.ok("/api/apps/home/active-shell", {"active": name})
        assert shown["active"] == name, f"{self.name} chose {name}, and Home says {shown['active']}"

    def views(self):
        shown = self.home.ok("/api/apps/home/summary")["active_shell"]
        return shown["active"], [row["name"] for row in shown["candidates"] if row["launchable"]]

    def start_view(self, **query):
        opened = self.home.ok("/api/apps/home/launch", {"target": VIEW, "query": dict(query, home_origin=self.home.origin)})
        assert (opened["attach_kind"], opened["role"], opened["launch_status"]) == ("component", "shell", "launched"), \
            f"the view does not open as a sealed app: {one_line(opened)}"
        assert not opened["route"], f"the view still has a page: {opened['route'][:80]}"
        return opened["capsule_id"]

    def screen(self, want):
        return self.home.frame(VIEW, want)

    def type(self, line, want):
        before = self.home.frame(VIEW)["revision"]
        reply = self.home.post("/api/apps/home/frame/submit", {"app": VIEW, "action": "command", "revision": before, "text": line})
        assert reply.status == 200, f"typing {line!r} answered {reply}"
        assert self.home.until(lambda: self.home.frame(VIEW)["revision"] > before, 60), f"nothing came after {line!r}"
        return self.screen(want)


def buttons(screen):
    return {node["action"] for node in screen["nodes"] if node["kind"] in ("button", "modal-confirm")}


# -- the parts of the check --------------------------------------------------------------------------
def terminal(home, owner, guest):
    """Terminal is an app like any other: sealed, without a right, and each person has their own."""
    quiet = set(lasting(home))
    for person, others in ((owner, "Guest"), (guest, "Owner")):
        active, offered = person.views()
        assert VIEW in offered, f"Home does not offer Terminal to {person.name}: {offered}"
        assert active == "home-gui", f"a new person's view is {active}"
        person.choose_view(VIEW)
        assert person.start_view() == VIEW
        screen = person.screen(f"Hello, {person.name}")
        assert others not in json.dumps(screen), f"{person.name} sees something of {others}"
        assert {DESKTOP, SIGN_OUT} <= buttons(screen), f"no way back from Terminal: {buttons(screen)}"
    ran = set(lasting(home)) - quiet
    assert len(ran) == 2, f"two people's views run in {len(ran)} processes of their own"
    assert all(confined(pid) for pid in ran), "a view is not held in by the operating system"

    # A command finds an app. Only a button opens it, and Home's page is what opens it.
    screen = owner.type("open system", "Open System")
    assert OPEN + "system" in buttons(screen), f"no button for System: {buttons(screen)}"
    owner.home.press(VIEW, OPEN + "system", screen["revision"])
    assert "Nothing here is called" in json.dumps(owner.type("open the-moon", "Type help"))
    # The guest's screen did not move, and the guest cannot answer the owner's.
    assert "Guest" in json.dumps(guest.home.frame(VIEW))


def fresh_words(owner):
    """What changes in Home reaches the view that is open, and a page cannot make words up for it."""
    owner.type("home", "Hello, Owner")
    people = people_app.People(owner.home)
    people.contacts()
    people.press("view.profile", "Your ID")
    people.type("name", "Ada", "Profile saved.", "Ada")
    owner.start_view(home_view='{"person":"Mallory"}', person="Mallory")
    screen = owner.screen("Hello, Ada")
    assert "Mallory" not in json.dumps(screen), "a page chose the words of the view"


def nothing_left(home, owner):
    """The page that a browser used to run a program on this computer is gone, also in developer mode."""
    home.run("config", "set", "developer_mode", "true")
    for path in (f"/apps/{VIEW}", f"/apps/{VIEW}/", f"/apps/{VIEW}/index.html", f"/apps/{VIEW}/home-cli.js"):
        reply = owner.home.get(path)
        assert reply.status == 404 and f"web_projection_removed: {VIEW}" in reply.text, f"{path} answered {reply}"
    before = {pid for pid, command in home.children() if command.rstrip().endswith(" home")}
    for path, body in (("sessions", {"schema": "elastos.home-cli.terminal-start/v1", "cols": 80, "rows": 24}),
                       ("contract", None)):
        reply = owner.home.send(f"/api/apps/home-cli/terminal/{path}", body)
        assert reply.status in (404, 405), f"the browser's way to a program on this computer still answers: {reply}"
    after = {pid for pid, command in home.children() if command.rstrip().endswith(" home")}
    assert after <= before, "a page started a program on this computer"
    home.run("config", "set", "developer_mode", "false")


def after_a_lock(owner):
    """A locked Home has nothing to show. The choice of view is still there afterwards."""
    owner.home.ok("/api/auth/home/lock", {})
    reply = owner.home.post("/api/apps/home/launch", {"target": VIEW, "query": {}})
    assert reply.status == 423, f"a locked Home starts the view: {reply}"
    gone = owner.home.get(f"/api/apps/home/frame?app={VIEW}")
    assert gone.status != 200 or not gone.json["nodes"], "a locked Home still shows the view"
    owner.home.open_keys()
    assert owner.views()[0] == VIEW, "Home forgot the view that the owner chose"
    owner.start_view()
    owner.screen("Hello, Ada")


def browser(home, owner):
    """The same in Home's own page, drawn and used in a real browser at two sizes."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    # The passkey goes through standard input: a command line can be read by others.
    done = subprocess.run([node, str(ROOT / "scripts/terminal-view-installed-browser.mjs"), home.origin],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"]),
                          input=json.dumps(owner.for_browser()), capture_output=True, text=True, timeout=600)
    home.record(home.running, "Home's page in a browser")
    owner.home.passkey.count += 1000  # the browser counted on from the number it was given
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"Home's page: {one_line(done.stderr)}"
    assert done.stdout.count("PASS ") == 5, f"not every step was tried: {one_line(done.stdout)}"


def still_missing(home, owner):
    """What the check asks for and this Home does not have: a list of sentences."""
    missing, pages = [], []
    for name in EIGHT:
        if json.loads((home.data / "capsules" / name / "capsule.json").read_text()).get("execution") != "component":
            pages.append(name)
        else:
            reply = owner.home.get(f"/apps/{name}/")
            assert reply.status == 404 and "web_projection_removed" in reply.text, f"{name} is sealed and still has a page: {reply}"
    if pages:
        missing.append(f"still pages of the old kind: {', '.join(pages)}")
    bare = [name for name in GAMES if not any(
        need.get("cid") for need in json.loads((home.data / "capsules" / name / "capsule.json").read_text()).get("requires", []))]
    if bare:
        missing.append(f"games that do not name the exact player they need: {', '.join(bare)}")
    if "shell" in json.loads((ROOT / "components.json").read_text())["external"]:
        missing.append("the release still builds the old `shell` program, which no Home starts")
    if "frame-src 'none'" not in (owner.home.get("/home/").headers.get("Content-Security-Policy") or ""):
        missing.append("Home's page may still hold pages of apps")
    return missing


with Case("APP-4") as case:
    with case.check("APP-4") as proven:
        home = case.home().install(build)
        terminal_view.record(home)
        people_app.record(home)
        home.start()
        assert not (home.data / "bin/shell").exists(), "this Home was to start without the old `shell` program"
        owner = Person(home, "Owner")
        owner.home.allow_guests()
        guest = Person(home, "Guest")
        terminal(home, owner, guest)
        fresh_words(owner)
        nothing_left(home, owner)
        after_a_lock(owner)
        browser(home, owner)
        works = ("Terminal is a sealed app without a right that an owner and a guest each used, also in Home's page at "
                 "desktop and phone size; Home starts without the old `shell` program")
        missing = still_missing(home, owner)
        if missing:
            raise NotConnected(f"{'; '.join(missing)}. What works: {works}")
        proven(works)
