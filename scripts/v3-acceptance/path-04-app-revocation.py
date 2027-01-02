"""Path 4: app updates, app revocation and live stop (CC-4)."""
import hashlib
import json
import shutil
import subprocess
import time

import v3home
from notes_app import APP, NOTE, SAVE, SHOW, build
from v3home import LIMIT, Case, NotConnected, edit_manifest, one_line, said

# Marketplace is on these Homes too: it offers a new version beside the card in Inbox.
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))
OTHER, SPARE = "tasks-demo", "spare-demo"
REASON = "It loses notes"
DIRECT = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes meet on this machine only


def publish(home, bundle, name):
    """`elastos catalog publish`: what the publisher offers under this name."""
    catalog = json.loads(home.run("catalog", "publish", bundle).splitlines()[-1])
    offered = [entry for entry in catalog["entries"] if entry["name"] == name]
    assert len(offered) == 1, f"the catalog offers {name} {len(offered)} times"
    return catalog, offered[0]


def follow(publisher, home, did):
    """Another Home follows the publisher, with the installed program's own commands only."""
    card = publisher.folder / "peer.json"
    publisher.run("collaboration-config", "export-local-bootstrap-receipt", "--data-root", publisher.data,
                  "--runtime-kind", "gateway", "--output", card)
    peer = json.loads(card.read_text())
    home.run("source", "add", "--name", "notes-publisher", "--publisher", did,
             "--connect-ticket", peer["connect_ticket"], "--publisher-node-id", peer["node_id"])


def asked(home, sentence, *args, agree=True):
    """Run a command that waits for the owner, who reads `sentence` in Home and approves it with the passkey, or
    declines it."""
    program = home.installed()
    waiting = subprocess.Popen([str(home.elastos), *map(str, args)], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               text=True, env=home.env, cwd=home.folder)
    base, deadline, answered = "/api/home/cli-mint/", time.monotonic() + LIMIT, False
    while waiting.poll() is None and time.monotonic() < deadline:
        cards = home.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": True})["requests"]
        if cards:
            assert cards[0].get("summary") == sentence, f"the owner reads something else: {cards[0]}"
            request = {"request_id": cards[0]["request_id"]}
            answered = True
            if not agree:
                home.ok(base + "cancel", dict(request, schema="elastos.home.cli-mint.cancel/v1"))
                break
            begun = home.ok(base + "begin", dict(request, schema="elastos.home.cli-mint.begin/v1", shown=sentence))
            home.ok(base + "approve", dict(request, schema="elastos.home.cli-mint.approve/v1",
                                           response=home.passkey.sign(begun["options"]["publicKey"], home.origin)))
            break
        time.sleep(0.2)
    out, err = waiting.communicate(timeout=LIMIT)
    home.record(program, f"command {args[0]} {args[1]}")
    assert answered, f"the command never asked the owner: {said(err or out)}"
    return waiting.returncode, out, err


