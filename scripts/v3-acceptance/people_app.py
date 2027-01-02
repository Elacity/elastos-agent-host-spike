"""Home's own People app in these tests: laid out as a release lays it out, and used through its screen, as a person does."""
import base64
import json
import os
import re
import shutil
import subprocess
import threading
from pathlib import Path
from urllib.parse import urlencode

import system_app
from system_app import said
from v3home import ROOT, NoResult, Outside, browser_node, drawn, one_line, unmarked

NAME = "people"
IDENTITY = r"did:key:z[1-9A-HJ-NP-Za-km-z]+(?:#z[1-9A-HJ-NP-Za-km-z]+)?"  # the second part comes with an exchanged key


def lay_out(home, name=NAME, source=None):
    """For `home.install(edit)`: the files of the app that a release carries, built from this source, and its row.

    `name` is another app of Home that is built the same way, from `source` when that lies somewhere else."""
    # A release packs People from there (resolve_capsule_dir in publish-release.sh).
    own = ROOT / ("capsules/_next" if name == NAME else "capsules") / name
    source, place = source or own, home.data / "capsules" / name
    if place.exists():
        return
    place.mkdir(parents=True)
    shutil.copy2(source / "capsule.json", place / "capsule.json")
    if json.loads((source / "capsule.json").read_text()).get("icon"):  # the program that agents run in has none
        shutil.copytree(source / "icons", place / "icons")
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
    """The text of one part of the screen of an app that asks in the first contract, such as the ones these tests write."""
    spans = node.get("spans", []) + node.get("prompt", [])
    cells = [cell for row in node.get("rows", []) for cell in row]
    items = [span["text"] for item in node.get("items", []) for span in item.get("spans", [])]
    return unmarked(" ".join([*(span["text"] for span in spans), node.get("text", ""), *cells, *items])).strip()


# What Home's page tells People when something is new in Home (SERVICES in capsules/home/browser/gui/screen/mount.js).
NEWS = {"people": ("contacts", "profile"), "people-online": ("contacts",), "inbox": ("contacts",)}
PEOPLE, SHOWN = "people.rows", ("text", "label", "title", "value", "hint", "placeholder", "empty")


