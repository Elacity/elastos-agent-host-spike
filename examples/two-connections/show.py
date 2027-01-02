#!/usr/bin/env python3
"""Two people on this computer, each with a Home that has two connections at once.

  python3 examples/two-connections/show.py --bin DIR

DIR holds a built `elastos` and its helper programs; README.md says how to make it. The Homes are new ones in a folder of
their own, which is deleted at the end. Your own Home is not touched. The show does what the two owners would do in their
Homes, says each step, and stops with an error when something is not as it says.

The second connection is the module of examples/connection-module with one line more: while a certain file exists, it
loses every packet. That file is the plug that the show pulls.
"""
import argparse
import concurrent.futures
import itertools
import os
import shutil
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts/v3-acceptance"), str(ROOT / "scripts")]
PAGE = "/api/apps/system/connections"
BUILT_IN = "built-in"
SENDS = "    let line = &*handle.cast::<Line>();\n"


def say(text):
    print(f"{time.strftime('%H:%M:%S')}  {text}", flush=True)


def with_a_plug(plug):
    code = (ROOT / "examples/connection-module/same_computer.rs").read_text()
    assert code.count(SENDS) == 1, "the example module sends in another place now"
    return code.replace(SENDS, f'{SENDS}    if std::path::Path::new("{plug}").exists() {{ return; }}\n')


class Owner:
    """One person, who uses System, Inbox and Chat of their Home as its pages do."""

    def __init__(self, home, name):
        self.home, self.name, self.module = home, name, None

    def seen(self):
        reply = self.home.app(PAGE, token=self.home.open_app("system"))
        assert reply.status == 200, f"System does not show two connections: {reply}"
        return reply.json

    def change(self, **change):
        reply = self.home.app(PAGE, change, token=self.home.open_app("system"))
        assert reply.status == 200, f"Home did not take the change {change}: {reply}"
        return reply.json

    def approve(self, bundle):
        import connection_modules
        own = self.home.folder / "to-sign" / bundle.parent.name / "bundle"
        shutil.copytree(bundle, own)
        accepted, self.module = self.home.install_app(own, bundle.parent.name)
        assert accepted, f"the signed module is refused: {self.module}"
        asked, inbox = connection_modules.card(self.home, self.module), self.home.open_app("inbox")
        proof = self.home.step_up("provider.install.approve", asked["request_binding"], inbox)
        action = {"action_id": asked["action_ref"]["action_id"], "step_up_token": proof}
        reply = self.home.app("/api/apps/inbox/actions", action, token=inbox)
        assert reply.status == 200, f"the module cannot be approved: {reply}"

    def open_second(self):
        change, system = {"change": "second", "connection": self.module}, self.home.open_app("system")
        assert self.home.app(PAGE, change, token=system).status == 403, "a second connection opens without a passkey"
        proof = self.home.step_up("system.connections.second", {"connection": self.module}, system)
        reply = self.home.app(PAGE, dict(change, step_up_token=proof), token=system)
        assert reply.status == 200 and reply.json["second_in_use"] == self.module, f"it does not open: {reply}"

    def called(self, connection):
        return {None: "none", BUILT_IN: "the built-in connection", self.module: "the module"}[connection]

    def chat(self, path, body=None):
        return self.home.app(f"/api/apps/chat-room/direct/{path}", body, token=self.home.open_app("chat-room"))

    def conversation(self):
        return self.chat("conversations").json["conversations"][0]["conversation_id"]

    def write(self, conversation, text):
        reply = self.chat("messages/send", {"request_id": uuid.uuid4().hex, "conversation_id": conversation, "text": text})
        assert reply.status in (200, 202), f"Chat does not send: {reply}"
        return reply.json["status"]

    def texts(self, conversation):
        messages = self.chat(f"conversations/{conversation}/messages").json["messages"]
        return [message["text"] for message in messages if message["direction"] != "outgoing"]

    def tell(self, wanted, instead_of=None):
        """What System says about the last message."""
        last = self.seen()["messages"][0]
        assert (last["became"], last["connection"], last["instead_of"]) == ("arrived", wanted, instead_of), last
        helped = f", because {self.called(instead_of)} gave no answer" if instead_of else ""
        say(f"      System, Advanced: Chat to {last['person']}, by {self.called(wanted)}{helped}")


