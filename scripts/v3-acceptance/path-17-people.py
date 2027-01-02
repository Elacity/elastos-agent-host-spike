"""Path 17: contacts, messages and requests as closed apps (APP-2).

APP-2 is about three of Home's own apps: People, Chat and Inbox. They were web pages, and are apps that run apart, as
every other app does, and that ask Home for what they show. APP-2 takes a request, its yes and the first messages through
the screens of all three; while a release still brings one as a page, it says which. What is proven for People alone has
a result of its own, APP-2/PEOPLE. All Homes here have the three as a release packs them.
"""
import json
import os
import re
import time

import people_app
import release_apps
import system_app
from chat_app import Chat
from inbox_app import Inbox
from app_interfaces import CORE_AND_SCREEN, refused_ask
from app_workers import lasting
import v3home
from people_app import People, connected, in_browser, rows, words
from two_homes import DIRECT, fixed_home, join_homes
from v3home import Case, NoResult, NotConnected, confined, edit_manifest, unmarked

THREE = (people_app.NAME, "chat-room", "inbox")
v3home.PAGES = tuple(name for name in v3home.PAGES if name not in THREE)  # the release's own archives bring these
NOBODY = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"  # an ID that no Home here has
TECHNICAL = r"\b(Internet|internet|[Nn]etwork|[Cc]arrier|DID)\b"

