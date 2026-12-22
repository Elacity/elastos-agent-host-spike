"""Path 4: app updates, app revocation and live stop (CC-4)."""
import hashlib
import json
import shutil
import subprocess
import time

from v3home import LIMIT, Case, NotConnected, edit_manifest, one_line, said

APP, OTHER, SPARE = "notes-demo", "tasks-demo", "spare-demo"
NOTE = f"localhost://Users/self/.AppData/{APP}/note.txt"
REASON = "It loses notes"
DIRECT = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes meet on this machine only

# The first version saves a note. The second one shows the note it finds.
NOTES_APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
async fn show(text: String) -> Result<(), BusError> {
    elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(text)])]).await
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let asked = elastos::bus::capabilities::request(
            "NOTE".to_string(), vec!["ACTION".to_string()], "my note".to_string()).await;
        let text = match asked {
            Err(error) => format!("VERSION request refused: {error:?}"),
            Ok(grant) => match elastos::bus::providers::invoke(InvokeRequest {
                resource: "NOTE".to_string(), operation: "ACTION".to_string(),
                grant: Some(grant.id), params: br#"PARAMS"#.to_vec() }, None).await {
                Err(error) => format!("VERSION call refused: {error:?}"),
                Ok((status, body, trailer)) => {
                    let body = body.collect().await;
                    match trailer.await {
                        Err(error) => format!("VERSION answer refused: {error:?}"),
                        Ok(()) => format!("VERSION ACTION {}: {}", status.status, String::from_utf8_lossy(&body)),
                    }
                }
            },
        };
        show(text).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def build(home, project, version, action, params):
    code = NOTES_APP
    for name, value in (("NOTE", NOTE), ("ACTION", action), ("PARAMS", json.dumps(params)), ("VERSION", version)):
        code = code.replace(name, value)
    (project / "src/lib.rs").write_text(code)
    edit_manifest(project, version=version, asks=[{"resource": NOTE, "actions": ["read", "write"]}])
    bundle = home.folder / f"{APP}-{version}"  # the build makes a new folder and never replaces one
    home.build_app(project, "--out", bundle)
    return bundle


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
        cards = home.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1"})["requests"]
        if cards:
            assert cards[0].get("summary") == sentence, f"the owner reads something else: {cards[0]}"
            request = {"request_id": cards[0]["request_id"]}
            answered = True
            if not agree:
                home.ok(base + "cancel", dict(request, schema="elastos.home.cli-mint.cancel/v1"))
                break
            begun = home.ok(base + "begin", dict(request, schema="elastos.home.cli-mint.begin/v1"))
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


def fingerprint(did):
    """The short form of a publisher's key, worked out from the publisher's identity and not asked from Home."""
    number = 0
    for letter in did.removeprefix("did:key:z"):
        number = number * 58 + "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".index(letter)
    digest = hashlib.sha256(number.to_bytes(34, "big")[2:]).hexdigest()
    return "-".join(digest[at:at + 4] for at in range(0, 16, 4))


def asks_in_inbox(home, did, action):
    """Inbox names the app that asks, the key of its publisher, and the note in the app's own folder."""
    token, expected = home.open_app("inbox"), \
        f'"{APP}" (publisher key {fingerprint(did)}) asks to {action} "note.txt" in its own folder.'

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


def stays_closed(home, cid):
    """Every way to open the withdrawn version is refused, and for that reason."""
    for how, reply in (
            ("from Home", home.post("/api/apps/home/launch", {"target": APP, "query": {"home_origin": home.origin}})),
            ("by its content ID", home.launch(cid)),
            ("by installing it again", home.post("/api/home/apps/install", {"cid": cid}))):
        assert reply.status in (400, 403), f"a withdrawn app opened {how}: {reply}"
        assert "bundle_revoked" in reply.text, f"refused {how}, but not because it was withdrawn: {reply}"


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
        bundle = build(publisher, project, "0.1.0", "write", {"content": "first note"})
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
        assert f"{APP} 0.1.0" in told and "write on " + NOTE in told, f"the permissions were not shown: {told}"
        other, _ = install(home, other_bundle, other)
        assert listed(home) == (first, "0.1.0"), f"Home lists {listed(home)}"
        old = home.open_from_launcher(APP, first)
        asks_in_inbox(home, did, "write")
        saved = home.settle(old, ("0.1.0 ",))
        assert saved.startswith("0.1.0 write ok"), f"the app could not save its note: {saved}"
        beside = home.open_from_launcher(OTHER, other)
        home.frame(beside, "The other app")

        # 2. The publisher offers a new version. After a refresh it opens and still has the note.
        bundle = build(publisher, project, "0.2.0", "read", {"max_bytes": 64})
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
        shutil.copytree(bundle, twin)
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
        shutil.copytree(other_bundle, nosy)
        edit_manifest(nosy, name="nosy-demo", asks=[{"resource": NOTE, "actions": ["read"]}])
        signed, seal = sign(stranger, nosy)
        accepted, cid = home.stage(nosy, seal)
        assert accepted, f"the app cannot even be staged: {cid}"
        code, out, err = asked(home, "Install nosy-demo 0.1.0.", "capsule", "install", cid)
        assert code == 1 and "bundle_asks_for_another_apps_data" in err, f"it was not refused: {said(err or out)}"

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

        # 6. All of it still holds after Home starts again.
        home.stop()
        home.start(env=DIRECT)
        stays_closed(home, second)
        assert all(app["app_name"] != SPARE for app in home.ok("/api/home/apps")["apps"]), "Home still lists it"
        not_there(home, SPARE)
        home.frame(home.open_from_launcher(OTHER, other), "The other app")
        proven("the owner installs with a command that shows what the app wants and waits for their yes; an update "
               "arrives by refresh and the app still has its saved note; a withdrawal stops the running app, no way "
               "to open it works, also after a restart, Home shows the reason, and another app of the same publisher "
               "goes on running; an app the owner removes stops, stays away and finds its note when it is installed "
               "again, and no app of another publisher reads that note")
