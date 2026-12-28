"""Path 16: Documents and Archive are sealed apps, and their web versions are gone (APP-1).

An installed Home with both apps built from this source. An owner and a guest open files from Library with the requests
that Home's own page sends, and then the owner does it in Home's page, in a real browser at two sizes.

The second half, APP-1/B, is the program that an owner makes an agent from.
"""
import base64
import copy
import http.cookiejar
import io
import json
import os
import shutil
import subprocess
import tarfile
import urllib.parse
import zipfile
from pathlib import Path

import v3home
from app_workers import lasting
from v3home import ROOT, Case, NoResult, NotConnected, Outside, confined, one_line

APPS = ("documents", "archive-manager")
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", *APPS)))
ARCHIVE = "archive-manager"
NOTHING_OPEN = "No archive is open"
MANY = 20  # more items than one page of Archive shows
HUGE = 700  # more items than Home lists of one archive
LISTED = 512


# -- the files of the two people ---------------------------------------------------------------------
def trip(name):
    """A ZIP with folders, more than one page of files, and one entry that points out of the archive."""
    made = io.BytesIO()
    with zipfile.ZipFile(made, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("day one/plan.txt", f"{name} takes the train")
        archive.writestr("day one/picture.bin", bytes(range(256)))
        archive.writestr("notes.md", f"# Notes of {name}\n")
        archive.writestr("../escape.txt", "never to be written")
        for number in reversed(range(MANY)):
            archive.writestr(f"photos/{number:02d}.txt", f"photo {number}")
    return made.getvalue()


def huge():
    made = io.BytesIO()
    with zipfile.ZipFile(made, "w", zipfile.ZIP_DEFLATED) as archive:
        for number in range(HUGE):
            archive.writestr(f"a year of letters to the family/week {number // 14:02d}/letter {number:03d}.txt",
                             f"letter {number}")
    return made.getvalue()


def tar(kind):
    made = io.BytesIO()
    with tarfile.open(fileobj=made, mode=kind) as archive:
        entry = tarfile.TarInfo("inside/letter.txt")
        entry.size = len(b"a letter from a tar file")
        archive.addfile(entry, io.BytesIO(b"a letter from a tar file"))
    return made.getvalue()


# -- an installed Home -------------------------------------------------------------------------------
def build_apps(home):
    """Both apps from this source, built the way setup builds them."""
    for app in APPS:
        source = ROOT / "capsules" / app
        built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                               env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
        if built.returncode:
            raise NoResult(f"{app} could not be built for this test: {built.stderr[-300:]}")
        program = f"{app}.component.wasm"
        shutil.copy2(source / program, home.data / "capsules" / app / program)


def record_apps(home):
    """What setup records of the apps it installs. Home prepares and opens an installed folder only with it."""
    cids = {}
    for app in APPS:
        folder = (home.data / "capsules" / app).resolve()
        cids[str(folder)] = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], check=True,
                                           capture_output=True, text=True, timeout=600).stdout.split()[-1]
    (home.data / "capsules/install-cids.json").write_text(json.dumps(cids))


