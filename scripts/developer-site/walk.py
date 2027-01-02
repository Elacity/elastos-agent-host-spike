#!/usr/bin/env python3
"""Walk through the developer pages with the installed `elastos`, as a reader does.

Every command on a page is typed, every program is compiled, every line of output is compared, and the apps are used: in a
preview, in an installed Home by its owner, and in the Home of a friend. pages.py says what the blocks mean. What a person
does between two blocks stands in the page as a comment, one of the words of `Walk.DO`.

  python3 scripts/developer-site/walk.py DIR                 every walk, with the programs in DIR
  python3 scripts/developer-site/walk.py DIR --walk start    only this one
  python3 scripts/developer-site/walk.py DIR --examples      only the apps of examples/developers

DIR holds elastos, elastos-component-worker, bundle-cid and the services of Home, as scripts/v3-installed-binary-acceptance.sh
builds them. It exits 1 unless all of it was tried and works. Standard library only; macOS ships Python 3.9.
"""
import argparse
import contextlib
import json
import os
import re
import select
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

import pages
from pages import ROOT

sys.path.insert(1, str(ROOT / "scripts/v3-acceptance"))
import people_app  # noqa: E402
import two_homes  # noqa: E402
import v3home  # noqa: E402
from v3home import NoResult, one_line  # noqa: E402

LIMIT = 600
SCREEN = 120  # seconds until a screen follows what the person did; it takes less than one, and a busy machine gets more
UNSEEN = {"kind", "action", "grant", "media"}  # what Home's page needs of a screen and nobody reads
EXAMPLES = ROOT / "examples/developers"
MARKET = "/api/apps/marketplace/capsules"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))


class Astray(AssertionError):
    """The page says something else than the program does. The text names the page and the line."""


def reads(value):
    """What a person reads on a screen, one piece after the other. A line of text is one piece, whatever its styles are."""
    if isinstance(value, str):
        return [value]
    if isinstance(value, dict):
        return [text for name, one in value.items() if name not in UNSEEN for text in reads(one)]
    if isinstance(value, list) and value and all(isinstance(one, dict) and "style" in one for one in value):
        return ["".join(one["text"] for one in value)]
    return [text for one in value for text in reads(one)] if isinstance(value, list) else []


