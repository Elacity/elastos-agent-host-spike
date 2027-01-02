"""Path 15: the app kit, files and images (KIT-1).

Files and images: a real app asks for a file. The person chooses one in Home, the app shows it as text or as a
picture, and nothing else of the person's files is within its reach. As the owner and as a guest, in Home's own page
at desktop and phone size, in an installed Home that runs `elastos gateway` with its apps in their second process.

The kit itself, with kit_journey.py: a new project with the app library, every kind of block, a part of its own, and
renewing the library.

The apps in Home, and one with a part of its own, come out of the pinned builder (`capsule build --hermetic`), and each has
the content ID that sealed_builder.py has on record for every system.
"""
import base64
import copy
import http.cookiejar
import json
import os
import shutil
import struct
import subprocess
import zlib
from pathlib import Path

import app_journey
import kit_journey
import sealed_builder
import v3home
from v3home import ROOT, Case, NoResult, Outside, edit_manifest, one_line, script

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library")))  # people keep their files in Library
APP, EVERY_BLOCK = "files-demo", "every-block"
ASKS = [{"resource": "localhost://Users/self/Documents/*", "actions": ["read"]}]
LIMIT_BYTES = 12 * 1024


def png(side, noise=False, width=None, size=None):
    """A real PNG. With noise it does not compress, so its size follows its sides."""
    rows = b"".join(b"\0" + (os.urandom(side * 3) if noise else bytes((40, 120, 200)) * (width or side)) for _ in range(side))

    def part(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", width or side, side, 8, 2, 0, 0, 0))
    data, end = part(b"IDAT", zlib.compress(rows, 9)), part(b"IEND", b"")
    # A chunk that a picture may carry and nobody draws brings the file to exactly `size` bytes.
    fill = part(b"fiLl", bytes(size - len(head + data + end) - 12)) if size else b""
    return head + fill + data + end


# "huge.png" is a small file that says it measures 65535 by 65535.
PICTURES = ROOT / "elastos/crates/elastos-frame-rules/tests/pictures"
FILES = {"small.png": png(24), "small.jpg": (PICTURES / "small.jpg").read_bytes(),
         "small.webp": (PICTURES / "small.webp").read_bytes(), "large.png": png(80, noise=True),
         "limit.png": png(48, noise=True, size=LIMIT_BYTES), "over.png": png(48, noise=True, size=LIMIT_BYTES + 1),
         "wide.png": png(600, width=1600), "page.svg": b"<svg xmlns='http://www.w3.org/2000/svg'/>",
         "huge.png": png(24).replace(struct.pack(">II", 24, 24), struct.pack(">II", 65535, 65535))}


# A folder with more files than Home's page lists at once. One name has a character that an app cannot be given.
MANY = [*(f"Page {number:02d}.txt" for number in range(38)), "Invoice #12.txt", "zebra.txt"]


def make_app(home):
    """The example as a developer gets it: `capsule init`, its code, and the folder it may be given files from."""
    home.run("capsule", "init", APP)
    project = home.folder / APP
    shutil.copyfile(ROOT / "examples/app-files/lib.rs", project / "src/lib.rs")
    edit_manifest(project, asks=ASKS)
    return project


def program(home, used=lambda what: None):
    return app_journey.Program(home.elastos, home.env, used)


def ship_apps(home):
    """Put both apps in the release this Home's publisher signs, so every person here finds them in Home."""
    home.no_builder = None
    try:
        sealed_builder.ask(json.loads(sealed_builder.PIN.read_text()), home.folder)
    except NoResult as why:  # the rest still shows whether something is wrong; the check gives this answer at its end
        home.no_builder = why
    for project in (make_app(home), kit_journey.make_every_block(program(home), home.folder)):
        if home.no_builder:
            home.build_app(project)
        else:
            sealed_builder.build(home, project)
        shutil.copytree(project / "dist/bundle", home.data / "capsules" / project.name)
    path = home.data / "components.json"
    manifest = json.loads(path.read_text())
    for app in (APP, EVERY_BLOCK):
        manifest["external"][app] = {"install_path": f"capsules/{app}", "platforms": {home.platform_key(): {}}}
    path.write_text(json.dumps(manifest, sort_keys=True) + "\n")
    home.release_key = home.folder / "release.key"

    # The release is signed with a key that is made for this Home and then deleted. Copy it while it is in use.
    def environment(_home):
        key = home.data / ".ci-publisher.key"
        if key.is_file() and not home.release_key.exists():
            shutil.copy(key, home.release_key)
            home.release_key.chmod(0o600)
        return home.env

    def sign_release():
        helper = script("release-fixture-records").stage_bundle_helper(
            Path(os.environ["V3_BIN"]) / "bundle-cid", parent=Path(os.environ["V3_SAFE"]))
        script("holder-canary-fixture").sign_install(home.folder, home.data, home.elastos, environment,
                                                     freeze_installed=True, bundle_cid_bin=helper)

    home.sign_release = sign_release


def sealed_part(home):
    """An app with a part of its own, from the pinned builder, signed and used. Its developer signs a record inside it, so
    the content ID follows the key too: this developer has a key that everybody knows, in an installed release of their own."""
    person = v3home.Home(home.folder / "known-key", home.record).install()
    key = person.data / "publisher/signing.key"
    key.parent.mkdir(mode=0o700)
    key.touch(0o600)
    key.write_text(bytes(range(32)).hex() + "\n")
    developer = program(person)
    developer.run(person.folder, "capsule", "init", "with-part", "--with-part")
    project = person.folder / "with-part"
    sealed_builder.build(person, project, "--sign-key-file", key)
    developer.run(project, "capsule", "sign")
    with app_journey.Preview(developer, project) as shown:
        app, token = kit_journey.session(shown)
        first = shown.screen("Starter")
        assert shown.send("submit", app, first["revision"], "ask", token, text="hello there") == 204
        shown.screen("The part read 2 words: ", "hello there", after=first["revision"])
        shown.stop()


def accept_app(home, app):
    """Home records the exact bytes it downloads. This Home has no place to download from, so it is given the same
    folder as a bundle that the release's key signed."""
    folder = home.data / "capsules" / app
    cid = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], check=True,
                         capture_output=True, text=True).stdout.strip()
    signed = json.loads(home.run("sign-payload", "--domain", "elastos.capsule.bundle.v1", "--key", home.release_key,
                                 stdin=cid.encode()))
    signature = home.folder / f"{app}.sig.json"
    signature.write_text(json.dumps({"schema": "elastos.capsule.bundle-signature/v1", "cid": cid, **signed}))
    accepted, why = home.stage(folder, signature)
    assert accepted, f"the app was refused: {why}"


