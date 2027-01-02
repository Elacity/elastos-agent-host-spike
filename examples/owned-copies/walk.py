#!/usr/bin/env python3
"""Shows the two examples by itself, in a Home that is thrown away: walk.py <folder with the built programs>.

It does what README.md tells a person to do, with the installed program: two people of one Home buy, lend, sell on and
give a copy, a loan ends while the book is open, somebody on another Home of this computer sells one, and then the maker
is gone. The folder holds `elastos`, `bundle-cid`, the worker and the helper programs, as for
scripts/v3-installed-binary-acceptance.sh --bin. No real money, no chain.
With ELASTOS_PLAYWRIGHT_MODULE set, the person on the other Home clicks through the real pages in a browser
(walk-page.mjs), and COPIES_PICTURES=<folder> keeps the pictures. Without it that part is left out, and the end says so.
"""
import http.cookiejar
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
COPIES = "/api/apps/marketplace/copies"
BOOK, DICE = "four-seasons", "dice-cup"
NOT_HELD = "access_no_copy"  # Home's page says it in a sentence
CLOSED = "You do not hold this copy now"


def prepared(programs):
    """What the shared helper for installed Homes wants to know, and the helper."""
    safe = Path.home() / ".cache/elastos-v3-acceptance"
    safe.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="copies-", dir=safe))
    os.environ.update(V3_BIN=str(programs), V3_SAFE=str(safe), V3_WORK=str(work), V3_TREE=str(ROOT), V3_START="gateway")
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    import journey  # it also names the pages that a desktop needs
    import v3home
    if os.environ.get("ELASTOS_PLAYWRIGHT_MODULE") and shutil.which("node"):
        os.environ["V3_NODE"] = shutil.which("node")
    return v3home, journey, work


class Person:
    """One signed-in person of this Home, with their own cookies and passkey."""

    def __init__(self, home, name):
        self.home, self.jar, self.kept, self.app = home, http.cookiejar.CookieJar(), None, None
        with self:
            home.enrol(name)

    def __enter__(self):
        home = self.home
        self.before = home.jar, home.passkey, home.token, home.system_token, getattr(home, "principal", None)
        home.jar = self.jar
        if self.kept:
            home.passkey, home.token, home.system_token, home.principal = self.kept
        return self

    def __exit__(self, *_):
        home = self.home
        self.kept = home.passkey, home.token, home.system_token, home.principal
        self.jar = home.jar
        home.jar, home.passkey, home.token, home.system_token, home.principal = self.before

    def copies(self, step=None, refused=None):
        """Marketplace's page "Your copies": what it shows now, or after one step."""
        with self:
            reply = self.home.app(COPIES, step, token=self.home.open_app("marketplace"))
        if refused:
            assert reply.status == 409 and reply.json["code"] == refused, f"{step} is not refused: {reply}"
        else:
            assert reply.status == 200, f"{step} is refused: {reply}"
        return reply.json

    def opens(self, name, words):
        with self:
            self.app = self.home.open_from_launcher(name, name)
            self.home.frame(self.app, words)

    def kept_out(self, name):
        """The icon is there, and Home does not start the app."""
        with self:
            reply = self.home.ok("/api/apps/home/launch", {"target": name, "query": {"home_origin": self.home.origin}})
        said = reply.get("launch_status"), reply.get("launch_detail")
        assert said == ("failed", NOT_HELD), f"{name} opens, or Home gives another reason: {reply}"

    def shows(self, words, seconds=150):
        with self:
            return self.home.frame(self.app, words, seconds)

    def presses(self, action, words):
        """The page may change between a look and the press, so the last page counts."""
        with self:
            page = self.home.frame(self.app)
            self.home.press(self.app, action, page["revision"])
            self.home.frame(self.app, words)


