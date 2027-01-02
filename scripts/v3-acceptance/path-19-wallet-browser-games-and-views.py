"""Path 19: Wallet, Browser, games and Home's views are sealed apps, and Home's page is only their window (APP-4).
Wallet connects MetaMask and UniSat through Home's own page. Neither has a package of its own.

Use release packaging for the Home profile, the extra uCity fixture and Custody. Check every installed
app, viewer and shell, including packages added since this journey was written.
"""
import base64
import copy
import http.cookiejar
import json
import os
import re
import subprocess
import time
import uuid
from pathlib import Path

import games_app
import people_app
import release_apps
import v3home
from app_workers import lasting
from path_parts import of_path
from terminal_view import DESK, VIEW
from v3home import ROOT, SECOND, Case, NotConnected, Outside, browser_node, confined, one_line

# The ways to connect a wallet of this browser inside Wallet. The keys are the
# names of their earlier packages, which stay the names of the connections.
METHODS = {"wallet-metamask": "MetaMask", "wallet-unisat": "UniSat"}
SEALED = {"wallet": "app", "wallet-walletconnect": "app", "browser": "app",
          "gba-emulator": "viewer", VIEW: "shell", DESK: "shell"}
TABS = {"creator": "app", "custody": "app", "elacity-player": "viewer",
        "elacity-reader": "viewer", "file-viewer": "viewer"}
STEPS = {
    VIEW: ("keyboard commands", "phone controls", "saved Terminal", "System from Terminal", "return to Terminal"),
    DESK: ("local desktop", "move System", "phone layout", "view choice",
           "wallet", *(f"connect {name} in Wallet" for name in METHODS.values()), "wallet-walletconnect", "browser",
           "two editors", "long list", "notifications", "clipboard", "phone keyboard",
           *(f"{name} {action}" for name in TABS for action in ("cancel", "open", "return")),
           "lock", "reopen", "saved layout", "close pending open", "Home documents"),
}
GAMES = {SECOND: "Second Game", "gba-nonogram": "Nonogram"}
# What Home's page puts into an app's screen to open something, and what it never lets an app say.
OPEN, DESKTOP, SIGN_OUT = "home.open.", "home.view.home-desk", "home.sign-out"


# -- an installed Home -------------------------------------------------------------------------------
def build(home):
    defaults = release_apps.home_apps()
    assert {"media-viewer", "gba-emulator", "gba-nonogram"} <= set(defaults) and not {SECOND, "gba-ucity"} & set(defaults)
    release_apps.install(home, (*defaults, "custody", SECOND))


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
        return {"name": self.name, "passphrase": v3home.PASSPHRASE, "id": base64.b64encode(self.home.passkey.id).decode(),
                "key": base64.b64encode(key).decode(), "count": self.home.passkey.count}

    # What Home's page does with a view.
    def choose_view(self, name):
        shown = self.home.ok("/api/apps/home/active-shell", {"active": name})
        assert shown["active"] == name, f"{self.name} chose {name}, and Home says {shown['active']}"

    def views(self):
        shown = self.home.ok("/api/apps/home/summary")["active_shell"]
        return shown["active"], [row["name"] for row in shown["candidates"] if row["launchable"]]

    def start_view(self, view=VIEW, **query):
        opened = self.home.ok("/api/apps/home/launch", {"target": view, "query": dict(query, home_origin=self.home.origin)})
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


