"""The readers' club in a whole Home, from the first look to the end of its stay.

A real installed Home, its owner with a passkey and a Profile, Library, and an app of another maker that saves a file and
reads it again. Everything happens in a folder of its own. It needs the programs of a build:

    CARGO_TARGET_DIR=$PWD/target scripts/v3-installed-binary-acceptance.sh --build-only --path 13
    python3 examples/club-webspace/in-a-home.py target/release
"""
import base64
import json
import os
import re
import sys
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
NAME = "readers.club"
CLUB = f"localhost://WebSpaces/{NAME}"
WORDS = "Who wants to read Lenz with me?"
PART = 512 * 1024


def prepare(programs):
    """What the runner of the installed-program tests sets for each of them."""
    place = Path.home() / ".cache/elastos-club"
    place.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.umask(0o077)
    work = tempfile.mkdtemp(prefix="club-", dir=place)
    os.environ.update(V3_BIN=str(Path(programs).resolve()), V3_SAFE=str(place), V3_WORK=work)
    sys.path.insert(0, str(HERE.parents[1] / "scripts/v3-acceptance"))
    return Path(work)


class Owner:
    """The owner, who is a member too, with Library in front of them."""

    def __init__(self, home):
        self.home = home
        self.root = home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
        self.library = home.open_app("library")

    def ask(self, operation, **body):
        """What Library's page asks for: (whether it was done, the answer)."""
        reply = self.home.app(f"/api/provider/object/{operation}", body, token=self.library)
        done = reply.status == 200 and reply.json.get("status") == "ok"
        return done, reply.json["data"] if done else reply.text

    def does(self, operation, **body):
        done, answer = self.ask(operation, **body)
        assert done, f"Library's {operation} answered {answer}"
        return answer

    def names(self, uri):
        return sorted(row["name"] for row in self.does("list", uri=uri)["objects"])

    def puts(self, place, text):
        return self.ask("write", uri=f"{CLUB}/{place}", data=base64.b64encode(text.encode()).decode())

    def uploads(self, place, content):
        """A file from this computer, as Library's page sends it: a large one goes in parts."""
        def put(address, part, **headers):
            request = urllib.request.Request(self.home.origin + address, method="PUT", data=part, headers={
                "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": self.library, **headers})
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60) as reply:
                answer = json.load(reply)
            assert answer.get("status") != "error", f"Library did not take the upload: {answer}"
        uri = f"{CLUB}/{place}"
        if len(content) <= PART:
            return put(f"/api/provider/object/upload?uri={urllib.parse.quote(uri, safe='')}", content,
                       **{"content-type": "text/plain"})
        upload = self.does("upload/start", uri=uri, mime="text/plain", size_bytes=len(content))["upload_id"]
        for at in range(0, len(content), PART):
            put(f"/api/provider/object/upload/{upload}/chunk", content[at:at + PART],
                **{"content-type": "application/octet-stream", "x-elastos-upload-offset": str(at)})
        self.does(f"upload/{upload}/finish")

    def reads(self, uri):
        return base64.b64decode(self.does("read", uri=uri)["data"]).decode()


def identity(home):
    """The public identity of this person's Profile, as People shows it."""
    import people_app
    return people_app.People(home).own_id()


def app_of_another_maker(home, say):
    """The notes app of the Home tests saves a note and shows it. Only the address in it is another one."""
    import notes_app
    notes_app.NOTE = f"{CLUB}/shelf/note.txt"
    home.run("capsule", "init", notes_app.APP)
    project = home.folder / notes_app.APP
    for version, work, expected in (("0.1.0", notes_app.SAVE, "0.1.0 write ok"), ("0.2.0", notes_app.SHOW, "0.2.0 read ok")):
        accepted, cid = home.install_app(notes_app.build(home, project, version, work), notes_app.APP)
        assert accepted, f"the app was refused: {cid}"
        opened = home.launch(cid)
        assert opened.status == 200, f"the app does not start: {opened}"
        seen = home.settle(opened.json["id"], (f"{version} ",))
        assert seen.startswith(expected), f"the app says: {seen}"
        say(f"     the app: {seen}")
    assert "first note" in seen, seen
    return opened.json["id"], cid