class Preview:
    """The app in `elastos capsule dev`."""

    def __init__(self, walk, text):
        self.tmp = Path(tempfile.mkdtemp(prefix="preview-", dir=walk.folder))
        words = text if "--no-open" in text else text.replace("capsule dev", "capsule dev --no-open")
        self.log = self.tmp.parent / f"{self.tmp.name}.log"
        with self.log.open("wb") as errors:
            self.process = subprocess.Popen(
                # The notes of a clean Mac are set in the shell: macOS takes them away from a program of its own, such as this one.
                [*walk.before(preview=True), "/bin/bash", "-c", "".join(
                    f"export {name}={shlex.quote(value)}\n" for name, value in walk.notes().items()) + f"exec {words}"],
                cwd=walk.here, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=errors, start_new_session=True,
                env=dict(walk.env, TMPDIR=str(self.tmp)))
        self.said, deadline = "", time.monotonic() + LIMIT
        while "Press Ctrl-C to stop." not in self.said:
            ready = select.select([self.process.stdout], [], [], max(0, deadline - time.monotonic()))[0]
            piece = os.read(self.process.stdout.fileno(), 65536) if ready else b""  # what is there, not a whole line
            if not piece:
                self.close()
                raise Astray(f"the preview did not start: {one_line(self.said + self.log.read_text(errors='replace'))}")
            self.said += piece.decode()
        self.url = re.search(r"http://127\.0\.0\.1:\d+", self.said)[0]
        meta = json.loads(self.ask("/api/dev/meta")[1])
        self.app, self.token = meta["capsule_id"], meta["csrf_token"]

    def ask(self, path, body=None):
        headers = {"sec-fetch-site": "same-origin"}
        if body is not None:
            headers.update({"Content-Type": "application/json", "x-elastos-dev-token": self.token})
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        request = urllib.request.Request(self.url + path, headers=headers, data=json.dumps(body).encode() if body else None)
        try:
            answer = opener.open(request, timeout=60)
        except urllib.error.HTTPError as error:
            answer = error
        with answer:
            return answer.status, answer.read()

    def frame(self):
        status, body = self.ask("/api/dev/frame")
        log = self.log.read_text(errors="replace")
        if status != 200 or "run ended" in log:
            raise Astray(f"the app in the preview ended: {status} {one_line(log[log.find('run ended'):])}")
        return json.loads(body)

    def send(self, kind, **what):
        return self.ask(f"/api/dev/frame/{kind}", dict(app=self.app, **what))[0] == 204

    def stop(self):
        """Ctrl-C: it ends by itself and leaves nothing behind."""
        self.process.send_signal(signal.SIGINT)
        code = self.process.wait(60)
        if code or list(self.tmp.iterdir()):
            raise Astray(f"the preview ended with {code} and left {list(self.tmp.iterdir())}")
        self.close()

    def close(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()


class Opened:
    """The app in an installed Home, as its person uses it."""
    WAY = {"press": "/api/apps/home/press", "submit": "/api/apps/home/frame/submit", "change": "/api/apps/home/frame/change"}

    def __init__(self, home, app):
        self.home, self.app = home, app

    def frame(self):
        return self.home.ok(f"/api/apps/home/frame?app={self.app}")

    def send(self, kind, **what):
        return self.home.post(self.WAY[kind], dict(app=self.app, **what)).status in (200, 204)

    def stop(self):
        raise Astray("an app in Home is closed by its person, not with Ctrl-C")

    def close(self):
        pass


def files(folder):
    """{file: what is another one as soon as somebody writes it}. A folder that holds no file is not in it."""
    found = {}
    for place, _, names in os.walk(folder):
        for name in names:
            facts = os.lstat(os.path.join(place, name))
            found[(Path(place) / name).relative_to(folder)] = facts.st_ino, facts.st_size, facts.st_mtime_ns
    return found


class Walk:
    """One reader: a folder, the values they noted down, and the Homes they use."""

    builder_pin = None

    def __init__(self, new_home, machine=None, env=None):
        self.new_home, self.machine, self.homes, self.where = new_home, machine, {}, ""
        self.you = self.home("you")
        self.folder = self.you.folder
        self.was = files(self.you.data)
        self.env = dict(env or self.you.env)
        self.env["PATH"] = f"{self.you.data / 'bin'}:{self.env['PATH']}"
        self.here = self.folder / "work"
        self.here.mkdir()
        self.values, self.output, self.shown, self.revision, self.old = {}, "", None, 0, None
        self.timed = []

    # -- the Homes ----------------------------------------------------------------------------------
    def home(self, name):
        if name not in self.homes:
            self.homes[name] = self.new_home(name)
        return self.homes[name]

    def before(self, preview=False):
        return self.machine.before(preview) if self.machine else []

    def notes(self):
        return self.machine.notes() if self.machine else {}

    def close(self):
        if self.shown:
            self.shown.close()

    # -- commands -----------------------------------------------------------------------------------
    def fill(self, text):
        """The command with the values that the reader noted down."""
        def value(found):
            if found[1] not in self.values:
                raise Astray(f"{self.where}: nobody can know <{found[1]}> here")
            return self.values[found[1]]
        return re.sub(r"<([a-z][a-z-]*)>", value, text)

    def script(self, text):
        """What a terminal does with these lines: it stops at the first command that fails, and stays where it is."""
        place = self.folder / ".here"
        return ["/bin/bash", "-c", f"set -euo pipefail\ntrap 'pwd > \"$HERE_FILE\"' EXIT\n{self.fill(text)}"], place

    def run(self, text, fails=False, words=None, place=None, builder=False):
        words, place = (words, place) if words else self.script(text)
        self.you.tell()
        if builder:
            # As in path 11, the engine needs its own settings and a folder its VM can see.
            env = {name: value for name, value in os.environ.items() if not name.startswith("PYTHON")}
            env.update(PATH=f"{self.you.data / 'bin'}:{env['PATH']}", TMPDIR=str(self.folder))
        else:
            env = self.env.copy()
        env["HERE_FILE"] = str(place)
        done = subprocess.run([*self.before(), *words], cwd=self.here, env=env, text=True,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, errors="replace",
                              timeout=2 * LIMIT)
        self.ended(done.returncode, done.stdout, place, fails, text)

    def ended(self, code, output, place, fails, text):
        self.output = re.sub(r"\x1b\[[0-9;]*m", "", output)
        self.you.record(self.you.installed(), f"command of a page: {text.split()[0]}")
        if code < 0 or "panicked at" in output and "elastos-server" in output:
            raise Astray(f"{self.where}: a program crashed: {one_line(self.output)}")
        if fails and code == 0:
            raise Astray(f"{self.where}: this was to be refused, and it worked: {one_line(self.output)}")
        if not fails and code:
            raise Astray(f"{self.where}: failed with {code}: {one_line(self.output[-1500:], 1500)}")
        if place.is_file():
            self.here = Path(place.read_text().strip())

    def owner(self, words, text, fails=False):
        """A command that waits until the owner has read `words` in Home and approved with the passkey."""
        script, place = self.script(text)
        home, base, deadline = self.you, "/api/home/cli-mint/", time.monotonic() + LIMIT
        waiting = subprocess.Popen([*self.before(), *script], cwd=self.here, env=dict(self.env, HERE_FILE=str(place)), text=True,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        while waiting.poll() is None and time.monotonic() < deadline:
            asked = home.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": True})["requests"]
            if asked:
                if asked[0].get("summary") != words:
                    raise Astray(f"{self.where}: the owner reads {asked[0].get('summary')!r}, not {words!r}")
                request = {"request_id": asked[0]["request_id"]}
                begun = home.ok(base + "begin", dict(request, schema="elastos.home.cli-mint.begin/v1", shown=words))
                home.ok(base + "approve", dict(request, schema="elastos.home.cli-mint.approve/v1",
                                               response=home.passkey.sign(begun["options"]["publicKey"], home.origin)))
                break
            time.sleep(0.2)
        output, _ = waiting.communicate(timeout=LIMIT)
        self.ended(waiting.returncode, output, place, fails, text)

    def says(self, text, any_order=False):
        """Each line of the block is a line of the output, in this order. `<name>` is noted down, `…` is any text."""
        lines, at = [" ".join(line.split()) for line in self.output.splitlines()], 0
        for wanted in (" ".join(line.split()) for line in text.splitlines()):
            if wanted in ("", "…"):
                continue
            names, form = [], ""
            for piece in re.split(r"(<[a-z][a-z-]*>|…)", wanted):
                name = piece[1:-1] if piece.startswith("<") and piece.endswith(">") else ""
                if name and name in self.values:
                    form += re.escape(self.values[name])
                elif name:
                    names.append(name)
                    form += r"(\S+(?: \S+)*?)"
                else:
                    form += ".*" if piece == "…" else re.escape(piece)
            for at in range(0 if any_order else at, len(lines)):
                if found := re.fullmatch(form, lines[at]):
                    self.values.update(zip(names, found.groups()))
                    at += 1
                    break
            else:
                raise Astray(f"{self.where}: the program does not say {wanted!r}. It says: {one_line(self.output[-1800:], 1800)}")

    # -- the project --------------------------------------------------------------------------------
    def merge(self, file, text):
        """Put these fields into a JSON file of the project. A list replaces a list."""
        def into(old, new):
            return {**old, **{key: into(old[key], value) if isinstance(value, dict) and isinstance(old.get(key), dict) else value
                              for key, value in new.items()}}
        path = self.here / file
        path.write_text(json.dumps(into(json.loads(path.read_text()), json.loads(self.fill(text))), indent=2) + "\n")

    def replace(self, file, old, new):
        path = self.here / file
        source = path.read_text()
        if source.count(old.strip()) != 1:
            raise Astray(f"{self.where}: {file} has {source.count(old.strip())} times {old.strip()[:60]!r}, not once")
        path.write_text(source.replace(old.strip(), new.strip()))

    # -- the app ------------------------------------------------------------------------------------
    def screen(self, *wanted):
        deadline, seen = time.monotonic() + SCREEN, ""
        while time.monotonic() < deadline:
            frame = self.shown.frame()
            seen = " ".join(" ".join(reads(frame["nodes"])).split())
            if frame["nodes"] and frame["revision"] >= self.revision and all(self.fill(text) in seen for text in wanted):
                self.revision = frame["revision"]
                return
            time.sleep(0.1)
        raise Astray(f"{self.where}: the app never showed {wanted}. It shows: {one_line(seen)}")

    def use(self, kind, **what):
        """One press, one line of text or one choice. A person waits for the screen that answers the last one."""
        if not self.shown:
            raise Astray(f"{self.where}: no app is open here")
        self.screen()
        now = self.revision
        if not self.shown.send(kind, revision=now, **what):
            raise Astray(f"{self.where}: the app's screen does not take {kind} {what}")
        self.revision = now + 1

    def inbox(self, home, words, action):
        """The person answers in Inbox. `words` stand in the question that they read."""
        token, found, others = home.open_app("inbox"), [], set()

        def asked():
            """The answers of the one card that says this. Two cards that say the same would not tell which one it is."""
            shown = home.app("/api/apps/inbox/summary", token=token).json["notifications"]["entries"]
            others.update(text for card in shown for text in reads(card))  # a question goes away when nobody answers it
            cards = [json.dumps(card) for card in shown if any(words in text for text in reads(card))]
            found[:] = [one for card in cards for one in re.findall(rf'"({action}:[^"]+)"', card)] or [
                one.replace("capability-approve-request", action) for card in cards
                for one in re.findall(r'"(capability-approve-request:[^"]+)"', card)]
            return found
        if not home.until(asked, 180):
            app = one_line(" ".join(reads(self.shown.frame()["nodes"]))) if self.shown else "nothing"
            raise Astray(f"{self.where}: Inbox never asked about {words!r}: "
                         f"{one_line(' | '.join(sorted(others)) or 'it had no card', 1500)}. The app shows: {app}")
        answer = home.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=token)
        if answer.status != 200:
            raise Astray(f"{self.where}: the answer in Inbox was refused: {answer}")

    def choose(self, home, name):
        """An app asks whom the person means, and they choose this contact."""
        token, found, others = home.open_app("inbox"), [], set()

        def asked():
            shown = home.app("/api/apps/inbox/summary", token=token).json["notifications"]["entries"]
            offered = [one for card in shown for one in card.get("answers", ())
                       if one["action_id"].startswith("capability-person-request:")]
            others.update(one["label"] for one in offered)
            found[:] = [one["action_id"] for one in offered if one["label"] == name]
            return found
        if not home.until(asked, 180):
            raise Astray(f"{self.where}: Home never asked whom to choose, or does not show {name!r}. It showed: "
                         f"{sorted(others) or 'nobody'}")
        answer = home.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=token)
        if answer.status != 200:
            raise Astray(f"{self.where}: the choice was refused: {answer}")

    def approve_publisher(self, home, name):
        """The question that Home shows: the owner compares the key and uses the passkey."""
        base = "/api/home/publisher-trust/"
        cards = [card for card in home.ok(base + "waiting", {})["requests"] if card["app_name"] == name]
        if len(cards) != 1 or cards[0]["fingerprint"] != self.values.get("fingerprint", cards[0]["fingerprint"]):
            raise Astray(f"{self.where}: Home asks {len(cards)} times about the publisher of {name}: {cards}")
        asked = {key: cards[0][key] for key in ("request_id", "did", "fingerprint")}
        token = home.step_up("home.publisher-trust.approve", asked)
        home.ok(base + "approve", {"request_id": asked["request_id"], "step_up_token": token})

    def open(self, home, name):
        """The person opens the installed app from Home. One that is still open comes to the front."""
        cids = [app["active_cid"] for app in home.ok("/api/home/apps")["apps"] if app["app_name"] == name]
        if len(cids) != 1:
            raise Astray(f"{self.where}: this Home has {len(cids)} installed apps with the name {name}")
        home.opened.clear()
        self.shown, self.revision = Opened(home, home.open_from_launcher(name, cids[0])), 0

    def offer(self, home, name, version):
        """The app of this version in a friend's Marketplace, once it has arrived."""
        market, found = home.open_app("marketplace"), []

        def arrived():
            reply = home.app(MARKET, token=market)
            found[:] = [one for one in reply.json["capsules"] if (one["name"], one["version"]) == (name, version)]
            return found
        if not home.until(arrived, 180):
            raise NoResult(f"{self.where}: {name} {version} never arrived in the friend's Marketplace")
        return market, found[0]

    # -- what a person does between two blocks ------------------------------------------------------
    DO = {}

    def do(self, said):
        word, _, rest = said.partition(":")
        action = self.DO.get(word.strip())
        if not action:
            raise Astray(f"{self.where}: this walk does not know {word!r}")
        action(self, *re.split(r"\s*\|\s*", rest.strip()) if rest.strip() else [])

    def step(self, page, item):
        kind, value, line = item
        self.where = f"docs/developers/{page.name}.md:{line}"
        began = time.monotonic()
        if kind == "do":
            self.do(value)
        elif kind == "code":
            value = (self.block(value) or value.text).strip().splitlines()[0]
        else:
            return
        self.timed.append((round(time.monotonic() - began, 1), self.where, value))

    def block(self, block):
        if block.kind == "run":
            hermetic = "--hermetic" in block.text.split()
            self.run(block.text, fails="fails" in block.words, builder=hermetic)
            if hermetic and "fails" not in block.words:
                try:
                    result = json.loads(self.output.strip().splitlines()[-1])
                except (ValueError, IndexError) as error:
                    raise Astray(f"{self.where}: the builder did not print JSON") from error
                for field, name, pattern in (("bundle_cid", "bundle-id", r"bafybei[a-h][a-z2-7]{50}[aeimquy4]"),
                                             ("component_sha256", "component", r"[0-9a-f]{64}")):
                    value = result.get(field) if isinstance(result, dict) else None
                    if not isinstance(value, str) or not re.fullmatch(pattern, value):
                        raise Astray(f"{self.where}: invalid {field}")
                    if self.values.setdefault(name, value) != value:
                        raise Astray(f"{self.where}: the two builds differ in {field}")
        elif block.kind == "setup" and self.machine:
            command = block.text if self.machine.fresh else "rustup target list --installed"
            self.run(command)
            if not self.machine.fresh and "wasm32-unknown-unknown" not in self.output.splitlines():
                raise NoResult(f"{self.where}: run rustup target add wasm32-unknown-unknown before using --rust installed")
            return command
        elif block.kind == "owner":
            self.owner(self.fill(block.words["owner"]), block.text, fails="fails" in block.words)
        elif block.kind == "preview":
            self.shown, self.revision = Preview(self, self.fill(block.text.strip())), 0
            self.output = self.shown.said
        elif block.kind == "says":
            self.says(block.text, any_order="any-order" in block.words)
        elif block.kind == "merge":
            self.merge(block.words["merge"], block.text)
        elif block.kind == "replace":
            self.old = block.words["replace"], block.text
        elif block.kind == "with":
            if not self.old:
                raise Astray(f"{self.where}: nothing to replace stands above this")
            (file, old), self.old = self.old, None
            self.replace(file, old, block.text)

    def page(self, name):
        page = pages.read(name)
        for item in page.items:
            self.step(page, item)
        if self.old:
            raise Astray(f"docs/developers/{name}.md: a text is to be replaced, and by nothing")