class DeskPage:
    """One tab with the New Desktop: it tells the view what happens, and reads the scenes that come back."""

    def __init__(self, person):
        self.person, self.app = person, person.start_view(DESK, shell_mode="root")
        assert self.app == DESK, f"Home started {self.app} instead of {DESK}"
        self.name, self.turn, self.revision, self.scene = f"tab-{uuid.uuid4()}", 0, 0, None

    def tell(self, *told):
        self.turn += 1
        turn = {"home_desk": {"page": self.name, "turn": self.turn, "told": list(told)}}
        until = time.monotonic() + 60
        while True:
            reply = self.person.home.post(f"/api/apps/home/desk?app={self.app}", turn)
            if reply.status == 204:
                break
            assert reply.status == 409 and time.monotonic() < until, f"the desktop does not take a turn: {reply}"
            time.sleep(0.2)  # the view starts
        while self.scene is None or self.scene["turn"] < self.turn:
            assert time.monotonic() < until, f"no scene for turn {self.turn}"
            reply = self.read(self.revision)
            assert reply.status in (200, 204), f"the scene of the desktop answered {reply}"
            if reply.status == 200:
                self.scene, self.revision = reply.json, int(reply.headers["x-elastos-desk-revision"])
        return self.scene

    def read(self, after=0):
        return self.person.home.get(f"/api/apps/home/desk?app={self.app}&page={self.name}&after={after}")

    def begin(self):
        """What the page of the desktop tells first, as desk/facts.js writes it."""
        look = {"theme": "dark", "accent": "blue", "accent_custom": "#4f7fff", "dock_auto_hide": False, "sounds": False, "focus": False}
        app = lambda name: {"id": name, "title": name.title(), "about": "", "windows": "one", "item": False}
        facts = {"person": self.person.name, "version": "", "update": "unknown", "apps": [app("system"), app("library")],
                 "things": [], "news": [], "unread": 0, "attention": 0, "look": look, "profile": "ready", "recovery": "ready",
                 "update_says": "", "reading": False, "others": False, "linked": "off", "starts": None, "tabs": [], "models": False, "quiet": False,
                 "approvals": 0, "wallet_waits": 0, "finds": False, "places": []}
        screen = {"w": 1280, "h": 760, "size": "desktop", "coarse": False, "calm": False, "today_ms": 0, "now_ms": 1, "tiles_h": 0}
        return self.tell({"screen": screen}, {"facts": facts}, {"kept": {"layout": None, "session": None, "recent": []}})

    def press(self, name):
        return self.tell({"did": {"press": {"id": name, "with": {"shift": False, "more": False, "touch": False, "key": False}}}})


def buttons(screen):
    return {node["action"] for node in screen["nodes"] if node["kind"] in ("button", "modal-confirm")}


# -- the parts of the check --------------------------------------------------------------------------
def desktop_choice(active, offered):
    if DESK not in offered or active != DESK:
        raise NotConnected(f"home-desk must open by default (active {active}, offered {offered})")


def terminal(home, owner, guest):
    """Terminal is an app like any other: sealed, without a right, and each person has their own."""
    quiet = set(lasting(home))
    for person, others in ((owner, "Guest"), (guest, "Owner")):
        active, offered = person.views()
        assert VIEW in offered, f"Home does not offer Terminal to {person.name}: {offered}"
        desktop_choice(active, offered)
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


def new_desktop(home, owner, guest):
    """The New Desktop decides in a worker of its own. Each person has their own, and it cannot start anything itself."""
    quiet, pages = set(lasting(home)), []
    for person in (owner, guest):
        assert DESK in person.views()[1], f"Home does not offer the New Desktop to {person.name}: {person.views()}"
        person.choose_view(DESK)
        page = DeskPage(person)
        scene = page.begin()
        assert scene["bar"]["shown"] and not scene["windows"], f"a new desktop is not empty: {one_line(scene)}"
        opened = page.press("dock.app.system")["windows"]
        assert [window["app"] for window in opened] == ["system"], f"System has no window: {one_line(opened)}"
        assert opened[0]["start"] == "nothing", "the view made up what an app starts with"
        pages.append(page)
    ran = set(lasting(home)) - quiet
    assert len(ran) == 2 and all(confined(pid) for pid in ran), f"two people's desktops run in {len(ran)} confined workers"
    # Another tab has a desktop of its own, and nobody reads somebody else's.
    second = DeskPage(owner)
    assert not second.begin()["windows"], "a new tab has the windows of the other one"
    assert len(pages[0].tell({"did": "away"})["windows"]) == 1, "the first tab lost its window"
    pages[1].name = pages[0].name
    assert pages[1].read().status in (204, 404), "a guest reads the owner's desktop"
    # What is not in the closed interface is refused whole, before it reaches the view.
    for told in ([{"script": "x"}], [{"did": {"press": {"id": "x\n", "with": {}}}}]):
        reply = owner.home.post(f"/api/apps/home/desk?app={pages[0].app}",
                                {"home_desk": {"page": pages[0].name, "turn": 99, "told": told}})
        assert reply.status == 400, f"an unknown word reached the desktop: {reply}"
    # An app is no view, and gets no turn.
    reply = owner.home.post(f"/api/apps/home/desk?app={VIEW}", {"home_desk": {"page": "x", "turn": 1, "told": []}})
    assert reply.status == 409, f"Terminal took a turn of the desktop: {reply}"
    for person in (owner, guest):
        person.choose_view(VIEW)


