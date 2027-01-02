"""Path 13: find, install and update an app and a service that another person published (CC-3).

CC-3: An app that one Home publishes is found, installed and updated on another Home, and so is a service: a helper
program of another person, in a box of its own after a yes."""
import hashlib
import json
import os
import subprocess
import threading

import notes_service
import v3home
from notes_app import APP, SAVE, SHOW, build
from two_homes import DIRECT, fixed_home, join_homes, publish
from v3home import Case, NoResult, NotConnected, Outside, one_line

LIST = "/api/apps/marketplace/capsules"
REASON = "It has a fault"
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))


class Market:
    """What the Marketplace page of one Home does."""

    def __init__(self, home):
        self.home, self.opened = home, None

    @property
    def token(self):
        """The token of the page. Whoever signs out and in again, as open_from_launcher does for an app that still runs,
        opens the page again too."""
        if self.opened is None or self.opened[1] != self.home.token:
            self.opened = self.home.open_app("marketplace"), self.home.token
        return self.opened[0]

    def offers(self, name=APP):
        reply = self.home.app(LIST, token=self.token)
        assert reply.status == 200, f"Marketplace cannot list published apps: {reply}"
        return [offer for offer in reply.json["capsules"] if offer["name"] == name]

    def offer(self, version, name=APP):
        """The offer of this version, once it has arrived."""
        found = []

        def arrived():
            found[:] = [offer for offer in self.offers(name) if offer["version"] == version]
            return found

        if not self.home.until(arrived, 120):
            raise NoResult(f"version {version} never appeared in the other Home's Marketplace: {self.offers(name)}")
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


def click_through(home, offer, uses=None, update=None):
    """The same journey in a real browser: every step is a click on the page of this person's installed Home. It needs
    `node` and a browser library, as run.py finds them. Without them there is no result, never a pass.

    After the app comes `uses`, an app that brings a service.

    `update` is (what the new version shows, how its publisher offers it): the publisher does that once the person has
    the first version open, and the person presses Update."""
    real, node = os.environ.get("V3_REAL_HOME", os.path.expanduser("~")), v3home.browser_node()
    if not node:
        raise Outside("tool", "no node or no browser library here, so nobody clicked through the page")
    about, publisher, failed = {"name": APP, "key": offer["publisher_fingerprint"], "shown": "Your note is saved."}, None, []
    if uses:
        about["uses"] = uses
    if update:
        waits = home.folder / "waits-for-the-new-version"
        about["update"] = {"shown": update[0], "waits": str(waits)}

        def offer_the_next():
            try:
                if home.until(waits.exists, 600):
                    update[1]()
            except BaseException as error:  # noqa: BLE001 - told below, before the browser is blamed for it
                failed.append(error)
        publisher = threading.Thread(target=offer_the_next, daemon=True)
        publisher.start()
    done = subprocess.run(
        [node, os.path.join(v3home.ROOT, "scripts/marketplace-installed-home-browser.mjs"), home.origin,
         json.dumps(about)],
        capture_output=True, text=True, timeout=600, env=dict(os.environ, HOME=real))
    if failed:
        raise failed[0]
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    assert done.returncode == 0, f"the clicks in a real browser stopped: {(done.stderr or done.stdout)[:4000]}"
    assert (home.data / "capsules/by-cid" / offer["bundle_cid"]).is_dir(), "the clicked app is not on this Home"
    told = [line for line in done.stdout.splitlines() if line.startswith("finds the app")]
    assert told, f"the clicks ended without saying so: {done.stdout[-500:]}"
    return told[0]


def withdrawn(home):
    """Home shows the app as one that cannot be opened, with the publisher's reason."""
    shown = [entry for entry in home.ok("/api/capsules/catalog")["capsules"] if entry["name"] == APP]
    return bool(shown) and shown[0]["launchable"] is False and REASON in shown[0]["description"]


