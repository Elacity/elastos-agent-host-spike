"""The steps of README.md without the new device, done with three installed Homes in a folder of its own.

scripts/v3-installed-binary-acceptance.sh --path 17 --build-only
python3 examples/elastos-numbers/check_homes.py target/release

The first line builds the programs into target/release. Alice keeps the numbers. Bob and Carol know Alice and not each other. The Homes meet on
this computer only. It takes a few minutes, stops the Homes and removes the folder. The numbers are turned on in System, as a
person does it. The test also plays a keeper of the numbers who lies: it writes into Alice's book.
"""
import importlib.util
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts/v3-acceptance"), str(ROOT / "scripts")]
NUMBER = "/api/apps/system/number"
APP, INBOX = "call-by-number", "elastos://messaging/inbox/"
SETTING = "elastos_numbers"


def view(home):
    reply = home.app(NUMBER, token=home.open_app("system"))
    assert reply.status == 200, f"System does not show the numbers: {reply}"
    return reply.json


def change(home, what):
    return home.app(NUMBER, what, token=home.open_app("system"))


def look(home):
    """What System shows after it asked the keeper."""
    reply = change(home, {"look": {}})
    assert reply.status == 200, f"System does not look: {reply}"
    return reply.json


def switch(home, to):
    reply = change(home, {"switch": {"to": to}})
    assert reply.status == 200 and reply.json["switch"]["now"] == to, f"System does not switch to {to}: {reply}"
    return reply.json


def whose(home, number):
    return change(home, {"whose": {"number": number}})


def refused(reply, why):
    assert reply.status == 409 and why in reply.json["error"], f"not refused with {why!r}: {reply}"
    return reply.json


def take(home, digits=8):
    reply = change(home, {"take": {"digits": digits}})
    assert reply.status == 200 and reply.json["number"] and not reply.json["problem"], f"no number: {reply}"
    assert reply.json["stand_in"], f"Home does not say that it gave the number out itself: {reply}"
    return reply.json["number"]


def swapped(number):
    """The number with two neighbours in the wrong order."""
    at = next(at for at in (0, 1, 2, 5, 6) if number[at] != number[at + 1])
    return number[:at] + number[at + 1] + number[at] + number[at + 2:]


def app_of(home, v3home):
    """The app of call_by_number.rs, made as README.md says it."""
    home.run("capsule", "init", APP)
    project, here = home.folder / APP, Path(__file__).parent
    shutil.copyfile(here / "call_by_number.rs", project / "src/lib.rs")
    pins = json.loads((project / "capsule.json").read_text())["wit_interfaces"]
    told = re.search(r'"(elastos:messaging@0\.1)": "([0-9a-f]{64})"', (here / "README.md").read_text())
    v3home.edit_manifest(project, wit_interfaces=dict(pins, **{told[1]: told[2]}),
                         asks=[{"resource": INBOX + verb, "actions": ["message"]} for verb in ("send", "next_event")])
    home.build_app(project)
    return project / "dist/bundle"


class Phone:
    """The app, open in one person's Home."""

    def __init__(self, home, bundle):
        own = home.folder / "to-sign" / APP / "bundle"
        shutil.copytree(bundle, own, ignore=shutil.ignore_patterns("record.json"))
        accepted, cid = home.install_app(own, APP)
        assert accepted, f"the app is refused: {cid}"
        self.home, self.cid = home, cid
        self.open()

    def open(self):
        reply = self.home.launch(self.cid)
        assert reply.status == 200, f"the app does not start: {reply}"
        self.app = reply.json["id"]
        self.home.settle(self.app, ("Type the number",))

    def does(self, way, action, *wanted, **more):
        replies = []

        def taken():
            """Home takes one press for each screen. Until the app has drawn the next one, the person waits."""
            frame = self.home.ok(f"/api/apps/home/frame?app={self.app}")
            replies.append(self.home.post(f"/api/apps/home/frame/{way}",
                                          {"app": self.app, "revision": frame["revision"], "action": action, **more}))
            return not (replies[-1].status == 409 and "already pressed" in replies[-1].text)
        self.home.until(taken, 60)
        assert replies[-1].status == 200, f"{action} answered {replies[-1]}"
        return self.home.settle(self.app, wanted)

    def write(self, number, text, *wanted):
        self.does("submit", "number", f"You write to {number}.", text=number)
        return self.does("submit", "message", *wanted, text=text)

    def looks(self, *wanted):
        """Press Look for messages until this is there. Notices about older messages come first."""
        for _ in range(8):
            if any(want in self.does("press", "look", "writes:", "has arrived", "is finished", "Nothing new") for want in wanted):
                return
        raise AssertionError(f"the app never showed {wanted}")


