"""Home's own Library as a sealed app, in these tests: laid out as a release lays it out, and used through the screen
that Home draws and Home's own questions, as a person does. What the screen does not offer, the test cannot do.
docs/UI_V03.md is the contract of that screen."""
import copy
import http.cookiejar
import json
import os
import re
import shutil
import subprocess
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlencode

from v3home import LIMIT, ROOT, NoResult, drawn, one_line

NAME = "library"
SOURCE = ROOT / "capsules/library/sealed"
PART = 1024 * 1024
HIDDEN = r"\b([Ii]nternet|[Nn]etwork|[Cc]arrier|DID|[Pp]rovider|[Rr]untime)\b"


def lay_out(home):
    """For `home.install(edit)`, and for an update: the files of the sealed app that a release carries, built from this
    source, in the place of the page that has this name."""
    place = home.data / "capsules" / NAME
    shutil.rmtree(place, ignore_errors=True)
    shutil.copytree(SOURCE / "icons", place / "icons")
    shutil.copy2(SOURCE / "capsule.json", place / "capsule.json")
    env = dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(place))
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(SOURCE)], cwd=ROOT, env=env,
                           capture_output=True, text=True, timeout=1800)
    if built.returncode:
        raise NoResult(f"Library could not be built for this test: {built.stderr[-300:]}")


def record(home):
    """What setup records of an app that it installs. Home opens an installed folder only with it."""
    folder, rows = (home.data / "capsules" / NAME).resolve(), home.data / "capsules/install-cids.json"
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], capture_output=True, text=True,
                           timeout=600, check=True).stdout.split()[-1]
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps(dict(known, **{str(folder): named})))


def person(home, name):
    """Somebody else in this Home, in a browser of their own."""
    other = copy.copy(home)
    other.jar, other.token = http.cookiejar.CookieJar(), ""
    other.enrol(name)
    return other


def sign_in_again(home):
    """After a Home was stopped and started: the passkey, and the passphrase when its keys are locked."""
    home.jar, home.token = http.cookiejar.CookieJar(), ""
    begin = home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                    headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
    done = home.ok("/api/auth/passkey/authenticate/complete", {
        "ceremony_id": begin["ceremony_id"],
        "response": home.passkey.sign(begin["options"]["publicKey"], home.origin)}, token="")
    home.token, home.system_token = done["home_token"], done["system_token"]
    if home.ok("/api/auth/home/lock-status")["locked"]:
        home.opener = home.token, home.jar
        home.open_keys()


def raw(home, path, token, data=None):
    """Bytes as they are, to an app's own address and back: (status, bytes)."""
    request = urllib.request.Request(home.origin + path, data=data, headers={
        "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": token,
        **({"Content-Type": "application/octet-stream"} if data is not None else {})})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(home.jar))
    try:
        answer = opener.open(request, timeout=LIMIT)
    except urllib.error.HTTPError as error:
        answer = error
    with answer:
        return answer.status, answer.read()


def said(cell):
    return "".join(f"<{span['when']['at_ms']}>" if span.get("when") else span["text"] for span in cell)


