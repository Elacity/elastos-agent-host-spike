"""CARRIER-1: two people in two places use the module "Direct line", which comes with Home. A part of path 9.

Path 9 runs this with both Homes on one machine. Between two machines the same journey runs from a third one:

    two_places.py --alice 'ssh mac.example.org cd /place && V3_BIN=... python3 scripts/v3-acceptance/two_places.py --serve /work' \\
                  --bob 'ssh linux.example.org ...' [--outside ADDRESS_OF_ALICE] [--third 'ssh other.example.org ...']

Each command starts one Home on its own machine and does what this script tells it, one line of JSON for each step.
Nothing but those lines passes between the two machines outside the connection that is tested.
"""
import argparse
import json
import os
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

if "--serve" in sys.argv:  # path 9's runner sets these; a machine that serves one Home sets them itself
    work = Path(sys.argv[sys.argv.index("--serve") + 1])
    work.mkdir(mode=0o700)
    (work / "safe").mkdir(mode=0o700)
    os.environ.update(V3_WORK=str(work), V3_SAFE=str(work / "safe"))

import people_app
import two_homes
import v3home
from v3home import Home, NoResult, one_line

CONNECTION = "/api/apps/system/connection"
OWN = "release:direct-line"
CHAT = "/api/apps/chat-room/direct/"


