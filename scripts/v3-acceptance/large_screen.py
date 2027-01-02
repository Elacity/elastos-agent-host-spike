"""A person in an installed Home, their files in Library, and the larger screen of an app (elastos:ui@0.3), used with
the requests that Home's own page sends. docs/UI_V03.md is the contract of that screen."""
import base64
import copy
import http.client
import http.cookiejar
import json
import os
import re
import subprocess
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import v3home
from v3home import ROOT, NoResult, Outside, one_line


class Person:
    """One person in one window of this Home, with their own files in Library."""

    def __init__(self, home, name):
        self.home, self.name = copy.copy(home), name
        self.home.jar, self.home.token = http.cookiejar.CookieJar(), ""
        self.home.enrol(name)
        self.enter()

    def enter(self):
        self.root = self.home.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
        self.library = self.home.open_app("library")

    def sign_in_again(self):
        """After a sign-out, or in a Home that was started again."""
        self.home.jar, self.home.token = http.cookiejar.CookieJar(), ""
        begin = self.home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                             headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
        done = self.home.ok("/api/auth/passkey/authenticate/complete", {
            "ceremony_id": begin["ceremony_id"],
            "response": self.home.passkey.sign(begin["options"]["publicKey"], self.home.origin)}, token="")
        self.home.token, self.home.system_token = done["home_token"], done["system_token"]
        if self.home.ok("/api/auth/home/lock-status")["locked"]:  # the last person who signed out locked Home
            self.home.opener = self.home.token, self.home.jar
            self.home.open_keys()
        self.enter()

    def files(self, operation, body):
        """What Library's page asks for."""
        reply = self.home.app(f"/api/provider/object/{operation}", body, token=self.library)
        assert reply.status == 200 and reply.json.get("status") == "ok", f"{self.name}: Library's {operation} answered {reply}"
        return reply.json["data"]

    def keep(self, place, data):
        self.files("write", {"uri": f"{self.root}/{place}", "data": base64.b64encode(data).decode()})

    def read(self, place):
        return base64.b64decode(self.files("read", {"uri": f"{self.root}/{place}"})["data"])

    def names(self, place):
        return sorted(row["name"] for row in self.files("list", {"uri": f"{self.root}/{place}"})["objects"])

    def launch(self, app, place=None, uri=None):
        """Home's answer when this person double-clicks a file in Library, or opens the app without one."""
        query = {"home_origin": self.home.origin}
        if place or uri:
            uri = uri or f"{self.root}/{place}"
            query.update(uri=uri, objectUri=uri, name=uri.rsplit("/", 1)[1], mime="application/octet-stream")
        return self.home.post("/api/apps/home/launch", {"target": app, "query": query})

    def open(self, app, place=None):
        reply = self.launch(app, place)
        opened = reply.json if reply.status == 200 else {}
        assert opened and opened.get("launch_status") in (None, "", "launched"), \
            f"{self.name} cannot open {place or app}: {reply}"
        return Page(self, app, opened)

    def answer_requests(self, words, yes=True):
        """The person reads a request with these words in Inbox and answers it. How many there were."""
        inbox, answered = self.home.open_app("inbox"), 0
        summary = self.home.app("/api/apps/inbox/summary", token=inbox).text
        kind = "capability-approve-request" if yes else "capability-deny-request"
        for action in re.findall(rf'"({kind}:[^"]+)"', summary):
            assert words in summary, f"the person reads something else: {one_line(summary)}"
            reply = self.home.app("/api/apps/inbox/actions", {"action_id": action}, token=inbox)
            assert reply.status == 200, f"the answer in Inbox was not taken: {reply}"
            answered += 1
        return answered


class OneAnswer(urllib.request.HTTPRedirectHandler):
    """The first answer counts. A website that sends somebody elsewhere has answered."""
    def redirect_request(self, *_):
        return None


def silent(*addresses):
    """Whether none of these public websites answers this test's own computer either, asked as Browser asks: with https when
    the address names nothing else. Any answer counts, a refusal too. What goes wrong here itself is no silence of theirs."""
    ask = urllib.request.build_opener(urllib.request.ProxyHandler({}), OneAnswer)
    for address in addresses:
        try:
            ask.open(address if "://" in address else f"https://{address}", timeout=60).close()
            return False
        except urllib.error.HTTPError:
            return False
        except (OSError, http.client.HTTPException) as error:  # one that hangs up without a word is of both kinds
            if not v3home.did_not_answer(error):
                return False
    return True


def never_came(address, why):
    """No result, because this website never came. Outside Home only when it answers nobody on this computer."""
    return Outside("service", f"{address} does not answer this computer either") if silent(address) else NoResult(why)


