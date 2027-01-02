"""Path 30: System as a sealed app, and Home's own page for the careful steps (SYSTEM-1).

A person's Home, set up with the page of System that they had before. The app shows it as it is, and what they change in
the app is so in the whole Home, also after a new start. Passkeys, the Recovery Kit, the passphrase and updates are not in
the app: Home does them in its own page. That page opens with the app running, with its program damaged, and with the app
gone, so nobody is kept out of their Home by it. No other app gets what System gets.
"""
import json
import os
import shutil
import struct
import zlib

import agent_app
import system_app
import v3home
from app_workers import lasting
from notes_app import NOTES_APP
from page_clicks import click_through
from system_app import PROGRAM, System, launch
from v3home import Case, confined, edit_manifest, one_line

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "system", "library", "people")))
OWN = "localhost://system/home"
STRANGER = "system-reader"
SECTIONS = ["Accounts", "Appearance", "Home view", "Sharing", "Recovery and backup", "Security", "Models", "Updates", "Storage",
            "About this Home", "Technical details"]


def png(side):
    """A picture of coloured noise, so that it is large and goes to Home in several parts."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + os.urandom(side * 3) for _ in range(side))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 0)) + chunk(b"IEND", b""))


class Page:
    """Home's own page for System, drawn in Home's page, with the requests that it sends."""

    def __init__(self, home, **query):
        self.home = home
        opened = launch(home, **query)
        assert opened["attach_kind"] == "settings" and opened["app"] == "system" and not opened["route"], \
            f"Home's own page does not open for {query or 'whoever just opens System'}: {one_line(opened)}"
        self.token = opened["app_token"]
        shown = home.get("/apps/home/settings/page.js")
        assert shown.status == 200 and all(f'id=\\"{one}\\"' in shown.text for one in ("recovery-download", "passkey-add")), \
            f"the page has no careful steps: {shown.status}"
        script = home.get("/apps/home/settings/system.js")
        assert script.status == 200 and "exportFullRecoveryBundle" in script.text, f"its program answered {script.status}"

    def ask(self, path, body=None):
        reply = self.home.app(path, body, token=self.token)
        assert reply.status == 200, f"the page's {path} answered {reply}"
        return reply.json

    def summary(self):
        return self.ask("/api/apps/system/summary")

    def kit(self):
        """The owner saves their Recovery Kit with their passkey."""
        status = self.ask("/api/auth/recovery/status")
        kit = {"principal_id": status["principal_id"], "localhost_root": status["localhost_root"], "label": "Recovery Kit"}
        proof = self.home.step_up("auth.full-recovery-bundle.export", dict(kit, download_password=None),
                                  app_token=self.token)
        return self.ask("/api/auth/recovery/full-export", dict(
            kit, schema="elastos.full-recovery-bundle.export.request/v1", step_up_token=proof))


def careful_steps_work(home, where, app_opens=False):
    """Everything that keeps a person in their Home, through Home's own page. `where` says what became of the app. When
    the app cannot open, the page opens for whoever just opens System."""
    for query in ({"view": "page"} if app_opens else {}, {"settings": "account"}, {"settings": "security", "recovery": "import"},
                  {"settings": "about", "focus": "update"}, {"settings": "models"}, {"view": "page"}):
        page = Page(home, **query)
    passkeys = page.ask("/api/auth/passkeys")["passkeys"]
    assert any(row["current"] and row["role"] == "admin" for row in passkeys), f"{where}: the owner is not in {passkeys}"
    kit = page.kit()
    assert kit["schema"].startswith("elastos.full-recovery-bundle"), f"{where}: no Recovery Kit: {one_line(kit)}"
    summary = page.summary()
    assert summary["access"]["role"] == "admin", f"{where}: {summary['access']}"
    listed = [row for row in home.ok("/api/apps/home/summary")["targets"] if row["target"] == "system"]
    assert len(listed) == 1, f"{where}: System is {len(listed)} times in the launcher"


def every_section(app):
    names = [system_app.said(row["cells"][0]) for row in app.rows("sections")]
    assert [name for name in names if name != "Agents"] == SECTIONS, f"the menu of System is {names}"
    for name in names:
        app.go(name)
        assert "cannot read" not in app.text(), f"{name}: {one_line(app.text())}"
    app.go("Technical details")
    parts = app.rows("parts")
    assert any("System" in system_app.said(row["cells"][0]) for row in parts), "System does not list itself"
    app.did({"row_opened": ["parts", parts[0]["key"]]})
    app.wait(lambda: app.body("part.name"), "one part")


def looks_as_before_and_changes(home):
    """What the person chose with the old page is there, and what they choose in the app is so in the whole Home."""
    page = Page(home, view="page")
    page.ask("/api/apps/system/appearance/preferences", {"theme": "light"})
    page.ask("/api/apps/system/appearance/background-overlay", {"enabled": True, "opacity": 0.35})
    app = System(home, settings="personalization")
    chosen = lambda: ((app.body("theme") or {}).get("chosen"), (app.body("strength") or {}).get("value"))
    # System may run since before the change. It asks Home anew whenever it is opened.
    app.wait(lambda: chosen() == (["light"], 35), "what the person chose with the page")
    app.choose("theme", "dark")
    app.choose("accent", "green")
    app.did({"slid": ["strength", 60]})
    look = lambda: page.summary()["appearance"]
    assert home.until(lambda: (look()["theme"], look()["accent"], look()["background_overlay_opacity"]) ==
                      ("dark", "green", 0.6)), f"Home looks different from what System says: {one_line(look())}"
    for control, field in (("dock", "dock_auto_hide"), ("sounds", "sounds")):
        before = look()[field]
        app.wait(lambda: app.body(control)["enabled"] and app.body(control)["on"] is before, control)
        for value in (not before, before):
            app.switch(control, value)
            app.wait(lambda: app.body(control)["enabled"] and app.body(control)["on"] is value, control)
            assert home.until(lambda: look()[field] is value), f"Home did not save {field} as {value}"
    # A picture of more than one part, and one that is none.
    sea = png(500)
    app.give_picture("sea.png", "image/png", sea)
    app.wait(lambda: "Your own picture is behind the desktop." in app.text(), "the picture")
    app.wait(lambda: app.body("back.picture"), "the picture itself")
    assert app.shown_picture("back.picture") == sea, "the page shows another picture"
    assert look()["background_image_url"], "Home has no picture"
    app.press("Use the picture of ElastOS")
    assert home.until(lambda: not look()["background_image_url"]), "the picture stays"
    return app


def updates_and_people(home, app):
    app.go("Updates")
    if app.body("checks"):
        before = app.body("checks")["on"]
        app.switch("checks", not before)
        kept = lambda: Page(home, view="page").summary()["runtime_update"]["background_checks"]["enabled"]
        assert home.until(lambda: kept() is not before), "Home goes on as before"
    app.go("Security")
    app.switch("guests", True)
    question = app.answer(False)
    app.wait(lambda: app.body("guests")["on"] is False, "that nothing changed")
    assert Page(home, view="page").summary()["access"]["guest_registration_enabled"] is False, f"no was a yes: {question}"
    app.switch("guests", True)
    app.answer(True)
    assert home.until(lambda: Page(home, view="page").summary()["access"]["guest_registration_enabled"]), "yes was a no"


def sharing_is_in_system(home):
    app = System(home, settings="sharing")
    app.wait(lambda: app.body("mine.0"), "what this computer can share")
    assert app.body("mine.0")["on"] is False
    app.switch("mine.0", True)
    app.wait(lambda: app.body("mine.0")["on"], "that it is shared")
    app.switch("mine.0", False)
    app.wait(lambda: app.body("question"), "the question before it ends")
    app.did({"confirmed": "question"})
    app.wait(lambda: not app.body("mine.0")["on"] and not app.body("question"), "that it has ended")
    app.switch("mine.0", True)
    app.wait(lambda: app.body("mine.0")["on"], "that it is shared again")


def another_app_cannot(home):
    """An app that another person made asks how this Home is set up. Home says no at once, and nobody finds a card."""
    home.run("capsule", "init", STRANGER)
    project = home.folder / STRANGER
    code = NOTES_APP  # it speaks the interface packages one by one, as the starter does
    for name, value in (("NOTE", OWN), ("ACTION", "read"), ("PARAMS", '{"home":null}'), ("VERSION", "stranger")):
        code = code.replace(name, value)
    (project / "src/lib.rs").write_text(code)
    edit_manifest(project, asks=[{"resource": OWN, "actions": ["read", "write"]}])
    home.build_app(project)
    accepted, cid = home.install_app(project / "dist/bundle", STRANGER)
    if accepted:
        launched = home.launch(cid)
        assert launched.status == 200, f"the other app does not start, so nothing is proven about it: {launched}"
        shown = json.dumps(home.frame(launched.json["id"], "stranger")["nodes"])
        assert "request refused" in shown and "only the app that comes with this Home" in shown, \
            f"another app got further: {one_line(shown)}"
    inbox = home.app("/api/apps/inbox/summary", token=home.open_app("inbox")).text
    assert OWN not in inbox, "Inbox asks the owner to give another app the setup of this Home"


def refuses_to_start(home, where):
    """A person's start wants every part of the release. It names the one that it could not fetch again, says what to do,
    and leaves nothing running."""
    told = ""
    try:
        home.start()
    except AssertionError as ended:
        told = str(ended)
    assert told, f"{where}: Home started without a whole System and without a word"
    assert "Home stopped while starting: Error: A part of Home is not ready: system. Home could not fetch it again." in told, \
        f"{where}: {told}"
    assert home.process.returncode > 0 and "panicked at" not in told, f"{where}: no end in order: {told}"
    left = home.children()
    assert not left, f"{where}: programs of a Home that did not start: {left}"
    home.stop()


def damaged_and_gone(home, new):
    """A Home may make its System whole again from what it kept, and then the app opens. Otherwise its own page opens, for
    whoever asks for the app too. Nobody ever gets a damaged one. A `new` Home has nothing to make it whole again from:
    nobody has opened System there yet, and the archive of the release is away too. A person's start with a damaged app
    says so and ends, and the page opens where the harm comes to a Home that runs."""
    folder = home.data / "capsules/system"
    row = json.loads((home.data / "components.json").read_text())["external"]["system"]["platforms"]["*"]
    kept, away = home.data / "capsules/.archives" / row["checksum"].removeprefix("sha256:"), home.folder / "system-archive"
    program, whole = folder / PROGRAM, home.folder / "whole-system"
    shutil.copytree(folder, whole)
    good, pages = program.read_bytes(), 0
    for where, harm in (("with a damaged app", lambda: program.write_bytes(good[:1000])),
                        ("without the app", lambda: shutil.rmtree(folder))):
        harm()
        if new:
            kept.rename(away)
        if new and v3home.PERSON and folder.exists():
            refuses_to_start(home, where)
            assert program.read_bytes() == good[:1000], f"{where}: the refused start changed the app"
            shutil.rmtree(folder)
            shutil.copytree(whole, folder)
            away.rename(kept)
            home.start()
            harm()
        else:  # an app that is gone is no part of this Home: the test's release names none that every Home has
            home.start()
        app = launch(home)["attach_kind"] == "screen"
        pages += not app
        assert not app or program.read_bytes() == good, f"{where}, a damaged System opens"
        careful_steps_work(home, where, app_opens=app)
        if not app:
            Page(home, view="app")
        home.stop()
        if new:
            shutil.rmtree(folder, ignore_errors=True)
            shutil.copytree(whole, folder)
            if away.exists():
                away.rename(kept)
    assert pages == 2 if new else True, f"Home's own page opened {pages} times of 2 in the place of the app"


with Case("SYSTEM-1") as case:
    with case.check("SYSTEM-1") as proven:
        home = case.home("alice")
        home.install(lambda home: (system_app.lay_out(home), agent_app.add(home)))
        system_app.record(home)
        home.start()
        home.enrol("Alice")
        careful_steps_work(home, "with the app", app_opens=True)
        opened = launch(home)
        assert opened["attach_kind"] == "screen", f"whoever opens System gets no app: {one_line(opened)}"
        click_through(home, "system-installed-home-browser.mjs", 7)
        app = looks_as_before_and_changes(home)
        found = lasting(home)
        assert found and all(confined(pid) is True for pid in found), "System runs in no confined process of its own"
        every_section(app)
        updates_and_people(home, app)
        sharing_is_in_system(home)
        for label, section in (("Passkeys, wallets and accounts", "Accounts"), ("Import a Recovery Kit",
                               "Recovery and backup")):
            app.go(section)
            app.notices.clear()
            app.press(label)
            app.wait(lambda: app.notices, f"that Home opens its own page for {label!r}")
        another_app_cannot(home)
        home.stop()
        home.start()
        app = System(home, width="compact", settings="personalization")
        app.wait(lambda: app.body("theme"), "how Home looks")
        assert app.body("theme")["chosen"] == ["dark"] and app.body("accent")["chosen"] == ["green"]
        app.go("Sharing")
        assert app.body("mine.0")["on"], "what the person shares is forgotten after a new start"
        # The app is damaged, and then it is gone. The person still gets to every careful step.
        home.stop()
        damaged_and_gone(home, new=False)
        # The same on a Home that has nothing to make the app whole again from: nobody has opened System there yet.
        other = case.home("noor")
        other.install(system_app.lay_out)
        system_app.record(other)
        other.start()
        other.enrol("Noor")
        other.stop()
        damaged_and_gone(other, new=True)
        proven("System is a sealed app in a confined process of its own: it shows a Home as its person set it up before, and "
               "what they change there is so in the whole Home, also after a new start; it leads to Home's own page for "
               "passkeys, the Recovery Kit and updates, and those steps work with the app damaged and with the app gone, on a "
               "Home that can make it whole again and on one that cannot; " + (
                   "a person's start that cannot names the damaged part and what to do; " if v3home.PERSON else "")
               + "no other app gets the setup of a Home")
