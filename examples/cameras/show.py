#!/usr/bin/env python3
"""Shows the cameras in two throwaway Homes on this computer, from nothing to the fourth camera.

  show.py --bin <folder>            shows it and waits for you between the steps
  show.py --bin <folder> --check    the same without waiting, and also what Home has to refuse

<folder> holds the built programs `elastos`, `elastos-component-worker` and `bundle-cid`:
  cd elastos && cargo build --release -p elastos-server --bin elastos -p elastos-component-worker -p elastos-bundle-identity --bin bundle-cid

It does only what a person can do: the installed command, and the owner's own requests to Home. Both Homes live in a
folder of their own that is deleted at the end. Your own Home is not touched.
"""
import argparse
import contextlib
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PARTS = HERE / "target/parts"
NOT_FOR_A_PERSON = re.compile(r"\b(internet|networks?|carrier|DID|did:key)\b", re.I)


def png(sky, ground, sun, wide=160, high=120):
    """A small picture in place of one that a camera has left in its folder: a tree under the sky."""
    rows = b""
    for y in range(high):
        rows += b"\0"
        for x in range(wide):
            near = lambda left, top, far: (x - left) ** 2 + (y - top) ** 2 < far ** 2
            tree = near(48, 58, 20) or near(36, 66, 13) or near(61, 67, 13)
            rows += bytes((40, 92, 52) if tree else (92, 62, 40) if 45 < x < 52 and 60 < y < 96 else
                          ground if y > 84 else (255, 244, 205) if near(sun, 30, 10) else sky)

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", wide, high, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


class Show:
    def __init__(self, home, check):
        self.home, self.check, self.name = home, check, home.folder.name

    def abilities(self, *words, stdin=b""):
        return self.home.run("abilities", *words, stdin=stdin)

    def refused(self, words, *command, stdin=b""):
        """The command must not work, and say `words`."""
        code, out, err = self.home.command(*command, stdin=stdin)
        assert code and words in err, f"`{' '.join(map(str, command))}` should say {words!r}: {code} {out} {err[-600:]}"

    def approve_the_publisher(self):
        """What the owner does in Home, with the passkey, when `abilities add` has asked."""
        base = "/api/home/publisher-trust/"
        asked, = self.home.ok(base + "waiting", {})["requests"]
        token = self.home.step_up("home.publisher-trust.approve", {
            key: asked[key] for key in ("request_id", "did", "fingerprint")})
        self.home.ok(base + "approve", {"request_id": asked["request_id"], "step_up_token": token})

    def add(self, name, *more):
        said = self.abilities("add", PARTS / name, *more)
        print(f"[{self.name}] {said.strip()}")
        return said

    def identity(self):
        """What this owner tells the other one, and the file with it."""
        file = self.home.folder / "where"
        return self.abilities("here", "--save", file).split()[0], file

    def wall(self, save):
        """The app's picture, and which camera is which."""
        said = self.abilities("use", "Camera wall", "--save", save)
        assert save.read_bytes().startswith(b"\x89PNG"), "the app gave no picture"
        summary = re.search(r'summary: "(.*)"', said)[1]
        print(f"[{self.name}] The app says: {summary}\n           Its picture: {save}")
        return summary

    def listed(self):
        text = self.abilities("list")
        assert not NOT_FOR_A_PERSON.search(text), text
        return text


def wait(check, words):
    if not check:
        input(f"\n{words} Then press Enter. ")


@contextlib.contextmanager
def page_of(home, opens):
    """`elastos abilities show`, as long as the block runs: its address."""
    more = () if opens else ("--no-open",)
    env = dict(home.env)
    if opens and sys.platform != "darwin":  # the browser of the person who runs this
        env.update({key: os.environ[key] for key in ("DISPLAY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR") if key in os.environ})
    shown = subprocess.Popen([str(home.elastos), "abilities", "show", *more], stdout=subprocess.PIPE, text=True,
                             env=env, cwd=home.folder)
    try:
        for line in shown.stdout:
            if line.startswith("http://127.0.0.1:"):
                break
        else:
            raise AssertionError("`elastos abilities show` gave no address")
        yield line.strip(), shown
    finally:
        shown.terminate()
        shown.wait(20)


def ask_page(url, question, body=None, secret=None):
    address, own = url.split("#")
    headers = {"content-type": "application/json", "x-elastos-parts": own if secret is None else secret}
    request = urllib.request.Request(f"{address}api/{question}", json.dumps(body or {}).encode(), headers)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=60) as answer:
        return json.load(answer)


def helper(home, *questions):
    """An AI program that starts `elastos abilities helper reader` and asks these questions."""
    lines = [json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params})
             for number, (method, params) in enumerate(questions)]
    out = home.run("abilities", "helper", "reader", stdin="\n".join(lines).encode() + b"\n")
    return [json.loads(line)["result"] for line in out.splitlines()]


