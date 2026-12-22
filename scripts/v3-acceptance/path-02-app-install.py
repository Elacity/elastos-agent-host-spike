"""Path 2: app install and admission (CORE-1, BUS-1, NS-1, KIT-2)."""
import hashlib
import json
import re
import shutil

from v3home import ROOT, Case, NotConnected, edit_manifest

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


def app_that_needs(home, bundle, name, part):
    """The app again under another name, signed, with one part it needs."""
    folder = copy(bundle, name)
    edit_manifest(folder, name=name, requires=[dict(part, kind="capsule")])
    return folder, home.sign(folder)[1]


with Case("CORE-1", "BUS-1", "NS-1", "KIT-2") as case:
    home = case.home().install().start()
    home.enrol()
    project, bundle = home.new_app()
    signed, signature = home.sign(bundle)

    with case.check("CORE-1") as proven:
        home.refused(bundle, signature, "bundle_signature_not_accepted", "bundle_trust_set_empty")
        home.trust_publisher(signed)
        changed = copy(bundle, "changed")
        with (changed / "notes-demo.component.wasm").open("ab") as wasm:
            wasm.write(b"\0")
        home.refused(changed, signature, "bundle_signature_names_another_cid")
        accepted, cid = home.stage(bundle, signature)
        assert accepted and cid == signed["cid"], f"the signed app was refused: {cid}"
        launched = home.launch(cid)
        assert launched.status == 200, f"the installed app does not start: {launched}"
        home.frame(launched.json["id"], "Starter")
        # The parts an app needs are named by their exact content.
        edit_manifest(copy(bundle, "absent-2"), name="absent-2")
        absent = home.sign(home.folder / "absent-2/bundle")[0]["cid"]
        folder, seal = app_that_needs(home, bundle, "needs-part", dict(name="notes-demo", cid=cid))
        accepted, whole = home.stage(folder, seal)
        assert accepted, f"an app whose part is installed was refused: {whole}"
        launched = home.launch(whole)
        assert launched.status == 200, f"an app whose part is installed does not start: {launched}"
        home.frame(launched.json["id"], "Starter")
        for name, part, code in (
                ("needs-absent", dict(name="absent-2", cid=absent), "bundle_missing"),
                ("needs-other-name", dict(name="another-app", cid=cid), "bundle_requirement_mismatch"),
                ("needs-unpinned", dict(name="notes-demo"), "bundle_requirement_unpinned")):
            home.refused(*app_that_needs(home, bundle, name, part), code, at_launch=True)
        proven("only a signed, unchanged app of an approved publisher installs and starts, and the parts it needs "
               "must be there under their exact content and name")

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