def add_talk(alice, bob):
    """Adds the example of the command set for people to both Homes, and gives what opens it. It knows nothing of numbers: a
    person types one where it asks for an ID."""
    folder = ROOT / "examples/people-commands"
    spec = importlib.util.spec_from_file_location("people_commands", folder / "two_homes.py")
    example = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(example)
    project = alice.folder / example.NAME
    shutil.copytree(folder, project, ignore=shutil.ignore_patterns("target", "dist", "*.py", "*.mjs", "*.md"))
    alice.build_app(project)
    cids = []
    for home in (alice, bob):
        own = home.folder / "to-sign" / example.NAME / "bundle"
        shutil.copytree(project / "dist/bundle", own, ignore=shutil.ignore_patterns("record.json"))
        accepted, cid = home.install_app(own, example.NAME)
        assert accepted, f"the app is refused: {cid}"
        home.add_app(own, cid)
        cids.append(cid)
    return example, cids


def by_command(talk, bobs_talk, alices, bobs):
    """Alice writes to Bob and calls him by his number. Inbox says who it is before that."""
    bobs_talk.type("contact", alices, f"With {alices}", "Send a message")
    bobs_talk.press("reach")
    bobs_talk.see("With", without="Let my contacts reach me")
    talk.type("contact", bobs, f"With {bobs}", "Send a message")
    talk.type("write", "Shall we talk?", "On its way: Shall we talk[?]", "It arrived at their Home")
    bobs_talk.see("They write: Shall we talk[?]")
    talk.turn_to("calls", "Call")
    talk.press("call", "You call them")
    bobs_talk.see("calls you")
    bobs_talk.press("hang-up", "You hung up")
    talk.see("They turned it down")
    assert talk.wants() == ['write messages to "Bob" as you.', 'call "Bob" as you.'], f"Inbox asked: {talk.asked}"
    talk.turn_to("messages", "Send a message")