def show(work, check):
    import two_homes
    from v3home import Home

    def as_installed(home):
        """An installer leaves no file that others can write, whatever this checkout allows."""
        for path in home.data.rglob("*"):
            if not path.is_symlink():
                path.chmod(path.stat().st_mode & 0o755)

    def folder_of(name, sky, ground):
        """Two pictures, as a camera would leave them."""
        folder = work / name
        folder.mkdir()
        for number, sun in enumerate((90, 130)):
            (folder / f"{number}.png").write_bytes(png(sky, ground, sun))
        return folder

    def new_home(name):
        case = argparse.Namespace(home=lambda name: Home(work / name))
        home = two_homes.fixed_home(case, name, as_installed).start(env=two_homes.DIRECT)
        home.enrol()
        return Show(home, check)

    print("Two new Homes start. This takes a moment.")
    here, there = new_home("here"), new_home("summer-house")
    if check:
        here.refused("are off", "abilities", "list")
        here.refused("are off", "abilities", "add", PARTS / "drawn")
        here.refused("true or false", "config", "set", "abilities", "maybe")
    here.home.run("config", "set", "abilities", "true")

    print("\n1. The maker signs the parts. The owner sees the maker's key once and accepts it with the passkey.")
    for name in ("wall", "drawn", "shelf", "stuck", "warm-camera"):
        here.home.run("capsule", "sign", PARTS / name)
    here.refused("Open Home, compare the key and approve it", "abilities", "add", PARTS / "wall")
    here.approve_the_publisher()
    here.add("wall")
    here.add("drawn")
    garden = folder_of("garden", (126, 178, 226), (86, 140, 70))
    if check:
        here.refused("Choose the one folder", "abilities", "add", PARTS / "shelf")
        here.refused("already here", "abilities", "add", PARTS / "drawn")
    here.add("shelf", "--reads", garden)

    print("\n2. The Home in the summer house shares one camera with this Home.")
    there.home.run("config", "set", "abilities", "true")
    (own, _), (far, address) = here.identity(), there.identity()
    there.home.run("config", "set", "abilities", "false")
    connect = ("abilities", "connect", far, "--name", "Summer house", "--address", address)
    if check:
        here.refused("cannot be reached, or it does not share parts", *connect)
    there.home.run("config", "set", "abilities", "true")
    snow = folder_of("summer-house-in-winter", (196, 206, 220), (240, 244, 250))
    there.refused("Open Home, compare the key and approve it", "abilities", "add", PARTS / "shelf", "--reads", snow)
    there.approve_the_publisher()
    there.add("shelf", "--reads", snow)
    if check:
        assert "shares nothing new" in here.home.run(*connect), "a Home shares what its owner has not allowed"
    print(f"[{there.name}] {there.abilities('allow', 'Folder camera', '--to', f'home:{own}').strip()}")
    print(f"[{here.name}] {here.home.run(*connect).strip()}")

    print("\n3. The app uses the three cameras that the owner allows. It is not told which is which.")
    app = hashlib.sha256((PARTS / "wall/wall.wasm").read_bytes()).hexdigest()
    assert here.wall(work / "nothing.png").startswith("There is no camera"), "the app uses what nobody allowed"
    cameras = ["Drawn camera", "Folder camera", "Camera 1 at Summer house"]
    for name in cameras:
        assert f"Camera wall could use {name} as a camera." in here.listed(), here.listed()
        here.abilities("allow", name, "--to", "Camera wall")
    three = "1: Camera 1, a picture; 2: Camera 2, a picture; 3: Camera 3, a picture"
    assert here.wall(work / "three.png") == three
    seen = here.listed()
    assert "That Home says: from its own computer." in seen, seen
    print("\nThe owner always sees it:\n" + seen)
    with page_of(here.home, opens=not check) as (url, shown):
        if not check:
            print(f"The owner's page: {url}")
        wait(check, 'Look at the page and press "Show" at the Camera wall.')

        print("\n4. A fourth camera by another maker, added now. The app and Home stay as they are.")
        program = here.home.installed()
        here.add("warm-camera")
        assert "4:" not in here.wall(work / "still-three.png"), "a new camera is allowed by itself"
        view = ask_page(url, "view")
        waiting = [(it["name"], it["part_name"]) for it in view["could_use"]]
        assert waiting == [("Camera wall", "Warmth camera")], waiting
        wait(check, 'The page asks whether the app may use it: press "Allow", then "Show" again.')
        if check:
            ask_page(url, "allow", {"who": view["could_use"][0]["who"], "part": view["could_use"][0]["part"],
                                    "ability": "camera"})
        summary = here.wall(work / "four.png")
        assert summary == three + "; 4: Camera 4, a picture" or not check, summary
        assert hashlib.sha256((PARTS / "wall/wall.wasm").read_bytes()).hexdigest() == app and \
            here.home.installed() == program, "the app or Home changed"
        if check:
            refusals(here, there, url, shown, summary)
    if not check:
        print("\n" + here.abilities("record"))
    print("\nThat is all. Both Homes are deleted now.")


