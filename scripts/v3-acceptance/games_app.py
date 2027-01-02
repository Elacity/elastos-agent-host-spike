"""The games of Home as a sealed app, in these tests: laid out as a release lays it out, and played through the screen
that Home draws, as a person does. docs/UI_V03.md is the contract of that screen."""
import contextlib
import http.client
import http.cookiejar
import json
import os
import re
import shutil
import subprocess
import threading
import time
import urllib.request
from pathlib import Path
from urllib.parse import urlencode

from v3home import LIMIT, ROOT, NoResult, drawn, one_line, token_of

SOURCES = {"gba-emulator": ROOT / "capsules/gba-emulator", "media-viewer": ROOT / "capsules/media-viewer"}
HIDDEN = r"\b([Ii]nternet|[Nn]etwork|[Cc]arrier|DID|[Pp]rovider|[Rr]untime|WASM|ROM)\b"
PICTURE, SOUND = 1, 2


def lay_out(home, name):
    """For `home.install(edit)`, and for an update: the files of a sealed app that a release carries, built from this
    source, in the place of the page that has this name."""
    place = home.data / "capsules" / name
    shutil.rmtree(place, ignore_errors=True)
    shutil.copytree(SOURCES[name] / "icons", place / "icons")
    shutil.copy2(SOURCES[name] / "capsule.json", place / "capsule.json")
    env = dict(home.env, COMPONENT_CAPSULE_OUT_DIR=str(place))
    built = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(SOURCES[name])], cwd=ROOT,
                           env=env, capture_output=True, text=True, timeout=1800)
    if built.returncode:
        raise NoResult(f"{name} could not be built for this test: {built.stderr[-300:]}")


@contextlib.contextmanager
def its_folder(home):
    """For as long as this lasts the release of a Home that runs has the page of before for the games: Home's way to the
    saved games of the page answers for that one only, and for a game only when the release was signed with its viewer.
    Home does not open the page."""
    place, aside = home.data / "capsules/gba-emulator", home.folder / "gba-emulator-of-today"

    def signed():
        home.sign_release()
        record(home, "gba-emulator")
    place.rename(aside)
    try:
        shutil.copytree(ROOT / "examples/gba-viewer/page", place)
        signed()
        yield
    finally:
        shutil.rmtree(place, ignore_errors=True)
        aside.rename(place)
        (place / ".elastos-artifact-sha256").unlink(missing_ok=True)  # of the release before; signing writes today's
        signed()


def record(home, *names):
    """What setup records of an app that it installs. Home opens an installed folder only with it."""
    rows = home.data / "capsules/install-cids.json"
    known = json.loads(rows.read_text()) if rows.is_file() else {}
    for name in names:
        folder = (home.data / "capsules" / name).resolve()
        named = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], capture_output=True,
                               text=True, timeout=600, check=True).stdout.split()[-1]
        known[str(folder)] = named
    rows.write_text(json.dumps(known))


def sign_in_again(home):
    """After a Home was stopped and started: the passkey, and the passphrase when its keys are locked."""
    home.jar, home.token = http.cookiejar.CookieJar(), ""
    begin = home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                    headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
    done = home.ok("/api/auth/passkey/authenticate/complete", {
        "ceremony_id": begin["ceremony_id"],
        "response": home.passkey.sign(begin["options"]["publicKey"], home.origin)}, token="")
    home.token, home.system_token = done["home_token"], done["system_token"]
    if home.ok("/api/auth/home/lock-status")["locked"]:
        home.opener = home.token, home.jar
        home.open_keys()


def request(home, method, path, token, data=None, **headers):
    """Bytes as they are, as an app's own page sends them: (status, bytes, headers)."""
    sent = urllib.request.Request(home.origin + path, data=data, method=method, headers={
        "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": token,
        **({"Content-Type": "application/octet-stream"} if data is not None else {}), **headers})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(home.jar))
    try:
        answer = opener.open(sent, timeout=LIMIT)
    except urllib.error.HTTPError as error:
        answer = error
    with answer:
        return answer.status, answer.read(), answer.headers


class Page:
    """The requests that the page of the games sent for saved games before it was a sealed app. Home opens no web page any
    more, so they go out with the right of today's app, inside `its_folder`. The journey from the published 2.0.2 (path 10)
    has the page itself."""

    def __init__(self, home, game):
        self.home, self.game = home, game
        opened = home.ok("/api/apps/home/launch", {"target": game})
        self.token = token_of(opened)

    def address(self, file):
        kind = "save" if file.endswith(".sav") else "state"
        return f"/api/viewers/gba-emulator/storage/{self.game}/{kind}/{file}"

    def keep(self, file, data):
        status, body, _ = request(self.home, "PUT", self.address(file), self.token, data, **{"If-None-Match": "*"})
        assert status == 204, f"the page could not keep {file}: {status} {body[:200]}"

    def read(self, file):
        status, body, _ = request(self.home, "GET", self.address(file), self.token)
        assert status in (200, 404), f"the page could not read {file}: {status} {body[:200]}"
        return body if status == 200 else None


