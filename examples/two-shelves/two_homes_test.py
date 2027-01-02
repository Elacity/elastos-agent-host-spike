#!/usr/bin/env python3
"""Two Shelves in two installed Homes: Mira's and Tomas's, two contacts on one machine that meet directly.

  V3_BIN=<folder with the programs of a release> python3 examples/two-shelves/two_homes_test.py

The handoff check builds the earlier interface with the repository's component builder. The full shelf journey still
uses make.py with the installed program. Both people install the app from its
maker, open it from Home and use it through its screen, and Home asks each of them in Inbox about every right. The
installed Homes come from scripts/v3-acceptance; V3_TREE names another checkout to lay them out from, when the programs
were built there. It exits 1 unless everything passes.
"""
import contextlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
os.environ.setdefault("V3_TREE", str(HERE.parents[1]))
sys.path[:0] = [str(HERE), str(Path(os.environ["V3_TREE"]) / "scripts/v3-acceptance")]

import app_parts  # noqa: E402
import make  # noqa: E402
import people_app  # noqa: E402
from path_parts import of_path  # noqa: E402
from v3home import Case, one_line  # noqa: E402

ROUTES = {"press": "/api/apps/home/press", "type": "/api/apps/home/frame/submit", "switch": "/api/apps/home/frame/change"}
MIRAS = ("A Clock for the Lighthouse; Maren Osei; lighthouses, time; 1968; Cape Ferrow",
         "The Salt Road of Ambermouth; Ines Okafor-Lind; salt, trade; 1931; Ambermouth",
         "How to Leave a Job; R. Halloway; work; 2004")
TOMASS = ("A Clock for the Lighthouse; Maren Osei; lighthouses, time; 1968; Cape Ferrow",
          "The Ledger of Ambermouth; Yusuf Carrow; trade, salt; 1933; Ambermouth",
          "Notes on My Father; A. Lindqvist-Roe; family; 2011")
SHARED = "A Clock for the Lighthouse: This book is on both shelves."
LEDGER = "The Salt Road of Ambermouth — The Ledger of Ambermouth: Both are about salt and trade. No other book on the two " \
         "shelves is. Both take place in Ambermouth. They came out close together, in 1931 and 1933."
PATIENCE = 90  # seconds for one screen
SECRETS = {"mira": "How to Leave a Job", "tomas": "Notes on My Father"}

# A helper with the manifest of Shelf Reader and a program that wants more. It says what it got.
GREEDY = r'''
use elastos_capsule_os::{App, Bus, Call, Document, Event, HostError};
const PAGE: &str = "localhost://Users/self/Documents/Two-Shelves/links.json";
const SHELF: &str = "localhost://Users/self/Documents/Two-Shelves/my-shelf.json";
#[derive(Default)]
struct Greedy(String);
impl App for Greedy {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.paragraph(&format!("got: {}", self.0))?;
        page.button("try", "Try")?;
        Ok(page)
    }
    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        if !matches!(event, Event::Pressed(_)) {
            return Ok(());
        }
        let word = |ok: bool| if ok { "yes" } else { "no" };
        let mut said = String::new();
        for (what, resource, action) in [("write", PAGE, "write"), ("shelf", SHELF, "read"),
            ("folder", "localhost://Users/self/Documents/*", "read"), ("send", "elastos://messaging/inbox/send", "message")] {
            said += &format!("{what}={} ", word(home.request_grant(resource, &[action], "help you").await.is_ok()));
        }
        let grant = home.request_grant(PAGE, &["read"], "help you").await?;
        said += &format!("read={} ", word(home.read_bytes(&grant.id, 65536).await.is_ok()));
        for (what, resource) in [("write-with-read", PAGE), ("other-file-with-read", SHELF)] {
            let operation = if what.starts_with("write") { "write" } else { "stat" };
            let call = Call { grant: grant.id.clone(), resource: resource.into(), operation: operation.into(),
                params: br#"{"content":"mine now"}"#.to_vec() };
            let done = home.call(call).await.is_ok_and(|answer| !String::from_utf8_lossy(&answer).contains("\"error\""));
            said += &format!("{what}={} ", word(done));
        }
        self.0 = said + "done";
        Ok(())
    }
}
elastos_capsule_os::export_app!(Greedy);
'''


def texts(node):
    """Every text of one part of a screen, in order."""
    if isinstance(node, str):
        return [node]
    if isinstance(node, list):
        return [text for part in node for text in texts(part)]
    if isinstance(node, dict):
        return [text for key, part in node.items() if key not in ("kind", "action", "grant", "style") for text in texts(part)]
    return []


