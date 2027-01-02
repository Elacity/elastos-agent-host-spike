#!/usr/bin/env python3
"""Two installed Homes on this computer that write, call and stream to each other with the app in this folder.

    scripts/v3-installed-binary-acceptance.sh --build-only          # once: builds the programs
    python3 examples/people-commands/two_homes.py --bin target/release   # tries everything and says what happened
    python3 examples/people-commands/two_homes.py --bin FOLDER --show
                                                                    # opens both Homes in two browser windows for you

Both Homes are new and live in a folder of their own, which is removed at the end. Your own Home is not touched. Each
Home gets the command set with its one switch, `elastos config set command_set true`. Their owners become contacts in
People, install the app and answer in Inbox, as people do. The stand-in module then joins the two Homes: real bytes
pass, but there is no microphone, no camera and no real call service. See docs/COMMAND_SET.md.
"""
import argparse
import base64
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
ROOT = HERE.parents[1]
NAME = "people-commands"
SECONDS = 90


def helpers(programs, work):
    """The tools of the acceptance tests: they install, start and use a Home as its owner does."""
    os.environ.update(V3_BIN=str(programs), V3_WORK=str(work), V3_SAFE=str(work))
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    import people_app
    import two_homes
    import v3home
    return people_app, two_homes, v3home


def questions(summary):
    """What waits in Inbox for a yes: the action and the sentence."""
    for entry in summary["notifications"]["entries"]:
        action = (entry.get("action_ref") or {}).get("action_id", "")
        if action.startswith("capability-approve-request:"):
            yield action, entry["body"]


class Talk:
    """The app as one person has it in front of them."""

    def __init__(self, home, words, cid):
        self.home, self.words = home, words
        shown = home.ok("/api/apps/home/summary")["targets"]
        self.target = next(entry["target"] for entry in shown if entry["target"] == NAME or cid in json.dumps(entry))
        self.app = home.open_from_launcher(NAME, cid)
        self.inbox, self.asked = home.open_app("inbox"), []
        self.see("Type the ID")

    def shown(self):
        frame = self.home.ok(f"/api/apps/home/frame?app={self.app}")
        return frame["revision"], frame["nodes"]

    def text(self):
        return "\n".join(self.words(node) for node in self.shown()[1])

    def say_yes(self):
        """The person says yes to what waits in Inbox."""
        for action, sentence in questions(self.home.app("/api/apps/inbox/summary", token=self.inbox).json):
            answer = self.home.app("/api/apps/inbox/actions", {"action_id": action}, token=self.inbox)
            if answer.status == 200:
                self.asked.append(sentence)

    def wants(self):
        """What the app wanted, as Inbox said it. The sentence begins with the app and who published it, and goes on with how
        long a yes lasts."""
        found = [re.fullmatch(rf'"{NAME}" \(publisher key [0-9a-f-]+\) wants to (.+?[.]) This lasts until .+', said, re.DOTALL)
                 for said in self.asked]
        assert all(found), f"Inbox asked: {self.asked}"
        return [said[1] for said in found]

    def see(self, *wanted, without=None):
        """Waits for a screen with all of this on it, and says yes to what the app asks for in Inbox."""
        deadline = time.monotonic() + SECONDS
        while time.monotonic() < deadline:
            text = self.text()
            if all(re.search(want, text) for want in wanted) and not (without and without in text):
                return text
            self.say_yes()
            time.sleep(0.2)
        raise AssertionError(f"the app never showed {wanted}. It shows: {self.text()!r}. Inbox asked: {self.asked}")

    def send(self, path, action, **more):
        """One thing the person does. Home refuses it for a screen that was replaced meanwhile, and then they do it
        again on the newer one."""
        deadline = time.monotonic() + SECONDS
        while time.monotonic() < deadline:
            revision, nodes = self.shown()
            if action in [node.get("action") for node in nodes]:
                reply = self.home.post(path, {"app": self.app, "revision": revision, "action": action, **more})
                if reply.status in (200, 204):
                    return
                assert reply.status == 409, f"{action} answered {reply}"
            time.sleep(0.1)
        raise AssertionError(f"the app has no {action} on its screen: {self.text()!r}")

    def press(self, action, *wanted, without=None):
        self.send("/api/apps/home/frame/press", action)
        return self.see(*wanted, without=without)

    def type(self, action, text, *wanted):
        self.send("/api/apps/home/frame/submit", action, text=text)
        return self.see(*wanted)

    def turn_to(self, page, *wanted):
        self.send("/api/apps/home/frame/change", "page", value=page)
        return self.see(*wanted)


def say(words):
    print(f"  {words}", flush=True)