class Person:
    """One person in one window of this Home, with their own files in Library."""

    def __init__(self, home, name):
        self.home, self.name = copy.copy(home), name
        self.home.jar, self.home.token = http.cookiejar.CookieJar(), ""
        self.home.enrol(name)
        self.enter()

    def enter(self):
        self.root = self.home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
        self.library = self.home.open_app("library")

    def sign_in_again(self):
        """After a sign-out, or in a Home that was started again."""
        self.home.jar, self.home.token = http.cookiejar.CookieJar(), ""
        begin = self.home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                             headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
        done = self.home.ok("/api/auth/passkey/authenticate/complete", {
            "ceremony_id": begin["ceremony_id"],
            "response": self.home.passkey.sign(begin["options"]["publicKey"], self.home.origin)}, token="")
        self.home.token, self.home.system_token = done["home_token"], done["system_token"]
        if self.home.ok("/api/auth/home/lock-status")["locked"]:  # the last person who signed out locked Home
            self.home.opener = self.home.token, self.home.jar
            self.home.open_keys()
        self.enter()

    def for_browser(self):
        """This person's passkey, for the browser's own authenticator."""
        key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(self.home.passkey.path)],
                             check=True, capture_output=True).stdout
        self.home.passkey.count += 1000
        return {"name": self.name, "id": base64.b64encode(self.home.passkey.id).decode(),
                "key": base64.b64encode(key).decode(), "count": self.home.passkey.count}

    def files(self, operation, body):
        """What Library's page asks for."""
        reply = self.home.app(f"/api/provider/object/{operation}", body, token=self.library)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"{self.name}: Library's {operation} answered {reply}"
        return reply.json["data"]

    def keep(self, place, data):
        self.files("write", {"uri": f"{self.root}/{place}", "data": base64.b64encode(data).decode()})

    def read(self, place):
        return base64.b64decode(self.files("read", {"uri": f"{self.root}/{place}"})["data"])

    def names(self, place):
        return sorted(row["name"] for row in self.files("list", {"uri": f"{self.root}/{place}"})["objects"])

    def launch(self, app, place=None, uri=None):
        """Home's answer when this person double-clicks a file in Library, or opens the app without one."""
        query = {"home_origin": self.home.origin}
        if place or uri:
            uri = uri or f"{self.root}/{place}"
            query.update(uri=uri, objectUri=uri, name=uri.rsplit("/", 1)[1], mime="application/octet-stream")
        return self.home.post("/api/apps/home/launch", {"target": app, "query": query})

    def open(self, app, place=None):
        reply = self.launch(app, place)
        opened = reply.json if reply.status == 200 else {}
        assert opened.get("attach_kind") == "component" and opened.get("launch_status") in (None, "", "launched"), \
            f"{self.name} cannot open {place or app}: {reply}"
        assert opened["route"] == "" and opened["capsule_id"] == app, f"{app} opens as a web page: {one_line(opened)}"
        return Screen(self.home, app)


class Screen:
    """An app's page in Home, used as Home's page uses it."""

    def __init__(self, home, app):
        self.home, self.app = home, app

    def see(self, *words, seconds=v3home.LIMIT):
        found = self.home.frame(self.app, json.dumps(words[0], ensure_ascii=False)[1:-1], seconds)
        for word in words[1:]:
            assert word in self.text(found), f"{self.app} does not show {word!r}: {self.text(found)}"
        return found

    @staticmethod
    def text(shown):
        return json.dumps(shown["nodes"], ensure_ascii=False)

    def act(self, kind, action, *words, value=None):
        """Use one control. The app shows a later page with these words. A page may change between looking and pressing,
        and then Home refuses the press and the person looks again."""
        for _ in range(20):
            before = self.home.frame(self.app)
            body = {"app": self.app, "revision": before["revision"], "action": action}
            body.update({"change": {"value": value}, "submit": {"text": value}}.get(kind, {}))
            sent = self.home.post(f"/api/apps/home/{'press' if kind == 'press' else 'frame/' + kind}", body)
            if sent.status in (200, 204):
                break
            assert sent.status == 409 and "stale" in sent.text, f"{action} answered {sent}"
        else:
            raise NoResult(f"the page of {self.app} never stood still")
        later = [before]

        def there():
            later[0] = self.home.ok(f"/api/apps/home/frame?app={self.app}")
            return later[0]["revision"] > before["revision"] and words[0] in self.text(later[0])
        if not self.home.until(there):
            raise NoResult(f"after {action} the page never showed {words[0]!r}: {one_line(self.text(later[0]))}")
        for word in words[1:]:
            assert word in self.text(later[0]), f"after {action} the page does not show {word!r}: {self.text(later[0])}"
        return later[0]


def rows(shown):
    """{name: (number, size and state)} of the items on Archive's page."""
    table, = [node for node in shown["nodes"] if node["kind"] == "table"]
    return {name: (number, size) for number, name, size in table["rows"]}


# -- what each part proves ---------------------------------------------------------------------------
def documents(owner, guest):
    """Text files open in a sealed app, which gets one file and has no page of its own."""
    page = owner.open("documents", "Documents/plan.md")
    page.see("The plan of Owner", "a list of things")
    page.act("press", "view.outline", "Document outline")
    page.act("press", "view.document", "a list of things")
    owner.open("documents", "Documents/letter.txt").see("Dear Guest")
    others = guest.launch("documents", uri=f"{owner.root}/Documents/plan.md")
    assert others.status == 400, f"a guest opens the owner's document: {others}"


