"""Path 13: find, install and update an app that another person published (CC-3)."""
import hashlib
import json
import os
import shutil
import subprocess

import v3home
from notes_app import APP, SAVE, SHOW, build
from two_homes import DIRECT, fixed_home, join_homes, publish
from v3home import Case, NoResult, NotConnected, Outside, one_line

LIST = "/api/apps/marketplace/capsules"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))


class Market:
    """What the Marketplace page of one Home does."""

    def __init__(self, home):
        self.home, self.token = home, home.open_app("marketplace")

    def offers(self):
        reply = self.home.app(LIST, token=self.token)
        assert reply.status == 200, f"Marketplace cannot list published apps: {reply}"
        return [offer for offer in reply.json["capsules"] if offer["name"] == APP]

    def offer(self, version):
        """The offer of this version, once it has arrived."""
        found = []

        def arrived():
            found[:] = [offer for offer in self.offers() if offer["version"] == version]
            return found

        if not self.home.until(arrived, 120):
            raise NoResult(f"version {version} never appeared in the other Home's Marketplace: {self.offers()}")
        return found[0]

    def install(self, offer):
        return self.home.app(LIST + "/install", offer["announcement"], token=self.token)

    def remove(self, offer):
        app, = self.home.ok("/api/home/apps")["apps"]
        assert (app["publisher_did"], app["app_name"]) == (offer["publisher_did"], offer["name"]), f"Home lists {app}"
        named = {key: app[key] for key in ("publisher_did", "app_name", "install_number")}
        return self.home.app(LIST + "/remove", named, token=self.token)


def fingerprint(did):
    """The short form of a publisher's key, worked out from the publisher's identity and not asked from Home (as path 4)."""
    number = 0
    for letter in did.removeprefix("did:key:z"):
        number = number * 58 + "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".index(letter)
    digest = hashlib.sha256(number.to_bytes(34, "big")[2:]).hexdigest()
    return "-".join(digest[at:at + 4] for at in range(0, 16, 4))


def approve_publisher(home, offer):
    """Home's own page shows a card for the publisher. The owner checks the key and approves with the passkey."""
    base = "/api/home/publisher-trust/"
    cards = [card for card in home.ok(base + "waiting", {})["requests"] if card["did"] == offer["publisher_did"]]
    assert len(cards) == 1, f"Install raised {len(cards)} cards for the publisher"
    card = cards[0]
    assert card["fingerprint"] == offer["publisher_fingerprint"] and card["app_name"] == APP, \
        f"the card shows something else than the offer: {card}"
    asked = {key: card[key] for key in ("request_id", "did", "fingerprint")}
    token = home.step_up("home.publisher-trust.approve", asked)
    home.ok(base + "approve", {"request_id": card["request_id"], "step_up_token": token})


def click_through(home, offer):
    """The same journey in a real browser: every step is a click on the page of this person's installed Home. It needs
    `node` and, in ELASTOS_PLAYWRIGHT_MODULE, a browser library. Without them there is no result, never a pass."""
    if not os.environ.get("ELASTOS_PLAYWRIGHT_MODULE"):
        raise Outside("tool", "no browser here: ELASTOS_PLAYWRIGHT_MODULE is not set, so nobody clicked through the page")
    real = os.environ.get("V3_REAL_HOME", os.path.expanduser("~"))
    node = shutil.which("node") or os.path.join(real, ".local/bin/node")
    if not os.path.isfile(node):
        raise Outside("tool", "no node here, so nobody clicked through the page")
    done = subprocess.run(
        [node, os.path.join(v3home.ROOT, "scripts/marketplace-installed-home-browser.mjs"), home.origin,
         json.dumps({"name": APP, "key": offer["publisher_fingerprint"], "shown": "Your note is saved."})],
        capture_output=True, text=True, timeout=600, env=dict(os.environ, HOME=real))
    assert done.returncode == 0, f"the clicks in a real browser stopped: {(done.stderr or done.stdout)[-1500:]}"
    assert (home.data / "capsules/by-cid" / offer["bundle_cid"]).is_dir(), "the clicked app is not on this Home"
    told = [line for line in done.stdout.splitlines() if line.startswith("finds the app")]
    assert told, f"the clicks ended without saying so: {done.stdout[-500:]}"
    return "in a real browser a third person " + told[0]


def installed(home):
    return [(app["active_cid"], app["active_version"]) for app in home.ok("/api/home/apps")["apps"]]