def set_up(tools, work):
    """Two Homes with the command set, one community, two contacts. Also the app's project in Ann's folder."""
    people_app, two_homes, v3home = tools

    class Homes:
        @staticmethod
        def home(name):
            return v3home.Home(work / name)
    homes = []
    for name in ("ann", "bob"):
        home = two_homes.fixed_home(Homes, name, people_app.lay_out)
        people_app.record(home)
        homes.append(home)
    ann, bob = homes
    project = ann.folder / NAME
    shutil.copytree(HERE, project, ignore=shutil.ignore_patterns("target", "dist", "*.py", "*.mjs", "*.md"))
    switched_off(ann, project)
    for home in homes:
        home.run("config", "set", "command_set", "true")
        # The two meet in this folder and not in the usual one, where another Home of yours could be.
        home.run("config", "set", "command_set_folder", work / "m")
    two_homes.join_homes(ann, bob)
    ann.enrol("Ann")
    bob.enrol("Bob")
    people_app.People(ann).ask(people_app.People(bob).own_id())
    people_app.accept(bob)
    for home in homes:
        assert home.until(lambda: people_app.connected(home), SECONDS), "the two people never became contacts"
    return ann, bob, project


def switched_off(ann, project):
    """Without the switch nothing of this is there: an app that names the package is refused as any unknown one."""
    code, _, why = ann.command("capsule", "build", project)
    assert code != 0 and "elastos:commands@0.1" in why, f"the app is built although the command set is off: {why}"
    say(f"switched off, Home does not know the package: {why.strip().splitlines()[-1][:160]}")


def journey(anns, bobs):
    """Everything the app can do, pressed and read on its own screen."""
    bobs.press("reach")
    anns.press("reach")
    for talk in (anns, bobs):
        talk.see("With", without="Let my contacts reach me")
        assert sorted(talk.wants()) == sorted((
            "receive the messages that your contacts write.", "receive the email that your contacts write.",
            "ring when a contact calls you, and to take the call.",
            "ring when a contact video calls you, and to take the call.")), f"Inbox asked: {talk.asked}"
        talk.asked.clear()
    say("each person allowed their app four things in Inbox, each in one sentence")

    anns.type("write", "Shall we talk?", "It arrived at their Home", "Their app is finished with it")
    assert anns.wants() == ['write messages to "Bob" as you.'], f"Inbox asked: {anns.asked}"
    bobs.see("They write: Shall we talk[?]")
    anns.type("email", "Friday: Come at eight.", "On its way: Friday")
    bobs.see("Email “Friday”: Come at eight[.]")
    bobs.type("reply", "I will.", "On its way: I will[.]")
    anns.see("Email “Re: Friday”: I will[.]")
    say("a message and an email arrive, the sender hears it, and the email is answered")

    anns.turn_to("calls", "Call")
    anns.press("call", "You call them")
    bobs.see("calls you")
    bobs.press("answer", "In a call. You hear a tone of about 440 Hz for [2-9]")
    anns.see("In a call. You hear a tone of about 660 Hz for [2-9]")
    anns.press("hang-up", "You hung up[.] You heard a tone of about 660 Hz")
    heard = re.search(r"You heard (a tone of about 440 Hz for [0-9.]+ seconds[.] \d+ pieces came, \d+ were lost)",
                      bobs.see("It has ended[.] You heard a tone"))
    say(f"a call: each side hears the other's sound. Bob heard {heard[1]}")

    anns.press("video", "You call them")
    bobs.see("calls you")
    bobs.press("answer", "@", "tone of about 440 Hz")
    anns.press("screen", "They see your screen", "@")
    video = bobs.see("Their screen: The plan for tomorrow", "440 Hz for [2-9]")
    assert ", 0 were lost" in video, f"on one computer nothing gets lost, whatever else comes in: {video!r}"
    bobs.press("hang-up", "You hung up")
    anns.see("It has ended")
    say("a video call: both see a moving picture, and Bob sees Ann's screen")

    anns.press("call", "You call them")
    bobs.see("calls you")
    bobs.press("hang-up", "You hung up")
    anns.see("They turned it down")
    say("Bob turns a call down, and Ann's app says so")

    anns.turn_to("streams", "Start my stream")
    bobs.turn_to("streams", "Receive their stream")
    anns.press("publish", "Stop my stream")
    bobs.press("watch", "Their stream says: number [0-9]+")
    paused = bobs.press("pause", "Go on")
    at = int(re.search(r"number (\d+)", paused)[1])
    bobs.press("go-on", "Pause", f"number ({'|'.join(str(at + more) for more in range(5, 60))})\\b")
    bobs.press("back")
    bobs.press("stop", "Receive their stream")
    anns.press("stop-mine", "Start my stream")
    say("a stream: Bob receives it, pauses, goes on, goes back and leaves")