def does(word):
    def keep(action):
        Walk.DO[word] = action
        return action
    return keep


@does("prepare the builder")
def _(walk):
    setup, = [block for block in pages.read("commands").blocks() if block.kind == "setup"]
    if pin := walk.builder_pin:
        # Path 34 has already run the pinned compiler. Only the locked packages belong to this project.
        fetch = f"RUSTUP_TOOLCHAIN={pin['rust_channel']} cargo fetch --locked --manifest-path Cargo.toml"
        if setup.text.splitlines() != [
                f"rustup toolchain install {pin['rust_channel']} --target {pin['target']}", fetch,
                "engine=$(command -v docker || command -v podman)", f"image={pin['builder_image']}",
                f'"$engine" pull --platform={pin["platform"]} "$image"',
                f'"$engine" run --rm --platform={pin["platform"]} "$image" rustc -vV']:
            raise Astray(f"{walk.where}: the setup commands differ from the pinned builder")
        walk.run(fetch)
        return
    walk.run(setup.text, builder=True)
    walk.says("host: x86_64-unknown-linux-gnu")


@does("example")
def _(walk, name, project="."):
    """The reader copies an example of the page over src/lib.rs, and its fields into capsule.json."""
    shutil.copyfile(EXAMPLES / name / "lib.rs", walk.here / project / "src/lib.rs")
    fields = EXAMPLES / name / "capsule.json"
    if fields.is_file():
        walk.merge(f"{project}/capsule.json", fields.read_text())


