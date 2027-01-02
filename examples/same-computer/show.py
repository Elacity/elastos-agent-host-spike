#!/usr/bin/env python3
"""Two Homes on this computer, two people, one app in each. The apps write to each other, first the usual
way and then through the pipe between the two Homes, and this program says what differs. See README.md beside this file.

  show.py --bin DIR           the whole show; DIR holds the built programs
  show.py --bin DIR --write   and then you write letters yourself, as Alice

It installs both Homes in a folder of its own and removes it at the end. It touches no other Home of yours.
Standard library only.
"""
import argparse
import contextlib
import json
import os
import re
import shutil
import socket
import sys
import tempfile
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
INBOX = "elastos://messaging/inbox/"
# The kinds of entries in which Home names an app, and how they are said here.
RECORDS = {"capsule_launch": "opened", "capability_requested": "asked for", "capability_denied": "denied",
           "capability_grant": "allowed", "capability_use": "used", "component.invoke.completed": "ended"}
PIPES = Path(f"/tmp/elastos-pipes-{os.geteuid()}")
SETTINGS = {"ELASTOS_CARRIER_MDNS": "0", "RUST_LOG": "warn,elastos_server::carrier=debug"}


def say(text=""):
    print(text, flush=True)


class Letters:
    """The app of one person, open in their Home."""

    def __init__(self, home, cid):
        self.home, self.count = home, 0
        opened = home.launch(cid)
        assert opened.status == 200, f"the app does not start: {opened}"
        self.app = opened.json["id"]
        home.settle(self.app, ("0. ",))

    def revision(self):
        return self.home.ok(f"/api/apps/home/frame?app={self.app}")["revision"]

    def type(self, field, text):
        reply = self.home.post("/api/apps/home/frame/submit", {
            "app": self.app, "revision": self.revision(), "action": field, "text": text})
        assert reply.status == 200, f"typing into the app answered {reply}"
        self.count += 1

    def look(self):
        """From now on the app shows what comes, once its owner allows it."""
        self.home.press(self.app, "look", self.revision())
        self.count += 1

    def choose(self, name):
        """The app asks whom its person means, and they choose this contact in Home's own list."""
        self.home.press(self.app, "choose", self.revision())
        self.count += 1
        inbox, found = self.home.open_app("inbox"), []

        def offered():
            shown = self.home.app("/api/apps/inbox/summary", token=inbox).json["notifications"]["entries"]
            found[:] = [one["action_id"] for card in shown for one in card.get("answers", ()) if one["label"] == name]
            return found
        assert self.home.until(offered), f"Home does not offer {name}"
        done = self.home.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=inbox)
        assert done.status == 200, f"choosing {name} was refused: {done}"

    def comes(self):
        """The next line, which nobody pressed for."""
        self.count += 1
        return self.line()

    def line(self):
        """What the app shows after the last press. The owner allows what the app asks for."""
        mark = f"{self.count}. "
        return self.home.settle(self.app, (mark,)).split(mark, 1)[1].strip()


def install_home(case, name, people_app):
    with contextlib.closing(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) as probe:
        probe.bind(("127.0.0.1", 0))
        address = f'carrier_bind_addr = "127.0.0.1:{probe.getsockname()[1]}"\n'

    def edit(home):
        (home.data / "config.toml").write_text(address)
        people_app.lay_out(home)
    home = case.home(name).install(edit)
    people_app.record(home)
    return home


def install_letters(home, built):
    """The app from letters.rs, made with the installed program as any maker does, and signed by this Home's owner."""
    if not built:
        home.run("capsule", "init", "letters")
        project = home.folder / "letters"
        shutil.copyfile(HERE / "letters.rs", project / "src/lib.rs")
        import v3home
        pins = {f"elastos:{package}": v3home.sha(project / "wit" / package.replace("@", "-") / "package.wit")
                for package in ("core@0.1", "ui@0.2", "messaging@0.1")}
        v3home.edit_manifest(project, wit_interfaces=pins, asks=[
            {"resource": INBOX + verb, "actions": ["message"]} for verb in ("send", "next_event")])
        home.build_app(project)
        built.append(project / "dist/bundle")
    bundle = home.folder / "to-sign/letters/bundle"
    shutil.copytree(built[0], bundle, ignore=shutil.ignore_patterns("record.json"))
    accepted, cid = home.install_app(bundle, "letters")
    assert accepted, f"the app is refused: {cid}"
    return cid


def recorded(home):
    """What this Home wrote down about its apps since it started, oldest first, without the numbers that always differ."""
    runtime = json.loads((home.data / "home-runtime-coords.json").read_text())

    def ask(path, body=None, **headers):
        request = urllib.request.Request(runtime["api_url"] + path, data=body and json.dumps(body).encode(),
                                         headers={"Content-Type": "application/json", **headers})
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=30) as answer:
            return json.loads(answer.read())
    token = ask("/api/auth/attach", {"secret": runtime["attach_secret"], "scope": "shell"})["token"]
    lines = []
    for event in reversed(ask("/api/audit?limit=1000", Authorization=f"Bearer {token}")["events"]):
        kind, about = event.get("event_type", event["type"]), event.get("details", event)
        if kind in RECORDS:
            what = about.get("capsule_name") or about["resource"].replace(INBOX, "")
            end = about.get("outcome") or {True: "ok", False: "refused"}.get(about.get("success"), "")
            lines.append(f"{RECORDS[kind]} {what} {end}".strip())
    return lines