def not_there(home, name):
    """Home itself says that it has no such app. Any other refusal or an error proves nothing."""
    reply = home.post("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})
    # An installed Home then looks for the name among the programs of its release.
    assert reply.status == 403 and f"{name} is not in the signed release" in reply.text, \
        f"Home was asked for {name}, which it does not have: {reply}"


def install(home, bundle, entry):
    """The first install: this Home has the app's folder and the signature from the catalog."""
    seal = home.folder / f"{entry['name']}.sig.json"
    seal.write_text(entry["bundle_signature_json"])
    accepted, cid = home.stage(bundle, seal)
    assert accepted and cid == entry["bundle_cid"], f"the published app was refused: {cid}"
    sentence = f"Install {entry['name']} {entry['version']}."
    if not home.declined:  # once is enough: without the owner's yes the app stays out of Home
        home.declined = True
        code, out, err = asked(home, sentence, "capsule", "install", cid, agree=False)
        assert code == 1 and "This was not approved in Home. Nothing changed." in err, \
            f"the owner declined, but the command ended with {code} and says: {said(err or out)}"
        assert home.ok("/api/home/apps")["apps"] == [], "the owner declined, but Home lists the app"
        not_there(home, entry["name"])
    code, out, err = asked(home, sentence, "capsule", "install", cid)
    assert code == 0 and cid in out, f"the owner cannot install the app: {said(err or out)}"
    return cid, err


def remove(home, name):
    code, out, err = asked(home, f"Remove {name} and keep its saved data.", "capsule", "remove", name)
    assert code == 0 and json.loads(out)["saved_data"] == "kept", f"it cannot be removed: {said(err or out)}"
    return err


def sign(home, bundle):
    """Sign a bundle with this Home's own publisher key: (what was signed, the signature file)."""
    seal = bundle.parent / f"{bundle.name}.sig.json"
    return json.loads(home.run("sign-bundle", bundle, "--out", seal).splitlines()[-1]), seal


def copy_to_sign(bundle, folder):
    """A signed bundle holds its publisher's signed record. Another publisher signs a copy without it."""
    shutil.copytree(bundle, folder, ignore=shutil.ignore_patterns("record.json"))


def fingerprint(did):
    """The short form of a publisher's key, worked out from the publisher's identity and not asked from Home."""
    number = 0
    for letter in did.removeprefix("did:key:z"):
        number = number * 58 + "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".index(letter)
    digest = hashlib.sha256(number.to_bytes(34, "big")[2:]).hexdigest()
    return "-".join(digest[at:at + 4] for at in range(0, 16, 4))


def asks_in_inbox(home, did, action):
    """Inbox names the app that asks, the key of its publisher, the note in the app's own folder, and how long a yes holds."""
    token, expected = home.open_app("inbox"), \
        f'"{APP}" (publisher key {fingerprint(did)}) asks to {action} "note.txt" in its own folder. ' \
        "This lasts until you take it back in System under Security, the app ends, Home locks or you sign out everywhere. Closing its window does not end it."

    def cards():
        entries = home.app("/api/apps/inbox/summary", token=token).json["notifications"]["entries"]
        return [entry["body"] for entry in entries if entry["kind"] == "capability_request"]

    assert home.until(lambda: expected in cards(), 30), f"Inbox does not say: {expected} It says: {cards()}"


def refresh(home, did, sequence):
    seen = json.loads(home.run("catalog", "refresh", "--publisher", did).splitlines()[-1])
    assert seen["sequence"] == sequence, f"the refresh reached {seen}, not {sequence}"


def listed(home, name=APP):
    apps = [app for app in home.ok("/api/home/apps")["apps"] if app["app_name"] == name]
    assert len(apps) == 1, f"Home lists {name} {len(apps)} times"
    return apps[0]["active_cid"], apps[0]["active_version"]


def stopped(home, app):
    """Home answers that this app has no screen. A running app always shows one here."""
    screen = home.ok(f"/api/apps/home/frame?app={app}")
    return screen["revision"] == 0 and screen["nodes"] == []


def says_withdrawn(home, name):
    """Home shows this app as one that cannot be opened, with the publisher's reason."""
    shown = [entry for entry in home.ok("/api/capsules/catalog")["capsules"] if entry["name"] == name]
    return bool(shown) and shown[0]["launchable"] is False and REASON in shown[0]["description"]


def stays_closed(home, cid, name=APP):
    """Every way to open the withdrawn version is refused, and for that reason."""
    for how, reply in (
            ("from Home", home.post("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})),
            ("by its content ID", home.launch(cid)),
            ("by installing it again", home.post("/api/home/apps/install", {"cid": cid}))):
        assert reply.status in (400, 403), f"a withdrawn app opened {how}: {reply}"
        assert "bundle_revoked" in reply.text, f"refused {how}, but not because it was withdrawn: {reply}"


def wider_updates(home, publisher, did, bundle, running, sequence):
    """The next two versions of an app want one more right. The one that the owner has stays and goes on running until
    they say yes in Inbox, and it stays after a no. Returns the content ID of the version they said yes to."""
    inbox, kept = home.open_app("inbox"), listed(home, OTHER)

    def cards():
        entries = home.app("/api/apps/inbox/summary", token=inbox).json["notifications"]["entries"]
        return [(entry["title"], entry["body"]) for entry in entries if entry["kind"] == "app_update_request"]
    for version, answer in (("0.2.0", "deny"), ("0.3.0", "approve")):
        folder = publisher.folder / f"{OTHER}-{version}"
        copy_to_sign(bundle, folder)
        edit_manifest(folder, version=version, asks=[{"resource": "localhost://Users/self/Documents/*", "actions": ["read"]}])
        wider = publish(publisher, folder, OTHER)[1]["bundle_cid"]

        def stays(when):
            assert listed(home, OTHER) == kept, f"{when} Home lists {listed(home, OTHER)}, not {kept}"
            assert not stopped(home, running), f"{when} the version that the owner has does not run any more"
            reply = home.launch(wider)
            assert reply.status == 403 and "bundle_not_active_version" in reply.text, \
                f"{when} the version that wants more opened: {reply}"
        refresh(home, did, sequence)
        assert home.until(cards, 30), "Inbox does not say that the update wants more"
        (title, body), = cards()
        assert title == f"Update {OTHER} to {version}" and wider in body and "Documents folder" in body, \
            f"the card does not say what the update wants: {title}: {body}"
        stays("before the owner answered")
        done = home.app("/api/apps/inbox/actions", {"action_id": f"app-update-{answer}:{wider}"}, token=inbox)
        assert done.status == 200, f"the owner's answer was not taken: {done}"
        if answer == "deny":
            refresh(home, did, sequence)
            assert not cards(), "Inbox asks again although the owner said no"
            stays("after the owner's no")
        sequence += 1
    assert listed(home, OTHER) == (wider, version), f"after the owner's yes Home lists {listed(home, OTHER)}"
    home.frame(home.open_from_launcher(OTHER, wider), "The other app")
    assert home.until(lambda: stopped(home, running), 60), f"{OTHER} still runs in its old version beside the new one"
    return wider


def tells_by_itself(home, name, version, cid):
    """Nobody types a command and no page looks. Inbox and Marketplace say that the app has a new version, and Home
    changes nothing. Only the owner's press on Update brings that version."""
    inbox, market, kept = home.open_app("inbox"), home.open_app("marketplace"), listed(home, name)

    def offered():
        rows = home.app("/api/apps/marketplace/capsules", token=market).json["capsules"]
        return [row["version"] for row in rows if row["name"] == name and row["install_state"] == "update"]

    def cards():
        entries = home.app("/api/apps/inbox/summary", token=inbox).json["notifications"]["entries"]
        return [entry for entry in entries if entry["kind"] == "app_update_available"]
    assert home.until(cards, 120), f"Home did not say by itself that {name} has a new version"
    card, = cards()
    assert card["title"] == f"{name} {version} is available" and kept[1] in card["body"], f"Inbox says: {card}"
    assert offered() == [version], f"Marketplace offers {offered()} of {name}, and Inbox says {card['title']}"
    assert listed(home, name) == kept, f"Home installed {listed(home, name)} without a yes"
    done = home.app("/api/apps/inbox/actions", {"action_id": card["action_ref"]["action_id"]}, token=inbox)
    assert done.status == 200, f"the owner's press on Update was not taken: {done}"
    assert home.until(lambda: listed(home, name) == (cid, version), 120), \
        f"after the owner pressed Update, Home lists {listed(home, name)} and Inbox says {cards()}"
    assert not cards(), f"Inbox still speaks of a version that is here: {cards()}"
    assert not offered(), f"Marketplace still offers a version that is here: {offered()}"


with Case("CC-4") as case:
    with case.check("CC-4") as proven:
        publisher = case.home("publisher").install()
        if not publisher.has_command("catalog", "revoke"):
            raise NotConnected("the installed program has no `elastos catalog revoke`, so a publisher cannot "
                               "withdraw an app")
        home = case.home("follower").install().start(env=DIRECT)
        publisher.start(env=DIRECT)
        home.enrol()
        home.declined = False
        publisher.run("capsule", "init", APP)
        project = publisher.folder / APP
        _, other_bundle = publisher.new_app(OTHER, title="The other app")

        # 1. Follow the publisher, install its two apps and save a note in one of them.
        bundle = build(publisher, project, "0.1.0", SAVE)
        catalog, entry = publish(publisher, bundle, APP)
        did = catalog["publisher_did"]
        other = publish(publisher, other_bundle, OTHER)[1]
        spare_bundle = publisher.folder / SPARE  # the other app again under a third name
        shutil.copytree(other_bundle, spare_bundle)
        edit_manifest(spare_bundle, name=SPARE)
        spare = publish(publisher, spare_bundle, SPARE)[1]
        follow(publisher, home, did)
        code, _, _ = home.command("catalog", "refresh", "--publisher", did)
        assert code, "Home took the catalog of a publisher its owner has not approved"
        home.trust_publisher({"signer_did": did}, APP)
        refresh(home, did, 3)
        first, told = install(home, bundle, entry)
        assert f"{APP} 0.1.0" in told and 'write "note.txt" in its own folder.' in told, f"the permissions were not shown: {told}"
        other, _ = install(home, other_bundle, other)
        assert listed(home) == (first, "0.1.0"), f"Home lists {listed(home)}"
        old = home.open_from_launcher(APP, first)
        asks_in_inbox(home, did, "write")
        saved = home.settle(old, ("0.1.0 ",))
        assert saved.startswith("0.1.0 write ok"), f"the app could not save its note: {saved}"
        beside = home.open_from_launcher(OTHER, other)
        home.frame(beside, "The other app")

        # 2. The publisher offers a new version. After a refresh it opens and still has the note.
        bundle = build(publisher, project, "0.2.0", SHOW)
        entry = publish(publisher, bundle, APP)[1]
        refresh(home, did, 4)
        second = entry["bundle_cid"]
        assert second != first and listed(home) == (second, "0.2.0"), f"the update did not land: {listed(home)}"
        app = home.open_from_launcher(APP, second)
        found = home.settle(app, ("0.2.0 ",))
        assert found.startswith("0.2.0 read ok") and "first note" in found, f"the update lost the note: {found}"
        assert home.until(lambda: stopped(home, old), 60), "the old version still runs beside the new one"
        reply = home.launch(first)
        assert reply.status == 403 and "bundle_not_active_version" in reply.text, f"the old version opened: {reply}"

        # 3. The owner removes it. Its note stays, and the same app installed again finds it. An app of another
        # publisher with the same name does not, and neither does an app that asks for that folder.
        out = remove(home, APP)
        assert "Your saved data stays on this computer. Installing the app again brings it back." in out, out
        install(home, bundle, entry)
        app = home.open_from_launcher(APP, second)
        found = home.settle(app, ("0.2.0 ",))
        assert found.startswith("0.2.0 read ok") and "first note" in found, f"the note did not come back: {found}"
        stranger = case.home("stranger").install()
        twin = publisher.folder / "twin"
        copy_to_sign(bundle, twin)
        edit_manifest(twin, version="0.9.0")
        signed, seal = sign(stranger, twin)
        home.trust_publisher(signed, APP)
        accepted, cid = home.stage(twin, seal)
        assert accepted, f"the other publisher's app was refused: {cid}"
        opened = home.launch(cid)
        assert opened.status == 200, f"the other publisher's app does not open: {opened}"
        asks_in_inbox(home, signed["signer_did"], "read")
        seen = home.settle(opened.json["id"], ("0.2.0 ",))
        # The owner allowed this read. It ran, and in this app's own folder there is no note.
        assert seen.startswith("0.2.0 call refused") and "failed to read" in seen, \
            f"another publisher's app did not find its own empty folder: {seen}"
        nosy = publisher.folder / "nosy"
        copy_to_sign(other_bundle, nosy)
        edit_manifest(nosy, name="nosy-demo", asks=[{"resource": NOTE, "actions": ["read"]}])
        signed, seal = sign(stranger, nosy)
        accepted, cid = home.stage(nosy, seal)
        assert accepted, f"the app cannot even be staged: {cid}"
        code, out, err = asked(home, "Install nosy-demo 0.1.0.", "capsule", "install", cid)
        why = "Home declined. This app asks for the saved data of another app. Home does not allow that."
        assert code == 1 and why in err, f"it was not refused in these words: {said(err or out)}"

        # 4. The publisher withdraws it. The refresh stops it here, and only it.
        publisher.run("catalog", "revoke", second, "--reason", REASON)
        assert not stopped(home, app), "the app stopped before this Home heard of the withdrawal"
        refresh(home, did, 5)
        assert home.until(lambda: stopped(home, app), 10), "the withdrawn app still runs after the refresh"
        assert not stopped(home, beside), "withdrawing one app stopped another one"
        stays_closed(home, second)
        shown = [entry for entry in home.ok("/api/capsules/catalog")["capsules"] if entry["name"] == APP]
        assert shown and shown[0]["launchable"] is False and REASON in shown[0]["description"], \
            f"Home does not say that the app was withdrawn, and why: {one_line(shown)}"

        # 5. The owner removes an app. This comes before the restart: Home gets a new port there, and a passkey
        # works only at the address it was made for.
        install(home, spare_bundle, spare)
        extra = home.open_from_launcher(SPARE, spare["bundle_cid"])
        home.frame(extra, "The other app")
        remove(home, SPARE)
        assert home.until(lambda: stopped(home, extra), 10), "the removed app still runs"

        # An update that wants more rights waits for the owner's answer.
        other = wider_updates(home, publisher, did, other_bundle, beside, 6)

        # 6. All of it still holds after Home starts again. Meanwhile the publisher has a newer version, and nobody
        # types a command: Home says so by itself, and the owner takes it with one press.
        folder = publisher.folder / f"{OTHER}-0.4.0"
        copy_to_sign(other_bundle, folder)
        edit_manifest(folder, version="0.4.0", asks=[{"resource": "localhost://Users/self/Documents/*", "actions": ["read"]}])
        newest = publish(publisher, folder, OTHER)[1]["bundle_cid"]
        home.stop()
        home.start(env=DIRECT)
        stays_closed(home, second)
        assert all(app["app_name"] != SPARE for app in home.ok("/api/home/apps")["apps"]), "Home still lists it"
        not_there(home, SPARE)
        beside = home.open_from_launcher(OTHER, other)
        home.frame(beside, "The other app")
        tells_by_itself(home, OTHER, "0.4.0", newest)
        other = newest
        beside = home.open_from_launcher(OTHER, other)
        home.frame(beside, "The other app")

        # 7. The publisher withdraws the other app too, and nobody types a command. This Home still opens it until it
        # starts again: then it asks the publisher by itself.
        publisher.run("catalog", "revoke", other, "--reason", REASON)
        assert not says_withdrawn(home, OTHER) and not stopped(home, beside), \
            "this Home knew of the withdrawal before it asked, so its next start proves nothing"
        home.stop()
        home.start(env=DIRECT)
        assert home.until(lambda: says_withdrawn(home, OTHER), 120), \
            "nobody typed the refresh command, and this Home did not learn of the withdrawal by itself"
        stays_closed(home, other, OTHER)
        proven("the owner installs with a command that shows what the app wants and waits for their yes; an update "
               "arrives by refresh and the app still has its saved note; an update that wants more rights waits, and only "
               "the owner's yes in Inbox brings it; a withdrawal stops the running app, no way "
               "to open it works, also after a restart, Home shows the reason, and another app of the same publisher "
               "goes on running; an app the owner removes stops, stays away and finds its note when it is installed "
               "again, and no app of another publisher reads that note; and when Home starts, it learns of a "
               "withdrawal and of a new version by itself, without a command: Inbox says so, and the new version comes "
               "only when the owner presses Update")