def archives(owner, guest):
    """All that a person could do with an archive in 2.0.2, in the sealed app."""
    before = set(lasting(owner.home))
    page = owner.open(ARCHIVE, "Downloads/Trip.zip")
    first = page.see(f"{MANY + 4} items in this archive.", "1 item blocked.", "Trip.zip")
    new = set(lasting(owner.home)) - before
    assert len(new) == 1 and confined(new.pop()) is True, "Archive does not run in a confined process of its own"
    assert "localhost://" not in page.text(first), f"the page names an address: {page.text(first)}"
    seen = rows(first)
    second = page.act("press", "archive.next", "Previous items")
    seen.update(rows(second))
    assert len(seen) == MANY + 4 and seen["day one/plan.txt"][1] == "21 bytes", f"items are missing: {seen}"
    assert [name for name in seen if name.startswith("photos/")] == [f"photos/{number:02d}.txt" for number in range(MANY)], \
        f"the items are not in the order of their names: {list(seen)}"
    assert [name for name, row in seen.items() if row[1] == "blocked"] == [name for name in seen if "escape" in name]

    # One file: found by name, looked at, chosen, and copied into Documents.
    page.act("submit", "archive.find", "1 item of", value="PLAN")
    page.act("change", "archive.item", "Owner takes the train", value=seen["day one/plan.txt"][0])
    page.act("change", "archive.choose", "Choose this item", value=True)
    page.act("press", "archive.back", "Extract the 1 item you chose")
    page.act("press", "archive.all", "Next items")
    page.act("change", "archive.folder", "Copy to: Documents", value="documents")
    page.act("press", "archive.extract", "1 item copied to Documents.")
    assert owner.read("Documents/day one/plan.txt") == b"Owner takes the train"
    assert owner.names("Documents/day one") == ["plan.txt"], "more was copied than the one chosen item"

    # A file with the same name: it stays with the first two rules, and only the third replaces it.
    owner.keep("Documents/day one/plan.txt", b"changed since")
    for rule, words, now in (("keep-both", "1 item copied", b"changed since"), ("skip", "1 item not copied", b"changed since"),
                             ("replace", "1 item copied", b"Owner takes the train")):
        page.act("change", "archive.item", "Owner takes the train", value=seen["day one/plan.txt"][0])
        page.act("change", "archive.choose", "Choose this item", value=True)
        page.act("press", "archive.back", "Extract the 1 item you chose")
        page.act("change", "archive.same-name", "Copy the 1 item you chose", value=rule)
        page.act("press", "archive.extract", words)
        assert owner.read("Documents/day one/plan.txt") == now, f"the rule {rule} was not kept"
    assert len(owner.names("Documents/day one")) == 2, "the rule to keep both files was not kept"

    # A file that is no text, and everything at once, into the folder of the archive, where 2.0.2 put it too.
    page.act("change", "archive.item", "not plain text", value=seen["day one/picture.bin"][0])
    page.act("press", "archive.back", "Extract everything")
    page.act("change", "archive.folder", "Copy to: the folder of this archive", value="archive-folder")
    page.act("press", "archive.extract", f"{MANY + 3} items copied")
    assert owner.names("Downloads/photos") == [f"{number:02d}.txt" for number in range(MANY)]
    assert owner.read("Downloads/day one/picture.bin") == bytes(range(256)), "a copied file is not the one in the archive"
    everywhere = [name for place in ("", "Downloads", "Downloads/day one", "Downloads/photos", "Documents") for name in owner.names(place)]
    assert not [name for name in everywhere if "escape" in name], f"the blocked entry was written: {everywhere}"

    # An archive with more items than the list takes is shown, and says so. What is on the list is copied out, and no
    # file that is not on it, also when files with the same name are replaced. Library copies out all of it.
    letters = "a year of letters to the family"
    last = f"{letters}/week 49/letter 699.txt"
    owner.keep(f"Pictures/{last}", b"my own letter")
    page = owner.open(ARCHIVE, "Downloads/huge.zip")
    page.see(f"More than {LISTED} items in this archive.", "Extract the files in this list", "Extract Here in Library")
    page.act("submit", "archive.find", f"1 item of {LISTED}", value="LETTER 500")
    page.act("press", "archive.all", "Extract the files in this list")
    page.act("change", "archive.folder", "Copy to: Pictures", value="pictures")
    page.act("change", "archive.same-name", "A file with the same name is replaced.", value="replace")
    page.act("press", "archive.extract", "items copied to Pictures.", f"{LISTED} items copied")
    assert owner.read(f"Pictures/{last}") == b"my own letter", "a file that is not on the list was replaced"
    assert owner.names(f"Pictures/{letters}/week 36") == [f"letter {number}.txt" for number in range(504, LISTED)], \
        "not the files on the list were copied"
    owner.files("extract_archive", {"uri": f"{owner.root}/Downloads/huge.zip"})
    assert owner.read(f"Downloads/huge/{last}") == b"letter 699", "the last item of a large archive is missing"

    # Every other kind that 2.0.2 opened, one after the other in the same app, and one that it could not open.
    for name in ("box.tar", "box.tar.gz", "box.tgz"):
        other = owner.open(ARCHIVE, f"Downloads/{name}")
        other.see("1 item in this archive.", name)
        other.act("change", "archive.item", "a letter from a tar file", value="1")
    owner.open(ARCHIVE, "Downloads/box.7z").see("Archive opens ZIP, TAR, TAR.GZ and TGZ files.")
    owner.open(ARCHIVE, "Downloads/broken.zip").see("broken.zip")
    assert owner.home.until(lambda: "Reading the archive" not in owner.home.get(f"/api/apps/home/frame?app={ARCHIVE}").text)
    assert "Extract" not in owner.home.get(f"/api/apps/home/frame?app={ARCHIVE}").text, "a damaged archive offers its files"
    # An archive that Library makes, which is where people make them.
    made = owner.files("compress_archive", {"uri": f"{owner.root}/Downloads/photos"})["object"]["name"]
    owner.open(ARCHIVE, f"Downloads/{made}").see("photos/00.txt", made)
    asked = owner.home.app("/api/apps/inbox/summary", token=owner.home.open_app("inbox")).text
    assert "capability-approve-request" not in asked, f"Archive asks for a file that its person opened: {one_line(asked)}"


