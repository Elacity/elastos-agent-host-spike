"""CARRIER-1: the owner chooses the signed module that connects their Home. A part of path 9.

Two installed Homes with two people. Each owner installs, approves and chooses the example module of
examples/connection-module, which is compiled here as a publisher would do it. The two people then find each other
over it, the module is damaged, and the owners go back to the built-in connection.
"""
import contextlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
from pathlib import Path

import people_app
import two_homes
import two_places
import v3home
from v3home import ROOT, NoResult, NotConnected, edit_manifest

CONNECTION = "/api/apps/system/connection"
SOURCE = ROOT / "examples/connection-module/same_computer.rs"
NOT_FOR_A_PERSON = re.compile(r"\b([Ii]nternet|[Nn]etworks?|[Cc]arrier|DID|did:key)\b")
NAME = "same-computer"


def built_in(home):
    """The port of the built-in connection, from the Home's own settings."""
    return int(re.search(r'carrier_bind_addr = "127\.0\.0\.1:(\d+)"', (home.data / "config.toml").read_text())[1])


def is_open(port):
    """Whether some program has this UDP port."""
    with contextlib.closing(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) as probe:
        try:
            probe.bind(("127.0.0.1", port))
        except OSError:
            return True
    return False


def ports(home):
    """Every UDP port on which a process of this Home takes packets from anybody."""
    own = {home.host, *(pid for pid, _ in home.children())}
    if sys.platform == "darwin":
        told = subprocess.run(["lsof", "-nP", "-a", "-iUDP", "-p", ",".join(map(str, own)), "-Fn"], capture_output=True,
                              text=True).stdout
        return {int(line.rsplit(":", 1)[1]) for line in told.splitlines()
                if re.fullmatch(r"n\S*:\d+", line) and "->" not in line}
    sockets = {}
    for table in ("/proc/net/udp", "/proc/net/udp6"):
        with contextlib.suppress(OSError):
            for row in map(str.split, Path(table).read_text().splitlines()[1:]):
                if not int(row[2].rsplit(":", 1)[1], 16):
                    sockets[f"socket:[{row[9]}]"] = int(row[1].rsplit(":", 1)[1], 16)
    found = set()
    for pid in own:
        for held in Path(f"/proc/{pid}/fd").glob("*"):
            with contextlib.suppress(OSError):
                found.add(sockets.get(os.readlink(held)))
    return found - {None}


def restart(home):
    home.stop()
    home.start(env=two_homes.DIRECT)


def seen(home):
    """What System shows its owner about the connection."""
    reply = home.app(CONNECTION, token=home.open_app("system"))
    if reply.status == 404:
        raise NotConnected("System has no place to choose a connection")
    assert reply.status == 200, f"System does not show the connection: {reply}"
    return reply.json


def save(home, cid, passkey=False):
    """What System's Save choice does, in one window."""
    window, change = home.open_app("system"), {"bundle_cid": cid}
    proof = home.step_up("system.connection.set", change, window) if passkey else ""
    return home.app(CONNECTION, dict(change, step_up_token=proof), token=window)


def make_module(home, name=NAME, code=None):
    """The publisher's bundle: the compiled library and its manifest."""
    folder = home.folder / name / "bundle"
    folder.mkdir(parents=True)
    source = folder.parent / "module.rs"
    source.write_text(code or SOURCE.read_text())
    done = subprocess.run(["rustc", "--edition", "2021", "-O", "-C", "panic=abort", "--crate-type", "cdylib",
                           "-o", str(folder / "module.bin"), str(source)], cwd=home.folder, env=home.env,
                          capture_output=True, text=True)
    if done.returncode:
        raise NoResult(f"the example module does not compile: {done.stderr[-400:]}")
    os.chmod(folder / "module.bin", 0o644)
    (folder / "capsule.json").write_text("{}")
    claim = "elastos://carrier"
    edit_manifest(
        folder, schema="elastos.capsule/v1", name=name, version="0.1.0", role="provider", type="native-provider",
        execution="native-provider", runtime_abi="elastos.carrier-library/v1", entrypoint="module.bin", provides=claim,
        authority={"reason": "Connects Homes on one computer", "audit_events": ["module.used"], "capabilities": [
            {"resource": claim + "/*", "actions": ["message"], "operations": ["send"]}]})
    return folder


def card(home, cid):
    """The one card in Inbox that asks for this module."""
    reply = home.app("/api/apps/inbox/summary", token=home.open_app("inbox"))
    assert reply.status == 200, f"Inbox does not open: {reply}"
    found = [entry for entry in reply.json["notifications"]["entries"] if cid in json.dumps(entry)]
    assert len(found) == 1, f"Inbox has {len(found)} cards for the module"
    return found[0]