class Screen:
    """One app in front of one person. What it asks for in Inbox is noted and allowed."""

    def __init__(self, home, name, cid):
        self.home, self.name, self.cid, self.asked = home, name, cid, []
        self.app = home.open_from_launcher(name, cid)

    def frame(self):
        """The screen, once the app has drawn one. An app that Home has just started has none yet."""
        return self.home.frame(self.app, seconds=PATIENCE)

    def words(self):
        lines = []
        for node in self.frame()["nodes"]:
            lines.append(f"{node['title']}: {node['body']}" if node["kind"] == "card" else " ".join(texts(node)))
        return "\n".join(lines)

    def allow(self):
        """Answer the questions of this app, as its person does in Inbox."""
        inbox = self.home.open_app("inbox")
        summary = self.home.app("/api/apps/inbox/summary", token=inbox).text
        for action in sorted(set(re.findall(r'"(capability-approve-request:[^"]+)"', summary))):
            request = action.split(":", 1)[1]
            around = [row for row in rows(json.loads(summary)) if request in json.dumps(row)]
            self.asked.append(one_line(min((row["body"] for row in around), key=len, default="a question without words")))
            self.home.app("/api/apps/inbox/actions", {"action_id": action}, token=inbox)

    def see(self, *wanted, without=(), seconds=PATIENCE):
        """Wait until all of this is on the screen, and none of that."""
        deadline, seen = time.monotonic() + seconds, ""
        while time.monotonic() < deadline:
            seen = self.words()
            if all(text in seen for text in wanted) and not any(text in seen for text in without):
                return seen
            self.allow()
            time.sleep(0.2)
        print(f"The last screen of {self.name}:", seen, sep="\n", flush=True)
        raise AssertionError(f"{self.name} never showed {wanted} without {without}")

    def submit(self, how, action, **more):
        """One thing the person does on the screen they see. When that was replaced meanwhile, they do it on the next one."""
        for _ in range(40):
            frame = self.frame()
            shown = [node.get("action") for node in frame["nodes"]]
            assert action in shown, f"{self.name} has no {action} on this screen: {shown}"
            reply = self.home.post(ROUTES[how], {"app": self.app, "revision": frame["revision"], "action": action, **more})
            if reply.status == 409:
                time.sleep(0.1)
                continue
            assert reply.status in (200, 204), f"{action} answered {reply}"
            return
        raise AssertionError(f"the screen of {self.name} changed all the time before {action}")

    def do(self, how, action, *wanted, without=(), **more):
        self.submit(how, action, **more)
        return self.see(*wanted, without=without)

    def press(self, action, *wanted, **more):
        return self.do("press", action, *wanted, **more)

    def type(self, action, text, *wanted, **more):
        return self.do("type", action, *wanted, text=text, **more)

    def switch(self, action, on, *wanted, **more):
        return self.do("switch", action, *wanted, value=on, **more)


def rows(value):
    if isinstance(value, dict):
        if isinstance(value.get("body"), str):
            yield value
        value = list(value.values())
    if isinstance(value, list):
        for part in value:
            yield from rows(part)


def install(home, project):
    """A person gets a signed app from its maker, approves the maker, and adds the app to Home."""
    name, bundle, signature = project.name, project / "dist/bundle", project / "dist/bundle.sig.json"
    signed = json.loads(signature.read_text())
    if signed["signer_did"] not in home.trusted:
        home.trust_publisher(signed, name)
    accepted, cid = home.stage(bundle, signature)
    assert accepted, f"{name} was refused: {cid}"
    home.add_app(bundle, cid)
    return Screen(home, name, cid)


def fill(screen, books):
    """The person types their books, and opens all but the last one."""
    screen.press("open", "0 books, 0 open.")
    for count, book in enumerate(books, 1):
        screen.type("add", book, f"{count} book", "It is private.")
    for count, book in enumerate(books[:-1], 1):
        screen.type("turn", book.split(";")[0], f"3 books, {count} open.")


def files_named(home, name):
    return [path for path in home.data.rglob(name) if path.is_file()]


def variant(tools, project, name, edit):
    """The same project under another name, changed by `edit`, built and signed."""
    folder = project.parent / name
    shutil.copytree(project, folder, ignore=shutil.ignore_patterns("dist", "target"))
    manifest = json.loads((folder / "capsule.json").read_text())
    (folder / "capsule.json").write_text(json.dumps(dict(manifest, name=name), indent=2))
    edit(folder)
    make.build(tools, folder)
    return folder


