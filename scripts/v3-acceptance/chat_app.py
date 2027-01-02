"""Home's own Chat app in these tests: laid out as a release lays it out, and used through its screen, as a person does.

The screen is the larger one (`elastos:ui@0.3`). Home's page reads it with `view` and says with `say` what the person
did; this file does the same requests, so the app, its process and both of Home's processes are the installed ones.
"""
import copy
import json
import os
import re
import shutil
import subprocess
import time
from pathlib import Path
from urllib.parse import quote

import people_app
from v3home import ROOT, NoResult, NotConnected, drawn, one_line

NAME = "chat-room"
PART = 256 * 1024  # what Home's page sends of a file at once
# What Chat says when a press of Send left the words in the field.
WAITS = ("Yours waits here: press Send again.", "What stands here is not sent yet. Press Send to send it.")
CHANGED = {"why": "conflict", "said": "this has changed since you saw it"}  # as screen/input.rs says it


def lay_out(home):
    """For `home.install(edit)`: the files of the app that a release carries, built from this source, and its row."""
    source, place = ROOT / "capsules/chat-room/app", home.data / "capsules" / NAME
    if (place / "capsule.json").exists():
        if json.loads((place / "capsule.json").read_text())["execution"] == "component":
            return
        shutil.rmtree(place)  # the page of now, which the app takes the place of
    for folder in ("icons", "guest"):
        shutil.copytree(source / folder, place / folder)
    shutil.copy2(source / "capsule.json", place / "capsule.json")
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)], cwd=ROOT,
                           env=dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(place)), capture_output=True, text=True, timeout=900)
    if built.returncode:
        raise NoResult(f"Chat could not be built for this test: {built.stderr[-300:]}")
    rows = home.data / "components.json"
    manifest = json.loads(rows.read_text())
    manifest["external"][NAME] = json.loads((ROOT / "components.json").read_text())["external"][NAME]
    rows.write_text(json.dumps(manifest, sort_keys=True) + "\n")


def with_people(home):
    """The same, with the app where one person asks another to be a contact."""
    lay_out(home)
    people_app.lay_out(home)


def record(home):
    """What setup records of an app that it installs. Home opens an installed folder only with it."""
    folder, rows = (home.data / "capsules" / NAME).resolve(), home.data / "capsules/install-cids.json"
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], capture_output=True, text=True,
                           timeout=600, check=True).stdout.split()[-1]
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps(dict(known, **{str(folder): named})))


def spans(cell):
    return "".join(span["text"] for span in cell)


def why_it_ended(home):
    """The last lines of this Home's own notes that name the app."""
    notes = [line for path in home.folder.rglob("*.log") for line in path.read_text(errors="replace").splitlines()
             if " INFO " not in line and (NAME in line or "trapped" in line or "app ended" in line or "Chat could not" in line)]
    return one_line(" / ".join(notes[-6:]), 1500) or "Home's notes do not say why"