def somebody_else(owner, guest):
    """A guest sees what is in their own archive, and nothing of the owner's."""
    others = guest.launch(ARCHIVE, uri=f"{owner.root}/Downloads/Trip.zip")
    assert others.status == 400 and "not in your Library" in others.text, f"a guest opens the owner's archive: {others}"
    owner.open(ARCHIVE, "Downloads/Trip.zip").see("Trip.zip")
    page = guest.open(ARCHIVE, "Downloads/Trip.zip")
    number = rows(page.see(f"{MANY + 4} items in this archive."))["day one/plan.txt"][0]
    shown = page.act("change", "archive.item", "Guest takes the train", value=number)
    assert "Owner" not in page.text(shown), "a guest sees the owner's file"
    page.act("press", "archive.back", "Extract everything")
    page.act("press", "archive.extract", f"{MANY + 3} items copied")
    assert guest.read("Downloads/day one/plan.txt") == b"Guest takes the train"
    assert owner.read("Downloads/day one/plan.txt") == b"Owner takes the train", "the guest wrote into the owner's folder"


def web_versions_are_gone(owner):
    for app in APPS:
        for path in (f"/apps/{app}", f"/apps/{app}/", f"/apps/{app}/index.html", f"/apps/{app}/browser/index.html"):
            gone = owner.home.get(path, token="")
            assert gone.status == 404 and gone.text == f"web_projection_removed: {app}", f"{path} answered {gone}"
        icon = owner.home.get(f"/apps/{app}/icons/icon-64.png", token="")
        assert icon.status == 200 and icon.body.startswith(b"\x89PNG"), f"{app} has no icon any more: {icon.status}"
    uri = urllib.parse.quote(f"{owner.root}/Downloads/Trip.zip", safe="")
    base = f"/api/viewers/{ARCHIVE}"
    for path, body in ((f"{base}/library-roots", None), (f"{base}/library-object?uri={uri}&entries=true", None),
                       (f"{base}/library-object?uri={uri}&raw=true", None),
                       (f"{base}/library-object?uri={uri}", {"destination_uri": owner.root, "entries": ["notes.md"]})):
        for token in (owner.home.token, owner.library):
            gone = owner.home.app(path, body, token=token)
            assert gone.status >= 400, f"an address of the old Archive page still answers: {path} {gone.status}"


