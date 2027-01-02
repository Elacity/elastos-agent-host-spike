"""Two people with a Home each: a WebSpace goes from its maker to somebody else, and a file from one friend to another.

Alice makes the readers' club and offers it. Bob finds it in Marketplace, lets it in, uses it, takes its new version, and
loses it when Alice withdraws it. Then Alice shares files with Bob, and he reads them at `did://` and her identity, in
Library and in an app of another maker. Two real installed Homes in a folder of their own. It needs the programs of a build, and
kubo, the store that keeps shared files. No build makes that one; every installed Home has it as bin/kubo:

    CARGO_TARGET_DIR=$PWD/target scripts/v3-installed-binary-acceptance.sh --build-only --path 13
    python3 examples/club-webspace/two-homes.py target/release <kubo>
"""
import base64
import hashlib
import importlib.util
import json
import os
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("in_a_home", HERE / "in-a-home.py")
one = importlib.util.module_from_spec(spec)
spec.loader.exec_module(one)
CLUB, NAME = one.CLUB, one.NAME
LIST = "/api/apps/marketplace/capsules"
SHARE = "/api/apps/home/share-file/"
SPACES = "localhost://WebSpaces"


def said(answer):
    """What Library read to the person, when Home refused."""
    return json.loads(answer)["message"]


class Market:
    """What the Marketplace page of a Home asks for."""

    def __init__(self, home):
        self.home, self.token = home, home.open_app("marketplace")

    def all(self):
        reply = self.home.app(LIST, token=self.token)
        assert reply.status == 200, f"Marketplace answered {reply}"
        return reply.json

    def offer(self, version):
        found = []

        def arrived():
            found[:] = [row for row in self.all()["capsules"] if (row["name"], row["version"]) == (NAME, version)]
            return found
        assert self.home.until(arrived, 180), f"version {version} of the club never came to this Marketplace"
        return found[0]

    def install(self, offer):
        return self.home.app(LIST + "/install", offer["announcement"], token=self.token)


def approve(home, offer):
    """The owner compares the key on Home's own card and says yes with the passkey."""
    base = "/api/home/publisher-trust/"
    card, = [card for card in home.ok(base + "waiting", {})["requests"] if card["did"] == offer["publisher_did"]]
    assert card["fingerprint"] == offer["publisher_fingerprint"], f"the card shows another key: {card}"
    token = home.step_up("home.publisher-trust.approve", {key: card[key] for key in ("request_id", "did", "fingerprint")})
    home.ok(base + "approve", {"request_id": card["request_id"], "step_up_token": token})


def seal_and_publish(home, version, **changes):
    """The maker's two commands. The notice that goes out."""
    about = dict(json.loads((HERE / "about.json").read_text()), **changes)
    (home.folder / "about.json").write_text(json.dumps(about))
    sealed = home.folder / f"club-{version}.wasm"
    home.run("webspace", "built", "seal", HERE / "fixtures/readers_club.wasm", "--about", home.folder / "about.json",
             "--out", sealed)
    lines = home.run("webspace", "built", "publish", sealed, "--version", version).splitlines()
    return json.loads([line for line in lines if line.startswith("{")][-1])["payload"]