class Place:
    """One person with one Home. Every step takes and gives plain values, so that it can be asked from another machine."""

    def __init__(self, home):
        self.home = home

    def community(self, others=None):
        """The settings of a community that this Home makes, or takes from the other one."""
        place, work = self.home.data / "collaboration-network-v1.json", self.home.folder / "community"
        if others is None:
            work.mkdir(mode=0o700)
            self.home.start(env=two_homes.DIRECT)
            for words in (("create-authority-key", "--key", work / "authority.key"),
                          ("export-local-bootstrap-receipt", "--data-root", self.home.data, "--runtime-kind", "gateway",
                           "--output", work / "peer.json"),
                          ("generate-initial", "--authority-key", work / "authority.key", "--network-id", "test.places",
                           "--conversation-id", "community", "--bootstrap-peer", work / "peer.json",
                           "--output", work / "community.json")):
                self.home.run("collaboration-config", *words)
            self.home.stop()
            others = (work / "community.json").read_text()
        place.write_text(others)
        place.chmod(0o600)
        return others

    def begin(self, name):
        self.home.start(env=two_homes.DIRECT)
        self.home.enrol(name)
        return self.home.running

    def restart(self):
        self.home.stop()
        self.home.start(env=two_homes.DIRECT)

    def stop(self):
        self.home.stop()

    def end(self):
        self.home.stop()
        return self.home.faults

    def seen(self):
        reply = self.home.app(CONNECTION, token=self.home.open_app("system"))
        assert reply.status == 200, f"System does not show the connection: {reply}"
        return reply.json

    def choose(self, cid=OWN):
        window, change = self.home.open_app("system"), {"bundle_cid": cid}
        assert not cid or self.home.app(CONNECTION, change, token=window).status == 403, "a module is chosen without a passkey"
        proof = self.home.step_up("system.connection.set", change, window) if cid else ""
        reply = self.home.app(CONNECTION, dict(change, step_up_token=proof), token=window)
        assert reply.status == 200 and reply.json["restart_needed"], f"the owner cannot choose the connection: {reply}"
        self.restart()
        now = self.seen()
        assert now["in_use"] == cid and now["problem"] is None, f"after the restart Home does not use the choice: {now}"

    def system(self):
        """A window of System that stays open."""
        return self.home.open_app("system")

    def addresses(self, question=None, window=None):
        """What System shows of the addresses, after a change when there is one: (status, answer). In this window of
        System, or in a new one."""
        reply = self.home.app(CONNECTION + "/addresses", question, token=window or self.system())
        return reply.status, reply.json

    def state_of(self, name, window=None):
        status, shown = self.addresses(window=window)
        assert status == 200, f"System does not show the addresses: {shown}"
        return next((line["state"] for line in shown["lines"] if line["name"] == name), None)

    def becomes(self, name, state, seconds, window=None):
        """The seconds until this line has this state, or None."""
        began = time.monotonic()
        return round(time.monotonic() - began, 1) if self.home.until(
            lambda: self.state_of(name, window) == state, seconds) else None

    def own_id(self):
        return people_app.People(self.home).own_id()

    def ask_contact(self, identity):
        people_app.People(self.home).ask(identity)

    def accept(self):
        people_app.accept(self.home)

    def has_contact(self, seconds=300):
        return self.home.until(lambda: people_app.connected(self.home), seconds)

    def chat(self, path, body=None):
        reply = self.home.app(CHAT + path, body, token=self.home.open_app("chat-room"))
        assert reply.status in (200, 202), f"Chat answered {reply}"
        return reply.json

    def conversation(self):
        """The one with the only contact. What was written with somebody who is a contact no more stays in the list."""
        open_ones = [row for row in self.chat("conversations")["conversations"] if not row["removed"]]
        assert len(open_ones) == 1, f"Chat shows {len(open_ones)} people to write to"
        return open_ones[0]

    def say(self, words):
        """Send a message to the one contact. Whether the other Home confirmed that it has it."""
        conversation = self.conversation()
        body = {"request_id": f"chat-message:{os.urandom(16).hex()}", "conversation_id": conversation["conversation_id"], "text": words}
        return self.chat("messages/send", body)["status"]

    def hears(self, words, seconds=300):
        def there():
            conversation = self.conversation()
            told = self.chat(f"conversations/{conversation['conversation_id']}/messages")["messages"]
            return any(row["direction"] == "incoming" and row["text"] == words for row in told)
        return self.home.until(there, seconds)

    def offer_app(self):
        """Make a small app, sign it and offer it to the community. What the notice says."""
        import notes_app
        self.home.run("capsule", "init", notes_app.APP)
        made = notes_app.build(self.home, self.home.folder / notes_app.APP, "0.1.0", notes_app.SAVE)
        self.home.run("sign-bundle", made, "--out", self.home.folder / "app.sig.json")
        self.app = made
        return self.offer_again()

    def offer_again(self):
        return two_homes.publish(self.home, self.app)

    def finds_app(self, cid, seconds):
        """The other Home's app is in this Marketplace, comes over whole and is installed: the seconds that took."""
        path, found = "/api/apps/marketplace/capsules", []
        market = self.home.open_app("marketplace")

        def arrived():
            reply = self.home.app(path, token=market)
            assert reply.status == 200, f"Marketplace cannot list published apps: {reply}"
            found[:] = [offer for offer in reply.json["capsules"] if offer["bundle_cid"] == cid]
            return found
        if not self.home.until(arrived, seconds):
            return None
        offer, base = found[0], "/api/home/publisher-trust/"
        self.home.app(path + "/install", offer["announcement"], token=market)
        card, = [card for card in self.home.ok(base + "waiting", {})["requests"] if card["did"] == offer["publisher_did"]]
        proof = self.home.step_up("home.publisher-trust.approve", {key: card[key] for key in ("request_id", "did", "fingerprint")})
        self.home.ok(base + "approve", {"request_id": card["request_id"], "step_up_token": proof})
        began = time.monotonic()
        reply = self.home.app(path + "/install", offer["announcement"], token=market)
        assert reply.status == 200, f"the other Home's app is not installed: {reply}"
        assert (self.home.data / "capsules/by-cid" / cid).is_dir(), "the app is not on this Home"
        return round(time.monotonic() - began, 1)