@does("source")
def _(walk, file):
    """The reader copies another program of this repository over src/lib.rs."""
    shutil.copyfile(ROOT / file, walk.here / "src/lib.rs")


@does("file")
def _(walk, name, project="."):
    """The reader saves a file that this site offers."""
    import build
    shutil.copyfile(ROOT / build.FILES[name], walk.here / project / name)


@does("start again in")
def _(walk, name):
    """The reader opens a new terminal: a new folder, and nothing noted down but what belongs to the person."""
    walk.close()
    walk.shown, walk.here = None, walk.folder / name
    walk.here.mkdir()
    walk.values = {key: walk.values[key] for key in ("publisher-key", "your-key", "fingerprint") if key in walk.values}


Walk.DO.update({
    "screen": lambda walk, *texts: walk.screen(*texts),
    "press": lambda walk, action: walk.use("press", action=action),
    "type": lambda walk, action, text: walk.use("submit", action=action, text=walk.fill(text)),
    "switch": lambda walk, action, value: walk.use("change", action=action, value=value == "on" if value in ("on", "off") else value),
    "allow": lambda walk, words: walk.inbox(walk.shown.home, walk.fill(words), "capability-approve-request"),
    "choose": lambda walk, name: walk.choose(walk.shown.home, walk.fill(name)),
    "refuse": lambda walk, words: walk.inbox(walk.shown.home, walk.fill(words), "capability-deny-request"),
})