def a_webspace_goes_round(alice, bob, say):
    say("2. Alice seals the club, says that everybody may read and add there, and offers it")
    first = seal_and_publish(alice, "1.0.0", everybody=["read", "add"])

    say("3. Bob finds it in Marketplace, and reads what it is before anything of it is fetched")
    market, offer = Market(bob), None
    offer = market.offer("1.0.0")
    for told in ("Shared shelf (shelf): Texts, pictures", "Everybody on this Home who has a Profile", "closed box"):
        assert told in offer["human_asks"], f"the offer does not say {told!r}: {offer['human_asks']}"
    before = one.Owner(bob).names(SPACES)
    reply = market.install(offer)
    assert reply.status == 409 and reply.json["code"] == "publisher_trust_required", f"it came without a yes: {reply}"
    assert not (bob.data / "built-webspaces").exists(), "something of it is here before Bob said yes"
    approve(bob, offer)
    reply = market.install(offer)
    assert reply.status == 200 and reply.json == {"webspace": NAME}, f"it does not come: {reply}"
    owner = one.Owner(bob)
    assert bob.until(lambda: NAME in owner.names(SPACES), 60), \
        f"Library does not show it: {bob.run('webspace', 'built', 'show')}"
    assert owner.names(SPACES) == sorted([*before, NAME]), owner.names(SPACES)

    say("4. Bob has no key and needs none. Library puts a text in, and the club's own rule still holds")
    done, why = owner.puts("shelf/Lenz.txt", "Lenz went across the mountains.")
    assert done, f"Bob cannot put a text in: {why}"
    done, why = owner.puts("shelf/strange.exe", "MZ")
    assert not done and "The shelf takes texts" in said(why), f"the club's rule: {why}"
    done, why = owner.puts("lent/new.json", '{"book": "Lenz", "from": "Bob"}')
    assert done and "Lenz" in owner.reads(f"{CLUB}/lent/_all.json"), f"Bob cannot put a row in: {why}"

    say("5. A program or an agent reads the same in one signed form")
    form = json.loads(owner.reads(f"{CLUB}/_about.json"))
    assert form["publisher_did"] == first["publisher_did"], form
    methods = {method["id"]: method for method in form["interface"]["methods"]}
    row = methods["lent.add"]
    assert row["resource"] == f"{CLUB}/lent/*" and row["input_schema"]["required"] == ["book", "from"], row
    whole = bob.app("/api/capsules/interfaces").json["from_other_makers"]
    assert [(entry["kind"], entry["name"]) for entry in whole] == [("webspace", NAME)], whole
    assert whole[0]["interface"] == form["interface"], "the two places say two things"
    say(f"     {len(methods)} things can be done there: {', '.join(sorted(methods))}")

    say("6. Alice makes a new version. It comes when Bob says so, and his things are in it")
    seal_and_publish(alice, "1.1.0", everybody=["read", "add"], title="Readers' Club of Alice")
    newer = market.offer("1.1.0")
    assert newer["install_state"] == "update", f"Marketplace says {newer['install_state']}"
    reply = market.install(newer)
    assert reply.status == 200, f"the new version does not come: {reply}"
    assert bob.until(lambda: owner.ask("read", uri=f"{CLUB}/_about.txt")[0]
                     and "Readers' Club of Alice" in owner.reads(f"{CLUB}/_about.txt"), 60), "the old version stays"
    assert owner.reads(f"{CLUB}/shelf/Lenz.txt") == "Lenz went across the mountains.", "Bob's text is gone"
    reply = market.install(offer)
    assert reply.status == 400 and "a newer version" in reply.json["message"], f"the older one came back: {reply}"

    say("7. Alice withdraws it. Bob's Home hears it, and the club goes. His own copies stay")
    alice.run("catalog", "revoke", newer["bundle_cid"], "--reason", "A fault in the rules")
    bob.run("catalog", "refresh", "--publisher", newer["publisher_did"])
    assert bob.until(lambda: NAME not in owner.names(SPACES), 60), "a withdrawn WebSpace is still open"
    here, = market.all()["webspaces"]
    assert "withdrew it" in here["state"], f"Marketplace does not say why it is closed: {here}"
    copies = f"{owner.root}/Documents/WebSpaces/{NAME}"
    assert owner.reads(f"{copies}/shelf/Lenz.txt") == "Lenz went across the mountains."
    reply = bob.app(LIST + "/remove-webspace", {"name": NAME, "sha256": here["sha256"]}, token=market.token)
    assert reply.status == 200 and market.all()["webspaces"] == [], f"Bob cannot remove it: {reply}"


def share(home, uri, person):
    """What Home's sheet "Share with one person" sends."""
    asked = {"request_id": os.urandom(12).hex(), "uri": uri, "person": person, "note": ""}
    assert home.until(lambda: home.post(SHARE + "send", asked).status == 200, 60), \
        f"the file is not shared: {home.post(SHARE + 'send', asked)}"