class Person:
    """One person in one window of this Home."""

    def __init__(self, home, name):
        self.home = copy.copy(home)
        self.home.jar, self.home.token, self.name = http.cookiejar.CookieJar(), "", name
        self.home.enrol(name)
        self.library = None

    def for_browser(self):
        """This person's passkey, for the browser's own authenticator."""
        key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(self.home.passkey.path)],
                             check=True, capture_output=True).stdout
        self.home.passkey.count += 1000
        return {"name": self.name, "id": base64.b64encode(self.home.passkey.id).decode(),
                "key": base64.b64encode(key).decode(), "count": self.home.passkey.count}

    def another_window(self):
        """The same person signs in once more, from another browser."""
        other = copy.copy(self)
        other.home = copy.copy(self.home)
        other.home.jar, other.home.token, other.library = http.cookiejar.CookieJar(), "", None
        begin = other.home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                              headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
        done = other.home.ok("/api/auth/passkey/authenticate/complete", {
            "ceremony_id": begin["ceremony_id"],
            "response": self.home.passkey.sign(begin["options"]["publicKey"], self.home.origin)}, token="")
        other.home.token = done["home_token"]
        return other

    def keep(self, folder, name, data):
        """Save a file as Library does. One window is enough: each opened one is an app that runs, and a person has
        room for a limited number of them."""
        home = self.home
        self.library = self.library or home.open_app("library")
        root = home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
        reply = home.app("/api/provider/object/write", {"uri": f"{root}/{folder}/{name}",
                                                        "data": base64.b64encode(data).decode()}, token=self.library)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"{self.name} cannot save {name}: {reply}"

    def launch(self, app):
        opened = self.home.ok("/api/apps/home/launch", {"target": app, "query": {"home_origin": self.home.origin}})
        assert opened.get("attach_kind") == "component" and opened.get("capsule_id"), \
            f"{self.name} cannot open {app}: {one_line(opened)}"
        return opened["capsule_id"]

    def open(self):
        self.app = self.launch(APP)
        return self.home.frame(self.app, "No file chosen yet.")

    def screen(self, want):
        return self.home.frame(self.app, want)

    def pick(self, choice, screen, app=None):
        return self.home.post("/api/apps/home/frame/picker", {
            "app": app or self.app, "action": "choose", "revision": screen["revision"], "choice": choice})

    def choose(self, uri, want, screen):
        reply = self.pick({"kind": "selected", "uri": uri}, screen)
        assert reply.status == 200, f"{self.name} cannot share {uri}: {reply}"
        shown = [screen]  # the words may be those of the screen before, so wait for the next one

        def next_screen():
            shown[0] = self.home.ok(f"/api/apps/home/frame?app={self.app}")
            return shown[0]["revision"] > screen["revision"] and want in json.dumps(shown[0], separators=(",", ":"))
        if not self.home.until(next_screen, 60):
            raise NoResult(f"the app never showed {want}: {one_line(shown[0])}")
        return shown[0]

    def refused(self, choice, screen, status, *words, app=None):
        reply = self.pick(choice, screen, app)
        assert reply.status == status and any(word in reply.text for word in words), \
            f"{self.name} chose {choice}, and Home answered {reply}"


