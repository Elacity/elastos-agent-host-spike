"""Path 32: Browser as a sealed app (BROWSER-1, BROWSER-2).

An installed Home with the Browser from the release package, used with the requests that Home's own page
sends and then in that page itself. BROWSER-1 needs no Engine: the app, its question in Inbox, its words, a guest, the
stored data of earlier versions, the reset and the sign-out. BROWSER-2 opens websites with the Browser Engine of this
source: Browser's machine image and the tools of others are large and only a release fetches them, so they come from
V3_BROWSER_ENGINE, or from browser-engine in this machine's own inputs. That folder has components.json, browser-vm and
libexec/browser as an installed Home has them. Without it, or with an image that was made from another source,
BROWSER-2 finds nothing out and says so.
"""
import contextlib
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import release_apps
import v3home
from app_workers import lasting, workers
from large_screen import Person, in_a_browser, never_came
from v3home import ROOT, Case, NoResult, Outside, confined, let_macos_check, one_line, script, sha

BROWSER = "browser"
APPS = (*v3home.PAGES, "home-desk", "library", BROWSER)
v3home.PAGES = ()
SITE, OTHER = "https://example.com/", "https://example.org/"
# A public file that websites always give as a download, small and there since 2011.
FILE = "https://github.com/octocat/Hello-World/archive/refs/heads/master.zip"
PROFILE = "BrowserProfiles/default/profile.ext4"
# What a person reads never names what is behind Home.
INSIDE = re.compile(r"\b(internet|network|carrier|did:|localhost://|elastos://|page:|vm|engine_|http 5\d\d)", re.IGNORECASE)
IMAGE = "browser-vm-image"


# -- an installed Home -------------------------------------------------------------------------------
def build_app(home):
    release_apps.install(home, APPS)


def engine_folder():
    """The parts of the Engine that no build of this repository makes, on this machine."""
    folder = Path(os.environ.get("V3_BROWSER_ENGINE") or Path(os.environ["V3_SAFE"]) / "inputs/browser-engine")
    if not (folder / "components.json").is_file():
        raise Outside("engine", f"this machine has no Browser Engine for tests ({folder}; V3_BROWSER_ENGINE names another)")
    made = json.loads((folder / "browser-vm/image-set/browser-vm-rootfs-manifest.json").read_text())["inputs_sha256"]
    told = subprocess.run([sys.executable, str(ROOT / "scripts/browser-vm-image-inputs.py")],
                          capture_output=True, text=True, check=True, env=v3home.with_git(os.environ))
    if made != (wanted := json.loads(told.stdout)["sha256"]):
        raise NoResult(f"the Browser image of this machine was made from {made[:12]}, and this source makes {wanted[:12]}")
    return folder


def clone(there, here):
    """A copy that takes no room on a Mac. The image has four gigabytes."""
    here.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["cp", *(["-c"] if sys.platform == "darwin" else ["--reflink=auto", "--sparse=always"]), "-R", there, here], check=True)


def cid_of(file):
    return script("holder-canary-fixture").raw_cid(hashlib.sha256(file.read_bytes()).digest())