def files_have_an_address(alice, bob, hers, say):
    import notes_app
    say("8. Alice shares three files with Bob. They stand at did:// and her identity, in his Library")
    mine, his = one.Owner(alice), one.Owner(bob)
    his_id, texts = one.identity(bob), {"Rent.txt": "the rent is due", "Old.txt": "an old plan", "Plan.txt": "a plan"}
    for name, text in texts.items():
        uri = f"{mine.root}/Documents/{name}"
        mine.does("write", uri=uri, data=base64.b64encode(text.encode()).decode())
        share(alice, uri, his_id)
    assert "did" in his.names(SPACES), his.names(SPACES)
    folder = f"{SPACES}/did/{hers.removeprefix('did:')}"
    assert bob.until(lambda: his.ask("list", uri=folder)[0] and his.names(folder) == sorted(texts), 180), \
        f"Bob does not see what Alice shares: {his.ask('list', uri=folder)}"
    assert his.reads(f"{folder}/Rent.txt") == texts["Rent.txt"], "Library reads another text"
    people = his.does("list", uri=f"{SPACES}/did")["objects"]
    say(f"     under did:// Bob sees {', '.join(row['name'] for row in people)}")
    own = f"{SPACES}/did/{his_id.removeprefix('did:')}"
    assert his.names(own) == [], "Bob shares nothing, and something stands there"
    assert mine.names(f"{SPACES}/did/{hers.removeprefix('did:')}") == sorted(texts), "Alice does not see what she shares"
    done, why = his.ask("write", uri=f"{folder}/New.txt", data=base64.b64encode(b"x").decode())
    assert not done, "Bob wrote into what Alice shares"

    say("9. An app of another maker reads it like any file. It knows nothing of people or of sharing")
    notes_app.NOTE = f"{folder}/Rent.txt"
    bob.run("capsule", "init", notes_app.APP)
    accepted, cid = bob.install_app(notes_app.build(bob, bob.folder / notes_app.APP, "0.2.0", notes_app.SHOW), notes_app.APP)
    assert accepted, f"the app was refused: {cid}"
    seen = bob.settle(bob.launch(cid).json["id"], ("0.2.0 ",))
    assert seen.startswith("0.2.0 read ok"), f"the app says: {seen}"
    say(f"     the app: {seen}")

    say("10. Alice takes one back. Her Home refuses it, and Bob reads why")
    alice.ok(SHARE + "stop", {"uri": f"{mine.root}/Documents/Old.txt", "person": his_id})
    done, why = his.ask("read", uri=f"{folder}/Old.txt")
    assert not done and "no longer shared with you" in said(why), f"a share that was stopped: {why}"

    say("11. Alice's Home is off. What Bob opened is here, and for the rest Home says that hers does not answer")
    alice.stop()
    assert his.reads(f"{folder}/Rent.txt") == texts["Rent.txt"], "what he opened before is gone"
    done, why = his.ask("read", uri=f"{folder}/Plan.txt")
    assert not done and "does not answer now" in said(why), f"a Home that is off: {why}"
    assert his.names(folder) == sorted(texts), "the list is another one when her Home is off"


def with_kubo(home, kubo):
    """Put the real store into this Home, as a release brings it."""
    from v3home import script, sha
    program, folder, key = home.data / "bin/kubo", home.data / "capsules/kubo", home.platform_key()
    folder.mkdir(parents=True)
    shutil.copyfile(kubo, program)
    program.chmod(0o755)
    shutil.copy(program, folder / "ipfs")
    (folder / "capsule.json").write_text(json.dumps({
        "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.1.0", "role": "content", "type": "data",
        "projections": ["content"], "entrypoint": "ipfs", "requires": []}))
    row = {"release_path": "kubo.tar.gz", "extract_path": "kubo/ipfs", "install_path": "bin/kubo",
           "checksum": "sha256:" + sha(program), "size": program.stat().st_size,
           "cid": script("holder-canary-fixture").raw_cid(hashlib.sha256(program.read_bytes()).digest())}
    place = home.data / "components.json"
    manifest = json.loads(place.read_text())
    manifest["external"]["kubo"] = {"platforms": {key: row}, "capsule_metadata": {
        "role": "content", "type": "data", "install_path": "capsules/kubo",
        "platforms": {key: dict(row, extract_path="kubo", install_path="capsules/kubo")}}}
    place.write_text(json.dumps(manifest, sort_keys=True) + "\n")


def walk(case, kubo, say):
    import people_app
    from two_homes import fixed_home, join_homes
    say("1. Alice and Bob have a Home each, and are contacts")

    def lay_out(home):
        people_app.lay_out(home)
        with_kubo(home, kubo)
    alice, bob = (fixed_home(case, name, lay_out) for name in ("alice", "bob"))
    for home in (alice, bob):
        people_app.record(home)
    join_homes(alice, bob)
    alice.enrol("Alice")
    bob.enrol("Bob")
    hers = one.identity(alice)
    people = people_app.People(alice)
    people.add(one.identity(bob), "Send a contact request to this person?")
    people.press("add.wanted", "Request sent.")
    people_app.accept(bob)
    for home in (alice, bob):
        assert home.until(lambda: people_app.connected(home), 300), "they never became contacts"
    a_webspace_goes_round(alice, bob, say)
    files_have_an_address(alice, bob, hers, say)


class Homes:
    """The part of a test's case that two_homes needs."""

    def __init__(self, work):
        self.work, self.all = work, []

    def home(self, name):
        import v3home
        self.all.append(v3home.Home(self.work / name))
        return self.all[-1]


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    assert Path(sys.argv[2]).is_file(), f"there is no kubo at {sys.argv[2]}"
    homes = Homes(one.prepare(sys.argv[1]))
    import v3home
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", "marketplace")))
    try:
        walk(homes, sys.argv[2], lambda line: print(line, flush=True))
    finally:
        for home in homes.all:
            home.stop()
    print("Every step was as said.")


if __name__ == "__main__":
    main()