def in_a_browser(home, person, script, passes):
    """The same in Home's own page, in a real browser. The script says PASS once for each size."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no browser for tests, so nobody looked at Home's page")
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(person.home.passkey.path)],
                         check=True, capture_output=True).stdout
    person.home.passkey.count += 1000
    told = {"name": person.name, "id": base64.b64encode(person.home.passkey.id).decode(),
            "key": base64.b64encode(key).decode(), "count": person.home.passkey.count}
    # BRAVE_BIN names the browser that looks, where Playwright's own lacks what the page needs, such as H.264 on Linux.
    chosen = {name: os.environ[name] for name in ("BRAVE_BIN",) if name in os.environ}
    # The passkey goes through standard input: a command line can be read by others.
    done = subprocess.run([node, str(ROOT / "scripts" / script), home.origin],
                          env=dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=os.environ["ELASTOS_PLAYWRIGHT_MODULE"],
                                   **chosen),
                          input=json.dumps(told), capture_output=True, text=True, timeout=900)
    home.record(home.running, "Home's page in a browser")
    person.home.passkey.count += 1000  # the browser counted on from the number it was given
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    websites = re.search(r"NO WEBSITE OPENED: ([^\n]+)", done.stderr)
    if websites and silent(*websites[1].split()):
        raise Outside("service", f"none of these websites answers this computer either: {websites[1]}")
    assert done.returncode == 0, f"Home's page: {one_line(done.stderr)}"
    assert done.stdout.count("PASS ") == passes, f"not every size was tried: {one_line(done.stdout)}"


# What a person did to one element with the kind of value that it gives, and where an element keeps such a value.
ENTERED = {"typed": "text", "toggled": "on", "chosen": "chosen", "slid": "number"}
HOLDS = {"text": ("field", "value"), "on": ("toggle", "on"), "chosen": ("choice", "chosen"), "number": ("slider", "value")}


class Page:
    """All windows of one app, kept as Home's page keeps them: each look brings only what is new."""

    def __init__(self, person, app, opened):
        """`opened` is Home's answer to the launch: Home draws this run of the app, with the right of the app."""
        self.person, self.home, self.app = person, person.home, app
        shown = v3home.drawn(opened)
        assert shown and shown[0] == app, f"{app} opens as a web page: {one_line(opened)}"
        _, self.run, self.token = shown
        self.revision, self.windows = 0, {}
        self.questions, self.notices = [], []  # Home's own questions that are open now, and all that it told the page

    def ask(self, part, body=None, **query):
        query = urllib.parse.urlencode(dict(query, run=self.run))
        return self.home.app(f"/api/apps/{self.app}/screen/{part}?{query}", body, token=self.token)

    def look(self):
        reply = self.ask("view", after=self.revision, now="true")
        assert reply.status == 200, f"{self.app} has no screen: {reply}"
        view = reply.json
        self.revision = view["revision"]
        self.questions = view.get("questions", self.questions)
        self.notices += view["notices"]
        known = {}
        for new in view["windows"]:
            window = known[new["id"]] = self.windows.get(new["id"], {"elements": {}, "order": [], "rows": {}, "title": ""})
            window["title"] = new.get("title", window["title"])
            window["order"] = new.get("order", window["order"])
            window["elements"].update({element["id"]: element for element in new["elements"]})
            window["elements"] = {id: window["elements"][id] for id in window["order"]}
            for id, part in new["rows"].items():
                kept = window["rows"].get(id)
                if not kept or kept["version"] != part["version"]:
                    kept = window["rows"][id] = {"version": part["version"], "rows": {}}
                kept["rows"].update({place: row for place, row in part["rows"]})
        self.windows = known or self.windows
        return self.windows

    def body(self, id, window=0):
        """The kind of an element and what it says, or nothing."""
        found = self.windows.get(window, {"elements": {}})["elements"].get(id)
        return next(iter(found["body"].items())) if found and isinstance(found["body"], dict) else (None, None)

    def text(self, window=0):
        """Everything a person can read in a window, with the rows that are there."""
        shown = self.windows.get(window)
        if not shown:
            return ""
        words = [shown["title"]]
        for element in shown["elements"].values():
            words.append(json.dumps(element["body"], ensure_ascii=False))
        words.extend(self.line(row) for list_ in shown["rows"].values() for row in list_["rows"].values())
        return "\n".join(words)

    def last_words(self, window=0):
        """The end of what a person can read, for a test that waited in vain: a dialog stands last."""
        return one_line(self.text(window)[-550:])

    @staticmethod
    def line(row):
        return " | ".join("".join(span["text"] for span in cell) for cell in row["cells"])

    def see(self, *words, window=0, seconds=v3home.LIMIT):
        """Wait until the window shows the first of these words, with all the others beside it."""
        def there():
            self.look()
            return words[0] in self.text(window)
        if not self.home.until(there, seconds):
            raise NoResult(f"{self.app} never showed {words[0]!r}: {self.last_words(window)}")
        for word in words[1:]:
            assert word in self.text(window), f"{self.app} does not show {word!r}: {one_line(self.text(window), 2000)}"
        return self

    def say(self, what, window=0):
        """One thing the person does. Home's answer to it."""
        reply = self.ask("say", [{"did": {"window": window, "seen": self.revision, "what": what}}])
        assert reply.status == 200, f"Home does not take {what}: {reply}"
        answer = reply.json[0]
        if "ok" in answer and isinstance(what, dict):
            self.follow(what, window)
        return answer

    def follow(self, what, window):
        """What a person entered, also in a form that they sent, is on their page at once. Home keeps it the same way and
        sends a field again only when the app changes it."""
        entered = list(what["form_sent"][1]) if "form_sent" in what else []
        entered += [{"id": what[did][0], "value": {kind: what[did][1]}} for did, kind in ENTERED.items() if did in what]
        for one in entered:
            (kind, value), = one["value"].items()
            element, says = self.body(one["id"], window)
            if element == HOLDS[kind][0]:
                says[HOLDS[kind][1]] = value

    def does(self, what, *words, window=0):
        """The person does it, looking again when the window changed under their hand."""
        for _ in range(40):
            answer = self.say(what, window)
            if "ok" in answer:
                return self.see(*words, window=window) if words else self
            assert answer["refused"]["why"] in ("conflict", "unavailable"), f"{what} was refused: {answer}"
            self.look()
        raise NoResult(f"the window of {self.app} never stood still for {what}: {one_line(self.text(window))}")

    def rows(self, list_, window=0):
        """All rows of a list, asked for as Home's page asks for the part that a person scrolls to. A list that changes
        meanwhile is read from its beginning again."""
        found, known = {}, [None, 0]

        def whole():
            self.look()
            kind, says = self.body(list_, window)
            assert kind == "rows", f"{self.app} shows no list {list_}: {one_line(self.text(window))}"
            if says["version"] != known[0]:
                found.clear()
                known[:] = says["version"], says["total"]
            kept = self.windows[window]["rows"].get(list_, {"version": None, "rows": {}})
            if kept["version"] == known[0]:
                found.update({int(place): row for place, row in kept["rows"].items()})
            missing = next((at for at in range(known[1]) if at not in found), None)
            if missing is not None:
                self.say({"rows_wanted": [list_, known[0], missing, min(200, known[1] - missing)]}, window)
            return missing is None
        if not self.home.until(whole):
            raise NoResult(f"{list_} of {self.app} never came whole: {len(found)} of {known[1]}")
        return [found[at] for at in range(known[1])]

    def row(self, list_, name, window=0):
        """The row with this name, once Home has brought it into the list."""
        found = []

        def there():
            found[:] = [row for row in self.rows(list_, window) if self.line(row).startswith(name + " |")]
            return found
        if not self.home.until(there):
            raise NoResult(f"{name} never came into {list_} of {self.app}: {self.last_words(window)}")
        assert len(found) == 1, f"{name} is {len(found)} times in {list_}"
        return found[0]