def add(home, shown):
    """add.sh, while the owner says yes in Home to each question: first to the publisher, then to the two apps."""
    adds = subprocess.Popen([str(HERE / "add.sh"), home.origin], text=True, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            env=dict(home.env, ELASTOS=str(home.elastos), SHOWN=shown))
    trust, mint = "/api/home/publisher-trust/", "/api/home/cli-mint/"
    said_yes, deadline = [], time.monotonic() + 300
    while adds.poll() is None and time.monotonic() < deadline:
        for asked in home.ok(trust + "waiting", {})["requests"]:
            what = {name: asked[name] for name in ("request_id", "did", "fingerprint")}
            token = home.step_up("home.publisher-trust.approve", what)
            home.ok(trust + "approve", {"request_id": asked["request_id"], "step_up_token": token})
            said_yes.append("publisher")
            adds.stdin.write("\n")
            adds.stdin.flush()
        for asked in home.ok(mint + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": True})["requests"]:
            request = {"request_id": asked["request_id"]}
            begun = home.ok(mint + "begin", dict(request, schema="elastos.home.cli-mint.begin/v1", shown=asked["summary"]))
            answer = home.passkey.sign(begun["options"]["publicKey"], home.origin)
            home.ok(mint + "approve", dict(request, schema="elastos.home.cli-mint.approve/v1", response=answer))
            said_yes.append(asked["summary"])
        time.sleep(0.2)
    if adds.poll() is None:
        adds.kill()
    said = adds.communicate()[0]
    assert adds.returncode == 0, f"add.sh failed: {said[-900:]}"
    assert said_yes == ["publisher", f"Install {BOOK} 0.1.0.", f"Install {DICE} 0.1.0."], said_yes


def from_another_home(case, journey, home, ada, book):
    """Cleo has a Home of her own that shares the register. She buys copy 2 in her browser and sells it; Ada pays."""
    other = case.home("other").install()
    other.run("config", "set", "owned_copies", "true")
    other.run("config", "set", "owned_copies_register", home.data / "ElastOS/System/OwnedCopies")
    other.start()
    walked = journey.Journey(case, "COPIES")
    try:
        walked.browser("../examples/owned-copies/walk-page.mjs", other.origin)
    finally:
        if os.environ.get("COPIES_PICTURES"):
            shutil.copytree(walked.screens, os.environ["COPIES_PICTURES"], dirs_exist_ok=True)
    offer = next(row for row in ada.copies()["offers"] if row["copy"]["number"] == 2)
    assert offer["from"].startswith("somebody with the key ") and not offer["for_you"], offer
    page = ada.copies({"step": "take", "copy": offer["copy"], "seen": offer["offer"]})
    assert {"edition": book, "number": 2} in [row["copy"] for row in page["yours"]], page
    ada.shows(CLOSED)
    ada.presses("owned-copy.check-again", "Copy 2 of 3")
    other.stop()


def walk(case, journey, home, shown):
    def say(words):
        print(f"{time.strftime('%T')}  {words}", file=sys.stderr, flush=True)

    home.run("config", "set", "owned_copies", "true")
    made = subprocess.run([str(HERE / "make.sh")], env=dict(home.env, ELASTOS=str(home.elastos), SHOWN=shown),
                          capture_output=True, text=True)
    assert made.returncode == 0, f"make.sh failed: {made.stderr[-900:]}"
    assert "3 numbered copies for 5 test coins" in made.stdout, made.stdout
    say("the maker made and signed both")

    home.start()
    ada = Person(home, "Ada")
    page = ada.copies()
    editions = {row["title"]: row["edition"] for row in page["editions"]}
    assert (page["coins"], sorted(editions)) == (100, ["Dice cup", "Four seasons"]), page
    book, dice = editions["Four seasons"], editions["Dice cup"]
    copy, cup = {"edition": book, "number": 1}, {"edition": dice, "number": 1}
    ada.copies({"step": "buy", "edition": book, "price": 5})
    page = ada.copies({"step": "buy", "edition": dice, "price": 2})
    assert (page["coins"], [row["copy"]["number"] for row in page["yours"]]) == (93, [1, 1]), page
    with ada:
        add(home, shown)
        home.allow_guests()
    say("Ada bought a copy of each, and both are installed")

    ben = Person(home, "Ben")
    ben.kept_out(BOOK)
    page = ada.copies()
    ada.opens(BOOK, "Copy 1 of 3")
    ada.presses("next", "Summer")
    say("Ada reads the second poem in copy 1, and Ben cannot open the book")

    people = {row["name"]: row["id"] for row in page["people"]}
    # Two minutes, because Ada's open book asks once a minute whose it is.
    loan = {"kind": "loan", "minutes": 2}
    ada.copies({"step": "offer", "copy": copy, "to": people["Ben"], "offer": loan})
    ben.kept_out(BOOK)
    assert ben.copies()["offers"][0]["for_you"] is True
    ben.copies({"step": "take", "copy": copy, "seen": loan})
    ben.opens(BOOK, "lent to you")
    ada.kept_out(BOOK)
    say("the copy is lent, and Ben reads it")
    ada.shows(CLOSED)
    ben.shows(CLOSED)
    ben.kept_out(BOOK)
    ada.presses("owned-copy.check-again", "Summer")
    say("the loan ended by itself, and Ada goes on at the second poem")

    sale = {"kind": "sale", "price": 30}
    ada.copies({"step": "offer", "copy": copy, "to": None, "offer": sale})
    page = ben.copies({"step": "take", "copy": copy, "seen": sale})
    assert (page["coins"], [row["name"] for row in page["yours"][0]["owners"]]) == (70, ["Ada", "you"]), page
    page = ada.copies()
    assert (page["coins"], [row["copy"] for row in page["yours"]]) == (120, [cup]), page
    ben.presses("owned-copy.check-again", "Copy 1 of 3")
    ada.shows(CLOSED)
    book_of_ada = ada.app
    say("Ben bought it for 30, and 3 went to the maker")

    ada.opens(DICE, "Copy 1 of 10")
    ada.presses("throw", "Throw 1:")
    for offer in ({"kind": "gift"}, {"kind": "sale", "price": 1}):
        ada.copies({"step": "offer", "copy": cup, "to": people["Ben"], "offer": offer}, refused="not_allowed")
    listed = home.run("capsule", "editions")
    assert '"Four seasons": 1 of 3 copies' in listed and "You earned 10 test coins" in listed, listed
    say("the dice cup keeps to the terms of its maker")

    clicked = bool(os.environ.get("V3_NODE"))
    if clicked:
        ada.app = book_of_ada
        from_another_home(case, journey, home, ada, book)
        say("Cleo bought and sold copy 2 on another Home, in her browser, and Ada reads in it")

    home.stop()
    (home.data / "publisher").rename(home.folder / "the maker is gone")
    home.start()
    ben.opens(BOOK, "Copy 1 of 3")
    gift = {"kind": "gift"}
    ben.copies({"step": "offer", "copy": copy, "to": ben.copies()["people"][0]["id"], "offer": gift})
    page = ada.copies({"step": "take", "copy": copy, "seen": gift})
    owners = [[owner["name"] for owner in row["owners"]] for row in page["yours"] if row["copy"] == copy]
    assert owners == [["you", "Ben", "you"]], page
    ada.opens(BOOK, "Copy 1 of 3")
    ben.kept_out(BOOK)
    say("the maker is gone, and the copy goes on and changes hands")

    home.run("config", "set", "owned_copies", "false")
    with ada:
        off = home.app(COPIES, token=home.open_app("marketplace"))
        assert off.status == 404, f"switched off, the page still answers: {off}"
    home.run("config", "set", "owned_copies", "true")
    kept = sorted(row["copy"]["number"] for row in ada.copies()["yours"])
    assert kept == ([1, 1, 2] if clicked else [1, 1]), f"a copy was lost while it was off: {kept}"
    say("switched off and on again, nothing is lost")
    return "" if clicked else ". The part on another Home and in a browser was left out"


def main():
    if len(sys.argv) != 2 or not (Path(sys.argv[1]) / "elastos").is_file():
        raise SystemExit(__doc__)
    v3home, journey, work = prepared(Path(sys.argv[1]).resolve())
    shown = f"shown-walk-{os.getpid()}"
    try:
        with v3home.Case("COPIES") as case:
            with case.check("COPIES") as proven:
                home = case.home().install()
                try:
                    left_out = walk(case, journey, home, shown)
                except BaseException:
                    print(home.last_log(), file=sys.stderr, flush=True)
                    raise
                proven("copies are bought, lent, sold on and given away, and go on when the maker is gone" + left_out)
    finally:
        for folder in HERE.glob(f"{shown}-*"):
            shutil.rmtree(folder)
        shutil.rmtree(work, ignore_errors=True)
    raise SystemExit(0 if case.rows["COPIES"][0] == "PASS" else 1)


if __name__ == "__main__":
    main()
