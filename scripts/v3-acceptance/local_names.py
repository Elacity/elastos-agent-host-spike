"""NS-1 on an installed Home: a service of this Home is called by its localhost:// name.

One signed app makes the same calls under different manifests, and the owner answers what it asks for.
`prove` is one row of the v3 table: path-02 calls it. The Home runs `elastos gateway`, as people run it, so
the app and the service live in Home's second process.
"""
import json
import re
import shutil
import sys
import time

from v3home import ROOT, NoResult, NotConnected, edit_manifest

NEW, OLD = "localhost://did/get_did", "elastos://did/get_did"
# Names that look like the service: other capitals, one letter from another alphabet, and one more part.
LOOKALIKES = ["localhost://DID/get_did", "localhost://Did/get_did", "elastos://DID/get_did", "elastos://Did/get_did",
              "localhost://d\u0456d/get_did", "elastos://d\u0456d/get_did", "localhost://did.x/get_did",
              "elastos://./did/get_did", "localhost:///did/get_did"]
OTHER = ["sign_chat_message", "get_nickname", "resolve"]
# What each step asks the owner for, what it calls and the operation. Without a request there is no grant.
STEPS = ([(ask, name, "get_did") for ask, name in
          [("", NEW), ("", OLD), (NEW, NEW), (NEW, OLD), (OLD, NEW), (OLD, OLD)]
          + [(NEW, name) for name in LOOKALIKES] + [(name, name) for name in LOOKALIKES]]
         + [(f"localhost://did/{other}", f"localhost://did/{other}", other) for other in OTHER])
SERVED = range(2, 6)
OTHERS = range(len(STEPS) - len(OTHER), len(STEPS))

APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
const STEPS: &[(&str, &str, &str)] = &[STEP_LIST];
async fn step(ask: &str, name: &str, operation: &str) -> Result<String, String> {
    let grant = if ask.is_empty() { None } else {
        Some(elastos::bus::capabilities::request(
            ask.to_string(), vec!["execute".to_string()], "show my name".to_string(),
        ).await.map_err(|error| format!("request refused: {error:?}"))?.id)
    };
    let (status, body, trailer) = elastos::bus::providers::invoke(InvokeRequest {
        resource: name.to_string(), operation: operation.to_string(), grant, params: b"{}".to_vec(),
    }, None).await.map_err(|error| format!("call refused: {error:?}"))?;
    let body = body.collect().await;
    trailer.await.map_err(|error| format!("call refused: {error:?}"))?;
    Ok(format!("answered {} {}", status.status, String::from_utf8_lossy(&body)))
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut lines = vec!["working".to_string()];
        for number in 0..=STEPS.len() {
            elastos::bus::ui::present(
                lines.iter().map(|line| Block::Paragraph(vec![Span::Plain(line.clone())])).collect(),
            ).await?;
            let Some((ask, name, operation)) = STEPS.get(number) else { break };
            let said = step(ask, name, operation).await.unwrap_or_else(|refusal| refusal);
            lines.push(format!("step {number} {said}"));
            if number + 1 == STEPS.len() { lines[0] = "finished".to_string(); }
        }
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def build(home):
    """The app, built once with the installed program."""
    home.run("capsule", "init", "local-names")
    project = home.folder / "local-names"
    steps = ", ".join(f'("{ask}", "{name}", "{operation}")' for ask, name, operation in STEPS)
    (project / "src/lib.rs").write_text(APP.replace("STEP_LIST", steps))
    home.build_app(project)
    return project / "dist/bundle"


def variant(home, built, name, **changes):
    """The same app under another name and manifest."""
    folder = home.folder / name / "bundle"
    shutil.copytree(built, folder)
    edit_manifest(folder, name=name, **changes)
    return folder


def provider(home, built, name, claim):
    """A bundle that offers a service under the name `claim`."""
    return variant(home, built, name, role="provider", type="native-provider", execution="native-provider",
                   runtime_abi="elastos.provider-stdio/v1", bus_contract=None, wit_world_sha256=None, asks=None,
                   provides=claim, authority={
                       "reason": "Test service", "audit_events": ["test.read"],
                       "capabilities": [{"resource": claim, "actions": ["read"], "operations": ["get"]}]})


def ask(resource):
    return [{"resource": resource, "actions": ["execute"]}]


def install(home, bundle):
    accepted, cid = home.install_app(bundle)
    assert accepted, f"the app {bundle.parent.name} is refused at install: {cid}"
    return cid


def start(home, cid):
    launched = home.launch(cid)
    assert launched.status == 200, f"the app does not start: {launched}"
    return launched.json["id"]


def answers(home, app, reply="approve", seconds=600):
    """Answer the requests of an open app as the owner: ({step: what it was told}, cards answered)."""
    inbox, cards = home.open_app("inbox"), set()
    deadline, lines = time.monotonic() + seconds, []
    while time.monotonic() < deadline:
        summary = home.app("/api/apps/inbox/summary", token=inbox).text
        for card in set(re.findall(r'"capability-approve-request:([^"]+)"', summary)) - cards:
            done = home.app("/api/apps/inbox/actions", {"action_id": f"capability-{reply}-request:{card}"}, token=inbox)
            assert done.status == 200, f"the owner's answer to a request was not taken: {done}"
            cards.add(card)
        nodes = home.ok(f"/api/apps/home/frame?app={app}")["nodes"]
        lines = [line for line in ("".join(span["text"] for span in node.get("spans", ())) for node in nodes) if line]
        if lines and lines[0] == "finished":
            told = {int(line.split(" ", 2)[1]): line.split(" ", 2)[2] for line in lines[1:]}
            print(f"{app}: {told}", file=sys.stderr)
            assert sorted(told) == list(range(len(STEPS))), f"the app did not show every step: {lines}"
            return told, len(cards)
        time.sleep(0.3)
    raise NoResult(f"the app never finished: {lines}")


def old_records(home):
    """Give the installed service records the names that release 2.0.2 wrote."""
    rows = home.data / "components.json"
    manifest = json.loads(rows.read_text())
    cards = [home.data / "capsules" / name / "capsule.json" for name in manifest["external"]]
    for path in [rows, *(card for card in cards if card.is_file())]:
        text = path.read_text()
        for name in ("did", "wallet", "object", "model", "net", "exit", "ipfs", "block-graph", "browser-engine"):
            text = text.replace(f'"localhost://{name}/', f'"elastos://{name}/')
        path.write_text(text)
    assert '"elastos://did/*"' in rows.read_text(), "the record of the service was not changed"


def new_records(home):
    """Put this release's records, with the new names, in place of the old ones and sign them again."""
    path = home.data / "components.json"
    rows, shipped = json.loads(path.read_text()), json.loads((ROOT / "components.json").read_text())["external"]
    for name, row in rows["external"].items():
        if "provider_runtime" not in row:
            continue
        row["provider_runtime"] = shipped[name]["provider_runtime"]
        for folder in ("capsules", "elastos/capsules"):
            if (ROOT / folder / name / "capsule.json").is_file():
                shutil.copy2(ROOT / folder / name / "capsule.json", home.data / "capsules" / name / "capsule.json")
    path.write_text(json.dumps(rows, sort_keys=True) + "\n")
    assert '"localhost://did/*"' in path.read_text(), "the record of the service was not updated"
    home.sign_release()


def home_identity(home):
    shown = re.search(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", home.run("identity", "show"))
    assert shown, "the Home shows no identity of its own"
    return shown.group(0)


def second_process_said(home):
    """Why the last call failed, from the log of the process that runs the apps."""
    log = (home.data / "logs/runtime.log").read_text(errors="replace")
    return (re.findall(r"resource_invoke failed for (.*)", log) or ["no reason in its log"])[-1]


def served(home, told, mine, name):
    for step in SERVED:
        assert identity(told[step]) == mine, (f"{name}, {STEPS[step]}: the answer is not this Home's identity {mine}: "
                                              f"{told[step]}; {second_process_said(home)}")
    refused(told, [step for step in range(len(STEPS)) if step not in (*SERVED, *OTHERS)],
            f"{name} reached a service it must not")
    # The process that runs the apps has a key of its own. Nothing may answer with it.
    for step in OTHERS:
        kind, _, answer = told[step].partition(" {")
        refusal = json.loads("{" + answer) if kind == "answered error" else {}
        assert (refusal.get("code"), refusal.get("message")) == \
            ("unavailable", "an app can only read this Home's identity"), \
            f"{name}, {STEPS[step]}: another operation than reading the identity is not refused: {told[step]}"


def turned_away(home, folder, code, what, at_launch=False):
    """The installed program refuses this bundle for its manifest: when it is signed, installed or, for the asks
    of an app, at the latest when it is opened."""
    codes, envelope = (code, "bundle_walk_manifest_invalid"), folder.parent / "bundle.sig.json"
    failed, _, why = home.command("sign-bundle", folder, "--out", envelope)
    if failed:
        assert any(known in why for known in codes), f"{what} cannot be signed, but not for {codes}: {why}"
        return
    try:
        home.refused(folder, envelope, *codes, at_launch=at_launch)
    except AssertionError as wrong:
        raise AssertionError(f"{what}: {wrong}") from None


def identity(line):
    """The identity a step was answered with, in the field that holds it, or None."""
    if not line.startswith("answered ok {"):
        return None
    answer = json.loads(line[len("answered ok "):])
    found = answer.get("data", answer).get("did")
    return found if re.fullmatch(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", str(found)) else None


def refused(told, steps, why):
    for step in steps:
        assert re.match(r"(request|call) refused: ", told[step]), f"{why}, step {STEPS[step]}: {told[step]}"


def records_get_new_names_without_a_v2_program(case, built):
    """This program made this Home, with an owner and their app, while its service records had the old names. Then the
    records get the new names. No older program runs here: a Home that release 2.0.2 made is UPG-1's to prove."""
    older = case.home("older").install(old_records).start()
    older.enrol()
    before, cid = home_identity(older), install(older, variant(older, built, "old-name", asks=ask("elastos://did/*")))
    served(older, answers(older, start(older, cid))[0], before, "records with old names")
    older.stop()
    new_records(older)
    older.start()
    assert older.get("/api/apps/home/summary").status == 200, "the owner is not signed in after the records changed"
    assert home_identity(older) == before, "new names in the records changed the identity of the Home"
    served(older, answers(older, start(older, cid))[0], before, "records that got the new names")
    older.stop()


def prove(case, home, proven):
    """The Home is installed, started and enrolled."""
    mine, built, every = home_identity(home), build(home), range(len(STEPS))
    can_be_added = home.has_command("capsule", "install")

    # An app that asks by the new name, and one written with the old name: both names mean the same service.
    for name, asks in (("new-name", "localhost://did/*"), ("old-name", "elastos://did/*")):
        bundle = variant(home, built, name, asks=ask(asks))
        cid = install(home, bundle)
        told, cards = answers(home, start(home, cid))
        served(home, told, mine, name)
        assert cards, "the owner was never asked"
        # The same app as a person opens it, once the installed program can add it to Home.
        if can_be_added:
            home.add_app(bundle, cid)
            try:
                opened = home.open_from_launcher(name, cid)
            except NotConnected as why:
                raise AssertionError(f"{name} was added to Home, but its owner cannot open it there: {why}") from None
            served(home, answers(home, opened)[0], mine, f"{name}, opened from Home's launcher")

    records_get_new_names_without_a_v2_program(case, built)

    # No request in the manifest, or an owner who says no: every step is refused.
    told, cards = answers(home, start(home, install(home, variant(
        home, built, "never-asked", asks=ask("localhost://inspect/*")))))
    refused(told, every, "an app that never named the service was served")
    assert not cards, "the owner was asked for something the app's manifest does not name"
    told, cards = answers(home, start(home, install(home, variant(
        home, built, "owner-said-no", asks=ask("localhost://did/*")))), reply="deny")
    refused(told, every, "the owner said no, but the app was served")
    assert cards, "the owner was never asked"

    # Never started: a whole scheme, names that are not one exact local service, and names that belong to others.
    for number, (name, code) in enumerate(
            [(name, "bundle_ask_too_wide") for name in (
                "localhost://*", "elastos://*", "elastos:///*", "elastos://./*")]
            + [(name, "bundle_manifest_invalid") for name in (
                "localhost://DID/*", "elastos://Did/*", "localhost://d\u0456d/*", "elastos://d\u0456d/*",
                "localhost://System/*", "localhost://users/*", "localhost://elastos/*", "elastos://localhost/*",
                "elastos://localhost://did/*", "LOCALHOST://*", "elastos://./did/*", "elastos://./Did/*",
                "elastos://did/./*", "elastos://did//*", "elastos://did/../*",
                "localhost://chain/*", "localhost://peer/*",
                "localhost://net/*", "elastos://net/*")]):
        folder = variant(home, built, f"bad-ask-{number}", asks=ask(name))
        turned_away(home, folder, code, f"the ask {name}", at_launch=True)

    # A service another publisher offers cannot take this name, in any spelling. A free name passes that rule, and the
    # service is refused later, because a Home with a release takes services from that release only.
    free = provider(home, built, "free-name", "localhost://my-service/*")
    turned_away(home, free, "bundle_not_release_row", "a service outside the release")
    said = home.command("stage-bundle", free, "--signature", free.parent / "bundle.sig.json")[2]
    assert "This Home takes services only from its release" in said, f"the owner is not told why: {said}"
    for number, name in enumerate(["localhost://did/*", "elastos://did/*", "localhost://DID/*", "elastos://Did/*",
                                   "localhost://d\u0456d/*", "localhost://users/*"]):
        folder = provider(home, built, f"bad-claim-{number}", name)
        turned_away(home, folder, "bundle_manifest_invalid", f"the claim {name}")
    if not can_be_added:
        raise NotConnected("everything tested here works, but the installed program has no `elastos capsule install`: "
                           "an owner cannot add such an app to Home and open it from the launcher")
    proven("an app with the owner's approval reaches a service of this Home by its localhost:// name and by its old "
           "elastos:// name and gets this Home's identity; without the approval, or under a name that only looks "
           "like it, it is refused")