def show(case, plug):
    import connection_modules
    import people_app
    import two_homes

    def switched_on(home):
        people_app.lay_out(home)

    homes = [two_homes.fixed_home(case, name, switched_on) for name in ("alice", "bob")]
    for home in homes:
        people_app.record(home)
        home.run("config", "set", "several_connections", "true")
    say("Two Homes are installed. Both owners switched on: elastos config set several_connections true")
    two_homes.join_homes(*homes)
    alice, bob = Owner(homes[0], "Alice"), Owner(homes[1], "Bob")
    for owner in (alice, bob):
        owner.home.enrol(owner.name)
        now = owner.seen()
        assert (now["first"], now["second"], now["messages"]) == (BUILT_IN, None, []), now
    connection_modules.meet(*homes, "over the built-in connection")
    say("Alice and Bob are contacts. Each Home uses one connection, the built-in one.")

    bundle = connection_modules.make_module(homes[0], "quiet-line", with_a_plug(plug))
    for owner in (alice, bob):
        owner.approve(bundle)
        owner.open_second()
        say(f"{owner.name} approved a module in Inbox and opened it as a second connection, with the passkey and without a restart.")
    talk = alice.conversation()
    assert talk == bob.conversation(), "the two see different conversations"
    wrote = []

    def write(text, *ends):
        wrote.append(text)
        end = alice.write(talk, text)
        assert end in (ends or ("receipt_settled",)), f"{text!r} ended as {end}"

    write("Hello Bob")
    say("1. Alice writes to Bob. Nobody chose anything.")
    alice.tell(BUILT_IN)
    [to_bob] = [person["id"] for person in alice.seen()["people"]]
    alice.change(change="person", person=to_bob, rule={"connection": alice.module, "only": False})
    write("Now by the other one")
    say("2. Alice chose the module first, for Bob only.")
    alice.tell(alice.module)
    plug.touch()
    write("You get this all the same")
    say("3. The plug of the module is out.")
    alice.tell(BUILT_IN, alice.module)

    alice.change(change="person", person=to_bob, rule={"connection": alice.module, "only": True})
    write("Only by the module, please", "pending")
    last = alice.seen()["messages"][0]
    assert last["became"] != "arrived" and "Only by the module, please" not in bob.texts(talk), last
    say("4. Alice chose only the module for Bob, and the plug is still out. Chat keeps the message, and Bob has nothing.")
    plug.unlink()
    if not homes[0].until(lambda: "Only by the module, please" in bob.texts(talk)):
        raise AssertionError("the message that waited never arrived")
    say("   The plug is in again. Chat sent the message by itself, and Bob has it.")
    alice.tell(alice.module)

    say("5. Alice keeps writing and goes back to one connection in the middle of it.")
    alice.change(change="person", person=to_bob, rule={"connection": alice.module, "only": False})
    numbers, stop, sent = itertools.count(1), threading.Event(), []

    def keep_writing():
        while not stop.is_set():
            text = f"message {next(numbers)}"
            write(text, "receipt_settled", "pending")
            sent.append(text)

    def eight_more():
        wanted = len(sent) + 8
        assert homes[0].until(lambda: len(sent) >= wanted, 120), "Alice cannot write any more"

    with concurrent.futures.ThreadPoolExecutor(4) as people:
        writers = [people.submit(keep_writing) for _ in range(4)]
        try:
            eight_more()
            assert alice.change(change="second", connection=None)["second"] is None
            eight_more()
        finally:
            stop.set()
        for one in writers:
            one.result()
    homes[0].until(lambda: len(bob.texts(talk)) >= len(wrote), 120)
    got = bob.texts(talk)
    assert sorted(got) == sorted(wrote), f"Bob has {len(got)} messages, and Alice wrote {len(wrote)}"
    by = [message["connection"] for message in alice.seen()["messages"][:len(sent)]]
    assert by[0] == BUILT_IN and by[-1] == alice.module, f"the change was not in the middle: {by}"
    counts = " and ".join(f"{by.count(one)} by {alice.called(one)}" for one in (alice.module, BUILT_IN))
    say(f"   {counts}. Bob has all {len(got)} messages of Alice, each one once.")


def main():
    asked = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    asked.add_argument("--bin", type=Path, required=True, help="the folder with elastos and its helper programs")
    programs = asked.parse_args().bin.resolve()
    for name in ("elastos", "bundle-cid"):
        if not (programs / name).is_file():
            raise SystemExit(f"{programs / name} is missing; README.md says how to build the programs")
    # The signer of a release refuses a folder that other people can write above, such as /tmp.
    safe = Path.home() / ".cache/elastos-two-connections"
    safe.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="show-", dir=safe))
    os.environ.update(V3_BIN=str(programs), V3_WORK=str(work), V3_SAFE=str(safe), V3_REAL_HOME=os.environ["HOME"])
    os.environ.pop("V3_START", None)
    import v3home
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "chat-room")))
    ok = False
    try:
        with v3home.Case("SHOW") as case:
            show(case, work / "plug-is-out")
            ok = True
            case.say("SHOW", "PASS", "both Homes did what the show says")
    finally:
        if ok:
            shutil.rmtree(work)
        else:
            print(f"The Homes of this show and their logs are in {work}", file=sys.stderr)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