def picture(screen):
    """What Home's page gets to draw: (type, bytes), or None for an empty place."""
    found = [node for node in screen["nodes"] if node["kind"] == "media-surface"]
    assert len(found) == 1, f"the screen has {len(found)} pictures"
    assert "Documents" not in json.dumps(found) and "shared-file:" not in json.dumps(found), \
        f"Home's page is told where the picture comes from: {one_line(found)}"
    return found[0]["mime"] and (found[0]["mime"], base64.b64decode(found[0]["bytes"]))


def journey(person, words, others):
    """One person shares files with the app. `words` are in this person's file, `others` in somebody else's."""
    screen = person.open()
    # Browsing shows this person's visible files, and only names under their own folder.
    top = person.pick({"kind": "browse"}, screen).json["entries"]
    assert {"name": "Documents", "uri": "Documents", "directory": True} in top, f"the picker shows {top}"
    listed = person.pick({"kind": "browse", "directory": "Documents"}, screen).json["entries"]
    assert {row["name"] for row in listed} >= {"note.txt", *FILES}, f"the picker shows {listed}"
    assert all(row["uri"] == f"Documents/{row['name']}" for row in listed), f"the picker shows {listed}"

    # What is not one of the person's own visible files cannot be shared, and nothing of it reaches the app.
    for uri in ("Documents", "Documents/*", "Documents/../Documents/note.txt", "Documents/none.txt", ".AppData/keys",
                f"localhost://{others}", f"../{others}", "/etc/hosts"):
        person.refused({"kind": "selected", "uri": uri}, screen, 409, "the selected file is not available")
    # A folder that the app did not name in its manifest.
    person.refused({"kind": "selected", "uri": "Pictures/private.txt"}, screen, 409, "the app cannot read this file")
    person.refused({"kind": "selected", "uri": "Documents/note.txt"}, {"revision": screen["revision"] + 1}, 409,
                   "the frame revision is stale")

    person.pick({"kind": "cancelled"}, screen)
    screen = person.screen("You chose no file.")
    screen = person.choose("Documents/note.txt", f"The file says: {words}", screen)
    # One answer for each question: the screen before this one takes no second choice.
    person.refused({"kind": "selected", "uri": "Documents/small.png"}, {"revision": screen["revision"] - 1}, 409,
                   "the frame revision is stale")

    screen = person.choose("Documents/small.png", "The file is a picture.", screen)
    assert picture(screen) == ("image/png", FILES["small.png"]), "Home shows another picture than the chosen one"
    for name, kind in (("small.jpg", "image/jpeg"), ("small.webp", "image/webp")):
        screen = person.choose(f"Documents/{name}", f'"mime":"{kind}"', screen)
        assert picture(screen) == (kind, FILES[name]), f"Home does not show {name}"
    screen = person.choose("Documents/limit.png", "The file is a picture.", screen)
    assert picture(screen)[1] == FILES["limit.png"], "Home does not show a picture of exactly 12 KiB"
    screen = person.choose("Documents/over.png", f"media exceeds {LIMIT_BYTES} bytes", screen)
    screen = person.choose("Documents/large.png", "Home refused", screen)
    assert "media-surface" not in json.dumps(screen), "Home shows a picture over its limit"
    screen = person.choose("Documents/huge.png", "too many pixels", screen)
    assert "media-surface" not in json.dumps(screen), "Home shows a picture that claims to be enormous"
    screen = person.choose("Documents/page.svg", "The file says: <svg", screen)
    return person.choose("Documents/small.png", "The file is a picture.", screen)