class Chat:
    """The app as one person of a Home has it in front of them, in one window."""

    def __init__(self, home, **start):
        self.home, self.window = home, 0
        self.elements, self.rows, self.after, self.last = {}, {}, 0, "opened"
        self.run, self.token = self.launch(**start)
        self.did({"window_shown": "wide"})

    def launch(self, **query):
        """Home opens Chat: which run its window shows, and the token for it."""
        reply = self.home.post("/api/apps/home/launch",
                               {"target": NAME, "query": dict(query, home_origin=self.home.origin)})
        assert reply.status == 200, f"Chat does not open: {reply}"
        opened = reply.json
        assert opened.get("launch_status") in (None, "launched"), f"Chat does not open: {one_line(opened)}"
        shown = drawn(opened)
        if not shown:
            raise NotConnected("Home opens Chat as its web page, or cannot draw the larger screen of an app yet")
        return shown[1:]

    def led_to(self, conversation):
        """People or Inbox leads to a conversation while this window is open: the desktop names its run."""
        run, _ = self.launch(conversation_id=conversation, open_run=self.run)
        assert run == self.run, "Home began another Chat, and what was written in the open one is gone"
        return self

    def ask(self, part, body=None, query=""):
        path = f"/api/apps/{NAME}/screen/{part}?run={self.run}{query}"
        return self.home.app(path, body, token=self.token)

    def did(self, what):
        """One thing the person does. `False` when Home refuses it because the screen changed: for rows, which nobody
        pressed, and for a row that says something else than the person saw. Every other refusal is a fault."""
        if "rows_wanted" not in what:
            self.last = one_line(what)
        reply = self.ask("say", [{"did": {"window": self.window, "seen": self.after, "what": what}}])
        assert reply.status == 200, f"Home does not take {one_line(what)}: {reply}"
        answer = reply.json[0]
        if "rows_wanted" in what and answer.get("refused", {}).get("why") == "conflict":
            return False
        if {"row_pressed", "row_opened"} & set(what) and answer.get("refused") == CHANGED:
            return False
        assert "refused" not in answer, f"{one_line(what)} was refused: {answer['refused']}"
        return True

    def look(self):
        """Takes what is new on the screen, and wants the rows of every list on it, as Home's page does."""
        reply = self.ask("view", query=f"&after={self.after}&now=true")
        assert reply.status == 200, f"after {self.last}: Chat's screen cannot be read: {reply}; {why_it_ended(self.home)}"
        view = reply.json
        self.after = view["revision"]
        for window in view["windows"]:
            if window["id"] != self.window:
                continue
            self.elements.update({element["id"]: element["body"] for element in window["elements"]})
            if "order" in window:
                self.elements = {id: self.elements[id] for id in window["order"]}
            for name, part in window["rows"].items():
                known = self.rows.get(name)
                if not known or known["version"] != part["version"]:
                    known = self.rows[name] = {"version": part["version"], "rows": {}, "asked": {}}
                known["rows"].update({place: row for place, row in part["rows"]})
        for name, body in list(self.elements.items()):
            if not isinstance(body, dict) or "rows" not in body:
                continue
            list_ = body["rows"]
            known = self.rows.get(name)
            if not known or known["version"] != list_["version"]:
                known = self.rows[name] = {"version": list_["version"], "rows": {}, "asked": {}}
            # As rows.js: the last ones that are not there yet, and again when the app did not bring them within 5 s.
            missing = [at for at in range(max(0, list_["total"] - 100), list_["total"]) if at not in known["rows"]]
            if missing and time.monotonic() - known["asked"].get(missing[0], -5) >= 5:
                known["asked"][missing[0]] = time.monotonic()
                self.did({"rows_wanted": [name, list_["version"], missing[0], list_["total"] - missing[0]]})
        return self

    def real(self, name):
        """The list of messages, the form and the button for files have the number of their conversation behind their name."""
        numbered = [id for id in self.elements if re.fullmatch(name + r"-\d+", id)]
        return numbered[0] if name in ("messages", "attach", "write") and numbered else name

    def list(self, name):
        """The rows of a list on the screen: (key, words, row)."""
        name = self.real(name)
        if name not in self.elements:
            return []
        rows = self.rows.get(name, {"rows": {}})["rows"]
        return [(row["key"], " | ".join(spans(cell) for cell in row["cells"]), row) for _, row in sorted(rows.items())]

    def text(self):
        """Everything that a person can read now: also what stands on the buttons and marks of a row."""
        rows = [json.dumps(row, ensure_ascii=False) for name in self.elements for _, _, row in self.list(name)]
        return json.dumps(list(self.elements.values()), ensure_ascii=False) + "\n" + "\n".join(rows)

    def words(self):
        """The words on the screen, the way a person reads them, for a test that found others."""
        found = []

        def read(part):
            if isinstance(part, dict):
                for name, value in part.items():
                    if name in ("text", "label", "title", "main_label") and isinstance(value, str) and value:
                        found.append(value)
                    else:
                        read(value)
            elif isinstance(part, list):
                for value in part:
                    read(value)
        read([body for body in self.elements.values() if not (isinstance(body, dict) and "menu" in body)])
        rows = [f"{name}: {words}" for name in self.elements for _, words, _ in self.list(name)]
        return " · ".join(found + rows)

    def see(self, *wanted, seconds=120):
        """Wait until all of this is on the screen."""
        if not self.home.until(lambda: all(want in self.look().text() for want in wanted), seconds):
            raise NoResult(f"Chat never showed {wanted}: {one_line(self.words(), 1500)}")
        return self

    def has(self, *elements, seconds=120):
        """Wait until all of these elements are on the screen."""
        if not self.home.until(lambda: self.look() and all(self.real(element) in self.elements for element in elements), seconds):
            raise NoResult(f"Chat never had {elements}, only {sorted(self.elements)}: {one_line(self.words(), 1500)}")
        return self

    def gone(self, words, seconds=60):
        if not self.home.until(lambda: words not in self.look().text(), seconds):
            raise AssertionError(f"Chat still shows {words}: {one_line(self.words(), 1500)}")

    def find(self, name, words):
        """The key of the row with these words."""
        found = []

        def there():
            found[:] = [key for key, text, _ in self.look().list(name) if words in text]
            return found
        if not self.home.until(there, 60):
            raise AssertionError(f"no {words} in {name}: {one_line(self.words(), 1500)}")
        return found[0]

    def press(self, id, *wanted):
        self.did({"pressed": id})
        return self.see(*wanted)

    def on_row(self, act, name, words, *item):
        """What the person does with the row with these words. When it changed under their hand (a message arrived just
        then) they look and do it again."""
        for _ in range(40):
            key = self.find(name, words)
            if self.did({act: [self.real(name), key, *item]}):
                return
        raise NoResult(f"{words} in {name} never stood still: {one_line(self.words(), 1500)}")

    def row(self, name, words, item, *wanted):
        self.on_row("row_pressed", name, words, item)
        return self.see(*wanted)

    def open(self, name):
        """The conversation with this name in the list."""
        self.on_row("row_opened", "chats", name)
        return self.has("text")

    def into(self, name):
        """The same for a Home that may have only this one conversation: then Chat opens it by itself, and before that says
        only for a moment that nothing is open."""
        if not self.home.until(lambda: self.look() and self.real("write") in self.elements or any(name in words for _, words, _ in self.list("chats")), 120):
            raise NoResult(f"Chat never had the conversation {name}: {one_line(self.words(), 1500)}")
        return self if self.real("write") in self.elements else self.open(name)

    def page(self, name):
        self.did({"page_shown": ["pages", name]})
        return self.look()

    def another_window(self):
        """This conversation in a window of its own."""
        before = self.windows()
        self.did({"pressed": "window"})
        if not self.home.until(lambda: self.windows() - before, 60):
            raise NoResult("Chat never opened another window")
        other = copy.copy(self)
        other.window = (self.windows() - before).pop()
        other.elements, other.rows, other.after = {}, {}, 0
        other.did({"window_shown": "medium"})
        return other.has("write")

    def windows(self):
        reply = self.ask("view", query="&after=0&now=true")
        assert reply.status == 200, f"Chat's screen cannot be read: {reply}"
        return {window["id"] for window in reply.json["windows"]}

    def attach(self, name, media_type, data):
        """A file from the device in the person's hand, as Home's page brings it."""
        self.has("write")
        button = self.real("attach")
        upload = {"window": self.window, "id": button, "name": name, "media_type": media_type, "size": len(data)}
        begun = self.ask("upload", upload)
        assert begun.status == 200, f"Home does not take the file: {begun}"
        file = begun.json["file"]
        for place in range(0, len(data), PART):
            put = self.ask("part", data[place:place + PART], query=f"&file={quote(file)}&from={place}")
            assert put.status == 200, f"Home does not take the bytes: {put}"
        given = self.ask("give", {"window": self.window, "seen": self.after, "id": button, "uploads": [file]})
        assert given.status == 200, f"Home does not give Chat the file: {given}"
        return self.see(name)

    def picture(self, words):
        """The bytes of the picture that stands in the message with these words."""
        found = []

        def there():
            rows = [row for _, _, row in self.look().list("messages") if words in json.dumps(row)]
            found[:] = [row["picture"]["own"] for row in rows if row.get("picture")]
            return found
        if not self.home.until(there, 60):
            raise NoResult(f"Chat never showed the picture {words}: {one_line(self.words(), 1500)}; {why_it_ended(self.home)}")
        reply = self.ask("picture", query=f"&own={quote(found[0])}")
        assert reply.status == 200, f"Home's page cannot get the picture: {reply}"
        return reply.body

    def may_write(self):
        form = self.look().elements.get(self.real("write")) or {}
        return form.get("form", {}).get("enabled") is True

    def write(self, words):
        """Words in the field that are not sent. Only Chat puts the sign behind them, so it has them then."""
        self.did({"typed": ["text", words]})
        self.did({"pressed": "emoji-wave"})
        return self.see(words + " \N{WAVING HAND SIGN}")

    def field(self):
        """What stands in the field for words."""
        return (self.elements.get("text") or {}).get("field", {}).get("value", "")

    def presses(self, *messages):
        """The person writes each and sends it, before the screen follows. One request, so Chat cannot draw between them."""
        form, said = self.real("write"), []
        for words in messages:
            said += [{"typed": ["text", words]}, {"form_sent": [form, [{"id": "text", "value": {"text": words}}]]}]
        self.last = one_line(said)
        reply = self.ask("say", [{"did": {"window": self.window, "seen": self.after, "what": what}} for what in said])
        assert reply.status == 200, f"Home does not take {self.last}: {reply}"
        refused = [answer["refused"] for answer in reply.json if "refused" in answer]
        assert not refused, f"{self.last} was refused: {refused}"

    def send(self, words, second=None):
        """Sends this, and with it a second message in a hurry. Each stands in the conversation once, or it is in the field and
        Chat says that it waits, and then the person presses Send again. Words in the field alone are not sent."""
        if not self.home.until(self.may_write, 120):
            raise NoResult(f"Chat never took a message: {one_line(self.words(), 1500)}")
        wanted = [words, second] if second else [words]
        there = {text: sum(text in row for _, row, _ in self.look().list("messages")) for text in wanted}
        self.presses(*wanted)

        def all_there():
            rows = [row for _, row, _ in self.look().list("messages")]
            missing = [text for text in wanted if sum(text in row for row in rows) <= there[text]]
            if missing and self.field() == missing[-1] and self.may_write() and any(said in self.words() for said in WAITS):
                self.did({"form_sent": [self.real("write"), [{"id": "text", "value": {"text": self.field()}}]]})
            return not missing
        if not self.home.until(all_there, 60):
            raise AssertionError(f"not each of {wanted} was sent, and the field has {self.field()!r}: {one_line(self.words(), 1500)}")
        rows = [row for _, row, _ in self.look().list("messages")]
        for text in wanted:
            count = sum(text in row for row in rows)
            assert count == there[text] + 1, f"{text} stands {count - there[text]} times in the conversation"
        assert not any(all(text in row for text in wanted) for row in rows if second), f"{wanted} went as one message"
        return self
