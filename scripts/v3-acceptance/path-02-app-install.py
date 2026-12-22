"""Path 2: app install and admission (CORE-1, BUS-1, NS-1, KIT-2)."""
import hashlib
import json
import re
import shutil
import subprocess

from v3home import LIMIT, ROOT, Case, NoResult, NotConnected, edit_manifest, said

PACKAGES = {"elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2"}

# An app that calls a local service by its localhost:// name and shows what came back.
SERVICE_APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
async fn show(text: String) -> Result<(), BusError> {
    elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(text)])]).await
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        show("asking".to_string()).await?;
        let asked = elastos::bus::capabilities::request(
            "RESOURCE".to_string(), vec!["execute".to_string()], "show my name".to_string()).await;
        let text = match asked {
            Err(error) => format!("request refused: {error:?}"),
            Ok(grant) => match elastos::bus::providers::invoke(InvokeRequest {
                resource: "RESOURCE".to_string(), operation: "OPERATION".to_string(),
                grant: Some(grant.id), params: b"{}".to_vec() }, None).await {
                Err(error) => format!("call refused: {error:?}"),
                Ok((status, body, trailer)) => {
                    let body = body.collect().await;
                    match trailer.await {
                        Err(error) => format!("answer refused: {error:?}"),
                        Ok(()) => format!("service answered {} {}", status.status, String::from_utf8_lossy(&body)),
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


def copy(bundle, name):
    folder = bundle.parent.parent.parent / name / "bundle"
    shutil.copytree(bundle, folder)
    return folder


def add(home, bundle, cid):
    """Add an app to Home. Each one needs a yes of its own: exactly one more signature of the owner's passkey."""
    before = home.passkey.count
    home.add_app(bundle, cid)
    assert home.passkey.count == before + 1, "an app was added to Home without the owner's passkey"


def app_that_needs(home, bundle, name, part):
    """The app again under another name, signed, with one part it needs: (folder, signature file, its cid)."""
    folder = copy(bundle, name)
    edit_manifest(folder, name=name, requires=[dict(part, kind="capsule")])
    signed, seal = home.sign(folder)
    return folder, seal, signed["cid"]


def works(home, app, title):
    """The app that was opened really is this one, and it runs: only its screen has this heading, and it counts."""
    screen = home.frame(app, "Presses: 0.")
    headings = ["".join(span["text"] for span in node["spans"])
                for node in screen["nodes"] if node["kind"] == "heading"]
    assert headings == [title], f"the app {title} shows another heading: {headings}"
    # The request Home's own page sends for a press (pressHomeV2Frame); home.press() uses another one.
    pressed = home.post("/api/apps/home/press", {"app": app, "revision": screen["revision"], "action": "increment"})
    assert pressed.status == 204, f"Home's page cannot press the app's button: {pressed}"
    home.frame(app, "Presses: 1.")


def starts(home, cid, title):
    launched = home.launch(cid)
    assert launched.status == 200, f"the app {title} does not start: {launched}"
    works(home, launched.json["id"], title)


def declined(home, name, cid):
    """The owner says no to `elastos capsule install`: the command fails and the app stays out of Home."""
    base, program, asked = "/api/home/cli-mint/", home.installed(), []
    waiting = subprocess.Popen([str(home.elastos), "capsule", "install", cid], stdout=subprocess.PIPE, text=True,
                               stderr=subprocess.PIPE, env=home.env, cwd=home.folder)

    def answered():
        asked[:] = home.ok(base + "waiting", {"schema": "elastos.home.cli-mint.waiting/v1"})["requests"]
        return asked or waiting.poll() is not None
    try:
        if not home.until(answered):
            raise NoResult("the install command neither asked the owner nor ended")
        assert asked, "the install command ended without asking the owner"
        home.ok(base + "cancel", {"schema": "elastos.home.cli-mint.cancel/v1", "request_id": asked[0]["request_id"]})
        out, err = waiting.communicate(timeout=LIMIT)
    finally:
        if waiting.poll() is None:
            waiting.kill()
    home.record(program, "command capsule install")
    assert waiting.returncode > 0 and "panicked at" not in err, \
        f"after the owner's no the command says: {said(err or out)}"
    shown = [entry for entry in home.ok("/api/apps/home/summary")["targets"]
             if entry["target"] == name or cid in json.dumps(entry)]
    assert not shown, "Home shows an app that its owner declined"
    opened = home.post("/api/apps/home/launch", {"target": name, "query": {"home_origin": home.origin}})
    assert opened.status != 200 or not opened.json.get("capsule_id"), \
        f"Home opens an app that its owner declined: {opened}"


with Case("CORE-1", "BUS-1", "NS-1", "KIT-2") as case:
    home = case.home().install().start()
    home.enrol()
    _, bundle = home.new_app(title="The first app")
    signed, signature = home.sign(bundle)

    with case.check("CORE-1"):
        home.refused(bundle, signature, "bundle_signature_not_accepted", "bundle_trust_set_empty")
        home.trust_publisher(signed)
        changed = copy(bundle, "changed")
        with (changed / "notes-demo.component.wasm").open("ab") as wasm:
            wasm.write(b"\0")
        home.refused(changed, signature, "bundle_signature_names_another_cid")
        # The unchanged app with its right content ID and its approved publisher, but with the signature this publisher
        # gave to other content. Everything fits except the signature, so only checking it can refuse this app.
        other = json.loads(home.sign(changed)[1].read_text())
        seal = json.loads(signature.read_text())
        assert other["signer_did"] == seal["signer_did"] and other["cid"] != seal["cid"], "the test's two signatures"
        forged = home.folder / "forged.sig.json"
        forged.write_text(json.dumps(dict(seal, signature=other["signature"])))
        home.refused(bundle, forged, "bundle_signature_not_accepted")
        accepted, cid = home.stage(bundle, signature)
        assert accepted and cid == signed["cid"], f"the signed app was refused: {cid}"
        starts(home, cid, "The first app")
        # The parts an app needs are named by their exact content.
        edit_manifest(copy(bundle, "absent-2"), name="absent-2")
        absent = home.sign(home.folder / "absent-2/bundle")[0]["cid"]
        _, second = home.new_app("second-app", title="The second app")
        folder, seal, expected = app_that_needs(home, second, "needs-part", dict(name="notes-demo", cid=cid))
        accepted, whole = home.stage(folder, seal)
        assert accepted and whole == expected, f"an app whose part is installed was refused: {whole}"
        starts(home, whole, "The second app")
        for name, part, code in (
                ("needs-absent", dict(name="absent-2", cid=absent), "bundle_missing"),
                ("needs-other-name", dict(name="another-app", cid=cid), "bundle_requirement_mismatch"),
                ("needs-unpinned", dict(name="notes-demo"), "bundle_requirement_unpinned")):
            home.refused(*app_that_needs(home, bundle, name, part)[:2], code, at_launch=True)
        # What a person does with the two apps: add them to Home and open them from its launcher.
        # The owner declines the first request, so that the yes afterwards means something.
        if home.has_command("capsule", "install"):
            declined(home, "notes-demo", cid)
        add(home, bundle, cid)
        add(home, folder, whole)
        for name, content, title in (("notes-demo", cid, "The first app"), ("needs-part", whole, "The second app")):
            works(home, home.open_from_launcher(name, content), title)
        # CORE-1 also promises this, and nothing above looks at it: a program that a provider starts itself is the
        # signed one; the Runtime process that runs apps starts did-provider and wallet-provider, and refuses each when
        # its file was changed; and an approved publisher cannot take the name of a release app.
        raise NotConnected("everything tested here works, but the test is incomplete and cannot close CORE-1: programs "
                           "started by providers, the providers of the second process, and release names are missing")

    with case.check("BUS-1") as proven:
        modular = copy(bundle, "modular")
        edit_manifest(modular, bus_contract=None, wit_world_sha256=None, wit_interfaces={
            name: hashlib.sha256((ROOT / "elastos/wit/packages" / folder / "package.wit").read_bytes()).hexdigest()
            for name, folder in PACKAGES.items()})
        accepted, cid = home.install_app(modular)
        launched = home.launch(cid) if accepted else cid
        if not accepted or launched.status != 200:
            raise NotConnected("an app that names its interfaces one by one "
                               + ("installs but cannot start: " if accepted else "is refused: ") + str(launched))
        raise NotConnected("a manifest with wit_interfaces starts, but this app was built for the old single "
                             "interface; the BUS-1 owner adds a really modular app here")

    with case.check("NS-1") as proven:
        name = "service-app"
        home.run("capsule", "init", name)
        folder = home.folder / name
        (folder / "src/lib.rs").write_text(SERVICE_APP.replace("RESOURCE", "localhost://did/get_did")
                                           .replace("OPERATION", "get_did"))
        edit_manifest(folder, asks=[{"resource": "localhost://did/*", "actions": ["execute"]}])
        home.build_app(folder)
        built = folder / "dist/bundle"
        accepted, cid = home.install_app(built)
        assert accepted, f"an app that asks for localhost://did/* is refused at install: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the app does not start: {launched}"
        screen = home.settle(launched.json["id"], ("refused", "answered"))
        answer = re.search(r"service answered ok (\{.*\})", screen)
        data = json.loads(answer.group(1)) if answer else {}
        found = str(data.get("data", data).get("did"))
        assert re.fullmatch(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", found), \
            f"the app got no identity from the service by its localhost:// name: {screen}"
        raise NotConnected("the call works; the NS-1 owner adds the old names and the refusals here")

    with case.check("KIT-2"):
        if not (bundle / "record.json").exists() and b"elastos.module.v1" not in \
                (bundle / "notes-demo.component.wasm").read_bytes():
            raise NotConnected("the built and signed app carries no module record, so Home has none to check")
        raise NotConnected("the app carries a module record; the KIT-2 owner adds a good one that installs and one "
                           "whose signature is wrong and is refused for exactly that")