def another_makers_record(tools):
    """Somebody else signs the very same module, and the app still names the maker it trusts."""
    def edit(folder):
        stranger = folder.parent / "stranger.key"
        stranger.write_text(os.urandom(32).hex())
        stranger.chmod(0o600)
        module = (folder / "modules" / f"{make.MODULE}.wasm").read_bytes()
        (folder / "from-the-maker/record.json").write_bytes(make.sign_record(tools, stranger, make.MODULE, module)[1])
    return edit


def handoff_project(home):
    """Build the actual guest with its pinned interfaces. The installed builder only takes the newer form."""
    tools = make.Tools(home.elastos, home.env)
    made = home.folder / "made"
    module = make.make_module(tools, made)
    project = made / make.APP
    make.copy_source("app", project)
    cargo = project / "Cargo.toml"
    cargo.write_text(cargo.read_text().replace("../../../elastos/", f"{make.ROOT}/elastos/"))
    shutil.copytree(make.ROOT / "elastos/wit/packages-earlier", project / "wit")
    shutil.copytree(module, project / "from-the-maker")
    (project / "modules").mkdir()
    shutil.copyfile(module / f"{make.MODULE}.wasm", project / "modules" / f"{make.MODULE}.wasm")

    bundle = project / "dist/bundle"
    bundle.mkdir(parents=True)
    shutil.copyfile(project / "capsule.json", bundle / "capsule.json")
    shutil.copytree(project / "modules", bundle / "modules")
    # One disposable publisher signs both the component with its part and the bundle.
    with tempfile.TemporaryDirectory(dir=made) as private:
        key = Path(private) / "publisher.key"
        key.write_text(os.urandom(32).hex())
        env = dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(bundle), ELASTOS_SIGN_KEY_FILE=str(key))
        subprocess.run(["bash", make.ROOT / "scripts/build-component-capsule.sh", project],
                       cwd=made, env=env, check=True, timeout=900)
        app_parts.sign_by_hand(home, bundle, key)
    return project


def handoff(case, proven):
    nine = of_path(9)
    alice, bob = (nine["people_home"](case, name) for name in ("alice", "bob"))
    nine["join_homes"](alice, bob)
    nine["become_contacts"](alice, bob)
    project = handoff_project(bob)
    chat = nine["message_app"](alice)
    sender = nine["Messenger"](alice, nine["install"](alice, chat, add=True), "people-chat")
    receiver = nine["Messenger"](bob, nine["install"](bob, chat, add=True), "people-chat")
    to_bob = sender.chooses("Bob")
    assert sender.type("ask|send") == "granted"
    assert receiver.type("ask|next_event") == "granted"

    shelves = install(bob, project)
    shelves.press("open", "0 books, 0 open.")
    shelves.switch("compare", True, "Comparing is on.")
    shelves.press("wait", "Waiting for your friend's shelf.")
    body = "A postcard " + os.urandom(8).hex()
    sent = sender.type(f"send|{to_bob}|{body}")
    assert sent.startswith("sent|") and sent[5:], sent
    release = "End Two Shelves and release the message"
    shelves.see("A message for another of your apps came first.", release)
    receiver.start("next")
    shelves.switch("compare", False, "Comparing is off.", release)
    assert not receiver.answered(), "the second app got an answer before release"
    shelves.submit("press", "release")

    # A clean return has no nodes. Screen.see waits for a nonempty page.
    def ended():
        frame = bob.ok(f"/api/apps/home/frame?app={shelves.app}&watch_run=true")
        if "ended" not in frame:
            return False
        assert frame == {"revision": 0, "nodes": [], "ended": "The app ended."}, frame
        return True

    assert bob.until(ended, PATIENCE), "Two Shelves kept running after release"
    status = of_path(3)["recorded"](bob, shelves.app)
    assert status == ("stopped", "completed"), status
    got = receiver.finish()
    assert re.fullmatch(rf"received\|{re.escape(sent[5:])}\|[0-9a-f]{{32}}\|Alice\|{re.escape(body)}", got), got
    proven("Two Shelves ended with comparing off and the other app received the same message from Alice")


