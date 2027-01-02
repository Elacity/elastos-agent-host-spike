"""Path 16: Documents is a sealed app, and the web versions of Documents and Archive are gone (APP-1).
A PDF opens in Viewer.

An installed Home with Documents built from this source. An owner and a guest open files from Library with the requests
that Home's own page sends, and then the owner does it in Home's page, in a real browser at two sizes. What a person does
with an archive is path 26.

The second half, APP-1/B, is the program that an owner makes an agent from.
"""
import base64
import copy
import http.cookiejar
import json
import os
import re
import shutil
import subprocess
import urllib.parse
from pathlib import Path

import agent_app
import v3home
from v3home import ROOT, Case, NoResult, Outside, one_line, unmarked

APPS = ("documents",)
VIEWER = "file-viewer"
ARCHIVE = "archive-manager"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", VIEWER, *APPS, ARCHIVE)))

def paper(words):
    """A PDF of one page with these words."""
    drawing = f"BT /F1 28 Tf 72 720 Td ({words}) Tj ET"
    parts = ("<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
             "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
             f"<< /Length {len(drawing)} >>\nstream\n{drawing}\nendstream",
             "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    made, places = b"%PDF-1.4\n", []
    for number, part in enumerate(parts, 1):
        places.append(len(made))
        made += f"{number} 0 obj\n{part}\nendobj\n".encode()
    table = "".join(f"{place:010d} 00000 n \n" for place in places)
    return made + (f"xref\n0 {len(parts) + 1}\n0000000000 65535 f \n{table}"
                   f"trailer\n<< /Size {len(parts) + 1} /Root 1 0 R >>\nstartxref\n{len(made)}\n%%EOF\n").encode()


# -- an installed Home -------------------------------------------------------------------------------
def build_apps(home):
    """Documents from this source, built the way setup builds it."""
    for app in APPS:
        source = ROOT / "capsules" / app
        built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)],
                               env=home.env, cwd=ROOT, capture_output=True, text=True, timeout=900)
        if built.returncode:
            raise NoResult(f"{app} could not be built for this test: {built.stderr[-300:]}")
        program = f"{app}.component.wasm"
        shutil.copy2(source / program, home.data / "capsules" / app / program)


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
        return unmarked(json.dumps(shown["nodes"], ensure_ascii=False))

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


def a_pdf(owner, guest):
    """A PDF opens in Viewer, which gets this one file of this person and no other."""
    reply = owner.launch(VIEWER, "Documents/Rent.pdf")
    assert reply.status == 200, f"the owner cannot open a PDF: {reply}"
    opened = reply.json
    token = opened["opening"]
    assert opened["title"] == "Rent.pdf" and opened["destination"] == "tab" and opened["route"] == "" and "Rent" not in token, \
        f"the tab has no name, or its address tells the file: {opened['title']}"
    base = f"/api/viewers/{VIEWER}/opened-file"
    about = owner.home.app(base, token=token)
    assert about.status == 200 and about.json["name"] == "Rent.pdf", f"Viewer does not learn what it opened: {about}"
    other = urllib.parse.quote(f"{owner.root}/Documents/letter.txt", safe="")
    for path in (f"{base}/content", f"{base}/content?uri={other}"):
        assert owner.home.app(path, token=token).body == paper("Rent contract of Owner"), f"{path} is not the opened file"
    for path in (f"/api/viewers/{VIEWER}/library-object?raw=true&uri={other}",
                 f"/api/provider/object/download/raw?uri={other}", "/api/apps/home/summary"):
        assert owner.home.app(path, token=token).status in (400, 401, 403, 404), f"Viewer's window can ask for {path}"
    for refused in (guest.launch(VIEWER, uri=f"{owner.root}/Documents/Rent.pdf"), owner.launch(VIEWER),
                    owner.launch(VIEWER, "Downloads/Trip.zip")):
        assert refused.status == 400, f"Viewer opens what it must not: {refused}"


def web_versions_are_gone(owner):
    for app in (*APPS, ARCHIVE):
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
    page = owner.open("documents", "Documents/plan.md")
    page.see("The plan of Owner")
    owner.home.ok("/api/auth/sessions/sign-out", {})
    left = owner.home.get("/api/apps/home/frame?app=documents")
    assert left.status in (401, 403), f"a signed-out window still gets the app's page: {left.status}"
    owner.sign_in_again()
    owner.open("documents", "Documents/plan.md").see("The plan of Owner")


def browser(home, person):
    """The same in Home's own page, from Library's double-click to the copied file, at two sizes."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    # The passkey goes through standard input: a command line can be read by others.
    done = subprocess.run([node, str(ROOT / "scripts/document-installed-browser.mjs"), home.origin],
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
        home = case.home().install(build_apps)  # which writes down all of them, Library too
        home.start()
        owner = Person(home, "Owner")
        owner.home.allow_guests()
        guest = Person(home, "Guest")
        for person in (owner, guest):
            person.keep("Documents/plan.md", f"# The plan of {person.name}\n\n- a list of things\n".encode())
            person.keep("Documents/Rent.pdf", paper(f"Rent contract of {person.name}"))
        owner.keep("Documents/letter.txt", b"Dear Guest")
        documents(owner, guest)
        a_pdf(owner, guest)
        web_versions_are_gone(owner)
        the_right_ends(owner)
        browser(home, owner)
        proven("text files are opened from Library in a sealed app; a guest reached only their own files; the right ended at "
               "sign-out; the old web pages of Documents and Archive and their addresses are gone; a PDF opened in Viewer, which got that one file and no other; and both "
               "were read in "
               "Home's page at desktop and phone size")
    with case.check("APP-1/B") as proven:  # its second half, see HALVES in run.py
        # A Home of its own, whose owner has no agent yet. The person's start has one port on a machine.
        home.stop()
        maker = case.home("maker").install(agent_app.add)
        maker.start()
        maker.enrol()
        agent_app.check(maker, proven)