def ways(home, since):
    """Which way each connection to the other Home took, by the logs of both processes of this Home. The first one has the
    contacts and sends the letters. It starts the second one, which runs the apps and begins a new log at each start."""
    logs = home.log.read_bytes()[since:] + (home.data / "logs/runtime.log").read_bytes()
    text = re.sub(r"\x1b\[[0-9;]*m", "", logs.decode(errors="replace"))
    return re.findall(r'Carrier peer connected.*?way="(\w+)"|way="(\w+)".*?Carrier peer connected', text)


def pipes():
    """The pipes that are here now. Your own Home may have its two beside those of the show."""
    return {file for file in PIPES.iterdir() if file.is_socket()} if PIPES.is_dir() else set()


def restart(homes, pipe):
    """Both Homes start again with or without the pipe: how long the log of each was before."""
    for home in homes:
        home.stop()
        home.run("config", "set", "same_computer_pipe", "true" if pipe else "false")
    before = [home.log.stat().st_size for home in homes]
    for home in homes:
        home.start(env=SETTINGS)
    return before


def conversation(alice, bob):
    """Alice writes, Bob's app gets it and answers, and each hears what became of it."""
    said = []
    for who, name in ((alice, "Alice"), (bob, "Bob")):
        who.look()
        said.append(f"{name}: {who.line()}")
    alice.choose("Bob")
    said.append("Alice: " + alice.line())
    alice.type("letter", "Dear Bob, are you far away?")
    said += ["Alice: " + alice.line(), "Bob: " + bob.comes(), "Alice: " + alice.comes()]
    bob.type("letter", "No, I am here")  # to the sender of the letter, whom his app never chose
    said += ["Bob: " + bob.line(), "Alice: " + alice.comes(), "Bob: " + bob.comes()]
    return said


def round_of(name, homes, cids, pipe):
    others = pipes()
    before = restart(homes, pipe)
    apps = [Letters(home, cid) for home, cid in zip(homes, cids)]
    say(f"\n{name}")
    new = len(pipes() - others)
    say(f"  pipes of these two Homes in {PIPES}: {new}")
    assert new == (4 if pipe else 0), "each of the two Homes has two processes, and each of these its pipe"
    said = conversation(*apps)
    for line in said:
        say(f"  {line}")
    kept = [recorded(home) for home in homes]
    took = [{way for pair in ways(home, size) for way in pair if way} for home, size in zip(homes, before)]
    say(f"  the connection each Home made: Alice's {sorted(took[0])}, Bob's {sorted(took[1])}")
    return apps, said, kept, took


def show(case, options, people_app, two_homes, connection_modules):
    say("Two Homes are being installed on this computer, one for Alice and one for Bob ...")
    alice, bob = install_home(case, "alice", people_app), install_home(case, "bob", people_app)
    two_homes.join_homes(alice, bob)
    alice.enrol("Alice")
    bob.enrol("Bob")
    connection_modules.meet(alice, bob, "with the two new Homes")
    say("Alice and Bob are contacts. Each gets the app Letters.")
    built, homes = [], (alice, bob)
    cids = [install_letters(home, built) for home in homes]

    usual = round_of("1. The usual way: both owners switched the pipe off", homes, cids, False)
    pipe = round_of("2. Through the pipe, as Homes do it when nobody changes that", homes, cids, True)
    assert usual[3] == [{"usual"}, {"usual"}], f"without the pipe a call took another way: {usual[3]}"
    assert pipe[3] == [{"pipe"}, {"pipe"}], f"with the pipe a call took another way: {pipe[3]}"
    assert usual[1] == pipe[1], "the apps saw a difference"
    say("\n3. What differs")
    say("  what the two apps saw: nothing differs")
    for name, one, two in zip(("Alice", "Bob"), usual[2], pipe[2]):
        assert "ended next_event ok" in one, f"{name}'s Home recorded no letter: {one}"
        assert one == two, f"the records of {name}'s Home differ:\n{one}\n{two}"
        say(f"  what {name}'s Home recorded: nothing differs in {len(one)} entries:\n    {', '.join(one)}")
    if options.write:
        letters, theirs = pipe[0]
        say("\nWrite to Bob, one line at a time. An empty line ends the show.")
        with contextlib.suppress(EOFError):
            while line := input("Alice: ").strip():
                letters.type("letter", line)
                say(f"  Alice's app: {letters.line()}")
                say(f"  Bob's app:   {theirs.comes()}")
                letters.comes()


def main():
    parse = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parse.add_argument("--bin", required=True, help="the folder with the built programs")
    parse.add_argument("--write", action="store_true", help="write letters yourself at the end")
    options = parse.parse_args()
    # The signer refuses a folder that other people can write above, so the Homes are not in /tmp.
    safe = Path.home() / ".cache/elastos-same-computer"
    safe.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="show-", dir=safe))
    os.environ.update(V3_BIN=str(Path(options.bin).resolve()), V3_WORK=str(work), V3_SAFE=str(safe),
                      V3_REAL_HOME=os.environ["HOME"], V3_START="gateway")
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    import connection_modules
    import people_app
    import two_homes
    import v3home
    try:
        show(v3home.Case(), options, people_app, two_homes, connection_modules)
    finally:
        for home in v3home.HOMES:
            home.stop()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