def long_folder(person, screen):
    """The person looks through 40 files, page after page as Home's page asks for them. They come in the order of their
    names, there is a way back, the last one can be chosen, and the one that cannot be shared is there and says so."""
    def page(start):
        choice = {"kind": "browse", "directory": "Documents/Many", **({"start": start} if start else {})}
        reply = person.pick(choice, screen)
        assert reply.status == 200, f"{person.name} cannot look through a folder of {len(MANY)} files: {reply}"
        return reply.json
    shown, start = [], 0
    while start is not None:
        found = page(start)
        if start:
            back = found.get("previous")
            assert back is not None, f"from file {start} there is no way back"
            assert page(back)["entries"] == shown[back:start], f"the way back from file {start} leads to other files"
        shown += found["entries"]
        start = found["next"]
    names = [row["name"] for row in shown]
    assert names == sorted(MANY, key=str.lower), f"{person.name} sees the files in this order: {names}"
    assert [row["name"] for row in shown if row["uri"] is None] == ["Invoice #12.txt"], f"other files cannot be shared: {shown}"
    person.refused({"kind": "selected", "uri": "Documents/Many/Invoice #12.txt"}, screen, 409,
                   "the selected file is not available")
    return person.choose(shown[-1]["uri"], "The file says: zebra.txt", screen)


def after_sign_out(person):
    """The person leaves. The app still runs, but what they shared is out of its reach, also in another window."""
    left = person.another_window()
    assert picture(left.home.frame(left.app, "The file is a picture.")), "the picture is not there before the sign-out"
    person.home.ok("/api/auth/sessions/sign-out", {})
    gone = person.home.get(f"/api/apps/home/frame?app={person.app}")
    assert gone.status in (401, 403), f"a signed-out window still gets the app's screen: {gone.status}"
    screen = left.home.get(f"/api/apps/home/frame?app={left.app}").json
    assert "iVBOR" not in json.dumps(screen), "the picture is still shown after the person who shared it signed out"
    screen = left.screen("The file is no longer shared.")
    left.home.press(left.app, "again", screen["revision"])
    left.screen("Home refused")
    # The app was not stopped, and its person can share the file again.
    left.choose("Documents/note.txt", "The file says:", left.home.frame(left.app))