def fresh_words(owner):
    """What changes in Home reaches the view that is open, and a page cannot make words up for it."""
    owner.type("home", "Hello, Owner")
    people = people_app.People(owner.home)
    people.rename("Ada", "Profile saved.", "Ada")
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


def verify_steps(view, seen):
    for step in STEPS[view]:
        if step not in seen:
            raise NotConnected(f"{view} did not complete {step}")
    assert tuple(seen) == STEPS[view], f"{view} repeated or reordered steps"


def browser(home, owner):
    """The same in Home's own page, drawn and used in a real browser at two sizes."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    for view, script in (("home-cli", "terminal-view-installed-browser.mjs"), ("home-desk", "home-desk-installed-browser.mjs")):
        owner.choose_view(view)
        # The passkey goes through standard input: a command line can be read by others.
        done = subprocess.run([node, str(ROOT / "scripts" / script), home.origin],
                              env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"]),
                              input=json.dumps(owner.for_browser()), capture_output=True, text=True, timeout=600)
        home.record(home.running, f"Home's page in a browser: {view}")
        owner.home.passkey.count += 1000  # the browser counted on from the number it was given
        if "BROWSER DID NOT START" in done.stderr:
            raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
        if done.returncode == 2:
            for line in done.stderr.splitlines():
                if line.startswith("NOT CONNECTED "):
                    raise NotConnected(line.removeprefix("NOT CONNECTED "))
        assert done.returncode == 0, f"Home's page with {view}: {one_line(done.stderr)}"
        verify_steps(view, [line[5:] for line in done.stdout.splitlines() if line.startswith("PASS ")])


class Screen(games_app.Screen):
    """Use the same screen protocol as the games, with an in-page launch instead of screen.html."""

    def __init__(self, home, target):
        self.home, self.width, self.after, self.windows, self.notices = home, "wide", 0, {}, []
        opened = home.ok("/api/apps/home/launch", {"target": target, "query": {"home_origin": home.origin}})
        if opened.get("route") or opened.get("attach_kind") != "screen":
            raise NotConnected(f"Home must draw {target} locally from a screen launch with app, run and window")
        for field in ("app", "run", "window", "app_token", "target", "launch_status"):
            if field not in opened:
                raise NotConnected(f"{target} screen launch lacks {field}")
        assert opened["target"] == target and opened["launch_status"] == "launched", f"{target} did not start"
        self.name, self.run, self.token = opened["app"], opened["run"], opened["app_token"]
        assert self.name == ("gba-emulator" if target in GAMES else target) and self.run and self.token
        assert opened["window"] == 0, f"{target} opened the wrong window"
        self.wait(lambda: 0 in self.windows, "a window")
        self.did({"window_shown": self.width})


def installed_games(home):
    """Use the packaged player and both installed games. Reopen as soon as Home answers."""
    for game in GAMES:
        title = GAMES[game]
        screen = Screen(home, game)
        screen.wait(lambda: screen.body("screen"), title)
        assert screen.name == "gba-emulator" and title in screen.windows[0]["title"]
        screen.press("save.1")
        screen.told("State 1 saved")
        answers = home.ok("/api/apps/home/window-closed", {
            "app": screen.name, "app_token": screen.token, "run": screen.run, "window": 0,
        })
        assert len(answers) == 1 and "ok" in answers[0], f"Home did not close {title}"
        reopened = Screen(home, game)
        reopened.wait(lambda: reopened.body("screen"), title)
        assert title in reopened.windows[0]["title"]
        reopened.press("load.1")
        reopened.told("State 1 loaded")
        reopened.close()


def check_games(home, cards):
    """The installed player folder, its release record and both game dependencies agree."""
    capsules = home.data / "capsules"
    known = capsules / "install-cids.json"
    player = json.loads(known.read_text()).get(str((capsules / "gba-emulator").resolve())) if known.is_file() else None
    assert player, "gba-emulator has no installed folder identity"
    components = json.loads((home.data / "components.json").read_text())["external"]
    release = home.data / "ElastOS/SystemServices/Publisher/release.json"
    assert release.is_file(), "the installed games have no release record"
    records = json.loads(release.read_text())["payload"]["capsule_records_v2"]
    for name in ("gba-emulator", *GAMES):
        platforms = components[name]["platforms"]
        platform = home.platform_key() if home.platform_key() in platforms else "*"
        row = platforms.get(platform, {})
        matches = [item["payload"] for item in records
                   if item["payload"]["name"] == name and item["payload"]["platform"] == platform]
        assert len(matches) == 1 and all(row.get(key) and matches[0].get(key) == row[key]
                                          for key in ("bundle_cid", "cid", "release_path")), \
            f"{name} needs one matching release record"
        if name == "gba-emulator":
            assert {part.get("bundle_cid") for part in platforms.values()} == {player}, \
                "gba-emulator differs from the player in the release"
            continue
        card = cards[name]
        needs = [need for need in card["requires"] if need.get("kind") == "capsule"]
        assert card.get("role") == "content" and card.get("viewer") == "gba-emulator" and len(needs) == 1 \
            and needs[0].get("name") == "gba-emulator" and needs[0].get("cid", player) == player, \
            f"{name} does not name only the installed gba-emulator"


def inventory(home):
    """Inspect every delivery, including packages added after APP-4 was written."""
    if os.environ.get("V3_BIN"):
        assert not os.path.lexists(Path(os.environ["V3_BIN"]) / "shell"), "the build still contains the shell helper"
    for path in (ROOT / "components.json", home.data / "components.json"):
        release = json.loads(path.read_text())
        assert "shell" not in release["external"] and "shell" not in release.get("capsules", {}) \
            and "shell" not in release.get("profiles", {}).get("home", {}).get("components", []), \
            "the release still builds the old shell helper"
    assert not os.path.lexists(home.data / "bin/shell"), "this Home still installs bin/shell"
    capsules = home.data / "capsules"
    cards, gaps = {}, []
    for path in sorted(capsules.glob("*/capsule.json")):
        name, card = path.parent.name, json.loads(path.read_text())
        assert card["name"] == name, f"unexpected package in {name}"
        cards[name] = card
        assert name not in METHODS, f"{name} is a way to connect in Wallet and has no package of its own"
        if name == "home" or name in TABS:
            continue
        if name != "home-gui" and name not in SEALED and card.get("role") not in ("app", "viewer", "shell"):
            continue
        if card.get("execution") != "component" or "web" in card.get("projections", []) \
                or card.get("entrypoint", "").endswith(".html") or (path.parent / "browser/index.html").exists():
            if card.get("execution") == "web-projection" and name in ("home-gui", "wallet-walletconnect"):
                gaps.append(f"{name} still ships a page")
                continue
            raise AssertionError(f"unexpected installed {card['role']} page: {name}")
        assert card.get("runtime_abi") == "elastos.component/v1" and (path.parent / card["entrypoint"]).is_file(), \
            f"{name} lacks its sealed program"
        if name in SEALED:
            assert card["role"] == SEALED[name], f"{name} has the wrong role"
        if name == "media-viewer":
            assert card["role"] == "viewer", "Media Viewer has the wrong role"
        if name == "chat-room":  # people without a Home of their own come in at this address, to a page of Home's
            guests = home.get(f"/apps/{name}/")
            rules = guests.headers.get("Content-Security-Policy", "")
            kept = path.parent / "guest/index.html"  # Chat's package keeps that page
            assert kept.is_file() and guests.body == kept.read_bytes(), f"the page for guests answered {guests.status} with another page"
            assert guests.status == 200 and "default-src 'none'" in rules and "frame-ancestors 'none'" in rules \
                and "'unsafe-" not in rules, f"the page for guests answered {guests.status} with the rules {rules!r}"
        if name == "system":  # an address that people kept leads to Home, which draws System itself
            kept, front = home.get("/apps/system/"), home.get("/home/")
            assert kept.status == 200 and kept.text == front.text, f"/apps/system/ leads to another page than Home: {kept.status}"
        leads = name in ("chat-room", "system")
        for tail in ("index.html", "browser/index.html") if leads else ("", "index.html", "browser/index.html"):
            reply = home.get(f"/apps/{name}/{tail}")
            assert reply.status == 404 and f"web_projection_removed: {name}" in reply.text, \
                f"{name} is sealed but /apps/{name}/{tail} answered {reply.status}"

    for name in (*SEALED, *TABS, *GAMES, "media-viewer"):
        if name not in cards:
            gaps.append(f"install {name}")
    for name, role in TABS.items():
        if name in cards:
            card = cards[name]
            if (card.get("role"), card.get("execution"), card.get("entrypoint")) != (role, "web-projection", "browser/index.html") \
                    or not (capsules / name / "browser/index.html").is_file():
                gaps.append(f"{name} needs its own tab page")
    for name in (*METHODS, "home-gui"):
        removed = ("extension-window.mjs",) if name in METHODS else ("desk.html", "screen.html", "page.html")
        if any((capsules / name / "browser" / file).exists() for file in ("index.html", *removed)):
            gaps.append(f"remove the installed {name} browser view")
        for tail in ("", "index.html", *removed):
            path = f"/apps/{name}/{tail}"
            reply = home.get(path)
            if reply.status != 404 or (name in METHODS and f"web_projection_removed: {name}" not in reply.text):
                gaps.append(f"retire {path}")
                break
    first = home.get("/home/")
    assert first.status == 200, f"Home answered {first.status}"
    if re.search(r"<(?:i?frame)\b", first.text, re.I):
        gaps.insert(0, "home-desk in-page switch off: Home's first response contains a child frame")
    policy = first.headers.get("Content-Security-Policy", "")
    if [part.lower().split() for part in policy.split(";") if part.strip().lower().startswith("frame-src")] != [["frame-src", "'none'"]]:
        gaps.append("Home needs frame-src 'none'")
    if gaps:
        raise NotConnected("; ".join(gaps))
    check_games(home, cards)
    packages = [name for name in SEALED if name in cards]
    return (f"{len(packages)}/{len(SEALED)} component packages (home-desk replaces home-gui). "
            f"Wallet connects {' and '.join(METHODS.values())} through Home's own page")


def restart(home, owner, guest):
    guest.choose_view(DESK)
    home.stop()
    # Custody is installed on both starts. Only the operator asks for its icon.
    operator = {"ELASTOS_CUSTODY_UI": "1"}
    if v3home.PERSON and v3home.not_passed_on(operator):
        operator = {}  # Only a start that carries this choice can act on it.
    home.start(port=home.port, env=operator)
    for person, view in ((owner, VIEW), (guest, DESK)):
        person.home.process, person.home.running = home.process, home.running
        games_app.sign_in_again(person.home)
        assert person.views()[0] == view, f"Home lost {person.name}'s {view} after restart"
    owner.start_view()
    owner.screen("Hello, Ada")
    assert DeskPage(guest).begin()["bar"]["shown"], "the guest lost the desktop after restart"
    if "custody" not in {row["target"] for row in owner.home.ok("/api/apps/home/summary")["targets"]}:
        raise NotConnected("offer Custody in the operator's app list")


def library_files(home):
    """Real Library items for the tab choices and a list longer than a screen request."""
    library = Screen(home, "library")
    root = home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]

    def put(name, data):
        body = {"uri": f"{root}/Documents/{name}", "data": base64.b64encode(data).decode()}
        reply = home.app("/api/provider/object/write", body, token=library.token)
        assert reply.status == 200 and reply.json["status"] == "ok", f"Library could not keep {name}"

    put("Paper.pdf", of_path(16)["paper"]("APP-4 paper"))
    # Library reads the file's embedded identity to choose the paid viewer.
    # These two references exercise the unavailable-item path, never playback.
    for name, kind, mint in (("Film", "video/mp4", "a"), ("Book", "application/pdf", "b")):
        put(name + ".ddrm", json.dumps({"schema": "elastos.library.protected-content-capsule/v1",
                                         "contentType": kind, "mintId": mint * 64}).encode())
    for number in range(210):
        put(f"Row {number:03}.txt", b"row")
    put("Zebra.txt", b"last")
    library.close()


# combine.py joins the three shipped runs of one commit. The Browser audit
# consumes a Mac media proof and its manual report. In that same report,
# app4[platform] binds this system's program and observations to a reviewed
# screen recording. Each observation is a description of the successful check.
MANUAL = ("desktop", "phone", "real_phone_return", "real_phone_keyboard", "safari_return",
          "keyboard_only", "spoken_labels", "two_editors",
          "connect_metamask_in_wallet", "connect_unisat_in_wallet", "playback_lock_cleanup", "restored_state",
          "webrtc_display", "audio", "input", "reconnect", "close")


def target_evidence(home):
    path = os.environ.get("V3_APP4_MANUAL_UX")
    if not path or not Path(path).is_file():
        raise NotConnected("supply the installed Browser and phone review in V3_APP4_MANUAL_UX")
    report = json.loads(Path(path).read_text())
    platform = home.platform_key()
    review = report.get("app4", {}).get(platform, {})
    commit = os.environ.get("V3_COMMIT")
    if not commit or review.get("commit") != commit or review.get("program_sha256") != home.installed():
        raise NotConnected(f"the {platform} review must cover this installed candidate")
    for name in MANUAL:
        words = review.get("evidence", {}).get(name)
        if review.get("checks", {}).get(name) is not True or not isinstance(words, str) or not words.strip():
            raise NotConnected(f"{platform} needs an installed check of {name}")
    if not any(item.get("kind") == "screen_recording" and item.get("sha256") == review.get("recording_sha256")
               for item in report.get("review_artifacts", [])):
        raise NotConnected(f"bind the {platform} review to its screen recording")
    machine = report.get("machine_artifact", {}).get("path")
    if not machine or not Path(machine).is_file():
        raise NotConnected("Browser needs the reviewed WebRTC media proof")
    audit = subprocess.run([os.environ["V3_NODE"], str(ROOT / "scripts/browser-objective-audit.mjs"),
                            "--vm-proof", machine, "--manual-ux", path], capture_output=True, text=True, timeout=60)
    assert audit.returncode == 0, "browser-objective-audit.mjs rejected the media or manual review"
    result = json.loads(audit.stdout)
    assert result["ok"] is True and result["product_provider_accepted"] is True, "Browser media was not accepted"


def journey(home):
    owner = Person(home, "Owner")
    packages = inventory(owner.home)
    assert "custody" not in {row["target"] for row in owner.home.ok("/api/apps/home/summary")["targets"]}, \
        "an ordinary Home offered the operator's Custody tool"
    owner.home.allow_guests()
    guest = Person(home, "Guest")
    terminal(home, owner, guest)
    new_desktop(home, owner, guest)
    fresh_words(owner)
    nothing_left(home, owner)
    after_a_lock(owner)
    installed_games(owner.home)
    library_files(owner.home)
    restart(home, owner, guest)
    browser(home, owner)
    target_evidence(home)
    return (f"Roles exercised: {', '.join(SEALED)}. Wallet methods: {', '.join(METHODS.values())}. {packages}. "
            f"Opened, cancelled and returned: {', '.join(TABS)}. Both games reloaded. "
            "Owner and guest retained their views after restart. Home stayed frame-free through lock and reopen.")


if __name__ == "__main__":
    v3home.PAGES = ()  # The release builder supplies the pages, too.
    with Case("APP-4") as case:
        with case.check("APP-4") as proven:
            home = case.home().install(build)
            release_apps.record(home)
            # The owner uses paid content, as Creator, Player, Reader and Custody need it. Custody stays hidden all the same.
            home.run("config", "set", "protected_content", "true")
            home.start()
            proven(journey(home))