def walk(home, say):
    import people_app

    def elastos(*words, **more):
        return home.run("webspace", "built", *words, **more)

    say("1. A new Home, whose owner turned such WebSpaces off. Home does not know of the club")
    home.install(people_app.lay_out).start()
    home.enrol()
    people_app.record(home)
    own = identity(home)
    before = Owner(home).names("localhost://WebSpaces")
    home.run("config", "set", "webspaces_people_build", "false")
    code, _, why = home.command("webspace", "built", "seal", HERE / "fixtures/readers_club.wasm", "--about",
                                HERE / "about.json", "--out", "club.wasm")
    assert code and "switched off" in why, f"it works while it is off: {why}"

    say("2. The owner takes that back, starts Home again and lets the club in")
    home.run("config", "set", "webspaces_people_build", "true")
    home.stop()
    home.start()
    elastos("seal", HERE / "fixtures/readers_club.wasm", "--about", HERE / "about.json", "--out", "club.wasm")
    code, _, why = home.command("webspace", "built", "let-in", "club.wasm", stdin=b"no\n")
    assert code and "not let in" in why, f"it came in without a yes: {why}"
    elastos("let-in", "club.wasm", stdin=f"{NAME}\n".encode())
    assert home.until(lambda: "Open since" in elastos("show"), 60), f"the club does not open: {elastos('show')}"
    owner = Owner(home)
    assert owner.names("localhost://WebSpaces") == before, "Library shows the club to somebody without a key"
    done, why = owner.puts("shelf/a.txt", "A")
    why = json.loads(why)["message"]
    assert not done and why == "You have no key to Readers' Club. Its operator can give you one.", why
    say(f"     without a key: {why}")

    say("3. Ana gets a key from the operator. Library shows the club among the Spaces")
    given = elastos("give-key", "club.wasm", "--to", own, "--name", "Ana", "--may", "read,add", "--out", "ana.json")
    number = re.search(r"Key ([0-9a-f]{16}) for Ana", given).group(1)
    elastos("add-key", "ana.json")
    assert owner.names("localhost://WebSpaces") == sorted([*before, NAME]), "Library does not show the club"
    assert owner.names(CLUB) == ["_about.txt", "circle", "lent", "shelf", "talk"], owner.names(CLUB)
    for place, text in (("shelf/Lenz.txt", "Lenz went across the mountains."), ("talk/hello.txt", WORDS),
                        ("lent/new.json", '{"book": "Lenz", "from": "Ana", "days": 14}')):
        done, why = owner.puts(place, text)
        assert done, f"Library cannot put {place} in: {why}"
    owner.does("mkdir", parent_uri=f"{CLUB}/shelf", name="Poems")
    for place, size in (("shelf/Poems/short.txt", 100), ("shelf/Poems/long.txt", PART + 1000)):
        owner.uploads(place, b"a line\n" * (size // 7))
        assert len(owner.reads(f"{CLUB}/{place}")) == size // 7 * 7, f"{place} is not whole"
    talk = owner.reads(f"{CLUB}/talk/_all.txt")
    assert WORDS in talk and "Lenz" in owner.reads(f"{CLUB}/lent/_all.json"), talk
    say(f"     Library reads the talk: {' '.join(talk.split())}")
    done, why = owner.puts("shelf/strange.exe", "MZ")
    assert not done and "The shelf takes texts" in why, f"the club's rule: {why}"

    say("4. An app of another maker saves a file on the shelf and reads it. It knows files, and nothing of the club")
    app_of_another_maker(home, say)
    assert owner.reads(f"{CLUB}/shelf/note.txt") == "first note", "Library does not see what the app put in"

    say("5. On the disk the sealed space holds none of these words")
    rooms = [path for path in (home.data / "enclaves").rglob("*") if path.is_file()]
    assert rooms, "there is no sealed space on the disk"
    for path in rooms:
        held = path.read_bytes() + str(path.relative_to(home.data)).encode()
        for secret in (WORDS, "across the mountains", "first note", "Lenz", "note.txt"):
            assert secret.encode() not in held, f"{secret!r} is in {path}"

    say("6. The operator takes the key back")
    elastos("take-back", "club.wasm", "--number", "1", "--key", number, "--out", "back.json")
    elastos("add-key", "back.json")
    done, why = owner.ask("read", uri=f"{CLUB}/shelf/Lenz.txt")
    assert not done and "You have no key" in why, f"the key still opens the club: {why}"
    elastos("give-key", "club.wasm", "--to", own, "--name", "Ana", "--may", "read,add", "--out", "ana2.json")
    elastos("add-key", "ana2.json")

    say("7. Home starts again. The space of before is gone, and Ana's things come back when she comes")
    home.stop()
    home.start()
    owner = Owner(home)
    assert home.until(lambda: NAME in owner.names("localhost://WebSpaces"), 60), "the club does not come back"
    assert owner.reads(f"{CLUB}/shelf/Lenz.txt") == "Lenz went across the mountains."
    assert owner.reads(f"{CLUB}/shelf/note.txt") == "first note" and WORDS in owner.reads(f"{CLUB}/talk/_all.txt")

    say("8. The owner ends the stay")
    elastos("end", NAME)
    assert home.until(lambda: "Its sealed space is destroyed" in elastos("show"), 60), elastos("show")
    say(f"     {elastos('show').strip().splitlines()[-1].strip()}")
    assert not list((home.data / "enclaves").glob("ws-*")), "the sealed space is still on the disk"
    assert owner.names("localhost://WebSpaces") == before, "Library still shows the club"
    copies = f"{owner.root}/Documents/WebSpaces/{NAME}"
    assert owner.names(copies) == ["lent", "shelf", "talk"], owner.names(copies)
    assert owner.reads(f"{copies}/shelf/Lenz.txt") == "Lenz went across the mountains."
    say(f"     Ana has her own copies in Documents: {', '.join(owner.names(f'{copies}/shelf'))}")


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    work = prepare(sys.argv[1])
    import v3home
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library")))
    home = v3home.Home(work / "home")
    try:
        walk(home, lambda line: print(line, flush=True))
    finally:
        home.stop()
    print("Every step was as said.")


if __name__ == "__main__":
    main()