def use_a_service(alice, bob, market, names):
    """Bob gets Alice's app that needs a service of hers. The service runs after his yes, in a box of its own, and his
    app talks to it. It is updated, withdrawn, and removed with the app that needs it."""
    word, reader = notes_service.SERVICE, notes_service.READER
    service, app = market.offer("0.1.0", word), market.offer("0.1.0", reader)
    assert "it cannot open your files or your keys" in service["human_asks"], f"it says {service['human_asks']}"
    assert [need["here"] for need in app["needs"]] == [False], f"the app does not name its service: {app['needs']}"

    # 9. The app does not come before its service, and nothing of a service runs before Bob says yes.
    reply = market.install(app)
    assert reply.status == 400 and reply.json["code"] == "app_needs_service", f"an app without its service: {reply}"
    assert f'the service "{word}"' in reply.json["message"], f"it says {reply}"
    reply = market.install(service)
    assert reply.status == 200 and reply.json == {"service": word, "waits": True}, f"the service does not come: {reply}"
    reply = market.install(app)
    assert reply.status == 200, f"the app does not install: {reply}"
    assert notes_service.here(bob, market.token)["state"] == "waiting", "the service does not wait for a yes"
    assert not (bob.data / "other-services").exists(), "a service ran before anybody said yes"
    card = notes_service.say_yes(bob)
    assert f'Use the service "{word}" 0.1.0' in card and "cannot reach other computers" in card, f"the card says {card}"
    for odd in ("did:", "bafy", "provider", "Scheme"):
        assert odd not in card, f"the card says {odd!r}: {card}"
    row = notes_service.wait_for(bob, market.token, state="running")
    assert [user["app_name"] for user in row["used_by"]] == [reader], f"Marketplace names other users: {row}"

    # 10. His app uses it, after he allowed that too. The box is closed.
    cid = app["bundle_cid"]
    shown = bob.settle(bob.open_from_launcher(reader, cid), ("DONE ",))
    assert 'remember ok: {"data":{"remembered":true},' in shown, f"the app does not reach the service: {shown}"
    assert "a note for all" + notes_service.OPENED.format("0.1.0") in shown, f"the box of the service is open: {shown}"
    files = bob.data / "other-services" / names["service"] / "files"
    assert (files / "note.txt").read_text() == "a note for all", "the service keeps its files somewhere else"

    # 11. Alice improves it. Bob's Home takes the new version, which asks for nothing more, and its files stay.
    newer = notes_service.build_service(alice, "0.2.0", bob)
    second = publish(alice, newer["bundle_dir"])
    (files / "of-the-old-version.txt").write_text("kept")
    bob.run("catalog", "refresh", "--publisher", service["publisher_did"])
    row = notes_service.wait_for(bob, market.token, state="running", version="0.2.0")
    assert (files / "of-the-old-version.txt").read_text() == "kept", "the update lost the files of the service"

    def ready():
        """While Home starts the new program, the app keeps its place among Bob's apps. A press then says to try again."""
        here = [entry["target"] for entry in bob.ok("/api/apps/home/summary")["targets"]]
        assert reader in here, f"the app went away while its service starts again: {here}"
        rows = [row for row in bob.ok("/api/capsules/catalog")["capsules"] if row["name"] == reader]
        return rows and rows[0]["launchable"]
    assert bob.until(ready, 60), "the app cannot be opened after its service was updated"
    again = bob.settle(bob.open_from_launcher(reader, cid), ("DONE ",))
    assert notes_service.OPENED.format("0.2.0") in again, f"the app does not reach the new version: {again}"

    # 12. Alice withdraws it. It stops, and the app hears that it is not there.
    alice.run("catalog", "revoke", second["bundle_cid"], "--reason", "It has a fault")
    bob.run("catalog", "refresh", "--publisher", service["publisher_did"])
    row = notes_service.wait_for(bob, market.token, state="withdrawn")
    without = bob.settle(bob.open_from_launcher(reader, cid), ("DONE ",))
    assert "ok:" not in without, f"a withdrawn service still answers: {without}"

    # 13. Bob removes it. Home names the app that goes with it, and keeps what the service saved.
    named = {"service": row["service"], "bundle_cid": row["bundle_cid"], "apps": []}
    reply = bob.app(LIST + "/remove-service", named, token=market.token)
    assert reply.status == 409 and reply.json["apps"] == row["used_by"], f"Home does not name the app: {reply}"
    reply = bob.app(LIST + "/remove-service", dict(named, apps=row["used_by"]), token=market.token)
    assert reply.status == 200 and f"removed with it: {reader}." in reply.json["message"], f"it says {reply}"
    assert notes_service.here(bob, market.token) is None and installed(bob) == [], "something of it is still listed"
    assert (files / "note.txt").exists(), "the files of the service are gone without a question"
    assert not (bob.data / "capsules/by-cid" / second["bundle_cid"]).exists(), "the program of the service stays"
    return ("an app that needs a service of its publisher brings it: the service runs after the owner's yes with a "
            "passkey, in a box without the owner's files, keys or other computers, answers the app that the owner "
            "allowed, keeps its files through an update, stops when it is withdrawn, and goes with its app")


def installed(home):
    return [(app["active_cid"], app["active_version"]) for app in home.ok("/api/home/apps")["apps"]]