@does("limit")
def _(walk, *_said):
    """A number of the page of limits; check.py compares it with the source."""


@does("new files in the ElastOS folder")
def _(walk, name):
    """Where Home has its files, the commands of this walk put new ones into this one folder, and changed none."""
    now = files(walk.you.data)
    changed = {file for file in {*walk.was, *now} if walk.was.get(file) != now.get(file)}
    if {file.parts[0] for file in changed} != {name} or changed & {*walk.was}:
        raise Astray(f"{walk.where}: other files than new ones in {name}: {sorted(map(str, changed))[:9]}")


@does("the proof of a pass")
def _(walk):
    """The reader names the package of the proof by its digest."""
    digest = v3home.sha(walk.here / "wit/access-0.1/package.wit")
    walk.merge("capsule.json", json.dumps({"wit_interfaces": {"elastos:access@0.1": digest}}))


@does("you install")
def _(walk, name, cid):
    """What the page about files shows step by step."""
    code, _, _ = walk.you.command("stage-bundle", walk.here / "dist/bundle", "--signature", walk.here / "dist/bundle.sig.json")
    if code:
        walk.approve_publisher(walk.you, name)
        walk.you.run("stage-bundle", walk.here / "dist/bundle", "--signature", walk.here / "dist/bundle.sig.json")
    version = json.loads((walk.here / "capsule.json").read_text())["version"]
    walk.owner(f"Install {name} {version}.", f"elastos capsule install {walk.fill(cid)}")


