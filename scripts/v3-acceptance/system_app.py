"""Home's own System as a sealed app, in these tests: laid out as a release lays it out, and used through the screen that
Home draws, as a person does. What the screen does not offer, the test cannot do. docs/UI_V03.md is the contract."""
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

NAME = "system"
SOURCE = ROOT / "capsules/system"
PROGRAM = "system.component.wasm"
PART = 1024 * 1024
HIDDEN = r"\b([Ii]nternet|[Nn]etwork|[Cc]arrier|DID)\b"


def lay_out(home):
    """For `home.install(edit)`: the files of the sealed app that a release carries, built from this source."""
    place = home.data / "capsules" / NAME
    shutil.rmtree(place, ignore_errors=True)
    shutil.copytree(SOURCE / "icons", place / "icons")
    shutil.copy2(SOURCE / "capsule.json", place / "capsule.json")
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(SOURCE)], cwd=ROOT,
                           env=dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(place)), capture_output=True, text=True,
                           timeout=1800)
    if built.returncode:
        raise NoResult(f"System could not be built for this test: {built.stderr[-300:]}")


def record(home):
    """What setup records of an app that it installs. Home opens an installed folder only with it."""
    folder, rows = (home.data / "capsules" / NAME).resolve(), home.data / "capsules/install-cids.json"
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], capture_output=True, text=True,
                           timeout=600, check=True).stdout.split()[-1]
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps(dict(known, **{str(folder): named})))