class Afar:
    """A Place on another machine, behind the command that serves it."""

    def __init__(self, name, command):
        self.name = name
        self.serving = subprocess.Popen(shlex.split(command), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def __getattr__(self, step):
        def ask(*given, **named):
            print(json.dumps([step, given, named]), file=self.serving.stdin, flush=True)
            for line in self.serving.stdout:
                if line.startswith("ANSWER "):
                    kind, value = json.loads(line[7:])
                    if kind == "fine":
                        return value
                    raise (AssertionError if kind == "wrong" else NoResult)(f"{self.name}, {step}: {value}")
            raise NoResult(f"{self.name} went away in {step}")
        return ask


def install(folder):
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "chat-room", "marketplace")))
    home = Home(folder).install(lambda home: (two_homes.fixed_address(home), people_app.lay_out(home)))
    people_app.record(home)
    return home


def serve(work, begin=lambda folder: Place(install(folder))):
    """Do one step after another, until nobody asks any more. Home ends with this. `begin`: who is served here."""
    home = None
    try:
        for line in sys.stdin:
            step, given, named = json.loads(line)
            try:
                if home is None:
                    home = begin(Path(work) / "home")
                answer = ["fine", getattr(home, step)(*given, **named)]
            except AssertionError as why:
                answer = ["wrong", one_line(why, 1500)]
            except Exception as why:  # noqa: BLE001 - it goes to the one who asked
                answer = ["none", one_line(f"{type(why).__name__}: {why}", 1500)]
            print("ANSWER " + json.dumps(answer), flush=True)
    finally:
        if home:
            home.home.stop()


def reach(alice, bob, outside, told=lambda words: None):
    """Alice makes an address for Bob, and Bob adds it. Alice's Home is the one that can be reached."""
    for place, other in ((alice, "Bob"), (bob, "Alice")):
        status, shown = place.addresses()
        assert status == 200 and not shown["lines"], f"the module already knows somebody: {shown}"
        assert place.state_of(other) is None
    status, made = alice.addresses({"make": {"name": "Bob", "outside": outside}})
    assert status == 200 and made["text"], f"Alice cannot make an address: {made}"
    assert any(line["id"] == made.get("line_id") and line["name"] == "Bob" for line in made["lines"]), \
        "the address does not name Bob's line"
    assert alice.state_of("Bob") == "waiting"
    status, wrong = bob.addresses({"add": {"name": "Alice", "text": made["text"][:-5]}})
    assert status == 409 and "not complete" in wrong["error"], f"half an address is taken: {wrong}"
    status, added = bob.addresses({"add": {"name": "Alice", "text": made["text"]}})
    assert status == 200, f"Bob cannot add the address: {added}"
    for place, other in ((bob, "Alice"), (alice, "Bob")):
        seconds = place.becomes(other, "connected", 60)
        assert seconds is not None, f"the two Homes never reach each other: {place.addresses()}"
        told(f"connected with {other} after {seconds} s")
    return made["text"]


def away_is_shown(alice, bob):
    """While Bob is off, Alice's Home does not say that they are connected. She has System open and looks at it, as its page
    does. Home may need 15 of the 16 seconds, so opening System anew for each look would cost what is left."""
    window = alice.system()
    assert alice.state_of("Bob", window) == "connected", "an open window of System does not show the line"
    bob.stop()
    # Reserve the last four seconds for the settings page to refresh.
    stopped = time.monotonic()
    assert alice.becomes("Bob", "away", 16, window) is not None and time.monotonic() - stopped <= 16, \
        "Home still says connected too late for the page to show the change within 20 seconds"