def with_engine(home):
    """Browser's Engine as setup lays it out: our programs from this build, the others and the image from this machine."""
    build_app(home)
    folder, key, place = engine_folder(), home.platform_key(), home.data / "components.json"
    shipped, manifest = json.loads((ROOT / "components.json").read_text()), json.loads(place.read_text())
    kept = json.loads((folder / "components.json").read_text())["external"]
    names, missing = [], []

    def row(name, signed):
        manifest["external"][name] = dict(shipped["external"][name], platforms={key: signed})
        names.append(name)

    def ours(name, target, here):
        file = home.data / target
        row(name, dict(release_path=here["release_path"], install_path=target, size=file.stat().st_size,
                       checksum="sha256:" + sha(file), cid=cid_of(file)))
    for name in shipped["profiles"]["browser-host"]["components"]:
        here = shipped["external"][name]["platforms"].get(key)
        if not here:
            continue  # another system's program
        target = here.get("install_path") or shipped["external"][name]["install_path"]
        if here.get("source"):
            (home.data / target).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / here["source"], home.data / target)
            (home.data / target).chmod(0o755)
            ours(name, target, here)
        elif here.get("binary_path"):
            there = kept[name]["platforms"][key]
            if there["install_path"] != target:
                raise NoResult(f"this machine has {there['install_path']}, and this source ships {target}")
            clone(folder / target, home.data / target)
            (home.data / "bin" / name).symlink_to(home.data / target / here["binary_path"])
            row(name, dict(there, files_checksum="sha256:" + sha(home.data / target / "_elastos_object.json"),
                           executable_checksum="sha256:" + sha(home.data / target / here["binary_path"])))
        elif name in manifest["external"]:
            ours(name, target, here)
        else:
            missing.append(name)
    missing += [name for name in ("browser-local-exit", "browser-engine-adapter") if name not in manifest["external"]]
    if missing:
        raise NoResult(f"this build made no {', '.join(missing)}; the closing run makes them (V3_BUILD=shipped)")
    image = home.data / "browser-vm/image-set"
    clone(folder / "browser-vm/image-set", image)
    boot = "bin" if key == "darwin-arm64" else "browser-vm"
    for name, file in (("browser-vm", "rootfs.ext4"), ("browser-vm", "browser-vm-rootfs-manifest.json"), (boot, "vmlinux"), (boot, "initrd")):
        (home.data / name / file).symlink_to(image / file)
    row(IMAGE, kept[IMAGE]["platforms"][key])
    manifest["profiles"]["browser-host"] = dict(shipped["profiles"]["browser-host"], components=names[:-1])
    place.write_text(json.dumps(manifest, sort_keys=True) + "\n")
    # macOS looks at each program before its first start. A Home that ends in that moment would end the system's own check.
    for name in ("node", "turnserver", "python3", "debugfs", "browser-vz-engine-supervisor", "browser-local-exit"):
        let_macos_check((home.data / "bin" / name).resolve())
    selects_engine(home, key)


def selects_engine(home, key):
    """What setup writes down for the Engine, with the generator that it carries (generate_with_migration in
    setup/browser_config.rs). Setup itself wants the whole release that a person downloads."""
    scope = hashlib.sha256(str(home.data).encode()).hexdigest()[:16]
    sockets = {"vm-control-socket": f"/tmp/elastos-ipc-{scope}/elastos-browser-{key}-vm-control.sock",
               "exit-adapter-socket": f"/tmp/elastos-browser-{key}-{scope}-exit-adapter.sock",
               "exit-relay-socket": f"/tmp/elastos-browser-{key}-{scope}-exit-relay/relay.sock"}
    tools, config = home.data / "bin", home.data / "config"
    config.mkdir(mode=0o700)
    subprocess.run([tools / "node", ROOT / "scripts/browser-source-home-config.mjs", "--data-dir", home.data, "--platform", key,
                    "--out-dir", config, *(word for name, path in sockets.items() for word in (f"--{name}", path)),
                    "--release-image"], check=True, capture_output=True, text=True, env=dict(
                        home.env, ELASTOS_BROWSER_VM_TURN_PROGRAM=str(tools / "turnserver"),
                        ELASTOS_BROWSER_VM_TURNSERVER_BIN=str(tools / "turnserver"),
                        ELASTOS_BROWSER_VM_PYTHON=str(tools / "python3"), ELASTOS_DEBUGFS_BIN=str(tools / "debugfs")))
    for file in config.iterdir():
        file.chmod(0o600)


@contextlib.contextmanager
def telling(homes):
    """What Home wrote goes into this test's own log when something went wrong; the runner keeps that private."""
    try:
        yield
    except Exception:
        for home in homes:
            for log in sorted(home.folder.rglob("*.log")):
                print(f"-- {log.name}", *log.read_text(errors="replace").splitlines()[-25:], sep="\n", file=sys.stderr)
        raise