with Case("CC-3") as case:
    with case.check("CC-3") as proven:
        alice, bob, carol, dora = (fixed_home(case, name) for name in ("alice", "bob", "carol", "dora"))
        if "--bundle" not in alice.command("publish", "--help")[1]:
            raise NotConnected("the installed program cannot publish a signed app: `elastos publish` has no --bundle")
        alice.run("capsule", "init", APP)
        project = alice.folder / APP
        first = build(alice, project, "0.1.0", SAVE)
        alice.run("sign-bundle", first, "--out", alice.folder / "first.sig.json")  # makes this Home's publisher key
        code, _, err = alice.command("publish", first, "--bundle", "--key", alice.data / "publisher/signing.key")
        assert code and "Start Home once" in err, f"publishing before Home ever ran says: {err}"
        # Carol, Bob and Dora each have a Home that is started as a person starts it, one after the other: that start has
        # one port. Only Alice, who publishes, has the second Home beside them.
        join_homes(alice, first=carol, later=[bob, dora])
        one = publish(alice, first)
        # Alice also makes a service for apps, and an app that uses it.
        names = notes_service.build_service(alice, "0.1.0", bob)
        publish(alice, names["bundle_dir"])
        publish(alice, notes_service.build_reader(alice, names["service"]))
        # Carol finds, approves, installs and opens the app with clicks on her page. Nobody approved the publisher before.
        clicked = click_through(carol, {"publisher_fingerprint": fingerprint(one["publisher_did"]),
                                        "bundle_cid": one["bundle_cid"]},
                                {"app": notes_service.READER, "service": notes_service.SERVICE,
                                 "asks": ["remember", "recall"], "shown": "a note for all"})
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

        # 8. Alice withdraws it. Bob has it, and it goes on working there until his Home asks hers again.
        # His Marketplace still shows the offer. He removes the app and presses Install again: nothing is installed.
        offer = market.offer("0.2.0")
        alice.run("catalog", "revoke", two["bundle_cid"], "--reason", REASON)
        assert bob.settle(app, ("0.2.0 ",)) == shown, "the installed app stopped when its publisher withdrew it"
        assert installed(bob) == [(two["bundle_cid"], "0.2.0")], f"Home lists {installed(bob)}"
        reply = market.remove(offer)
        assert reply.status == 200, f"the app cannot be removed: {reply}"
        reply = market.install(offer)
        assert reply.status == 400 and reply.json["code"] == "offer_ended", f"a withdrawn app was handed out: {reply}"
        assert installed(bob) == [], f"a withdrawn app was installed: {installed(bob)}"
        served = use_a_service(alice, bob, market, names)

        # 9. Dora installs the app with clicks, and has it when Alice publishes a newer one. She presses Update.
        third, fourth = build(alice, project, "0.3.0", SAVE), build(alice, project, "0.4.0", SHOW)
        three, four = publish(alice, third), []
        bob.stop()
        dora.start(env=DIRECT)
        updated = click_through(dora, {"publisher_fingerprint": fingerprint(three["publisher_did"]),
                                       "bundle_cid": three["bundle_cid"]},
                                update=("first note", lambda: four.append(publish(alice, fourth))))
        assert "presses Update" in updated, f"nobody pressed Update: {updated}"
        assert (dora.data / "capsules/by-cid" / four[0]["bundle_cid"]).is_dir(), "the new version is not on her Home"
        dora.stop()

        # 10. Bob has the newest version. Alice withdraws it while his Home is off. Nobody types a command on his Home: it
        # asks her Home when it starts, and the app stays closed. The offer that he still has installs nothing.
        bob.start(env=DIRECT)
        market, four = Market(bob), four[0]
        offer = market.offer("0.4.0")
        reply = market.install(offer)
        assert reply.status == 200, f"the newest version does not install: {reply}"
        assert installed(bob) == [(four["bundle_cid"], "0.4.0")], f"Home lists {installed(bob)}"
        bob.stop()
        alice.run("catalog", "revoke", four["bundle_cid"], "--reason", REASON)
        bob.start(env=DIRECT)
        assert bob.until(lambda: withdrawn(bob), 120), \
            "nobody typed the refresh command, and Bob's Home did not learn of the withdrawal by itself"
        reply = bob.post("/api/apps/home/launch", {"target": APP, "query": {"home_origin": bob.origin}})
        assert reply.status in (400, 403) and "bundle_revoked" in reply.text, f"a withdrawn app opened: {reply}"
        market = Market(bob)
        reply = market.install(offer)
        # Alice's Home may refuse to hand it out; if it does not, his own Home knows that it was withdrawn.
        assert reply.status == 400 and (reply.json["code"] == "offer_ended" or
                                        reply.json["message"] == "The publisher withdrew this app. It was not installed."), \
            f"a withdrawn app was installed again: {reply}"

        # 11. Alice publishes a repaired version. It installs like any other, and the note is still there.
        five = publish(alice, build(alice, project, "0.5.0", SHOW))
        offer = market.offer("0.5.0")
        assert offer["install_state"] == "update", f"Marketplace does not offer the repaired version: {one_line(offer)}"
        reply = market.install(offer)
        assert reply.status == 200, f"the repaired version does not install: {reply}"
        assert installed(bob) == [(five["bundle_cid"], "0.5.0")], f"Home lists {installed(bob)}"
        app = bob.open_from_launcher(APP, five["bundle_cid"])
        shown = bob.settle(app, ("0.5.0 ",))
        assert shown.startswith("0.5.0 read ok") and "first note" in shown, f"the repaired version lost the note: {shown}"
        proven("an app published on one Home appears in another Home's Marketplace with what it asks for; it installs "
               "only after the owner approves its publisher, opens from Home and saves a note; a new version arrives "
               "by refresh and has the note; the owner can remove it, and installing it "
               "again brings the note back; after its publisher withdraws it nobody can install it any more, and the "
               "installed app goes on working until its Home asks again; Home learns that by itself at its next start "
               "and neither opens nor installs it, and a repaired version installs and has the note; " + served +
               "; in a real browser a third person " + clicked + "; and a fourth one " + updated)