def browser(home, people):
    """The same in Home's own page, drawn and used in a real browser at two sizes."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    files = home.folder / "browser-files"
    files.mkdir()
    for name, data in dict(FILES, **{"note.txt": b"seen in a browser"}).items():
        (files / name).write_bytes(data)
    # The passkeys go through standard input: a command line can be read by others.
    done = subprocess.run([node, str(ROOT / "scripts/app-files-browser.mjs"), home.origin, str(files)],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"]),
                          input=json.dumps([person.for_browser() for person in people]),
                          capture_output=True, text=True, timeout=600)
    home.record(home.running, "Home's page in a browser")
    for person in people:
        person.home.passkey.count += 1000  # the browser counted on from the number it was given
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"Home's page: {one_line(done.stderr)}"
    assert done.stdout.count("PASS ") == 10, f"not every size and person was tried: {one_line(done.stdout)}"


with Case("KIT-1") as case:
    with case.check("KIT-1") as proven:
        home = case.home().install(ship_apps)
        for app in (APP, EVERY_BLOCK):
            accept_app(home, app)
        home.start()
        owner = Person(home, "Owner")
        owner.home.allow_guests()
        guest = Person(home, "Guest")
        people = ((owner, "the owner's words"), (guest, "the guest's words"))
        for person, words in people:
            person.keep("Documents", "note.txt", words.encode())
            person.keep("Pictures", "private.txt", b"not for this app")
            for name, data in FILES.items():
                person.keep("Documents", name, data)
        for name in MANY[::-1]:
            owner.keep("Documents/Many", name, name.encode())
        assert len(FILES["limit.png"]) == LIMIT_BYTES == len(FILES["over.png"]) - 1 and len(FILES["wide.png"]) < LIMIT_BYTES
        roots = {person.name: person.home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
                 for person, _ in people}
        assert len(set(roots.values())) == 2, "the owner and the guest have the same folder"
        for (person, words), (other, _) in zip(people, people[::-1]):
            foreign = roots[other.name].split("://", 1)[1] + "/Documents/note.txt"
            screen = journey(person, words, foreign)
            if person is owner:
                screen = long_folder(person, screen)
            # The other person can neither see nor answer this person's app.
            seen = other.home.get(f"/api/apps/home/frame?app={person.app}")
            assert "media-surface" not in seen.text, f"{other.name} sees the app of {person.name}"
            other.refused({"kind": "selected", "uri": "Documents/note.txt"}, screen, 409,
                          "the frame belongs to another principal", app=person.app)
        browser(home, (owner, guest))
        # Both have the app with every block open before either uses it, so what one does could show up for the other.
        kit_journey.in_home([(person.home, person.launch(EVERY_BLOCK)) for person, _ in people])
        for person, _ in people:
            person.choose("Documents/small.png", "The file is a picture.", person.home.frame(person.app))
            after_sign_out(person)
        # The kit last: its projects and previews need no Home, and use the program that this Home installed.
        kit = home.folder / "kit"
        kit.mkdir()
        kit_journey.journey(program(home, lambda what: home.record(home.installed(), what)), kit, home.data)
        if home.no_builder:  # the apps were built with the ordinary command, and every step until here passed
            home.no_builder.args = f"{home.no_builder}. Without it, every step of this check but the pinned builds works here",
            raise home.no_builder
        sealed_part(home)
        proven("the apps came out of the pinned builder with the content ID that they have on every system, and so did an app with "
               "a part; a new project used every kind of block and a part of its own, and renewed its library; the owner and a guest "
               "each used every block in Home, in its page with the keyboard too; as the owner and as a guest, the app got only the one file its person chose, never another file, a "
               "folder or a name; a folder of 40 files was listed by name, forwards and back; Home showed a picture of exactly 12 KiB and refused one byte more; the right ended at "
               "sign-out, and the picture left the pages that were open; and all of it was used in Home's page at desktop and phone size")