def refusals(here, there, url, shown, four):
    """What must not work, and what the owner reads about it afterwards."""
    for secret in ("", "0" * 64):
        try:
            ask_page(url, "view", secret=secret)
        except urllib.error.HTTPError as no:
            assert no.code == 403, no.code
        else:
            raise AssertionError("the page answers somebody without its secret")

    print("\n5. An AI's helper gets tools only after the owner's yes.")
    assert helper(here.home, ("tools/list", {})) == [{"tools": []}]
    here.abilities("allow", "Warmth camera", "--to", "agent:reader", "--ability", "thermometer")
    (tool,), = (told["tools"] for told in helper(here.home, ("tools/list", {})))
    unit = tool["inputSchema"]["properties"]["unit"]["enum"][0]
    told, = helper(here.home, ("tools/call", {"name": tool["name"], "arguments": {"unit": unit}}))
    assert not told["isError"] and "temperature" in told["content"][0]["text"], told
    print(f"[here] {tool['title']}: {told['content'][0]['text']}")
    here.abilities("take-back", "Warmth camera", "--from", "agent:reader")
    told, = helper(here.home, ("tools/call", {"name": tool["name"], "arguments": {"unit": unit}}))
    assert told["isError"], told

    print("\n6. One camera that hangs, one that is taken back and one Home that is gone leave the others.")
    here.add("stuck")
    here.abilities("allow", "Broken camera", "--to", "Camera wall")
    assert here.wall(here.home.folder / "stuck.png") == four + "; 5: Camera 5, no picture"
    here.abilities("remove", "Broken camera")
    there.abilities("take-back", "Folder camera", "--from", f"home:{here.identity()[0]}")
    gone = four.replace("3: Camera 3, a picture", "3: Camera 3, no picture")
    assert here.wall(here.home.folder / "back.png") == gone
    there.abilities("allow", "Folder camera", "--to", f"home:{here.identity()[0]}")
    assert here.wall(here.home.folder / "again.png") == four
    there.home.run("config", "set", "abilities", "false")
    assert here.wall(here.home.folder / "off.png") == gone
    there.home.run("config", "set", "abilities", "true")
    there.home.stop()
    assert here.wall(here.home.folder / "stopped.png") == gone
    import two_homes
    there.home.start(env=two_homes.DIRECT)
    assert here.wall(here.home.folder / "back-again.png") == four, "the other Home came back and is not found"

    print("\n7. Both owners read what was used, and nothing runs while Home is locked.")
    for home, words in ((here, "Camera wall used Camera 1 at Summer house: take-picture."),
                        (there, "used Folder camera: take-picture.")):
        record = home.abilities("record", "--last", "200")
        assert words in record and "The record is whole" in record, record
    assert f"another Home ({here.identity()[0]})" in there.abilities("record", "--last", "200")
    record = here.home.data / "abilities/record.jsonl"
    whole = record.read_text()
    record.write_text(whole.replace("Folder camera", "Frozen camera", 1))
    assert "The record is not whole" in here.abilities("record"), "a changed record passes"
    record.write_text(whole)
    here.home.ok("/api/auth/home/lock", {})
    here.refused("locked", "abilities", "use", "Drawn camera")
    assert shown.wait(30), "the owner's page goes on while Home is locked"


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("--bin", required=True, type=Path)
    options.add_argument("--check", action="store_true")
    options.add_argument("--keep", type=Path, help="copy the pictures that were made into this folder")
    options = options.parse_args()
    subprocess.run([str(HERE / "build.sh")], check=True, stdout=subprocess.DEVNULL)
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    # Home takes no release from a folder that other people of this computer can write above, as in /tmp.
    base = Path.home() / ".cache"
    base.mkdir(mode=0o700, exist_ok=True)
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="elastos-cameras-", dir=base) as folder:
        work = Path(folder).resolve()
        (work / "safe").mkdir(mode=0o700)
        os.environ.update(V3_BIN=str(options.bin.resolve()), V3_WORK=str(work), V3_SAFE=str(work / "safe"),
                          V3_REAL_HOME=os.environ["HOME"], V3_TREE=str(ROOT))
        import v3home
        try:
            show(work, options.check)
        finally:
            for home in v3home.HOMES:
                home.stop()
            if options.keep:
                options.keep.mkdir(parents=True, exist_ok=True)
                for picture in [*work.glob("*.png"), *work.glob("*/*.png")]:
                    (options.keep / picture.name).write_bytes(picture.read_bytes())
    if options.check:
        print("CHECKED: everything above held.")


if __name__ == "__main__":
    main()