class Library:
    """The app as one person has it in front of them, on a page of this width."""

    def __init__(self, home, width="wide", **start):
        self.home, self.after, self.windows = home, 0, {}
        self.questions, self.notices = [], []
        query = {"home_origin": home.origin, **start}
        opened = home.ok("/api/apps/home/launch", {"target": NAME, "query": query})
        assert opened.get("launch_status") in (None, "launched"), f"Library does not open: {one_line(opened)}"
        assert drawn(opened), f"Home does not draw Library itself: {one_line(opened)}"
        _, self.run, self.token = drawn(opened)
        self.wait(lambda: 0 in self.windows, "a window")
        self.did({"window_shown": width})
        # A list that still loads has no rows, and "nothing of somebody else's" would be true of it whatever comes.
        self.wait(lambda: self.body("files") and "Loading" not in self.body("files")["empty"], "the files")

    # -- what Home's page does ---------------------------------------------------------------------
    def ask(self, part, body=None, **query):
        return self.home.app(f"/api/apps/{NAME}/screen/{part}?" + urlencode(dict(query, run=self.run)), body,
                             token=self.token)

    def look(self):
        reply = self.ask("view", after=self.after, now="true")
        assert reply.status == 200, f"the screen of Library answered {reply}"
        view = reply.json
        self.after = view["revision"]
        self.questions = view.get("questions", self.questions)
        self.notices += [notice for notice in view.get("notices", []) if notice not in self.notices]
        known = {}
        for new in view["windows"]:
            window = known[new["id"]] = self.windows.get(
                new["id"], {"title": "", "order": [], "elements": {}, "rows": {}, "texts": {}})
            window["title"], window["order"] = new.get("title", window["title"]), new.get("order", window["order"])
            window["elements"].update({element["id"]: element for element in new["elements"]})
            window["elements"] = {name: window["elements"][name] for name in window["order"]}
            window["texts"].update({text["id"]: text["text"] for text in new.get("texts", [])})
            for name, part in new["rows"].items():
                kept = window["rows"].get(name)
                if not kept or kept["version"] != part["version"]:
                    kept = window["rows"][name] = {"version": part["version"], "rows": {}}
                kept["rows"].update({int(place): row for place, row in part["rows"]})
        self.windows = known or self.windows
        found = re.search(HIDDEN, self.text())
        assert not found, f"Library shows the word {found[0]}"

    def wait(self, sign, what, seconds=LIMIT):
        def there():
            self.look()
            return sign()
        if not self.home.until(there, seconds):
            told = self.body("said") or {"text": "nothing"}
            raise NoResult(f"Library never showed {what}. It says {told['text']!r}, and Home's page heard "
                           f"{one_line(self.notices)}: {one_line(self.text())}")

    def body(self, name, window=0):
        """What an element says, or nothing."""
        found = self.windows.get(window, {"elements": {}})["elements"].get(name)
        return next(iter(found["body"].values())) if found and isinstance(found["body"], dict) else None

    def text(self, window=0):
        shown = self.windows.get(window, {"title": "", "elements": {}, "rows": {}})
        words = [shown["title"], *(json.dumps(element["body"], ensure_ascii=False) for element in shown["elements"].values())]
        words += [" | ".join(said(cell) for cell in row["cells"]) for kept in shown["rows"].values() for row in kept["rows"].values()]
        return "\n".join(words)

    def did(self, what, window=0, still=lambda: True):
        """The person does this. When the screen changed under their hand they look and do it again, while it is `still`
        what they want."""
        for _ in range(40):
            reply = self.ask("say", [{"did": {"window": window, "seen": self.after, "what": what}}])
            assert reply.status == 200, f"{what} answered {reply}"
            answer = reply.json[0]
            if "ok" in answer:
                # Home's page goes back to the first half by itself, and Home does not tell it what it did.
                back = self.body(what["left"], window) if isinstance(what, dict) and "left" in what else None
                if back and "main_shown" in back:
                    back["main_shown"] = False
                self.rows_that_came(what, window)
                return
            assert answer["refused"]["why"] in ("conflict", "unavailable"), f"{what} was refused: {answer}"
            self.look()
            if not still():
                return
        raise NoResult(f"the screen never stood still for {what}")

    def rows_that_came(self, what, window):
        """Home keeps a press on a row until its page has asked for the rows of a list that came meanwhile. The page does
        that by itself, so this does it too."""
        how, on = next(iter(what.items())) if isinstance(what, dict) else (what, None)
        if how not in ("row_opened", "row_pressed", "dropped_on"):
            return
        name = on[2]["rows"][0] if how == "dropped_on" else on[0]
        self.look()
        now = self.body(name, window)
        if now and self.windows[window]["rows"].get(name, {}).get("version") != now["version"]:
            self.rows(name, window)

    # -- what a person sees ------------------------------------------------------------------------
    def said(self):
        return self.body("said")["text"]

    def told(self, words, seconds=LIMIT):
        self.wait(lambda: words in self.said(), words, seconds)

    def rows(self, name="files", window=0):
        """All rows of a list, asked for as a person who scrolls through it."""
        found = {}

        def whole():
            now = self.body(name, window)
            kept = self.windows[window]["rows"].get(name, {"version": None, "rows": {}})
            if found.get("version") != now["version"]:
                found.clear()
                found.update(version=now["version"], rows={})
            if kept["version"] == now["version"]:
                found["rows"].update(kept["rows"])
            missing = next((place for place in range(now["total"]) if place not in found["rows"]), None)
            if missing is None:
                return True
            # A list that came meanwhile has another version. Its rows are asked for next, and not these.
            self.did({"rows_wanted": [name, now["version"], missing, min(200, now["total"] - missing)]}, window,
                     lambda: (self.body(name, window) or {}).get("version") == now["version"])
            return False
        self.wait(whole, f"every row of {name}")
        return [found["rows"][place] for place in sorted(found["rows"])]

    def names(self, name="files", window=0):
        return [said(row["cells"][0]) for row in self.rows(name, window)]

    def row(self, title, name="files"):
        """The key of this row. Library says what it did one drawing before it has the new list, so a person who reads the
        words looks for the row until it is there."""
        found = []

        def there():
            found[:] = [row["key"] for row in self.rows(name) if said(row["cells"][0]) == title]
            return found
        assert self.home.until(there), f"{title} is not among {self.names(name)[:40]}"
        return found[0]

    def shows(self, *names):
        """Wait until the open folder holds exactly these. A folder that Library cannot show is not an empty one."""
        self.wait(lambda: self.names() == list(names) and not self.body("trouble"), f"the files {names}")

    def holds(self, *names):
        """Every name in the open folder, as soon as these are among them. Who says that something else is not there looks
        in this answer: a list that did not come has no names either."""
        found = []

        def there():
            found[:] = self.names()
            return set(names) <= set(found) and not self.body("trouble")
        assert self.home.until(there), \
            f"Library does not show {names}, only {found[:40]}: {(self.body('trouble') or {'text': 'no trouble'})['text']}"
        return found

    def shows_at_least(self, many):
        """Wait until the open folder holds so many."""
        self.wait(lambda: self.body("files")["total"] >= many, f"at least {many} files")

    # -- what a person does ------------------------------------------------------------------------
    def press(self, name, window=0):
        elements = self.windows[window]["elements"].values()
        buttons = [it["id"] for it in elements if "button" in it["body"] and it["body"]["button"]["enabled"]]
        items = [item["id"] for it in elements if "menu" in it["body"] for item in it["body"]["menu"]["items"] if item["enabled"]]
        assert name in buttons + items, f"there is nothing named {name} to press: {buttons + items}"
        self.did({"pressed": name}, window)

    def go(self, place):
        self.did({"rows_chosen": ["places", [self.row(place, "places")]]})
        self.wait(lambda: self.windows[0]["title"] == place and "Loading" not in self.body("files")["empty"], place)

    def open(self, title):
        self.did({"row_opened": ["files", self.row(title)]})

    def act(self, item, *titles):
        """Choose these and take this item of their menu."""
        keys = [self.row(title) for title in titles]
        self.did({"rows_chosen": ["files", keys]})
        self.wait(lambda: item in [it["id"] for it in self.body("item-menu")["items"]], f"{item} in the menu")
        self.did({"row_pressed": ["files", keys[0], item]})

    def drop(self, titles, name, onto):
        keys = [self.row(title) for title in titles]
        self.did({"dropped_on": [name, self.row(onto, name), {"rows": ["files", keys]}]})

    def write_name(self, name):
        self.wait(lambda: self.body("d-name"), "the field for a name")
        self.did({"form_sent": ["d-form", [{"id": "d-name", "value": {"text": name}}]]})

    def upload(self, *files, onto=None):
        """Files of the person's device, in parts as Home's page sends them."""
        target, given = "files" if onto else "upload", []
        for name, data in files:
            begun = self.ask("upload", {"window": 0, "id": target, "name": name, "media_type": "", "size": len(data)})
            assert begun.status == 200, f"{name} cannot begin: {begun}"
            file = begun.json["file"]
            for start in range(0, len(data), PART):
                query = urlencode({"run": self.run, "file": file, "from": start})
                status, _ = raw(self.home, f"/api/apps/{NAME}/screen/part?{query}", self.token, data[start:start + PART])
                assert status == 200, f"a part of {name} answered {status}"
            given.append(file)
        reply = self.ask("give", {"window": 0, "seen": self.after, "id": target, "row": self.row(onto) if onto else None, "uploads": given})
        assert reply.status == 200, f"Home does not hand the files over: {reply}"

    def downloaded(self, name):
        """The bytes that the person's browser saves under this name."""
        found = []

        def there():
            found[:] = [it["download"] for it in self.notices if it.get("download", {}).get("name") == name]
            return bool(found)
        self.wait(there, f"the download of {name}")
        file, data = found[-1], b""
        self.notices = [it for it in self.notices if it.get("download") != file]
        while len(data) < file["size"]:
            query = urlencode({"run": self.run, "save": file["save"], "from": len(data)})
            status, part = raw(self.home, f"/api/apps/{NAME}/screen/download?{query}", self.token)
            assert status == 200 and part, f"a part of {name} answered {status}"
            data += part
        self.ask("download", save=file["save"], **{"from": len(data)})  # the page tells that it has the whole
        return data

    def question(self):
        self.wait(lambda: self.questions, "a question of Home")
        return self.questions[0]

    def answer(self, yes, *words):
        """The person reads Home's own question and answers it."""
        question = self.question()
        for word in words:
            assert word in json.dumps(question, ensure_ascii=False), f"Home asks without {word!r}: {one_line(question)}"
        body = {"question": {"number": question["number"], **({"consent": {}} if yes else {})}}
        reply = self.ask("answer", body)
        assert reply.status == 200, f"the answer to Home's question answered {reply}"
        self.wait(lambda: question not in self.questions, "the end of the question")