class People(system_app.System):
    """The app as one person of a Home has it in front of them, on the screen that Home draws."""
    app, title = NAME, "People"

    def __init__(self, home, **start):
        self.home, self.after, self.windows, self.questions, self.notices = home, 0, {}, [], []
        self.heard = ""  # how far this page has heard what is new in Home
        opened = home.ok("/api/apps/home/launch", {"target": NAME, "query": dict(start, home_origin=home.origin)})
        assert opened.get("launch_status") in (None, "launched"), f"People does not open: {one_line(opened)}"
        assert drawn(opened), f"People is not opened as an app that Home shows itself: {one_line(opened)}"
        _, self.run, self.token = drawn(opened)
        self.wait(lambda: 0 in self.windows, "a window")
        self.did({"window_shown": "wide"})
        self.wait(lambda: self.body("where") or self.body("again"), "what Home answers")

    # -- what Home's page does --------------------------------------------------------------------
    def look(self):
        news = self.home.get("/api/apps/home/events?" + urlencode({"wait_ms": 0, "cursor": self.heard}))
        if news.status == 200:  # whoever signed out hears nothing more
            told = {service for event in news.json["events"] for service in NEWS.get(event["scope"], ())}
            self.heard = news.json["cursor"]
            if told and self.windows:
                reply = self.ask("say", [{"changed": {"service": service}} for service in sorted(told)])
                assert reply.status == 200, f"Home did not tell People that something is new: {reply}"
        super().look()

    def text(self):
        """What the screen says, one line for each part and each row."""
        shown = self.windows.get(0, {"order": [], "elements": {}, "rows": {}})
        lines = []
        for name in shown["order"]:
            kind, body = next(iter(shown["elements"][name]["body"].items())) \
                if isinstance(shown["elements"][name]["body"], dict) else ("", {})
            if kind == "text":
                lines.append(said(body["spans"]))
            elif isinstance(body, dict):
                lines += [body[field] for field in SHOWN if isinstance(body.get(field), str) and body[field]]
                lines += [option["label"] for option in body.get("options", [])]
        lines += [" · ".join(filter(None, map(said, row["cells"]))) for kept in shown["rows"].values()
                  for _, row in sorted(kept["rows"].items())]
        return unmarked("\n".join(lines))

    # -- what the person does ---------------------------------------------------------------------
    def see(self, *wanted, seconds=120):
        """Wait for a screen with all of this on it. Its words."""
        def there():
            self.look()
            missing = self.missing(PEOPLE)
            if missing:
                self.did({"rows_wanted": [PEOPLE, *missing]}, lambda: self.missing(PEOPLE) == missing)
                self.look()
            text = self.text()
            # A contact row also says "Request sent." Only the status confirms this send.
            if "Request sent." in wanted and self.told() != ("good", "Request sent."):
                return False
            return all(want in text for want in wanted)
        if not self.home.until(there, seconds):
            raise NoResult(f"People never showed {wanted}: {one_line(self.text())}")
        return self.text()

    def told(self):
        """What the app says about the last press: its tone and its words."""
        status = self.windows[0]["elements"].get("told", {}).get("body", {}).get("status", {})
        return status.get("tone"), unmarked(status.get("text", ""))

    def missing(self, name):
        """Which rows of a list Home's page still has to ask for: its version, the first and how many."""
        now = self.body(name)
        if not now or not now["total"]:
            return None
        kept = self.windows[0]["rows"].get(name, {"version": None, "rows": {}})
        here = kept["rows"] if kept["version"] == now["version"] else {}
        first = next((place for place in range(now["total"]) if place not in here), None)
        return None if first is None else (now["version"], first, min(200, now["total"] - first))

    def page(self, name, *wanted):
        self.did({"page_shown": ["where", f"page.{name}"]})
        return self.see(*wanted)

    def contacts(self):
        """The list of contacts, from wherever the person is."""
        return self.page("people", "Contacts (")

    def press(self, label, *wanted):
        self.wait(lambda: label in self.buttons(), f"the button {label}")
        super().press(label)
        return self.see(*wanted)

    def buttons(self):
        """What can be pressed now, by its label."""
        elements = self.windows[0]["elements"].values() if 0 in self.windows else ()
        bodies = [it["body"]["button"] for it in elements if isinstance(it["body"], dict) and "button" in it["body"]]
        return {unmarked(body["label"]): body for body in bodies if body["enabled"]}

    def send(self, form, field, text, *wanted):
        """The person writes this in a field and sends the form that it stands in."""
        self.body(field)["value"] = text  # it stands on their own page at once, and Home tells only what is different
        self.did({"form_sent": [form, [{"id": field, "value": {"text": text}}]]})
        return self.see(*wanted)

    def rename(self, name, *wanted):
        self.page("profile", "Your Profile")
        return self.send("me", "me.name", name, *(wanted or ("Profile saved.",)))

    def own_id(self):
        """The ID that People gives this person to hand on."""
        self.page("profile", "Your ID")
        identity = self.body("me.id.copy")["copies"]
        assert re.fullmatch(IDENTITY, identity), f"People does not give the person their ID: {identity}"
        assert identity not in self.text(), "People shows the ID as a text that nobody can read"
        return identity

    def add(self, identity, *wanted):
        self.contacts()
        return self.send("add", "add.id", identity, *wanted)

    def ask(self, part, *more, **query):
        """`ask(id)` sends somebody a contact request. With more it is what Home's page asks (System.ask)."""
        if part.startswith("did:"):
            self.contacts()
            self.did({"typed": ["add.id", part]})
            self.see("If that is right, send the request.")
            return self.send("add", "add.id", part, "Request sent.")
        return super().ask(part, *more, **query)

    def row_of(self, name):
        """The contact with this name, when it is in the list."""
        self.contacts()
        self.see()
        found = [row for row in self.rows(PEOPLE) if unmarked(said(row["cells"][0])) == name]
        return found[0] if found else None

    def open(self, name, *wanted):
        row = self.row_of(name)
        assert row, f"People does not show {name}: {one_line(self.text())}"
        self.did({"row_opened": [PEOPLE, row["key"]]})
        self.wait(lambda: self.body("person.name") and unmarked(said(self.body("person.name")["spans"])) == name, name)
        return self.see(*wanted)

    def remove(self, name):
        self.open(name)
        self.press("Remove", f"Remove {name} from People?")
        self.did({"confirmed": "question"})
        self.see("Removed from People.")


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
    command = [node, str(ROOT / "scripts/people-installed-browser.mjs"), home.origin, what, other]
    env = dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"],
               SMOKE_SCREENSHOTS=os.environ.get("SMOKE_SCREENSHOTS", ""))
    number, output = None, []
    errors = Path(os.environ["V3_WORK"]) / "browser.log"
    with errors.open("w") as log, subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                                   stderr=log, text=True) as run:
        late = threading.Timer(600, run.kill)
        late.start()
        try:
            with run.stdin:
                run.stdin.write(json.dumps(person))
            for line in run.stdout:
                output.append(line)
                if what == "write" and line.strip() == "Profile open":
                    # System changes the number. Only the open desktop forwards Home's news.
                    path = "/api/apps/system/number"
                    switched = home.app(path, {"switch": {"to": "here"}})
                    assert switched.status == 200 and switched.json["on"], "System could not keep numbers here"
                    cursor = home.ok("/api/apps/home/events?wait_ms=0")["cursor"]
                    taken = home.app(path, {"take": {"digits": 8}})
                    assert taken.status == 200 and taken.json["number"], "System did not give Alice a number"
                    number = taken.json["number"]
                    news = home.ok("/api/apps/home/events?" + urlencode(dict(wait_ms=0, cursor=cursor)))
                    assert any(event["kind"] == "people.changed" and event["scope"] == "people"
                               for event in news["events"]), "Home did not announce the new number"
            run.wait()
        finally:
            late.cancel()
            if run.poll() is None:
                run.kill()
    home.passkey.count += 1000  # the browser counted on from the number it was given
    home.record(home.running, f"Home's page in a browser: {what}")
    said, error = "".join(output), errors.read_text(errors="replace")
    if "BROWSER DID NOT START" in error:
        raise Outside("tool", f"the browser for tests did not start: {one_line(error)}")
    assert run.returncode == 0 and f"PASS {name} {what}" in said, f"Home's page: {one_line(error or said, 1200)}"
    if what == "write":
        assert number and f"Profile number {number}" in said.splitlines(), "People did not show the number from System"