def the_right_ends(owner):
    """What the owner opened stays theirs only while they are signed in, and a new start of Home opens it again."""
    page = owner.open(ARCHIVE, "Downloads/Trip.zip")
    page.see("Trip.zip")
    owner.home.ok("/api/auth/sessions/sign-out", {})
    left = owner.home.get(f"/api/apps/home/frame?app={ARCHIVE}")
    assert left.status in (401, 403), f"a signed-out window still gets the app's page: {left.status}"
    owner.sign_in_again()
    fresh = owner.open(ARCHIVE).see(NOTHING_OPEN)
    assert "Trip" not in page.text(fresh), "Archive still shows an archive after its person signed out"
    owner.open(ARCHIVE, "Downloads/Trip.zip").see(f"{MANY + 4} items in this archive.")


def browser(home, person):
    """The same in Home's own page, from Library's double-click to the copied file, at two sizes."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    # The passkey goes through standard input: a command line can be read by others.
    done = subprocess.run([node, str(ROOT / "scripts/archive-installed-browser.mjs"), home.origin],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"]),
                          input=json.dumps(person.for_browser()), capture_output=True, text=True, timeout=900)
    home.record(home.running, "Home's page in a browser")
    person.home.passkey.count += 1000  # the browser counted on from the number it was given
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"Home's page: {one_line(done.stderr)}"
    assert done.stdout.count("PASS ") == 4, f"not every size was tried: {one_line(done.stdout)}"


with Case("APP-1", "APP-1/B") as case:
    with case.check("APP-1") as proven:
        home = case.home().install(build_apps)
        record_apps(home)
        home.start()
        owner = Person(home, "Owner")
        owner.home.allow_guests()
        guest = Person(home, "Guest")
        for person in (owner, guest):
            person.keep("Downloads/Trip.zip", trip(person.name))
            person.keep("Documents/plan.md", f"# The plan of {person.name}\n\n- a list of things\n".encode())
        owner.keep("Documents/letter.txt", b"Dear Guest")
        for name, kind in (("box.tar", "w"), ("box.tar.gz", "w:gz"), ("box.tgz", "w:gz")):
            owner.keep(f"Downloads/{name}", tar(kind))
        owner.keep("Downloads/huge.zip", huge())
        owner.keep("Downloads/box.7z", b"7z\xbc\xaf\x27\x1c")
        owner.keep("Downloads/broken.zip", trip("Owner")[:300])
        documents(owner, guest)
        archives(owner, guest)
        somebody_else(owner, guest)
        web_versions_are_gone(owner)
        the_right_ends(owner)
        browser(home, owner)
        proven("text files and every kind of archive that 2.0.2 opened, also one with 700 items, are opened from Library in "
               "sealed apps; a person looked into an archive page by page and by name, read a file in it, and copied one item, "
               "the found ones and all of them out, by each rule for same names; of the one with 700 items Archive copied "
               "the files on its list and replaced no other, and Library copied out all; an entry that points out of the archive was "
               "never written; a guest reached only their own files; nothing was asked in Inbox; the right ended at sign-out; "
               "the old web pages and their addresses are gone; and all of it was used in Home's page at desktop and phone size")
    with case.check("APP-1/B") as proven:
        listed = owner.home.app("/api/apps/system/agents/apps")
        assert listed.status == 200, f"System cannot say which programs an agent can be made from: {listed}"
        if not listed.json.get("apps"):
            raise NotConnected("the release brings no program that an owner can make an agent from")
        raise NotConnected("an agent program is there, and no full test of it exists yet")