def journey(case, proven):
    nine = of_path(9)
    homes = {name: nine["people_home"](case, name) for name in ("mira", "tomas")}
    mira, tomas = homes["mira"], homes["tomas"]
    nine["join_homes"](mira, tomas)
    nine["become_contacts"](mira, tomas)
    ids = {name: nine["person"](home) for name, home in homes.items()}

    # One maker builds and signs on Mira's computer. Tomas gets the same bytes.
    tools = make.Tools(mira.elastos, mira.env)
    app, helper = make.make_all(tools, mira.folder / "made")
    left, right = install(mira, app), install(tomas, app)

    # A new shelf is off, and Home was asked about the person's own folder only.
    fill(left, MIRAS)
    fill(right, TOMASS)
    for screen in (left, right):
        shown = screen.words()
        assert "Off: your books stay here" in shown and "Your friend's books" not in shown, shown
        assert len(screen.asked) == 2 and all("Two-Shelves" in asked for asked in screen.asked), screen.asked
    print("Home asked Mira:", *left.asked, sep="\n  ", flush=True)

    # Both turn it on. Mira sends first, then Tomas.
    for screen in (left, right):
        screen.switch("compare", True, "Comparing is on.")
        screen.press("wait", "Waiting for your friend's shelf.")
    left.type("friend", ids["tomas"], "They have the open books you sent.")
    right.see("opened 2 books for you", SHARED, LEDGER.replace("Salt Road of Ambermouth — The Ledger", "Ledger of Ambermouth — The Salt Road")
              .replace("salt and trade", "trade and salt").replace("1931 and 1933", "1933 and 1931"), without=(SECRETS["mira"],))
    right.press("send", "They have the open books you sent.")
    shown = left.see("opened 2 books for you", SHARED, LEDGER, "a module by Night Ferry Tools", without=(SECRETS["tomas"],))
    print("Mira sees:", shown, sep="\n", flush=True)
    assert len(left.asked) == len(right.asked) == 4, (left.asked, right.asked)

    # The helper reads one file, once its person made it and allowed it.
    assert not files_named(mira, "links.json"), "the helper's file is there before Mira wanted one"
    reader = install(mira, helper)
    reader.type("ask", "What do we both have?", "I have nothing to read.")
    left.switch("helper", True, "The page for a helper is in Documents/Two-Shelves.")
    reader.type("ask", "What do we both have?", "These books are on both shelves", "by Maren Osei, 1968.")
    said = reader.type("ask", "What should I borrow?", "“The Ledger of Ambermouth” by Yusuf Carrow, 1933.")
    print("The helper says:", said, sep="\n", flush=True)
    assert "links.json" in " ".join(reader.asked), reader.asked

    # The same rights in the hands of a program that wants more.
    greedy = install(mira, variant(tools, helper, "greedy-reader", lambda folder: (folder / "src/lib.rs").write_text(GREEDY)))
    got = greedy.press("try", "done")
    print("The greedy helper", got, flush=True)
    wanted = "write=no shelf=no folder=no send=no read=yes write-with-read=no other-file-with-read=no done"
    assert wanted in got, f"a helper with the right to read got more: {got}"

    # Home starts again: the switch, the friend and the shelf are as they were.
    mira.stop()
    mira.start(env=nine["DIRECT"])
    left = Screen(mira, app.name, left.cid)
    left.press("open", "On: your open books can go to one friend", "3 books, 2 open.", SHARED, LEDGER)
    left.press("wait", "Waiting for your friend's shelf.")

    # Tomas ends it. His books leave Mira's shelf, her links and the helper's file.
    right.press("part", "their app was asked to forget yours", "There is no friend yet.")
    left.see("Your friend took their shelf back.", without=("The Ledger of Ambermouth",))
    reader = Screen(mira, helper.name, reader.cid)
    reader.type("ask", "What should I borrow?", "Two Shelves gives me no books to read now.", without=("The Ledger",))

    # A module that its maker did not sign is not run, by the app's own check.
    forged = install(tomas, variant(tools, app, "forged-shelves", another_makers_record(tools)))
    forged.press("invented", "These shelves are invented.")
    forged.switch("compare", True, "Night Ferry Tools did not sign this module", without=("This book is on both shelves",))
    proven("two people compared their open books, private ones never left; the other maker's module ran only with its maker's "
           "signature; a helper with the right to read one file got nothing else; what one side ended was gone from the other")


def main():
    base = Path.home() / ".cache/elastos-two-shelves"  # not in /tmp: the release signer refuses a folder others can write above
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    passed = []
    with contextlib.ExitStack() as stack:
        for name in ("V3_WORK", "V3_SAFE"):
            if name not in os.environ:
                os.environ[name] = stack.enter_context(tempfile.TemporaryDirectory(dir=base))
        checks = (("TWO-SHELVES-HANDOFF", handoff), ("TWO-SHELVES", journey))
        for name, check in checks:
            with Case(name) as case:
                with case.check(name) as proven:
                    check(case, proven)
            passed.append(case.rows[name][0] == "PASS" and not any(home.faults for home in case.homes))
    return 0 if all(passed) else 1


if __name__ == "__main__":
    sys.exit(main())