def installed(case, name, edit):
    case.stop_earlier()
    home = case.home(name).install(edit)
    release_apps.record(home)
    home.start()
    owner = Person(home, "Owner")
    owner.home.allow_guests()
    return home, owner


# -- what a person does ------------------------------------------------------------------------------
def typed(address):
    return {"form_sent": ["address-form", [{"id": "address", "value": {"text": address}}]]}


def go(page, address, *words):
    return page.does(typed(address), *words)


def press(page, id, *words):
    return page.does({"pressed": id}, *words)


def answers(owner, yes):
    """The owner reads Browser's question in Inbox and answers it, with the passkey for a yes."""
    inbox = owner.home.open_app("inbox")
    summary = owner.home.app("/api/apps/inbox/summary", token=inbox)
    assert "browser-internet-allow:" in summary.text, f"Inbox has no question of Browser: {one_line(summary.text)}"
    record = owner.home.app("/api/apps/browser/internet", token=inbox).json
    request = record["request"]
    kind = "allow" if yes else "deny"
    answer = {"action_id": f"browser-internet-{kind}:{request['request_id']}"}
    if yes:
        answer["step_up_token"] = owner.home.step_up("browser.internet.grant", request, inbox)
    reply = owner.home.app("/api/apps/inbox/actions", answer, token=inbox)
    assert reply.status == 200, f"Inbox does not take the owner's {kind}: {reply}"


def question(page):
    """The question of Home that stands in front of the app."""
    found = []

    def there():
        page.look()  # as the page that goes on; one that begins anew would have to say again what it shows
        found[:] = page.questions
        return bool(found)
    if not page.home.until(there):
        raise NoResult(f"Home never asked: {one_line(page.text())}")
    return found[0]


def answer_home(page, asked, yes):
    body = {"question": {"number": asked["number"], **({"consent": {"yes": True}} if yes else {})}}
    reply = page.ask("answer", body)
    assert reply.status == 200, f"Home does not take the answer: {reply}"


def plain(page, where):
    text = page.text()
    found = INSIDE.search(text.replace("internet-exit", ""))
    assert not found, f"{where} names {found.group(0)!r}: {one_line(text)}"


def copied(page):
    """The address of the open page, as Browser itself gives it to "Copy the address": never what a person only typed."""
    menus = [element["body"]["menu"] for element in page.windows[0]["elements"].values() if "menu" in element["body"]]
    return next((item["copies"] for menu in menus for item in menu["items"] if item["id"] == "menu-copy"), None)


def is_open(page):
    return page.body("picture") != (None, None)


# -- BROWSER-1 ---------------------------------------------------------------------------------------
def starts(owner):
    before = set(lasting(owner.home))
    page = owner.open(BROWSER).see("Browser asks before it opens the first website")
    new = set(lasting(owner.home)) - before
    assert len(new) == 1 and confined(new.pop()) is True, "Browser does not run in a confined process of its own"
    assert not is_open(page), "a picture is there before anything was opened"
    plain(page, "the start")
    for wrong, words in (("file:///etc/passwd", "Browser opens addresses that begin with http or https."),
                         ("javascript:alert(1)", "Browser opens addresses that begin with http or https."),
                         ("two words", "Type a website address, such as ela.city.")):
        go(page, wrong, words)
        press(page, "dismiss")
    page.see("Browser asks before it opens the first website")
    return page


def asks_first(owner, page):
    go(page, "example.com", "Waiting for your answer in Inbox")
    assert not is_open(page), "a website was opened before the owner's yes"
    answers(owner, yes=False)
    page.see("Browser may not open websites")
    assert not is_open(page), "a website was opened after the owner's no"
    press(page, "ask", "Waiting for your answer in Inbox")
    answers(owner, yes=True)
    # This Home has no Engine, so the person reads that, and Browser goes on.
    said = {}

    def word():
        page.look()
        _, said["is"] = page.body("word-text")
        return said["is"] is not None
    assert owner.home.until(word, 240), f"nobody hears why no website opens: {one_line(page.text())}"
    assert len(said["is"]["text"]) > 20, f"nobody can read why no website opens: {said}"
    plain(page, "a website that did not open")
    press(page, "dismiss", "No page is open")
    press(page, "menu-settings", "Browser may open websites.").see("This computer")
    page.does({"left": "settings"}, "No page is open")


