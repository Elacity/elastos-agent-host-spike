"""Path 13: find, install and update an app that another person published (CC-3)."""
import contextlib
import json
import os
import shutil
import socket

import v3home
from notes_app import APP, SAVE, SHOW, build
from v3home import Case, NoResult, NotConnected, one_line

LIST = "/api/apps/marketplace/capsules"
DIRECT = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes meet on this machine only
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))


def fixed_home(case, name):
    """An installed Home whose direct address stays the same when it starts again."""
    with contextlib.closing(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    return case.home(name).install(
        lambda home: (home.data / "config.toml").write_text(f'carrier_bind_addr = "127.0.0.1:{port}"\n'))


def join_homes(alice, bob):
    """Put both Homes in one community, with the installed program's own commands. Nobody passes an address on."""
    work = alice.folder / "community"
    work.mkdir(mode=0o700)
    alice.start(env=DIRECT)
    for words in (("create-authority-key", "--key", work / "authority.key"),
                  ("export-local-bootstrap-receipt", "--data-root", alice.data, "--runtime-kind", "gateway",
                   "--output", work / "peer.json"),
                  ("generate-initial", "--authority-key", work / "authority.key", "--network-id", "test.apps",
                   "--conversation-id", "community", "--bootstrap-peer", work / "peer.json",
                   "--output", work / "community.json")):
        alice.run("collaboration-config", *words)
    alice.stop()
    for home in (alice, bob):
        shutil.copyfile(work / "community.json", home.data / "collaboration-network-v1.json")
        os.chmod(home.data / "collaboration-network-v1.json", 0o600)
        home.start(env=DIRECT)


def publish(home, bundle):
    """`elastos publish --bundle`: the person's own Home offers the app."""
    notice = json.loads(home.run("publish", bundle, "--bundle", "--key",
                                 home.data / "publisher/signing.key").splitlines()[-1])
    return notice["payload"]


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
        return self.home.app(LIST + "/remove", {"publisher_did": offer["publisher_did"], "app_name": offer["name"]},
                             token=self.token)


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


def installed(home):
    return [(app["active_cid"], app["active_version"]) for app in home.ok("/api/home/apps")["apps"]]


with Case("CC-3") as case:
    with case.check("CC-3") as proven:
        alice, bob = fixed_home(case, "alice"), fixed_home(case, "bob")
        if "--bundle" not in alice.command("publish", "--help")[1]:
            raise NotConnected("the installed program cannot publish a signed app: `elastos publish` has no --bundle")
        alice.run("capsule", "init", APP)
        project = alice.folder / APP
        first = build(alice, project, "0.1.0", SAVE)
        alice.run("sign-bundle", first, "--out", alice.folder / "first.sig.json")  # makes this Home's publisher key
        code, _, err = alice.command("publish", first, "--bundle", "--key", alice.data / "publisher/signing.key")
        assert code and "Start Home once" in err, f"publishing before Home ever ran says: {err}"
        join_homes(alice, bob)
        bob.enrol("Bob")
        one = publish(alice, first)  # both Homes are running

        # 1. Bob finds the app in his Marketplace, and reads what it asks for. Finding it changes nothing.
        market = Market(bob)
        offer = market.offer("0.1.0")
        assert offer["bundle_cid"] == one["bundle_cid"], "another app than the published one was offered"
        state = (offer["trust_state"], offer["install_state"])
        assert state == ("untrusted", "available"), f"it says {one_line(offer)}"
        assert "note" in offer["human_asks"], f"what it asks for is not shown: {offer['human_asks']}"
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

        # 4. Alice publishes a new version. Bob's Home gets it with a refresh, and nobody tells it where to look.
        two = publish(alice, build(alice, project, "0.2.0", SHOW))
        bob.run("catalog", "refresh", "--publisher", offer["publisher_did"])
        assert installed(bob) == [(two["bundle_cid"], "0.2.0")], f"the update did not land: {installed(bob)}"
        app = bob.open_from_launcher(APP, two["bundle_cid"])
        shown = bob.settle(app, ("0.2.0 ",))
        assert shown.startswith("0.2.0 read ok") and "first note" in shown, f"the update lost the note: {shown}"

        # The Marketplace knows it too: no older version is offered again.
        assert market.offer("0.2.0")["install_state"] == "installed", "Marketplace offers what is installed"

        # 5. Bob removes it in Marketplace.
        reply = market.remove(offer)
        assert reply.status == 200, f"the app cannot be removed: {reply}"
        frame = bob.get(f"/api/apps/home/frame?app={app}")
        assert frame.status != 200 or not frame.json.get("nodes"), "the removed app still runs"
        assert installed(bob) == [], "Home still lists the removed app"
        reply = bob.post("/api/apps/home/launch", {"target": APP, "query": {"home_origin": bob.origin}})
        assert reply.status != 200 or not reply.json.get("capsule_id"), f"the removed app opened: {reply}"
        proven("an app published on one Home appears in another Home's Marketplace with what it asks for; it installs "
               "only after the owner approves its publisher, opens from Home and saves a note; a new version arrives "
               "by refresh and has the note; the owner can remove it")