# Somebody else's app, which asks for the same right as People.
ASKS = CORE_AND_SCREEN + '''use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Span};
use exports::elastos::core::lifecycle::Event;
struct Capsule;
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let everything = "localhost://people/app/*".to_string();
        let asked = elastos::core::handles::request(everything, vec!["read".to_string()], "look".to_string()).await;
        // A call needs a right, so without one there is nothing to call with.
        let said = match asked {
            Err(why) => format!("refused {why:?} then nothing"),
            Ok(grant) => match elastos::core::providers::invoke(InvokeRequest {
                on: &grant, resource: "localhost://people/app/summary".to_string(), operation: "summary".to_string(),
                params: b"{}".to_vec() }, None).await { Ok(_) => "granted then answered", Err(_) => "granted then nothing" }.to_string(),
        };
        elastos::ui::ui::present(vec![Block::Paragraph(vec![Span::Plain(said)])]).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def people_home(case, name):
    home = fixed_home(case, name, lambda h: release_apps.install(h, THREE))
    release_apps.record(home)
    for app in THREE:
        folder = home.data / "capsules" / app
        card = json.loads((folder / "capsule.json").read_text())
        assert card["execution"] == "component" and not (folder / "browser").exists(), f"{app} has a web page"
    return home


def the_page_is_gone(home):
    """An old bookmark, with the icon that Home still shows."""
    for path in ("/apps/people/", "/apps/people/index.html", "/apps/people/people.js"):
        reply = home.get(path)
        assert reply.status == 404 and "web_projection_removed: people" in reply.text, f"{path} answered {reply}"
    for size in (32, 64, 128, 256):
        icon = home.get(f"/apps/people/icons/icon-{size}.png")
        assert icon.status == 200 and icon.body.startswith(b"\x89PNG"), f"the icon of People answered {icon.status}"
    tile = [row for row in home.ok("/api/apps/home/summary")["targets"] if row["target"] == people_app.NAME]
    assert len(tile) == 1 and tile[0]["attach_kind"] in ("component", "screen"), f"Home's launcher shows People as {tile}"


def plain(text):
    """A screen has no technical word, no address of a device and nobody's ID, which only a machine can read."""
    found = re.search(rf"{TECHNICAL}|did:key:\S+", text)
    assert not found, f"People shows {found[0]}"


def nobody_was_asked(home):
    """Opening People is enough: no request for a right waits in Inbox."""
    inbox = home.app("/api/apps/inbox/summary", token=home.open_app("inbox"))
    assert inbox.status == 200, f"Inbox does not open: {inbox}"
    assert "capability-approve-request:" not in inbox.text, "Home asked the person whether People may show their contacts"


def another_app_gets_nothing(home):
    home.run("capsule", "init", "asks-people")
    project = home.folder / "asks-people"
    (project / "src/lib.rs").write_text(ASKS)
    resource = "localhost://people/app/*"
    edit_manifest(project, asks=[{"resource": resource, "actions": ["read"]}])
    code, _, err = home.command("capsule", "build", project, timeout=1200)
    if code:  # refused before it is an app is refused too
        refused_ask(err, resource)
        return
    accepted, cid = home.install_app(project / "dist/bundle", "asks-people")
    if not accepted:
        refused_ask(cid, resource)
        return
    opened = home.launch(cid)
    assert opened.status == 200, f"the app does not start: {opened}"
    said = words(home.frame(opened.json["id"], "then")["nodes"][0])
    assert said.startswith("refused") and said.endswith("then nothing"), f"another app got to the contacts: {said}"
    nobody_was_asked(home)


def profile(home, people):
    """The person changes their name in People, and Home shows it."""
    name = "Alice " + os.urandom(3).hex()
    shown = lambda: home.ok("/api/apps/home/summary")["identity"]["profile"]["display_name"]
    people.rename(name)
    assert home.until(lambda: shown() == name, 60), "Home does not show the new name"
    people.wait(lambda: people.body("me.name")["value"] == name, "the new name in its field")
    text = people.rename("x" * 200, "Choose another name")
    assert "Profile saved." not in text and shown() == name, f"a name that is too long was saved: {text}"
    # Read the whole screen from Home. The local copy already contains the submitted text.
    view = people.ask("view", after=0, now="true")
    assert view.status == 200, "Home did not return the refused form"
    names = [item["body"]["field"]["value"] for window in view.json["windows"] if window["id"] == 0
             for item in window["elements"] if item["id"] == "me.name"]
    assert names == ["x" * 200], "the refused name is gone from Home's screen"
    # They write a shorter one, and nothing of the long one stays.
    text = people.rename(name)
    assert people.body("me.name")["value"] == name and "xxx" not in text, \
        f"a name that was refused stands there after another one was saved: {text}"
    assert shown() == name, "Home has another name now"
    plain(text)
    return name


def refused_ids(alice, own):
    alice.add(own, "That's your own ID.")
    alice.add("somebody", "That isn't a person's ID.")
    plain(alice.text())


def contact(alice, bob, name):
    """Alice adds Bob by his ID, Bob accepts, and both see each other. Alice opens Chat with him from People."""
    mine, his = People(alice), People(bob)
    refused_ids(mine, mine.own_id())
    # A press of nobody: an ID from a link is shown, and sent only when the person says so.
    link_id = his.own_id()
    link = People(alice, did=link_id)
    link.see(f"Their ID ends in {link_id[-6:]}.", "If that is right, send the request.")
    assert not rows(alice), "People sent a request before the person said so"
    link.send("add", "add.id", link_id, "Request sent.")
    waiting = [row["relationship"] for row in rows(alice)]
    assert waiting == ["requested"], f"Home holds {waiting} instead of one request"
    # Another ID in the field is somebody whom nobody has asked. What was said about the first one goes at once.
    link.did({"typed": ["add.id", NOBODY]})
    link.see("Your Home does not know this person yet.")
    assert link.told()[1] != "Request sent.", "People says that a request went to somebody whom nobody asked"
    his.see("wants to be your contact.", seconds=600)
    his.see(name)
    in_browser(bob, "Bob", "accept", name)
    for home in (alice, bob):
        if not home.until(lambda: connected(home)):
            raise NoResult("the two people never became contacts")
    # Nobody presses anything: the open app hears of it.
    mine.see("Contacts (1)", "Bob")
    his.see("Contacts (1)", name)
    mine.open("Bob")
    assert {"Message", "Remove", "Block", "Copy their ID"} <= set(mine.buttons()), \
        f"People offers not everything for Bob: {sorted(mine.buttons())}"
    row, = connected(alice)
    assert row["can_message"] and mine.row_of("Bob")["key"] == row["contact_id"], "People shows another contact than Home"
    in_browser(alice, "Alice", "write", "Bob")


def blocks(alice, bob):
    """Alice blocks Bob, whose request does not reach her any more, and ends it. It is new in this version of People."""
    mine = People(alice)
    mine.open("Bob")
    mine.press("Block", "Block Bob?")
    mine.did({"confirmed": "question"})
    mine.see("Blocked (1)", "Contacts (0)")
    assert not mine.row_of("Bob"), "a person who is blocked stands among the contacts"
    mine.did({"chosen": ["people.show", ["blocked"]]})
    mine.wait(lambda: [unmarked(system_app.said(row["cells"][0])) for row in mine.rows(people_app.PEOPLE)] == ["Bob"], "whom Alice blocked")
    key, = [row["key"] for row in mine.rows(people_app.PEOPLE)]
    mine.did({"chosen": ["people.show", ["everybody"]]})
    mine.see("Contacts (0)")
    his = People(bob)
    identity = mine.own_id()
    mine.page("public", "Look again")
    # This pair has one blocked person and only Bob sends a request to Alice.
    with (alice.folder / "home.log").open("rb") as log:
        start = log.seek(0, os.SEEK_END)
        his.ask(identity)
        deadline = time.monotonic() + 20
        processed = False

        def shown():
            nonlocal processed
            mine.look()
            if not processed and time.monotonic() <= deadline:
                log.seek(start)
                processed = b"discarded a blocked contact request" in log.read()
                if not processed:
                    # Ask Home to check its mailbox now, even when Public is off.
                    mine.did({"pressed": "public.refresh"})
            return mine.body("asking")

        assert not alice.until(shown, 20), "the request of somebody who is blocked is shown"
        if not processed:
            raise NoResult("Alice's Home did not confirm processing Bob's request while he was blocked")
    mine = People(alice)
    mine.contacts()
    mine.see("Blocked (1)", "Contacts (0)")
    assert not mine.body("asking"), "Alice sees Bob's request after Home processed it"
    mine.did({"chosen": ["people.show", ["blocked"]]})
    mine.wait(lambda: [row["key"] for row in mine.rows(people_app.PEOPLE)] == [key], "Bob still blocked")
    mine.did({"row_pressed": [people_app.PEOPLE, key, "unblock"]})
    mine.see("You have blocked nobody.")


def people(case):
    alice, bob = people_home(case, "alice"), people_home(case, "bob")
    # The second Home can enable the contact store's debug message on restart.
    join_homes(alice, first=bob)
    alice.enrol("Alice")
    bob.enrol("Bob")
    the_page_is_gone(alice)
    before = set(lasting(alice))
    app = People(alice)
    app.contacts()
    running = set(lasting(alice)) - before
    assert len(running) == 1 and confined(running.pop()) is True, "People does not run in one confined worker of its own"
    nobody_was_asked(alice)
    another_app_gets_nothing(alice)
    name = profile(alice, app)
    own = app.own_id()
    contact(alice, bob, name)

    # The computer starts again. Everything is there, for the same person, in a new run of the app.
    alice.stop()
    alice.start(env=dict(DIRECT, RUST_LOG="elastos_server::collaboration_contact_store=debug"), port=alice.port)
    app = People(alice)
    app.contacts()
    app.see("Contacts (1)", "Bob")
    assert app.own_id() == own, "the person has another ID after Home started again"
    app.remove("Bob")
    assert not connected(alice), "Bob is still a contact after People removed him"
    if not bob.until(lambda: not connected(bob)):
        raise NoResult("Bob's Home never heard that he was removed")
    his = People(bob)
    his.see("No longer connected")
    blocks(alice, bob)

    # Nobody else reads on after the person signed out.
    app = People(alice)
    signed_out = alice.post("/api/auth/sessions/sign-out", {})
    assert signed_out.status == 200, f"signing out answered {signed_out}"
    late = app.ask("view", after=0, now="true")
    assert late.status != 200 or not late.json["windows"], "People shows its screen after the person signed out"
    return ("People runs in a confined worker of its own and Home shows its screen; its old address says that the page is "
            "gone; opening it asks nobody, and another app that asks for the same is refused without a question; the "
            "person changes their name, sees their ID, adds somebody by ID and from a link, and both people see each "
            "other when it is accepted, without a press; in Home's page, in a browser, People opens by its icon, its "
            "buttons open Inbox, where the request is accepted, and Chat with that contact, and the person copies "
            "their ID; contacts, name and ID are there after Home started again; a contact is removed on both sides; "
            "no screen has a technical word")


def in_a_worker_of_its_own(home, name, open_it):
    """Open this app, look at the process that came for it, and at the address of its old page."""
    before = set(lasting(home))
    app = open_it()
    came = set(lasting(home)) - before
    assert len(came) == 1 and confined(came.pop()) is True, f"{name} does not run in one confined worker of its own"
    page = home.get(f"/apps/{name}/")
    if name == "chat-room":  # a page for guests who come by a link stands there now, as path 20 proves
        assert "Ask to join" in page.text, f"the old page of Chat is still there: {page}"
    else:
        assert page.status == 404 and f"web_projection_removed: {name}" in page.text, f"the old page of {name} answered {page}"
    return app


def all_three(case):
    """Ann asks Ben to be her contact in People, he says yes in Inbox, and they write to each other in Chat. Each step is a
    press or typed text on the app's own screen."""
    case.stop_earlier()
    ann, ben = people_home(case, "ann"), people_home(case, "ben")
    join_homes(ann, ben)
    ann.enrol("Ann")
    ben.enrol("Ben")
    hers = in_a_worker_of_its_own(ann, "people", lambda: People(ann))
    bens = People(ben)
    his_id = bens.own_id()
    his = in_a_worker_of_its_own(ben, "inbox", lambda: Inbox(ben))
    assert "Ann" not in his.text(), "Inbox has a request before anybody asked"
    hers.ask(his_id)
    request = "Ann wants to add you"
    text = his.open(request, "Then you can write to each other.")
    assert not re.search(TECHNICAL, text), f"Inbox shows a technical word: {text}"
    his.press("Add Ann")
    question = his.question()  # the app only asks for it; the yes is Home's own
    assert (question["title"], question["yes"]) == (request, "Add Ann"), f"Home asks something else: {question}"
    assert not connected(ben), "Ann is a contact before Ben said yes to Home"
    his.answer(question, True)
    his.see("Contact added.", "Needs review (0)")
    hers.see("Contacts (1)", "Ben")
    at_ann = in_a_worker_of_its_own(ann, "chat-room", lambda: Chat(ann))
    at_ann.see("Ben").open("Ben").send("you said yes")
    at_ben = in_a_worker_of_its_own(ben, "chat-room", lambda: Chat(ben))
    at_ben.see("Ann").open("Ann").find("messages", "you said yes")
    at_ben.send("so I did")
    at_ann.find("messages", "so I did")

    # Nobody else reads on in any of the three after Ben signed out.
    signed_out = ben.post("/api/auth/sessions/sign-out", {})
    assert signed_out.status == 200, f"signing out answered {signed_out}"
    for name, late in (("Inbox", his.ask("view", after=0, now="true")), ("Chat", at_ben.ask("view", query="&after=0&now=true")),
                       ("People", bens.ask("view", after=0, now="true"))):
        assert late.status != 200 or not late.json.get("nodes", late.json.get("windows")), \
            f"{name} shows its screen after the person signed out"
    return ("two people used People, Inbox and Chat as a release packs them, each a program in a confined worker of its own "
            "and none a page any more: one asked the other to be a contact, the other said yes in Inbox, and they wrote "
            "to each other in Chat; all three screens were gone after the person signed out")


with Case("APP-2", "APP-2/PEOPLE") as case:
    with case.check("APP-2/PEOPLE") as proven:  # the second half, see HALVES in run.py
        proven(people(case))
    with case.check("APP-2") as proven:
        pages = release_apps.pages(THREE)
        if pages:
            raise NotConnected(f"a release still brings as a web page: {', '.join(pages)}")
        proven(all_three(case))