def keeps_what_was_there(owner, page):
    """The stored data of a person from before is still in its place, and goes only with their yes."""
    root = subprocess.run([str(owner.home.elastos), "--version"], env=owner.home.env, capture_output=True, text=True)
    assert root.returncode == 0
    kept = [path for path in owner.home.data.rglob("BrowserProfiles") if path.is_dir()]
    assert not kept, "opening Browser made stored data by itself"
    users = [path for path in owner.home.data.rglob("Users/*") if path.is_dir() and path.name != "self"]
    if not users:
        raise NoResult("the folder of this person was not found")
    own = next((path for path in users if path.name in owner.root), users[0])
    profile = own / PROFILE
    # On Linux Home keeps this data beside `Users` and leaves a link in the old place. Before that, the folder itself
    # stood here, and Home moves it when Browser is used.
    moved = profile.parents[1]
    if moved.is_symlink():
        moved.unlink()
    profile.parent.mkdir(parents=True)
    profile.write_bytes(b"cookies from 2.0.2")
    go(page, "example.com", "OK")
    press(page, "dismiss")
    assert profile.read_bytes() == b"cookies from 2.0.2", "opening a website changed the stored data of before"
    draft = "unsent.example"
    page.does({"typed": ["address", draft]})
    press(page, "menu-settings", "Reset Browser")
    assert page.body("address")[1]["value"] == draft, "opening Settings lost the draft"
    press(page, "reset")
    asked = question(page)
    assert asked["danger"] and "signed out of every website" in asked["text"], f"the question does not say it: {asked}"
    answer_home(page, asked, yes=False)
    page.see("Reset Browser")
    assert profile.read_bytes() == b"cookies from 2.0.2", "a no took the stored data away"
    press(page, "reset")
    again = question(page)
    assert again["number"] != asked["number"], "an old question is asked again"
    # Settings can still show the old screen until Browser handles the cancellation.
    assert page.body("address")[1]["value"] == draft, "cancelling the reset lost the draft"
    answer_home(page, again, yes=True)
    page.see("Browser is reset. You are signed out of all websites.")
    assert page.body("address")[1]["value"] == "", "a reset left the unsent address"
    assert not profile.exists(), "a reset left the stored data"
    assert moved.is_symlink() == (sys.platform == "linux"), "the stored data of before was not brought to where Browser's machine opens it"


def somebody_else(owner, guest, page):
    """A guest has a Browser of their own, and nobody else's."""
    own = guest.open(BROWSER).see("No page is open")
    assert own.run != page.run
    taken = guest.home.app(f"/api/apps/{BROWSER}/screen/view?run={page.run}&after=0&now=true", token=own.token)
    assert taken.status in (401, 403, 404, 410), f"a guest sees the owner's Browser: {taken.status}"
    for token, run in ((own.token, page.run), (guest.library, page.run), ("", page.run)):
        body = {"run": run, "picture": "browser:0000", "message": {"type": "connect"}}
        reply = guest.home.app("/api/apps/browser/picture", body, token=token or "none")
        assert reply.status >= 400, f"somebody else gets the owner's picture: {reply}"
    own.does("window_closed")


def ends(owner, page):
    before = set(lasting(owner.home))
    owner.home.ok("/api/auth/sessions/sign-out", {})
    left = page.ask("view", after=0, now="true")
    assert left.status in (401, 403, 410, 423), f"a signed-out window still gets the app's screen: {left.status}"
    assert owner.home.until(lambda: len(set(workers(owner.home)) & before) < len(before)), "Browser runs on after the sign-out"
    owner.sign_in_again()
    owner.open(BROWSER).see("No page is open")