# -- Home's own question -----------------------------------------------------------------------------
def question(page):
    """The question that stands in front of this person now: its number in the window, and what Home's page draws."""
    found = []

    def there():
        page.look()  # as the page that goes on; one that begins anew would have to say again what it shows
        found[:] = page.questions
        return bool(found)
    if not page.home.until(there):
        raise NoResult(f"Home asks nothing: {one_line(page.text())}")
    window = found[0]
    number = window["passkey"]["wallet_question"]
    said = json.dumps({key: value for key, value in window.items() if key != "passkey"})
    assert "token" not in said and "0x" not in said, f"the window of the app gets the words of the question: {said}"
    return window["number"], number, page.home.ok("/api/apps/home/wallet-question", {"number": number})


def answer(page, *words, yes=True, filled=None, shows=False):
    """The person reads these words in Home's question and says yes with their passkey, or no."""
    window, number, asked = question(page)
    read = json.dumps(asked["parts"], ensure_ascii=False)
    for word in words:
        assert word in read, f"Home's question does not say {word!r}: {one_line(read, 2000)}"
    done = {}
    if yes:
        step = asked["passkey"]
        proof = page.home.step_up(step["operation"], filled or step["request"], asked["app_token"])
        done = page.home.ok("/api/apps/home/wallet-question/answer", dict(
            {"number": number, "yes": True, "step_up_token": proof}, **({"filled": filled} if filled else {})))
    else:
        page.home.ok("/api/apps/home/wallet-question/answer", {"number": number, "yes": False})
    # The window brings the number back in either case. What became of the question, the app hears from Home.
    reply = page.ask("answer", {"question": {"number": window, "consent": {"wallet_question": number}}})
    assert reply.status == 200, f"the window could not tell that the question is over: {reply}"
    assert bool(done.get("shows")) == shows, "Home's page was shown a key where none belongs, or none where one does"
    return done.get("shows")