@does("the friend gets your app")
def _(walk, name, cid):
    """The friend has the same folder and the same signature, and their owner approves the publisher."""
    friend, bundle = walk.home("friend"), walk.here / "dist/bundle"
    words = "stage-bundle", bundle, "--signature", walk.here / "dist/bundle.sig.json"
    if friend.command(*words)[0]:
        walk.approve_publisher(friend, name)
        friend.run(*words)
    friend.add_app(bundle, walk.fill(cid))


@does("you and your friend are contacts")
def _(walk):
    """You add your friend in People, and your friend accepts in Inbox."""
    you, friend = walk.you, walk.home("friend")
    people_app.People(you).ask(people_app.People(friend).own_id())
    people_app.accept(friend)
    for home in (you, friend):
        if not home.until(lambda: people_app.connected(home), 180):
            raise NoResult("the two people never became contacts")
    # Home asks by the name that People shows, never by an ID.
    if not you.until(lambda: people_app.People(you).row_of("Friend"), 180):
        raise Astray(f"{walk.where}: People does not show the friend by their name")
    walk.values["friend-name"] = "Friend"


@does("stop the preview")
def _(walk):
    walk.shown.stop()
    walk.shown = None


@does("start your Home")
def _(walk):
    """The first start, the owner's passkey and the passphrase."""
    walk.you.start()
    walk.you.enrol()


@does("approve the publisher")
def _(walk, name, who="you"):
    walk.approve_publisher(walk.home(who), walk.fill(name))


@does("open in Home")
def _(walk, name, who="you"):
    walk.open(walk.home(who), name)


@does("start your Home and a friend's")
def _(walk):
    """Two Homes in one community, as two people have them who know the same people."""
    you, friend = walk.you, walk.home("friend")
    two_homes.join_homes(you, friend)
    you.enrol("You")
    friend.enrol("Friend")