# -- BROWSER-2 ---------------------------------------------------------------------------------------
def opens_websites(owner):
    page = owner.open(BROWSER).see("Browser asks before it opens the first website")
    page.say({"window_shown": "wide"})  # as Home's page says it: the Engine works for a window that somebody sees
    go(page, SITE, "Waiting for your answer in Inbox")
    answers(owner, yes=True)
    if not owner.home.until(lambda: page.look() and is_open(page), 600):
        raise never_came(SITE, f"the Engine of this machine opened no website: {one_line(page.text())}")
    page.see("Example Domain", seconds=120)
    kind, says = page.body("picture")
    assert kind == "surface" and says["shows"].startswith("browser:"), f"no picture of the website: {says}"
    plain(page, "a website")
    body = {"run": page.run, "picture": says["shows"], "message": {"type": "connect"}}
    shown = owner.home.app("/api/apps/browser/picture", body, token=page.token)
    assert shown.status == 200 and shown.json["display"]["mode"] == "webrtc_remote_display", f"no picture: {shown.status}"
    return page


def uses_tabs(page):
    press(page, "new-tab")
    go(page, OTHER)
    assert page.home.until(lambda: page.look() and len([id for id in page.windows[0]["elements"] if id.startswith("page-tab")]) == 2, 120), \
        f"there is no second tab: {one_line(page.text())}"
    first = next(id for id in page.windows[0]["elements"] if id.startswith("page-tab"))
    page.does({"page_shown": ["tabs", first]})
    assert page.home.until(lambda: page.look() and page.body("address")[1]["value"] == SITE), "the first tab does not come to the front"
    press(page, "all-tabs", "New tab")
    rows = page.rows("tab-list")
    assert len(rows) == 2, f"the list has {len(rows)} tabs"
    page.does({"row_pressed": ["tab-list", rows[1]["key"], "close"]})
    page.does({"left": "tabs-sheet"})
    assert page.home.until(lambda: len(page.look()) and page.body("tabs") == (None, None)), "the closed tab stays"


def downloads(owner, page):
    go(page, FILE)
    ready = "is ready to save."
    if not owner.home.until(lambda: page.look() and ready in page.text(), 240):
        raise never_came(FILE, f"Browser never showed {ready!r}: {one_line(page.text())}")
    press(page, "news", "Downloads stay here until Browser closes.")
    row = page.rows("download-list")[0]
    assert ".zip" in page.line(row), f"the download has no name: {page.line(row)}"
    page.does({"row_pressed": ["download-list", row["key"], "library"]})
    # Home asks for the place, and the person takes the one it offers.
    place = {}

    def asked():
        page.look()
        place.update(next((note["place"] for note in page.notices if "place" in note), {}))
        return bool(place)
    assert owner.home.until(asked), "Home never asked where the file goes"
    reply = page.ask("answer", {"place": {"save": place["save"], "place": {"folder": "Downloads", "name": place["name"], "replace": False}}})
    assert reply.status == 200, f"Home does not take the place: {reply}"
    assert owner.home.until(lambda: place["name"] in owner.names("Downloads"), 120), "the download never came into Library"
    assert owner.read(f"Downloads/{place['name']}")[:2] == b"PK", "the saved file is not the one of the website"
    page.does({"left": "downloads-sheet"})
    page.look()  # Home's page goes on looking, and so says that it has dealt with the question


def machines(owner):
    """Browser's machine and the program that keeps it, on either system."""
    return [pid for pid, command in owner.home.children() if "browser-vz-engine-supervisor" in command or "/bvm/vz-" in command]


def engine_ends(owner, page):
    """After a sign-out nothing of Browser runs, and the sign-ins of websites are there the next time."""
    assert machines(owner), "no machine of the Engine is found while a website is open"
    owner.home.ok("/api/auth/sessions/sign-out", {})
    assert owner.home.until(lambda: not machines(owner), 180), "the machine of the Engine runs on after the sign-out"
    owner.sign_in_again()
    kept = [path for path in owner.home.data.rglob("profile.ext4")]
    assert kept, "the stored data of websites was not kept"