def endings(tools, ann, bob, anns, ids, project_cid):
    """What goes wrong is said in Home's words for one of the five errors."""
    people_app, two_homes, _ = tools
    anns.turn_to("messages", "Send a message")
    bob.stop()
    anns.type("write", "Are you there?", "Not sent: this person's Home could not be reached")
    say("Bob's Home is off: unreachable")
    bob.start(env=two_homes.DIRECT)
    people_app.People(bob).remove("Ann")
    anns.type("write", "And now?", "Not sent: this was not accepted")
    say("Bob removed Ann from his contacts: rejected")
    ann.stop()
    ann.run("config", "set", "command_set", "false")
    ann.start(env=two_homes.DIRECT)
    refused = ann.launch(project_cid)
    assert refused.status != 200, f"the app starts although the command set is off again: {refused}"
    say("switched off again, Home no longer starts the app")


def windows(talks, ids):
    """Both Homes in browser windows, signed in, with the app open. They stay until you close them."""
    people = []
    for name, talk, contact in zip(("Ann", "Bob"), talks, ids):
        home = talk.home
        key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                             check=True, capture_output=True).stdout
        home.passkey.count += 1000
        people.append({"name": name, "home": home.origin, "id": base64.b64encode(home.passkey.id).decode(),
                       "key": base64.b64encode(key).decode(), "count": home.passkey.count, "target": talk.target,
                       "contact": contact})
    node = os.environ.get("V3_NODE") or shutil.which("node")
    assert node, "node is needed to open the two windows"
    # The passkeys go through standard input: a command line can be read by others.
    opened = subprocess.Popen([node, str(HERE / "windows.mjs")], stdin=subprocess.PIPE, text=True)
    opened.stdin.write(json.dumps(people))
    opened.stdin.close()
    while opened.poll() is None:
        # In front of the windows a person says yes in Inbox. For pictures nobody sits there.
        for talk in talks if os.environ.get("TALK_PICTURES") else ():
            talk.say_yes()
        time.sleep(0.5)
    assert opened.returncode == 0, "the windows did not open"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bin", required=True, type=Path, help="the folder with the built programs")
    parser.add_argument("--show", action="store_true", help="open both Homes in two browser windows")
    chosen = parser.parse_args()
    # Short, because the way between two Homes on one computer has a path of about 100 letters at most.
    # Not in /tmp: Home's release is signed here, and the signer wants a folder that nobody else can write above.
    cache = Path.home() / ".cache"
    cache.mkdir(mode=0o700, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="two-homes-", dir=cache)).resolve()
    tools = helpers(chosen.bin.resolve(), work)
    people_app, _, v3home = tools
    try:
        print("Two Homes start on this computer, for Ann and for Bob.", flush=True)
        ann, bob, project = set_up(tools, work)
        ids = {"ann": people_app.People(ann).own_id(), "bob": people_app.People(bob).own_id()}
        ann.build_app(project)
        apps = []
        for home in (ann, bob):
            # Each owner signs with a key of their own, so the app is a copy without the other one's record.
            bundle = home.folder / "to-sign" / NAME / "bundle"
            shutil.copytree(project / "dist/bundle", bundle, ignore=shutil.ignore_patterns("record.json"))
            accepted, cid = home.install_app(bundle, NAME)
            assert accepted, f"the app is refused at install: {cid}"
            home.add_app(bundle, cid)
            apps.append(cid)
        say("switched on, both owners installed the app")
        anns, bobs = (Talk(home, people_app.words, cid) for home, cid in zip((ann, bob), apps))
        anns.type("contact", ids["bob"], "With did:key", "Send a message")
        bobs.type("contact", ids["ann"], "With did:key", "Send a message")
        if chosen.show:
            print(f"Ann's Home: {ann.origin}/home/\nBob's Home: {bob.origin}/home/", flush=True)
            print("In each app the other person is chosen. Press \u201cLet my contacts reach me\u201d first. The app asks in Inbox\n"
                  "before it does something for the first time. Then go to the pages calls or streams.", flush=True)
            windows((anns, bobs), (ids["bob"], ids["ann"]))
            return 0
        journey(anns, bobs)
        endings(tools, ann, bob, anns, ids, apps[0])
        print("PASS two installed Homes with the command set", flush=True)
        return 0
    except (AssertionError, v3home.NoResult, v3home.NotConnected) as why:
        print(f"FAIL {why}", flush=True)
        for home in v3home.HOMES:
            print(f"--- the end of the log of {home.folder.name}:\n{home.last_log()}", file=sys.stderr)
        return 1
    finally:
        for home in v3home.HOMES:
            home.stop()
        if not os.environ.get("KEEP_TWO_HOMES"):
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