def install_and_approve(home, bundle):
    name = bundle.parent.name
    own = home.folder / "to-sign" / name / "bundle"
    shutil.copytree(bundle, own)
    accepted, cid = home.install_app(own, name)
    assert accepted, f"a signed module of an approved publisher is refused: {cid}"
    assert save(home, cid, passkey=True).status == 409, "a module can be chosen before its approval"

    asked = card(home, cid)
    words = f"{asked['title']}\n{asked['body']}"
    assert name in words and "runs as part of Home itself" in words, f"the card does not say plainly what it asks: {words}"
    assert not NOT_FOR_A_PERSON.search(words), f"the card has a word that no person should have to know: {words}"
    inbox = home.open_app("inbox")
    action = {"action_id": asked["action_ref"]["action_id"]}
    reply = home.app("/api/apps/inbox/actions", action, token=inbox)
    assert reply.status != 200, "a module is approved without a passkey"
    proof = home.step_up("provider.install.approve", asked["request_binding"], inbox)
    reply = home.app("/api/apps/inbox/actions", dict(action, step_up_token=proof), token=inbox)
    assert reply.status == 200, f"the owner cannot approve the module: {reply}"

    now = seen(home)
    assert [entry["name"] for entry in now["modules"] if entry["bundle_cid"] == cid] == [name], \
        f"System does not list the module: {now}"
    assert now["chosen"] is None and now["in_use"] is None, f"approving a module already chose it: {now}"
    assert save(home, cid).status == 403, "a module is chosen without a passkey"
    reply = save(home, cid, passkey=True)
    assert reply.status == 200, f"the owner cannot choose the module: {reply}"
    assert reply.json["chosen"] == cid and reply.json["restart_needed"], f"System does not ask for a restart: {reply}"
    assert reply.json["in_use"] is None and is_open(built_in(home)), "the choice took effect before the restart"
    return cid


def uses(home, cid):
    """This Home connects through this module and through nothing else."""
    now = seen(home)
    assert now["in_use"] == cid and now["problem"] is None, f"after the restart Home does not use the module: {now}"
    assert not now["restart_needed"], f"System still asks for a restart: {now}"
    assert not is_open(built_in(home)), "the built-in connection is open beside the module"
    open_ports = ports(home)
    assert len(open_ports) == 1, f"not only the module takes packets for this Home, but also others: {open_ports}"


def uses_the_built_in(home):
    now = seen(home)
    assert now["in_use"] is None and now["problem"] is None and not now["restart_needed"], \
        f"after the restart Home does not use the built-in connection: {now}"
    assert is_open(built_in(home)), "the built-in connection is not open"


def meet(alice, bob, how):
    """Alice asks Bob to be a contact and Bob says yes. Both ways cross the connection between their Homes."""
    people_app.People(alice).ask(people_app.People(bob).own_id())
    people_app.accept(bob)
    for home in (alice, bob):
        if not home.until(lambda: people_app.connected(home)):
            raise NoResult(f"{how}: the two people never became contacts")


def part(alice, bob):
    """Both take the other out of their contacts, so that they can meet again."""
    for home in (alice, bob):
        for row in people_app.connected(home):
            try:
                people_app.People(home).remove(row["display_name"])
            except (AssertionError, NoResult):
                # Home may have heard from the other person's Home, after this list was read, that they are parted. Then
                # People has no such contact, or its open page says "No longer connected" and has no Remove any more.
                # Else what went wrong stays what it was: a wait that ran out is no failure of Home.
                if not home.until(lambda: not people_app.connected(home), 5):
                    raise
        assert not people_app.connected(home), "a removed contact is still there"