def journey(case, v3home, people_app, two_homes):
    alice, bob, carol = (two_homes.fixed_home(case, name, people_app.lay_out) for name in ("alice", "bob", "carol"))
    everybody = (alice, bob, carol)
    for home in everybody:
        people_app.record(home)
        # The command set for people is off in every Home too.
        home.run("config", "set", "command_set", "true")
        home.run("config", "set", "command_set_folder", Path(os.environ["V3_WORK"]) / "m")
    two_homes.join_homes(alice, bob, carol)
    for home, name in zip(everybody, ("Alice", "Bob", "Carol")):
        home.enrol(name)
    for friend in (bob, carol):
        people_app.People(friend).ask(people_app.People(alice).own_id())
        people_app.accept(alice)
        assert friend.until(lambda: people_app.connected(friend)), "the friends never became contacts"
    phone = Phone(alice, app_of(alice, v3home))
    bobs_phone = Phone(bob, alice.folder / APP / "dist/bundle")

    # Off: nothing is shown, and a number is no person.
    for home in everybody:
        assert view(home)["on"] is False, "numbers are on in a new Home"
    phone.write("1234-5678", "Hello?", "Not sent: this person is not one of your verified contacts.")

    assert view(alice)["switch"] == {"now": "off", "connection": False}, f"System has no switch: {view(alice)}"
    refused(change(alice, {"switch": {"to": "did:key:z6Mk"}}), "This is not the ID of a Home.")
    keeper = switch(alice, "here")["keeper_id"]
    assert keeper and view(alice)["number"] is None, f"Alice's Home does not keep the numbers: {view(alice)}"
    for home in (bob, carol):
        assert switch(home, keeper)["on"], f"numbers are not on: {view(home)}"
    alices, bobs, carols = take(alice), take(bob), take(carol, 12)
    assert len({alices, bobs, carols}) == 3 and re.fullmatch(r"\d{4}-\d{4}-\d{4}", carols), (alices, bobs, carols)

    phone.write(bobs, "Dinner at eight?", f"{bobs} has your message.")
    bobs_phone.looks("writes: Dinner at eight?")
    bobs_phone.write(alices, "Yes", f"{alices} has your message.")
    phone.looks("writes: Yes")
    phone.write(swapped(bobs), "Hello?", "Not sent: this number has a typing mistake.")
    his = whose(alice, bobs.replace("-", " "))
    assert (his.json["name"], his.json["contact"]) == ("Bob", True), f"Home does not say whose number it is: {his}"

    # A number gives no right: Bob and Carol know each other's number and are no contacts. She asks him by it in People.
    bobs_phone.write(carols, "Who are you?", "Not sent: this number leads to none of your verified contacts.")
    seen = whose(carol, bobs)
    assert (seen.json["name"], seen.json["contact"]) == ("Bob", False), f"Carol does not see whose number it is: {seen}"
    bobs_id = people_app.People(bob).own_id()
    assert seen.json["id_end"] == bobs_id[-6:], f"Carol cannot compare the ID: {seen}"
    carols_people = people_app.People(carol)
    # What she typed is there to be mended.
    carols_people.add(swapped(bobs), "This number has a typing mistake.", swapped(bobs))
    carols_people.add(bobs, f"{bobs} belongs to somebody who calls themselves Bob.", f"Their ID ends in {bobs_id[-6:]}.")
    assert not any(row["relationship"] == "requested" for row in people_app.rows(carol)), "People asked before Carol said so"
    carols_people.press("add.wanted", "Request sent.")
    people_app.accept(bob)
    assert carol.until(lambda: len(people_app.connected(carol)) == 2), "Carol and Bob never became contacts"

    # People shows a person their own number beside their ID.
    bobs_people = people_app.People(bob)
    bobs_people.contacts()
    bobs_people.press("view.profile", "Your Elastos Number.", bobs)

    # The keeper lies: the book says that Alice's number is Carol's. Its card is signed as good as any other.
    book, = (alice.data / "ElastOS/System/Numbers").glob("book-*.json")
    honest = book.read_text()
    lying = json.loads(honest)
    lying["numbers"][alices].update(person=people_app.People(carol).own_id(), here={}, turn=lying["numbers"][alices]["turn"] + 1)
    book.write_text(json.dumps(lying))
    changed = refused(whose(bob, alices), "suddenly leads to somebody else")["changed"]
    assert (changed["before"], changed["name"]) == ("Alice", "Carol"), f"Bob does not see who it was and who it would be: {changed}"
    bobs_phone.write(alices, "Is that you?", "Not sent: this number suddenly leads to somebody else")
    # Bob says yes to it, and still nobody has said that the number is theirs.
    refused(change(bob, {"believe": {"number": alices, "id": changed["id"]}}), "Nobody has confirmed lately")
    book.write_text(honest)
    assert whose(bob, alices).json["name"] == "Alice", "an honest book is not believed any more"

    # Both Homes start again. The number is still Bob's, and it still leads to him.
    # The owner's passkey belongs to the address of the first start, so what needs it is done before.
    example, cids = add_talk(alice, bob)
    for home in (alice, bob):
        home.stop()
    for home in (alice, bob):
        home.start(env=two_homes.DIRECT)
    assert (view(alice)["number"], view(bob)["number"]) == (alices, bobs), "a number is gone after a restart"
    phone.open()
    phone.write(bobs, "Still there?", f"{bobs} has your message.")
    talk, bobs_talk = (example.Talk(home, people_app.words, cid) for home, cid in zip((alice, bob), cids))
    by_command(talk, bobs_talk, alices, bobs)

    refused(change(bob, {"give_back": {"number": alices}}), "This number has changed since.")
    back = change(bob, {"give_back": {"number": bobs}})
    assert back.status == 200 and (back.json["number"], back.json["resting"], back.json["rests"]) == (None, [bobs], True), f"not given back: {back}"
    phone.write(bobs, "Hello?", "Not sent: this number leads to none of your verified contacts.")
    again = change(bob, {"take_again": {"number": bobs}})
    assert again.status == 200 and again.json["number"] == bobs, f"Bob cannot take his number again: {again}"
    phone.write(bobs, "Good to have you back", f"{bobs} has your message.")
    # A book from before he gave it back has older cards. They are good, and they are old.
    today = book.read_text()
    book.write_text(honest)
    refused(whose(alice, bobs), "This number has changed since.")
    book.write_text(today)
    assert whose(alice, bobs).json["name"] == "Bob", "the book of today is not believed any more"

    # Nobody answers. Then nothing goes out by a number, and System says what Bob's Home knew and when.
    alice.run("config", "set", SETTING, "off")
    refused(whose(bob, alices), "The number could not be looked up now.")
    bobs_phone.open()
    bobs_phone.write(alices, "Hello?", "Not sent: the number could not be looked up now")
    silent = look(bob)
    assert silent["number"] == bobs and silent["known_at"] and "does not answer now" in silent["problem"], f"not told as old: {silent}"
    alice.run("config", "set", SETTING, "here")
    assert look(bob)["known_at"] is None, "it is still told as old"

    # Bob passes his number on to Carol, who has to give hers back first.
    to, = (person["id"] for person in view(bob)["contacts"] if person["name"] == "Carol")
    offered = change(bob, {"offer": {"number": bobs, "to": to}})
    assert offered.status == 200 and offered.json["offered_to"]["name"] == "Carol", f"not offered: {offered}"
    offer, = look(carol)["offers"]
    assert (offer["number"], offer["name"]) == (bobs, "Bob"), f"Carol sees no offer: {offer}"
    from_bob = {"take_again": {"number": bobs, "from": offer["from"]}}
    refused(change(carol, from_bob), "Give back the number you have first.")
    refused(change(carol, {"take_again": {"number": bobs, "from": "somebody"}}), "This number has changed since.")
    assert whose(alice, bobs).json["name"] == "Bob", "the number left Bob before Carol took it"
    change(carol, {"give_back": {"number": carols}})
    taken = change(carol, from_bob)
    assert taken.status == 200 and taken.json["number"] == bobs, f"Carol cannot take it: {taken}"
    assert (whose(alice, bobs).json["name"], look(bob)["number"]) == ("Carol", None), "the number did not go to Carol"
    # Carol is a contact too. The yes to write to Bob is none to write to her.
    talk.type("write", "Still you?", "Not sent: this number leads to somebody else now, ask for them")
    assert len(talk.asked) == 2, f"Inbox asked for somebody else: {talk.asked}"

    people_app.People(alice).remove("Carol")
    phone.write(bobs, "Hello?", "Not sent: this number leads to none of your verified contacts.")
    alice.run("config", "set", SETTING, "off")
    assert view(alice)["on"] is False, "numbers are still on"
    phone.write(carols, "Hello?", "Not sent: this person is not one of your verified contacts.")
    code, _, why = alice.command("config", "set", SETTING, "yes")
    assert code and SETTING in why, f"Home takes a setting that it cannot read: {why}"
    return ("three people with a number each write to each other by it, call by it, add each other by it and pass it on; a keeper "
            "who lies, an old book and a right for the one before are refused; a new device is not tried")


def main():
    if len(sys.argv) != 2 or not (Path(sys.argv[1]) / "elastos").is_file():
        sys.exit(__doc__)
    # Not in /tmp: the signer refuses a folder that other people can write above.
    base = Path(os.environ.get("V3_WORK_ROOT") or Path.home() / ".cache")
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="elastos-numbers-", dir=base) as work:
        os.environ.update(V3_BIN=str(Path(sys.argv[1]).resolve()), V3_WORK=work, V3_SAFE=work)
        import people_app
        import two_homes
        import v3home
        with v3home.Case("NUMBERS") as case:
            with case.check("NUMBERS") as proven:
                proven(journey(case, v3home, people_app, two_homes))
        sys.exit(case.rows["NUMBERS"][0] != "PASS")


if __name__ == "__main__":
    main()
