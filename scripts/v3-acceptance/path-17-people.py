"""Path 17: contacts, messages and requests as closed apps (APP-2).

APP-2 is about three of Home's own apps: People, Chat and Inbox. They were web pages, and become apps that run apart, as
every other app does, and that ask Home for what they show. People is the first. While Chat and Inbox are pages, the
check itself says so; what is proven for People has a result of its own, APP-2/PEOPLE.
"""
import json
import os
import re

import people_app
from app_interfaces import whole_interface
from app_workers import lasting
import v3home
from people_app import IDENTITY, People, connected, in_browser, rows, words
from two_homes import DIRECT, fixed_home, join_homes
from v3home import ROOT, Case, NoResult, NotConnected, confined, edit_manifest

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "chat-room")))  # People opens Chat with a contact
NOT_YET = ("chat-room", "inbox")
TECHNICAL = r"\b(Internet|internet|[Nn]etwork|[Cc]arrier|DID)\b"

# Somebody else's app, which asks for the same right as People.
ASKS = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let everything = "localhost://people/app/*".to_string();
        let asked = elastos::bus::capabilities::request(everything, vec!["read".to_string()], "look".to_string()).await;
        let mut said = match &asked { Ok(_) => "granted".to_string(), Err(why) => format!("refused {why:?}") };
        let grant = asked.map(|grant| grant.id).unwrap_or("none".to_string());
        let answer = elastos::bus::providers::invoke(InvokeRequest {
            resource: "localhost://people/app/summary".to_string(), operation: "summary".to_string(),
            grant: Some(grant), params: b"{}".to_vec() }, None).await;
        said += match answer { Ok(_) => " then answered", Err(_) => " then nothing" };
        elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(said)])]).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def people_home(case, name):
    home = fixed_home(case, name, people_app.lay_out)
    people_app.record(home)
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
    assert len(tile) == 1 and tile[0]["attach_kind"] == "component", f"Home's launcher shows People as {tile}"


def plain(text):
    """A screen has no technical word, no address of a device and nobody else's ID."""
    found = re.search(TECHNICAL, text)
    assert not found, f"People shows the word {found[0]}"
    return re.findall(IDENTITY, text)


def nobody_was_asked(home):
    """Opening People is enough: no request for a right waits in Inbox."""
    inbox = home.app("/api/apps/inbox/summary", token=home.open_app("inbox"))
    assert inbox.status == 200, f"Inbox does not open: {inbox}"
    assert "capability-approve-request:" not in inbox.text, "Home asked the person whether People may show their contacts"


def another_app_gets_nothing(home):
    home.run("capsule", "init", "asks-people")
    project = home.folder / "asks-people"
    whole_interface(project)
    (project / "src/lib.rs").write_text(ASKS)
    edit_manifest(project, asks=[{"resource": "localhost://people/app/*", "actions": ["read"]}])
    code, _, err = home.command("capsule", "build", project, timeout=1200)
    if code:  # refused before it is an app is refused too
        assert "people/app" in err, f"the app that asks for People's right does not build: {err[-300:]}"
        return
    accepted, cid = home.install_app(project / "dist/bundle", "asks-people")
    if not accepted:
        assert "people/app" in cid or "ask" in cid, f"the app was refused for another reason: {cid}"
        return
    opened = home.launch(cid)
    assert opened.status == 200, f"the app does not start: {opened}"
    said = words(home.frame(opened.json["id"], "then")["nodes"][0])
    assert said.startswith("refused") and said.endswith("then nothing"), f"another app got to the contacts: {said}"
    nobody_was_asked(home)


def profile(home, people):
    """The person changes their name in People, and Home shows it."""
    people.contacts()
    people.press("view.profile", "Your ID")
    name = "Alice " + os.urandom(3).hex()
    people.type("name", name, "Profile saved.", name)
    assert home.until(lambda: home.ok("/api/apps/home/summary")["identity"]["profile"]["display_name"] == name, 60), \
        "Home does not show the new name"
    people.type("name", "x" * 200, "Choose another name", name)
    text = people.text()
    assert "Profile saved." not in text and "xxx" not in text, f"a name that is too long was saved: {text}"
    assert home.ok("/api/apps/home/summary")["identity"]["profile"]["display_name"] == name, "Home has another name now"
    assert plain(text) == [people.own_id()], "People shows another ID than the person's own"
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
    link.see("Send a contact request to this person?", f"Their ID ends in {link_id[-6:]}.")
    assert not rows(alice), "People sent a request before the person said so"
    link.press("add.wanted", "Request sent.")
    waiting = [row["relationship"] for row in rows(alice)]
    assert waiting == ["requested"], f"Home holds {waiting} instead of one request"
    his.contacts()
    his.see("contact request waiting in Inbox", seconds=600)
    in_browser(bob, "Bob", "accept", name)
    his = People(bob)
    for home in (alice, bob):
        if not home.until(lambda: connected(home)):
            raise NoResult("the two people never became contacts")
    # Nobody presses anything: the open app hears of it.
    mine.contacts()
    mine.see("Contacts (1)", "Bob")
    his.contacts()
    his.see("Contacts (1)", name)
    opens = mine.button_of("Bob")
    assert opens, f"People does not show Bob: {mine.text()}"
    actions = [node.get("action") for node in mine.press(opens, "Bob", "Remove")]
    message = opens.replace("person.", "open.chat-room.")
    row, = connected(alice)
    assert message in actions and row["can_message"] and "contact:" + opens.split(".")[1] == row["contact_id"], \
        f"People offers no message to Bob: {actions}"
    in_browser(alice, "Alice", "write", "Bob")


def people(case):
    alice, bob = people_home(case, "alice"), people_home(case, "bob")
    join_homes(alice, bob)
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
    alice.start(env=DIRECT)
    app = People(alice)
    app.contacts()
    app.see("Contacts (1)", "Bob")
    assert app.own_id() == own, "the person has another ID after Home started again"
    app.remove("Bob")
    assert not connected(alice), "Bob is still a contact after People removed him"
    if not bob.until(lambda: not connected(bob)):
        raise NoResult("Bob's Home never heard that he was removed")
    his = People(bob)
    his.contacts()
    his.see("No longer connected")

    # Nobody else reads on after the person signed out.
    signed_out = alice.post("/api/auth/sessions/sign-out", {})
    assert signed_out.status == 200, f"signing out answered {signed_out}"
    late = alice.get(f"/api/apps/home/frame?app={people_app.NAME}")
    assert late.status != 200 or not late.json["nodes"], "People shows its screen after the person signed out"
    return ("People runs in a confined worker of its own and Home shows its screen; its old address says that the page is "
            "gone; opening it asks nobody, and another app that asks for the same is refused without a question; the "
            "person changes their name, sees their ID, adds somebody by ID and from a link, and both people see each "
            "other when it is accepted, without a press; in Home's page, in a browser, People opens by its icon, its "
            "buttons open Inbox, where the request is accepted, and Chat with that contact, and the person copies "
            "their ID; contacts, name and ID are there after Home started again; a contact is removed on both sides; "
            "no screen has a technical word")


with Case("APP-2", "APP-2/PEOPLE") as case:
    with case.check("APP-2/PEOPLE") as proven:  # the second half, see HALVES in run.py
        proven(people(case))
    with case.check("APP-2") as proven:
        pages = [name for name in NOT_YET
                 if json.loads((ROOT / "capsules" / name / "capsule.json").read_text())["execution"] == "web-projection"]
        if pages:
            raise NotConnected(f"{' and '.join(pages)} are still web pages; People is an app of its own")
        raise NotConnected("People, Chat and Inbox are apps, and this path has a test for People only")