def journey(alice, bob, outside, told=lambda words: None):
    """Both Homes run and use the module. What two people do with each other then, and what it says."""
    address = reach(alice, bob, outside, told)
    alice.ask_contact(bob.own_id())
    bob.accept()
    assert alice.has_contact() and bob.has_contact(), "the two people never became contacts"
    told("they are contacts")

    def talk(when):
        for one, other, words in ((alice, bob, f"Hello Bob, {when}"), (bob, alice, f"Hello Alice, {when}")):
            began = time.monotonic()
            settled = one.say(words)
            assert other.hears(words), f"a message never arrived {when}"
            told(f"message {when}: {settled}, read after {time.monotonic() - began:.1f} s")
    talk("on the first day")
    # Each Home restarts alone. The line is there again without anybody doing anything.
    for place, other, name in ((alice, bob, "Alice"), (bob, alice, "Bob")):
        place.restart()
        seconds = other.becomes(name, "connected", 60)
        assert seconds is not None, f"the line did not come back after {name}'s restart"
        talk(f"after {name}'s restart")
    away_is_shown(alice, bob)
    bob.restart()
    assert alice.becomes("Bob", "connected", 60) is not None, "Bob's Home is not found again"
    told("a Home that is off is shown so, and found again")
    return address


def refused(third, address, alice):
    """Somebody else read the address on its way and uses it after Bob. It opens nothing, and Bob's line stays."""
    status, added = third.addresses({"add": {"name": "Alice", "text": address}})
    assert status == 200, f"a third Home cannot even try the address: {added}"
    assert third.becomes("Alice", "taken", 60) is not None, f"a third Home is not told that the address is taken: {third.addresses()}"
    _, shown = alice.addresses()
    assert [(line["name"], line["state"]) for line in shown["lines"]] == [("Bob", "connected")], \
        f"a third Home changed Alice's lines: {shown}"


def ended(alice, bob):
    """Alice removes the line. Bob's Home says so, and the used address opens nothing any more."""
    _, shown = alice.addresses()
    status, left = alice.addresses({"remove": {"id": shown["lines"][0]["id"]}})
    assert status == 200 and not left["lines"], f"Alice cannot remove the line: {left}"
    assert bob.becomes("Alice", "ended", 60) is not None, "Bob's Home does not say that the line has ended"


def main():
    asks = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    asks.add_argument("--serve", metavar="FOLDER", help="serve one Home of this machine, in this new folder")
    asks.add_argument("--alice", help="the command that serves Alice's Home, which can be reached")
    asks.add_argument("--bob", help="the command that serves Bob's Home")
    asks.add_argument("--outside", default="", help="where Alice's computer is found from outside, if not in Bob's house")
    asks.add_argument("--third", help="the command that serves the Home of somebody else, who uses Bob's address after him")
    options = asks.parse_args()
    if options.serve:
        return serve(options.serve)
    began = time.monotonic()

    def told(words):
        print(f"{time.monotonic() - began:7.1f} s  {words}", flush=True)
    alice, bob = Afar("Alice", options.alice), Afar("Bob", options.bob)
    bob.community(alice.community())
    for place, name in ((alice, "Alice"), (bob, "Bob")):
        told(f"{name}'s Home runs the program {place.begin(name)[:16]}")
    for place in (alice, bob):
        assert any(entry["bundle_cid"] == OWN for entry in place.seen()["modules"]), "this program brings no module"
        place.choose()
    told("both use the module and nothing else")
    address = journey(alice, bob, options.outside, told)
    if options.third:
        third = Afar("The third person", options.third)
        third.begin("Carla")
        third.choose()
        refused(third, address, alice)
        faults = third.end()
        assert not faults, f"the third Home did not end well: {faults}"
        told("a third Home with the same address is told that it is taken, and Bob stays connected")
    offer = alice.offer_app()
    seconds = bob.finds_app(offer["bundle_cid"], 60)
    if seconds is None:
        alice.offer_again()
        seconds = bob.finds_app(offer["bundle_cid"], 300)
    assert seconds is not None, "Alice's app never appeared in Bob's Marketplace"
    told(f"an app that Alice offers is on Bob's Home, brought over in {seconds} s")
    ended(alice, bob)
    told("Alice ended the line, and Bob's Home says so")
    for place in (alice, bob):
        place.choose(None)
        faults = place.end()
        assert not faults, f"a Home did not end well: {faults}"
    told("both are back on the built-in connection. PASS")


if __name__ == "__main__":
    tempfile.tempdir = os.environ.get("TMPDIR")
    main()