def types_while_it_starts(owner):
    """Browser opens its first page by itself. Whoever types an address in that time sees nothing of that page."""
    page = owner.open(BROWSER).see("No page is open")
    answer = page.say({"window_shown": "wide"})
    assert "ok" in answer, f"window_shown was refused: {answer}"
    deadline = time.monotonic() + 600

    def starting():
        page.look()
        if is_open(page):
            raise NoResult("The first picture arrived before anyone could type during startup")
        return page.body("start-progress")[0] == "progress"

    for _ in range(40):  # each time that the window changed under their hand, Browser has to be starting still
        if not owner.home.until(starting, 5):
            raise NoResult("Browser did not show startup before the address was typed")
        answer = page.say(typed(SITE))
        if "ok" in answer:
            break
        assert answer["refused"]["why"] in ("conflict", "unavailable"), f"the address was refused: {answer}"
    else:
        raise NoResult(f"the window of Browser never stood still for an address: {one_line(page.text())}")
    named, by = False, time.monotonic() + 5

    def there():
        nonlocal named
        page.look()
        shown, starts = (page.body("address")[1] or {}).get("value"), page.body("start-progress")[1]
        wrong = f"the person asked for {SITE}, and Browser shows {shown!r} and {starts}: {one_line(page.text())}"
        # The address stands on the person's own page at once, and Browser never puts another one there.
        assert shown == SITE, wrong
        # Nor does a page of another website open in between.
        other = is_open(page) and copied(page) or SITE
        assert other == SITE or not other.startswith("http"), f"{wrong}; {other} is open"
        # That Browser has it, only Browser's own words say: what it opens, and then the address of the open page.
        right = starts is None or "\u2068example.com\u2069" in starts["label"]
        assert right or not named and not is_open(page) and time.monotonic() < by, wrong
        named = named or right and starts is not None
        return right and page.body("picture")[0] == "surface" and copied(page) == SITE

    if not owner.home.until(there, deadline - time.monotonic()):
        words = f"the Engine of this machine opened no website again: {one_line(page.text())}"
        raise NoResult(words) if is_open(page) else never_came(SITE, words)  # another page than the one asked for is no silence

    def titled():
        return page.windows[0]["title"].strip("\u2068\u2069") == "Example Domain"

    if not titled() and not owner.home.until(lambda: there() and titled(), 120):
        raise NoResult(f"Browser never showed the title of {SITE}: {one_line(page.text())}")


with Case("BROWSER-1", "BROWSER-2") as case:
    with case.check("BROWSER-1") as proven, telling(case.homes):
        home, owner = installed(case, "home", build_app)
        guest = Person(home, "Guest")
        page = starts(owner)
        asks_first(owner, page)
        keeps_what_was_there(owner, page)
        somebody_else(owner, guest, page)
        ends(owner, page)
        in_a_browser(home, owner, "browser-large-screen-browser.mjs", passes=2)
        proven("Browser runs in a confined process of its own; it opened no website before the owner's yes in Inbox and "
               "none after a no, said in plain words why a website did not open, and went on; the stored data of before "
               "stayed until a reset that the owner confirmed; a guest reached only their own Browser; it ended at "
               "sign-out; and the window was used in Home's page at desktop and phone size")
    with case.check("BROWSER-2") as proven, telling(case.homes):
        home, owner = installed(case, "engine", with_engine)
        page = opens_websites(owner)
        uses_tabs(page)
        downloads(owner, page)
        engine_ends(owner, page)
        types_while_it_starts(owner)
        in_a_browser(home, owner, "browser-large-screen-browser.mjs", passes=2)
        assert home.until(lambda: not machines(owner), 180), "the machine of the Engine runs on after the phone signed out"
        proven("a website opened after the owner's yes, its picture came to Home's page, tabs opened, changed and closed, "
               "a download went into Library where the person said, and the machine of the Engine ended at sign-out while "
               "the stored data of websites stayed; an address typed while Browser started was the only one it showed; and "
               "a website that asked for a file was named, got the one that the person chose, and nothing after a no")