with Case("CC-3") as case:
    with case.check("CC-3") as proven:
        alice, bob, carol = (fixed_home(case, name) for name in ("alice", "bob", "carol"))
        if "--bundle" not in alice.command("publish", "--help")[1]:
            raise NotConnected("the installed program cannot publish a signed app: `elastos publish` has no --bundle")
        alice.run("capsule", "init", APP)
        project = alice.folder / APP
        first = build(alice, project, "0.1.0", SAVE)
        alice.run("sign-bundle", first, "--out", alice.folder / "first.sig.json")  # makes this Home's publisher key
        code, _, err = alice.command("publish", first, "--bundle", "--key", alice.data / "publisher/signing.key")
        assert code and "Start Home once" in err, f"publishing before Home ever ran says: {err}"
        # Carol and Bob each have a Home that is started as a person starts it, one after the other: that start has one
        # port. Only Alice, who publishes, has the second Home beside them.
        join_homes(alice, first=carol, later=[bob])
        one = publish(alice, first)
        # Carol finds, approves, installs and opens the app with clicks on her page. Nobody approved the publisher before.
        clicked = click_through(carol, {"publisher_fingerprint": fingerprint(one["publisher_did"]),
                                        "bundle_cid": one["bundle_cid"]})
        carol.stop()
        bob.start(env=DIRECT)
        bob.enrol("Bob")

        # 1. Bob finds the app in his Marketplace, and reads what it asks for. Finding it changes nothing.
        market = Market(bob)
        offer = market.offer("0.1.0")
        assert offer["bundle_cid"] == one["bundle_cid"], "another app than the published one was offered"
        state = (offer["trust_state"], offer["install_state"])
        assert state == ("untrusted", "available"), f"it says {one_line(offer)}"
        assert offer["human_asks"] == 'Read and write "note.txt" in its own folder.', f"it says {offer['human_asks']}"
        slots = bob.data / "capsules/by-cid"
        assert not slots.exists() and installed(bob) == [], "finding an app already stored something"

        # 2. Nothing installs before Bob approves the publisher, and an altered offer never does.
        reply = market.install(offer)
        assert reply.status == 409, f"it went on without him: {reply}"
        assert reply.json["code"] == "publisher_trust_required", f"refused for another reason: {reply}"
        assert not slots.exists() and installed(bob) == [], "an unapproved publisher's app was stored"
        approve_publisher(bob, offer)
        changed = json.loads(json.dumps(offer))
        changed["announcement"]["payload"]["asks"] = []
        reply = market.install(changed)
        assert reply.status == 400 and "invalid_announcement" in reply.text, f"an altered offer was accepted: {reply}"

        # 3. Install, open from Home, and save a note.
        reply = market.install(market.offer("0.1.0"))
        assert reply.status == 200, f"the app does not install: {reply}"
        assert installed(bob) == [(one["bundle_cid"], "0.1.0")], f"Home lists {installed(bob)}"
        app = bob.open_from_launcher(APP, one["bundle_cid"])
        saved = bob.settle(app, ("0.1.0 ",))
        assert saved.startswith("0.1.0 write ok"), f"the installed app does not work: {saved}"

        # 4. The key that Home showed Carol and Bob is the same one.
        assert offer["publisher_fingerprint"] == fingerprint(one["publisher_did"]), "two people saw different keys"

        # 5. Alice publishes a new version. Bob's Home gets it with a refresh, and nobody tells it where to look.
        # She has not signed it before. Her Home signs a copy, says so, and leaves her folder as the build made it.
        second = build(alice, project, "0.2.0", SHOW)
        made = sorted(path.relative_to(second) for path in second.rglob("*"))
        assert not (second / "record.json").exists(), "the build already signed the app"
        two = publish(alice, second)
        code, _, told = alice.command("publish", second, "--bundle", "--key", alice.data / "publisher/signing.key")
        told = told if isinstance(told, str) else told.decode()
        assert code == 0 and two["bundle_cid"] in told and offer["publisher_did"] in told \
            and "Your folder is unchanged." in told, \
            f"publishing the same app again does not name the app and its signer: {told}"
        assert sorted(path.relative_to(second) for path in second.rglob("*")) == made, "publishing changed her folder"
        bob.run("catalog", "refresh", "--publisher", offer["publisher_did"])
        assert installed(bob) == [(two["bundle_cid"], "0.2.0")], f"the update did not land: {installed(bob)}"
        app = bob.open_from_launcher(APP, two["bundle_cid"])
        shown = bob.settle(app, ("0.2.0 ",))
        assert shown.startswith("0.2.0 read ok") and "first note" in shown, f"the update lost the note: {shown}"

        # The Marketplace knows it too: no older version is offered again.
        assert market.offer("0.2.0")["install_state"] == "installed", "Marketplace offers what is installed"

        # 6. Bob removes it in Marketplace.
        reply = market.remove(offer)
        assert reply.status == 200, f"the app cannot be removed: {reply}"
        assert "Your saved data stays on this computer." in reply.json["message"], f"it says {reply}"
        screen = bob.ok(f"/api/apps/home/frame?app={app}")  # a running app always shows one here
        assert screen["revision"] == 0 and screen["nodes"] == [], "the removed app still runs"
        assert installed(bob) == [], "Home still lists the removed app"
        reply = bob.post("/api/apps/home/launch", {"target": APP, "query": {"home_origin": bob.origin}})
        assert 400 <= reply.status < 500 and not reply.json.get("capsule_id"), f"the removed app opened: {reply}"

        # 7. He installs it again, and the note is still there.
        reply = market.install(market.offer("0.2.0"))
        assert reply.status == 200, f"the removed app does not install again: {reply}"
        app = bob.open_from_launcher(APP, two["bundle_cid"])
        shown = bob.settle(app, ("0.2.0 ",))
        assert shown.startswith("0.2.0 read ok") and "first note" in shown, f"the removal lost the note: {shown}"
        proven("an app published on one Home appears in another Home's Marketplace with what it asks for; it installs "
               "only after the owner approves its publisher, opens from Home and saves a note; a new version arrives "
               "by refresh and has the note; the owner can remove it, and installing it "
               "again brings the note back; " + clicked)