class Watcher(threading.Thread):
    """Home's page in front of a moving picture: it takes what comes and counts it. All the while it also asks for news
    of the window, as the page does: an app that nobody looks at rests."""

    def __init__(self, screen, element):
        super().__init__(daemon=True)
        self.screen, self.element = screen, element
        self.pictures, self.sounds, self.sound, self.whole, self.ended = [], 0, 0, 0, False
        self.points = {}
        self.start()
        threading.Thread(target=self.look, daemon=True).start()

    def look(self):
        after = self.screen.after  # the same page goes on; one that begins at 0 has to say anew what it shows
        while not self.ended:
            try:
                reply = self.screen.ask("view", after=after)
            except OSError:
                return  # the test left, or Home stopped
            if reply.status != 200:
                return
            after = reply.json["revision"]

    def run(self):
        try:
            self.listen()
        except (OSError, ValueError, http.client.HTTPException):
            pass  # the test left, or Home stopped
        self.ended = True

    def listen(self):
        home, query = self.screen.home, urlencode({"run": self.screen.run, "window": 0, "id": self.element})
        sent = urllib.request.Request(f"{home.origin}/api/apps/{self.screen.name}/screen/media?{query}", headers={
            "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": self.screen.token})
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                             urllib.request.HTTPCookieProcessor(home.jar))
        with opener.open(sent, timeout=LIMIT) as answer:
            self.answer = answer
            while True:
                size = answer.read(4)
                if len(size) < 4:
                    return
                self.took(answer.read(int.from_bytes(size, "big")))

    def took(self, message):
        if message[:1] == bytes([PICTURE]):
            x, y, width, height = (int.from_bytes(message[at:at + 2], "big") for at in (2, 4, 6, 8))
            if message[1] == 1:
                assert len(message) == 10 + 2 * width * height, "a picture has another size than it says"
                for line in range(height):
                    start = 10 + 2 * width * line
                    self.points[(y + line, x, width)] = message[start:start + 2 * width]
            self.whole += (x, y) == (0, 0)
            self.pictures.append(time.monotonic())
        elif message[:1] == bytes([SOUND]):
            self.sounds += 1
            self.sound += any(message[6:])

    def rate(self, seconds=3.0):
        """Pictures a second now."""
        begin = len(self.pictures)
        time.sleep(seconds)
        return (len(self.pictures) - begin) / seconds


class Screen:
    """A sealed app as one person has it in front of them, on a page of this width."""

    def __init__(self, home, target, width="wide", **query):
        self.home, self.width, self.after, self.windows, self.notices = home, width, 0, {}, []
        opened = home.ok("/api/apps/home/launch", {"target": target, "query": {"home_origin": home.origin, **query}})
        why = {name: value for name, value in opened.items() if name.startswith("launch_")}
        assert opened.get("launch_status") in (None, "launched"), f"{target} does not open: {one_line(why)}"
        assert drawn(opened), f"Home does not draw {target} itself: {one_line(opened)}"
        self.name, self.run, self.token = drawn(opened)
        self.wait(lambda: 0 in self.windows, "a window")
        self.did({"window_shown": width})

    def ask(self, part, body=None, **query):
        return self.home.app(f"/api/apps/{self.name}/screen/{part}?" + urlencode(dict(query, run=self.run)), body,
                             token=self.token)

    def look(self):
        reply = self.ask("view", after=self.after, now="true")
        assert reply.status == 200, f"the screen of {self.name} answered {reply}"
        view = reply.json
        self.after = view["revision"]
        self.notices += [notice for notice in view.get("notices", []) if notice not in self.notices]
        known = {}
        for new in view["windows"]:
            window = known[new["id"]] = self.windows.get(new["id"], {"title": "", "order": [], "elements": {}, "rows": {}})
            window["title"], window["order"] = new.get("title", window["title"]), new.get("order", window["order"])
            window["elements"].update({element["id"]: element for element in new["elements"]})
            window["elements"] = {name: window["elements"][name] for name in window["order"]}
            for name, part in new["rows"].items():
                window["rows"].setdefault(name, {}).update({int(place): row for place, row in part["rows"]})
        self.windows = known or self.windows
        found = re.search(HIDDEN, self.text())
        assert not found, f"{self.name} shows the word {found[0]}"

    def reload(self):
        """The person loads the page anew: it gets the whole window from Home, and says that somebody sees it."""
        self.after, self.windows = 0, {}
        self.look()
        self.did({"window_shown": self.width})

    def wait(self, sign, what, seconds=LIMIT):
        def there():
            self.look()
            return sign()
        if not self.home.until(there, seconds):
            raise NoResult(f"{self.name} never showed {what}: {one_line(self.text())}")

    def body(self, name):
        found = self.windows.get(0, {"elements": {}})["elements"].get(name)
        return next(iter(found["body"].values())) if found and isinstance(found["body"], dict) else None

    def text(self):
        shown = self.windows.get(0, {"title": "", "elements": {}, "rows": {}})
        words = [shown["title"], *(json.dumps(it["body"], ensure_ascii=False) for it in shown["elements"].values())]
        words += [json.dumps(row["cells"], ensure_ascii=False) for kept in shown["rows"].values() for row in kept.values()]
        return "\n".join(words)

    def did(self, what):
        """The person does this. When the screen changed under their hand they look and do it again. `what` can be a
        function: then it is what they want on the screen of that moment."""
        want = what if callable(what) else lambda: what
        for _ in range(40):
            what = want()
            reply = self.ask("say", [{"did": {"window": 0, "seen": self.after, "what": what}}])
            assert reply.status == 200, f"{what} answered {reply}"
            answer = reply.json[0]
            if "ok" in answer:
                return
            assert answer["refused"]["why"] in ("conflict", "unavailable"), f"{what} was refused: {answer}"
            self.look()
        raise NoResult(f"the screen never stood still for {what}")

    def press(self, name):
        self.wait(lambda: (self.body(name) or {}).get("enabled"), f"{name} to press")
        self.did({"pressed": name})

    def told(self, words):
        self.wait(lambda: words in self.body("status")["text"], words)

    def key(self, element, code, held=lambda: time.sleep(0.1)):
        """A finger on a key. A game that gets no turn meanwhile hears down and up together and sees no key at all, so who
        wants an answer of the game gives in `held` what the finger waits for."""
        for down in (True, False):
            self.did({"key": [element, {"code": code, "text": "", "down": down, "repeated": False}]})
            held()

    def close(self):
        self.did("window_closed")