def damage(home, cid):
    """One byte of the installed library changes."""
    place = next(path for path in (home.data / "capsules/by-cid").glob("**/module.bin") if cid in str(path))
    content = bytearray(place.read_bytes())
    content[len(content) // 2] ^= 1
    place.chmod(0o644)
    place.write_bytes(content)


def ends_home(home):
    """A module that ends Home's own process while it starts. The owner gets back into Home without any help."""
    code, start = SOURCE.read_text(), "    let host = &*host;\n"
    if code.count(start) != 1:
        raise NoResult("the example module does not start where this test looks for it")
    cid = install_and_approve(home, make_module(home, "ends-home", code.replace(start, start + "    std::process::abort();\n")))
    home.stop()
    ended = 0
    while True:
        try:
            home.start(env=two_homes.DIRECT)
            now = seen(home)
            break
        except (AssertionError, OSError) as why:
            ended += 1
            print(f"start {ended} with a module that ends Home: {why}", file=sys.stderr)
            assert ended < 4, f"the owner is kept out of Home by a module: {why}"
            home.stop()
    assert ended or home.way == "home", "the module was meant to end Home and did not"  # its controller starts it again
    assert now["chosen"] == cid and now["in_use"] is None and "in a row" in now["problem"], \
        f"Home does not say why it left the module out: {now}"
    gone = home.app(CONNECTION + "/remove", {"bundle_cid": cid}, token=home.open_app("system"))
    assert gone.status == 200 and gone.json["chosen"] is None and cid not in json.dumps(gone.json["modules"]), \
        f"the owner cannot remove a module that ended Home: {gone}"
    restart(home)
    uses_the_built_in(home)


def direct_line(alice, bob):
    """The module that comes with Home: an address goes from one owner to the other, and their Homes keep the line."""
    part(alice, bob)
    places = [two_places.Place(home) for home in (alice, bob)]
    for place in places:
        place.choose()
        uses(place.home, two_places.OWN)
    address = two_places.journey(*places, "127.0.0.1")
    alice_, bob_ = places
    two_places.ended(alice_, bob_)
    status, shown = bob_.addresses()
    bob_.addresses({"remove": {"id": shown["lines"][0]["id"]}})
    status, shown = bob_.addresses({"add": {"name": "Alice", "text": address}})
    assert status == 200, f"an address that was used up cannot be typed in again: {shown}"
    assert bob_.becomes("Alice", "ended", 60) is not None, "an address opens a line that its maker has ended"
    for place in places:
        place.choose(None)
        uses_the_built_in(place.home)


def prove(case):
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "chat-room")))
    alice, bob = (two_homes.fixed_home(case, name, people_app.lay_out) for name in ("connection-alice", "connection-bob"))
    for home in (alice, bob):
        people_app.record(home)
    two_homes.join_homes(alice, bob)
    alice.enrol("Alice")
    bob.enrol("Bob")
    for home in (alice, bob):
        now = seen(home)
        # A program that can load a module brings one of its own.
        brought = [entry["bundle_cid"] for entry in now["modules"]]
        assert now["chosen"] is None and brought == ([two_places.OWN] if now["supported"] else []), \
            f"a new Home does not have the built-in connection: {now}"
        uses_the_built_in(home)
    if not now["supported"]:
        reply = save(alice, "any")
        assert reply.status == 409 and is_open(built_in(alice)), f"Home takes a module that it cannot load: {reply}"
        assert now["unsupported"] and not NOT_FOR_A_PERSON.search(now["unsupported"]), f"System does not say why: {now}"
        raise NotConnected(f"the program of this build for {sys.platform} is one static file and cannot load a library; "
                           "System says so, and Home keeps the built-in connection. V3_RUNTIME=glibc tries the other "
                           "program of a Linux release")

    bundle = make_module(alice)
    chosen = {home: install_and_approve(home, bundle) for home in (alice, bob)}
    for home in (alice, bob):
        restart(home)
        uses(home, chosen[home])
    meet(alice, bob, "over the module")
    restart(alice)
    uses(alice, chosen[alice])

    # The file is not the approved one any more. Home runs, says why it is not connected, and offers the way back.
    alice.stop()
    damage(alice, chosen[alice])
    alice.start(env=two_homes.DIRECT)
    now = seen(alice)
    assert now["in_use"] is None and now["chosen"] == chosen[alice] and now["problem"], \
        f"Home does not say that the module is damaged: {now}"
    assert not NOT_FOR_A_PERSON.search(now["problem"]), f"System has a word that no person should have to know: {now}"
    assert not is_open(built_in(alice)) and not ports(alice), "Home connects in another way than its owner chose, without a word"
    assert people_app.connected(alice), "Alice's contacts are gone"
    for home in (alice, bob):
        reply = save(home, None)
        assert reply.status == 200 and reply.json["chosen"] is None, f"the owner cannot go back: {reply}"
        restart(home)
        uses_the_built_in(home)
    part(alice, bob)
    meet(alice, bob, "over the built-in connection again")
    ends_home(alice)
    direct_line(alice, bob)
    return ("the owner installs a signed module, reads in Inbox that it runs as part of Home, approves it and chooses it "
            "with the passkey; after a restart Home uses only that module, and two people become contacts over it; a "
            "damaged module is not loaded, Home runs and says why, and the owner is back on the built-in connection "
            "without a passkey, where the two people find each other again; a module that ends Home is left out after two "
            "starts, and its owner is back in Home; with "
            "the module that comes with Home one owner makes an address, the other adds it, they become contacts and "
            "write to each other, the line comes back after a restart of each Home, a Home that is off is shown so, and "
            "a line that one owner ended opens for nobody")