def raw(home, path, token, data):
    request = urllib.request.Request(home.origin + path, data=data, headers={
        "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": token,
        "Content-Type": "application/octet-stream"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(home.jar))
    try:
        answer = opener.open(request, timeout=LIMIT)
    except urllib.error.HTTPError as error:
        answer = error
    with answer:
        return answer.status


def launch(home, **query):
    """What Home answers when a person opens System."""
    reply = home.post("/api/apps/home/launch", {"target": NAME, "query": {"home_origin": home.origin, **query}})
    assert reply.status == 200, f"System does not open: {reply}"
    return reply.json


def said(cell):
    return "".join(span["text"] for span in cell)


# What a person sets shows at once on their own page. Home keeps its copy the same way and tells the page of what is
# different from that (`follow` in elastos-frame-rules), so a reader that waits for Home to say it waits for ever.
SETS = {"toggled": ("toggle", "on"), "chosen": ("choice", "chosen"), "slid": ("slider", "value"), "typed": ("field", "value")}


def follow(elements, what):
    for how, (kind, field) in SETS.items():
        if isinstance(what, dict) and how in what:
            name, value = what[how]
            body = elements.get(name, {}).get("body", {})
            if kind in body:
                body[kind][field] = value


class System:
    """The app as one person has it in front of them, on a page of this width. People (people_app.py) is used the same way."""
    app, title = NAME, "System"

    def __init__(self, home, width="wide", **start):
        self.home, self.after, self.windows, self.questions, self.notices = home, 0, {}, [], []
        opened = launch(home, view="app", **start)
        assert drawn(opened), f"Home does not draw the System app: {one_line(opened)}"
        _, self.run, self.token = drawn(opened)
        self.wait(lambda: 0 in self.windows, "a window")
        self.did({"window_shown": width})
        self.settled()

    def ask(self, part, body=None, **query):
        return self.home.app(f"/api/apps/{self.app}/screen/{part}?" + urlencode(dict(query, run=self.run)), body,
                             token=self.token)

    def look(self):
        reply = self.ask("view", after=self.after, now="true")
        assert reply.status == 200, f"the screen of {self.title} answered {reply}"
        view = reply.json
        self.after = view["revision"]
        self.questions = view.get("questions", self.questions)
        self.notices += [notice for notice in view.get("notices", []) if notice not in self.notices]
        known = {}
        for new in view["windows"]:
            window = known[new["id"]] = self.windows.get(new["id"], {"title": "", "order": [], "elements": {}, "rows": {}})
            window["title"], window["order"] = new.get("title", window["title"]), new.get("order", window["order"])
            window["elements"].update({element["id"]: element for element in new["elements"]})
            window["elements"] = {name: window["elements"][name] for name in window["order"]}
            for name, part in new["rows"].items():
                kept = window["rows"].get(name)
                if not kept or kept["version"] != part["version"]:
                    kept = window["rows"][name] = {"version": part["version"], "rows": {}}
                kept["rows"].update({int(place): row for place, row in part["rows"]})
        self.windows = known or self.windows
        found = re.search(HIDDEN, self.text())
        assert not found, f"{self.title} shows the word {found[0]}"

    def wait(self, sign, what, seconds=LIMIT):
        def there():
            self.look()
            return sign()
        if not self.home.until(there, seconds):
            raise NoResult(f"{self.title} never showed {what}: {one_line(self.text())}")

    def settled(self):
        self.wait(lambda: self.windows[0]["elements"] and "One moment" not in self.text(), "what Home answers")

    def body(self, name):
        found = self.windows[0]["elements"].get(name)
        return next(iter(found["body"].values())) if found and isinstance(found["body"], dict) else None

    def text(self):
        shown = self.windows.get(0, {"title": "", "elements": {}, "rows": {}})
        words = [shown["title"], *(json.dumps(it["body"], ensure_ascii=False) for it in shown["elements"].values())]
        words += [" | ".join(said(cell) for cell in row["cells"]) for kept in shown["rows"].values()
                  for row in kept["rows"].values()]
        return "\n".join(words)

    def did(self, what, still=lambda: True):
        """The person does this. When the screen changed under their hand they look and do it again, while it is `still`
        what they want."""
        for _ in range(40):
            reply = self.ask("say", [{"did": {"window": 0, "seen": self.after, "what": what}}])
            assert reply.status == 200, f"{what} answered {reply}"
            answer = reply.json[0]
            if "ok" in answer:
                follow(self.windows.get(0, {"elements": {}})["elements"], what)
                return
            assert answer["refused"]["why"] in ("conflict", "unavailable"), f"{what} was refused: {answer}"
            self.look()
            if not still():
                return
            self.not_grey(what)
        raise NoResult(f"the screen never stood still for {what}")

    def not_grey(self, what):
        """What a person sets is grey while Home still saves what they set before. They wait until it is not."""
        name = next((what[how][0] for how in SETS if isinstance(what, dict) and how in what), None)
        if name and (self.body(name) or {}).get("enabled") is False:
            self.wait(lambda: (self.body(name) or {}).get("enabled") is not False, f"{name} ready to be set")

    def rows(self, name):
        """All rows of a list, asked for as a person who scrolls through it."""
        found = {}

        def whole():
            now = self.body(name)
            if not now:
                return False
            if found.get("version") != now["version"]:
                found.clear()
                found.update(version=now["version"], rows={})
            kept = self.windows[0]["rows"].get(name, {"version": None, "rows": {}})
            if kept["version"] == now["version"]:
                found["rows"].update(kept["rows"])
            missing = next((place for place in range(now["total"]) if place not in found["rows"]), None)
            if missing is None:
                return True
            # Another list may have come in the meantime. Then its rows are asked for next.
            self.did({"rows_wanted": [name, now["version"], missing, min(200, now["total"] - missing)]},
                     lambda: (self.body(name) or {}).get("version") == now["version"])
            return False
        self.wait(whole, f"every row of {name}")
        return [found["rows"][place] for place in sorted(found["rows"])]

    def go(self, section):
        """Choose a section by what it is called."""
        keys = [row["key"] for row in self.rows("sections") if said(row["cells"][0]) == section]
        assert keys, f"System has no section {section!r}"
        self.did({"rows_chosen": ["sections", keys]})
        self.wait(lambda: self.body("title") and said(self.body("title")["spans"]) == section, section)
        self.settled()

    def press(self, label):
        elements = self.windows[0]["elements"]
        found = [name for name, it in elements.items()
                 if "button" in it["body"] and it["body"]["button"]["label"] == label and it["body"]["button"]["enabled"]]
        assert found, f"there is no {label!r} to press"
        self.did({"pressed": found[0]})

    def choose(self, name, key):
        self.did({"chosen": [name, [key]]})

    def switch(self, name, on):
        self.did({"toggled": [name, on]})

    def give_picture(self, name, kind, data):
        """A file of the person's device, in parts as Home's page sends it."""
        # The button is grey while System still saves what the person changed before.
        self.wait(lambda: (self.body("picture") or {}).get("enabled"), "the button for a picture of one's own ready for a press")
        begun = self.ask("upload", {"window": 0, "id": "picture", "name": name, "media_type": kind, "size": len(data)})
        assert begun.status == 200, f"{name} cannot begin: {begun}"
        file = begun.json["file"]
        for start in range(0, len(data), PART):
            query = urlencode({"run": self.run, "file": file, "from": start})
            status = raw(self.home, f"/api/apps/{self.app}/screen/part?{query}", self.token, data[start:start + PART])
            assert status == 200, f"a part of {name} answered {status}"
        reply = self.ask("give", {"window": 0, "seen": self.after, "id": "picture", "row": None, "uploads": [file]})
        assert reply.status == 200, f"Home does not hand the picture over: {reply}"

    def shown_picture(self, element):
        """The bytes that Home's page gets for a picture of this screen, which Home itself has."""
        name = self.body(element)["source"]["home"]
        query = urlencode({"home": name, "run": self.run})
        return self.home.app(f"/api/apps/{self.app}/screen/picture?{query}", token=self.token).body

    def answer(self, yes, consent=None):
        """The person reads Home's own question and answers it, with their passkey where Home asks for it."""
        self.wait(lambda: self.questions, "a question of Home")
        question = self.questions[0]
        step = question.get("passkey")
        if yes and step and consent is None:
            consent = {"step_up_token": self.home.step_up(step["operation"], step["request"], app_token=self.token)}
        body = {"question": {"number": question["number"], **({"consent": consent or {}} if yes else {})}}
        reply = self.ask("answer", body)
        assert reply.status == 200, f"the answer to Home's question answered {reply}"
        self.wait(lambda: question not in self.questions, "the end of the question")
        return question
