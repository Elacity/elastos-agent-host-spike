"""Home's own Inbox app in these tests: laid out as a release lays it out, and used through its screen and Home's own
questions, as a person does. Nothing here speaks to Inbox's own functions: what the screen does not offer, the test
cannot do."""
import json
import os
import shutil
import subprocess
import time
from pathlib import Path
from urllib.parse import urlencode

from app_interfaces import CORE_AND_SCREEN
from v3home import ROOT, NoResult, drawn, edit_manifest, one_line, unmarked

NAME = "inbox"
SOURCE = ROOT / "capsules/inbox/sealed"

# An app that asks for two rights as soon as it opens, one after the other, and shows the answers. When nobody answered in
# the time of one call it says so, goes on, and asks for the same again a little later.
ASKS = CORE_AND_SCREEN + '''use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Span};
use exports::elastos::core::lifecycle::Event;
struct Capsule;
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut said = String::new();
        for folder in ["Documents", "Pictures"] {
            let place = format!("localhost://Users/self/{folder}/*");
            let asked = loop {
                let asked = elastos::core::handles::request(place.clone(), vec!["read".to_string()], "look".to_string()).await;
                if !matches!(asked, Err(BusError::Timeout(_))) { break asked; }
                said += &format!("{folder} waits. ");
                elastos::ui::ui::present(vec![Block::Paragraph(vec![Span::Plain(said.clone())])]).await?;
                elastos::core::clock::sleep_until_ms(elastos::core::clock::now_ms() + 3_000).await;
            };
            said += &match &asked { Ok(_) => format!("{folder} allowed. "), Err(_) => format!("{folder} refused. ") };
            elastos::ui::ui::present(vec![Block::Paragraph(vec![Span::Plain(said.clone())])]).await?;
        }
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def lay_out(home):
    """For `home.install(edit)`: the files of the app that a release carries, built from this source, in the place of
    the page that has this name."""
    place = home.data / "capsules" / NAME
    shutil.rmtree(place, ignore_errors=True)
    shutil.copytree(SOURCE / "icons", place / "icons")
    shutil.copy2(SOURCE / "capsule.json", place / "capsule.json")
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(SOURCE)], cwd=ROOT,
                           env=dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(place)), capture_output=True, text=True, timeout=1200)
    if built.returncode:
        raise NoResult(f"Inbox could not be built for this test: {built.stderr[-300:]}")


def record(home):
    """What setup records of an app that it installs. Home opens an installed folder only with it."""
    folder, rows = (home.data / "capsules" / NAME).resolve(), home.data / "capsules/install-cids.json"
    named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], capture_output=True, text=True,
                           timeout=600, check=True).stdout.split()[-1]
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    rows.write_text(json.dumps(dict(known, **{str(folder): named})))


def an_app_that_asks(home):
    """The project of ASKS, built on this Home: its bundle lies in dist/bundle."""
    home.run("capsule", "init", "asks-files")
    project = home.folder / "asks-files"
    (project / "src/lib.rs").write_text(ASKS)
    edit_manifest(project, asks=[{"resource": f"localhost://Users/self/{folder}/*", "actions": ["read"]}
                                 for folder in ("Documents", "Pictures")])
    home.build_app(project)
    return project


def answers_last(home):
    """The owner chooses in System that an answer to an app lasts until they take it back."""
    system, change = home.open_app("system"), {"lasts": "until_taken_back"}
    proof = home.step_up("system.answers.last", change, app_token=system)
    kept = home.app("/api/apps/system/rights/lasts", dict(change, step_up_token=proof), token=system)
    assert kept.status == 200, f"Home did not keep the owner's choice: {kept}"


def said(spans):
    return unmarked("".join(f"<{span['when']['at_ms']}>" if span.get("when") else span["text"] for span in spans))


def words(body):
    """What one element says."""
    kind, it = next(iter(body.items())) if isinstance(body, dict) else (body, {})
    if kind == "text":
        return said(it["spans"])
    if kind == "choice":
        return " ".join(option["label"] for option in it["options"])
    place = {"status": "text", "button": "label", "badge": "label"}.get(kind)
    return unmarked(it[place]) if place else ""


class Inbox:
    """The app as one person of a Home has it in front of them, on a page of this width."""

    def __init__(self, home, width="wide", **start):
        self.home, self.after, self.order, self.elements, self.rows, self.questions = home, 0, [], {}, {}, []
        self.leaves = False  # the app asked Home's page to close its window
        self.heard, self.width = "", width  # how far this page has heard what is new in Home
        query = {"home_origin": home.origin, **({"start": json.dumps(start)} if start else {})}
        opened = home.ok("/api/apps/home/launch", {"target": NAME, "query": query})
        assert opened.get("launch_status") in (None, "launched"), f"Inbox does not open: {one_line(opened)}"
        assert drawn(opened), f"Home does not draw Inbox itself: {one_line(opened)}"
        _, self.run, self.token = drawn(opened)
        self.see()
        self.say({"window_shown": width})

    # -- what Home's page does --------------------------------------------------------------------
    def ask(self, part, body=None, **query):
        """The page that Home draws this app on holds the launch of this one app, and nothing else."""
        return self.home.app(f"/api/apps/{NAME}/screen/{part}?" + urlencode(dict(query, run=self.run)), body,
                             token=self.token)

    def listen(self):
        """Home's page hears what is new in Home, and tells the app when that is something of its service."""
        news = self.home.ok("/api/apps/home/events?" + urlencode({"wait_ms": 0, "cursor": self.heard}))
        self.heard = news["cursor"]
        if any(event["scope"] == "inbox" for event in news["events"]):
            reply = self.ask("say", [{"changed": {"service": NAME}}])
            assert reply.status == 200, f"Home did not tell Inbox that something is new: {reply}"

    def look(self):
        """What is new on the screen, kept with what was there."""
        self.listen()
        reply = self.ask("view", after=self.after, now="true")
        assert reply.status == 200, f"the screen of Inbox answered {reply}"
        view = reply.json
        self.after = view["revision"]
        self.questions = view.get("questions", self.questions)
        self.leaves |= any(notice.get("close") for notice in view.get("notices", []))
        for window in view["windows"]:
            if window["id"] != 0:
                continue
            if not window["shown"]:  # another page of this run was hidden, and this one is still seen
                self.say({"window_shown": self.width})
            for element in window["elements"]:
                self.elements[element["id"]] = element
            if "order" in window:
                self.order = window["order"]
                self.elements = {name: self.elements[name] for name in self.order}
            for name, part in window["rows"].items():
                known = self.rows.setdefault(name, {"version": part["version"], "rows": {}})
                if known["version"] != part["version"]:
                    known.update(version=part["version"], rows={})
                known["rows"].update({int(place): row for place, row in part["rows"]})

    def say(self, what):
        reply = self.ask("say", [{"did": {"window": 0, "seen": self.after, "what": what}}])
        assert reply.status == 200, f"{what} answered {reply}"
        return reply.json[0]

    def see(self, *wanted, seconds=120):
        """Wait for a screen with all of this on it. Its words."""
        def there():
            self.look()
            text = self.text()
            return self.order and all(want in text for want in wanted)
        if not self.home.until(there, seconds):
            raise NoResult(f"Inbox never showed {wanted}: {one_line(self.text())}")
        return self.text()

    def text(self):
        return "\n".join(words(self.elements[name]["body"]) for name in self.order if name in self.elements)

    # -- what the person does ---------------------------------------------------------------------
    def close(self):
        """The person closes the window. Home ends the app, and the next opening starts it anew."""
        self.say("window_closed")
        if not self.home.until(lambda: self.ask("view", after=self.after, now="true").status == 410, 60):
            raise AssertionError("Inbox goes on after its window was closed")

    def shows_request(self, wanted):
        """On a phone the list and the request take turns. Whose turn it is for a page that comes now: Home tells the page
        nothing about the steps that the page makes itself."""
        def there():
            self.after = 0
            self.look()
            return self.elements["panes"]["body"]["split"]["main_shown"] is wanted
        return bool(self.home.until(there, 30))

    def list(self):
        return self.elements["requests"]["body"]["rows"]

    def row(self, title, seconds=120):
        """The row with exactly this title, once Home has asked the app for the rows of the whole list."""
        found = []

        def there():
            self.look()
            if "requests" not in self.elements:
                return False
            known, now = self.rows.get("requests", {"version": None, "rows": {}}), self.list()
            here = known["rows"] if known["version"] == now["version"] else {}
            found[:] = [row for row in here.values() if title == said(row["cells"][0])]
            missing = [place for place in range(now["total"]) if place not in here]
            if not found and missing:
                self.say({"rows_wanted": ["requests", now["version"], missing[0], min(200, now["total"] - missing[0])]})
            return bool(found)
        if not self.home.until(there, seconds):
            raise NoResult(f"Inbox has no row {title!r}: {one_line(self.text())}")
        return found[0]

    def rows_with(self, title):
        """The rows with this title among all that Home has asked for."""
        return [row for row in self.rows["requests"]["rows"].values() if title in said(row["cells"][0])]

    def open(self, title, *wanted):
        """The person opens this row. When the list has a new version at that moment, Home keeps the press until its page
        has asked for the new rows, and lets it go when the row is another one by then. The person presses again."""
        for _ in range(20):
            row = self.row(title)
            place = next(at for at, one in self.rows["requests"]["rows"].items() if one is row)
            answer = self.say({"row_opened": ["requests", row["key"]]})
            if "ok" not in answer:
                continue
            asked, again = {}, []

            def there():
                self.look()
                text = self.text()
                if self.order and all(want in text for want in (title, *wanted)):
                    return True
                now, here = self.list(), self.rows["requests"]
                if not now["total"] or here["version"] == now["version"] and here["rows"]:
                    if row not in here["rows"].values() or not now["total"]:
                        again.append(True)
                elif time.monotonic() - asked.get(now["version"], -5) >= 5:
                    asked[now["version"]] = time.monotonic()
                    first = min(place, now["total"] - 1)
                    self.say({"rows_wanted": ["requests", now["version"], first, min(200, now["total"] - first)]})
                return bool(again)
            if not self.home.until(there, 120):
                raise NoResult(f"Inbox never showed {(title, *wanted)}: {one_line(self.text())}")
            if not again:
                return self.text()
        raise NoResult(f"the list changed all the time before {title!r} opened")

    def press(self, label):
        """The person presses this button, on the screen they see. When the app has just replaced it, they press it on
        the newer one."""
        for _ in range(20):
            # A person reads first: what just came under their hand by itself takes no press for a moment.
            self.home.until(lambda: False, 0.8)
            self.look()
            found = [name for name in self.order if unmarked(self.elements[name]["body"].get("button", {}).get("label", "")) == label
                     and self.elements[name]["body"]["button"]["enabled"]]
            if found and "ok" in self.say({"pressed": found[0]}):
                return
        raise AssertionError(f"Inbox has no button {label!r}: {one_line(self.text())}")

    def question(self, seconds=120):
        """Home's own question, as Home's page shows it."""
        def asked():
            self.look()
            return self.questions
        if not self.home.until(asked, seconds):
            raise NoResult(f"Home never asked: {one_line(self.text())}")
        return self.questions[0]

    def answer(self, question, yes):
        """The person's answer to Home. A yes brings what the passkey gave, when the question has that step."""
        consent = None
        if yes:
            step, consent = question.get("passkey"), {}
            if step:
                proof = self.home.step_up(step["operation"], step["request"], app_token=self.token)
                consent = {"step_up_token": proof}
        reply = self.ask("answer", {"question": {"number": question["number"], "consent": consent}})
        assert reply.status == 200, f"the answer to Home's question answered {reply}"
        self.questions = []

    def yes(self, title, label, *wanted):
        """The person opens this request, says yes in the app, reads Home's question and says yes there."""
        self.open(title)
        self.press(label)
        question = self.question()
        assert question["yes"] == label, f"Home asks {question['yes']!r} and not {label!r}"
        self.answer(question, True)
        return question, self.see(*wanted)