@does("the friend installs")
def _(walk, name, version):
    """Marketplace: read the offer, press Install, compare the key, approve, press Install again."""
    friend = walk.home("friend")

    def install():
        market, offer = walk.offer(friend, name, version)
        if offer["bundle_cid"] != walk.fill("<published-id>"):
            raise Astray(f"{walk.where}: Marketplace offers a different bundle for {name} {version}")
        if "human-asks" in walk.values and offer["human_asks"] != walk.values["human-asks"]:
            raise Astray(f"{walk.where}: Marketplace says {offer['human_asks']!r}")
        return friend.app(MARKET + "/install", offer["announcement"], token=market)

    reply = install()
    if reply.status == 409 and reply.json["code"] == "publisher_trust_required":
        walk.approve_publisher(friend, name)
        reply = install()
    if reply.status != 200:
        raise Astray(f"{walk.where}: the friend cannot install {name} {version}: {reply}")


@does("the friend sees")
def _(walk, name, version):
    """The offer stands on the friend's screen. What its publisher does next does not take it away from there."""
    walk.seen = walk.offer(walk.home("friend"), name, version)[1]


@does("the friend cannot install")
def _(walk, name, version, code):
    """The friend presses Install on the offer that they saw before."""
    friend, offer = walk.home("friend"), walk.seen
    market = friend.open_app("marketplace")
    if (offer["name"], offer["version"]) != (name, version):
        raise Astray(f"{walk.where}: the friend saw {offer['name']} {offer['version']}")
    reply = friend.app(MARKET + "/install", offer["announcement"], token=market)
    if reply.status == 200 or reply.json.get("code") != code:
        raise Astray(f"{walk.where}: Install answered {reply}, not {code}")


@does("the friend removes")
def _(walk, name):
    friend = walk.home("friend")
    app, = [one for one in friend.ok("/api/home/apps")["apps"] if one["app_name"] == name]
    named = {key: app[key] for key in ("publisher_did", "app_name", "install_number")}
    reply = friend.app(MARKET + "/remove", named, token=friend.open_app("marketplace"))
    if reply.status != 200 or "Your saved data stays on this computer." not in reply.json["message"]:
        raise Astray(f"{walk.where}: the friend cannot remove {name}: {reply}")


@does("the friend's Home looks for updates")
def _(walk):
    walk.home("friend").run("catalog", "refresh", "--publisher", walk.values["your-key"])


@does("the friend has")
def _(walk, name, version, cid):
    apps = walk.home("friend").ok("/api/home/apps")["apps"]
    active = [(app["active_version"], app["active_cid"]) for app in apps if app["app_name"] == name]
    published = walk.fill(cid)
    if active != [(version, published)]:
        raise Astray(f"{walk.where}: the friend's Home has {active} for {name}, wanted {version} {published}")


@does("the friend approves the update of")
def _(walk, name):
    friend, token = walk.home("friend"), walk.home("friend").open_app("inbox")
    found = re.findall(r'"(app-update-approve:[^"]+)"', friend.app("/api/apps/inbox/summary", token=token).text)
    if len(found) != 1:
        raise Astray(f"{walk.where}: Inbox asks {len(found)} times about an update of {name}")
    reply = friend.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=token)
    if reply.status != 200:
        raise Astray(f"{walk.where}: the friend cannot approve the update: {reply}")


# -- the walks --------------------------------------------------------------------------------------
def walks():
    """{name of the walk: its pages}, in the order of the site."""
    found = {}
    for page in pages.every_page():
        if "walk" in page.facts:
            found.setdefault(page.facts["walk"], []).append(page.name)
    return found


def example(walk, name):
    """One app of examples/developers in a new project: its own tests, the build, the signature and the preview."""
    fields = json.loads((EXAMPLES / name / "capsule.json").read_text()) if (EXAMPLES / name / "capsule.json").is_file() else {}
    walk.where = f"examples/developers/{name}"
    walk.run(f"elastos capsule init {name}" + (" --with-part" if name == "parts" else ""))
    walk.here = walk.folder / "work" / name
    Walk.DO["example"](walk, name)
    source = (walk.here / "src/lib.rs").read_text()
    if "wit/access-0.1" in source:
        Walk.DO["the proof of a pass"](walk)
    if "wit/messaging-0.1" in source or re.search(r"\bexport_app!\s*\(\s*\w+\s*,\s*messages\s*\)", source):
        digest = v3home.sha(walk.here / "wit/messaging-0.1/package.wit")
        walk.merge("capsule.json", json.dumps({"wit_interfaces": {"elastos:messaging@0.1": digest}}))
    if "#[cfg(test)]" in source:
        walk.run("cargo test --locked")
        walk.says("…\ntest result: ok. …")
    walk.run("elastos capsule build && elastos capsule sign")
    if "access" not in fields:
        walk.shown, walk.revision = Preview(walk, "elastos capsule dev"), 0
        walk.screen("")
        Walk.DO["stop the preview"](walk)
    walk.here = walk.folder / "work"


def complaints(home):
    """The warnings and errors in the log of a Home that a walk started."""
    lines = []
    for log in dict.fromkeys((home.folder / "home.log", home.data / "update-controller/runtime.log")):
        if log.is_file():
            lines += re.sub(r"\x1b\[[0-9;]*m", "", log.read_text(errors="replace")).splitlines()
    return [f"{home.folder.name}: {one_line(line)}" for line in lines if re.search(r"\b(?:WARN|ERROR)\b|panicked at", line)]


@contextlib.contextmanager
def reader(new_home):
    """A walk with Homes of its own, which `new_home(name)` makes. They stop at the end, so the next walk can have the port."""
    homes = []

    def make(name):
        homes.append(new_home(name))
        return homes[-1]
    walk = Walk(make)
    try:
        yield walk
    except Exception as why:
        if told := [line for home in homes for line in complaints(home)]:
            why.args = (f"{why.args[0] if why.args else ''} -- Home's log: {' / '.join(told[-6:])}",)
        raise
    finally:
        walk.close()
        for home in homes:
            home.stop()


class Place:
    """What two_homes.fixed_home needs of a v3 case: a new Home by its name."""

    def __init__(self, folder):
        self.folder = folder

    def home(self, name):
        return v3home.Home(self.folder / name)


def installed_home(case, name):
    """A new Home for a walk, with People, which is a program of its own."""
    home = two_homes.fixed_home(case, name, people_app.lay_out)
    people_app.record(home)
    return home


def prepare(programs, place=None, *, binary_only=False):
    """The settings that v3home reads, and a folder for this run."""
    programs, safe = programs.resolve(strict=True), Path.home() / ".cache/elastos-v3-acceptance"
    for name in (("elastos",) if binary_only else ("elastos", "elastos-component-worker", "bundle-cid")):
        if not (programs / name).is_file():
            raise SystemExit(f"{name} is not in {programs}")
    if loose := [path.name for path in sorted(programs.iterdir()) if path.is_file() and path.stat().st_mode & 0o022]:
        raise SystemExit(f"others may write to {', '.join(loose)}, and Home refuses such a release; run chmod go-w on them")
    os.umask(0o077)  # Home refuses a release that others can write
    safe.mkdir(mode=0o700, parents=True, exist_ok=True)
    # Not in the system's folder for temporary files: everybody may write there, and Home refuses a release below such a one.
    work = Path(tempfile.mkdtemp(prefix="developer-site-", dir=place or safe)).resolve()
    os.environ.update(V3_BIN=str(programs), V3_SAFE=str(safe), V3_WORK=str(work))
    return work


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("programs", type=Path)
    parser.add_argument("--walk", action="append", choices=sorted(walks()))
    parser.add_argument("--examples", action="store_true")
    options = parser.parse_args()
    work, failed = prepare(options.programs), 0
    chosen = options.walk or ([] if options.examples else list(walks()))
    names = [] if options.walk and not options.examples else sorted(path.name for path in EXAMPLES.iterdir() if path.is_dir())
    jobs = [(name, walks()[name]) for name in chosen] + [(f"example {name}", None) for name in names]
    try:
        for title, names in jobs:
            began = time.monotonic()
            try:
                place = Place(work / title.replace(" ", "-"))
                with reader(lambda name, place=place: installed_home(place, name)) as walk:
                    if names is None:
                        example(walk, title.split()[1])
                    else:
                        for name in names:
                            walk.page(name)
                print(f"PASS {title}: {', '.join(names or ['tests, build, signature, preview'])} in {time.monotonic() - began:.0f} s",
                      flush=True)
            except Exception as why:  # noqa: BLE001 - every walk gets its line
                failed += 1
                print(f"{'NO RESULT' if isinstance(why, NoResult) else 'FAIL'} {title}: {type(why).__name__}: {one_line(why, 5000)}",
                      flush=True)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"[developer-site] {len(jobs) - failed} of {len(jobs)} work")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
