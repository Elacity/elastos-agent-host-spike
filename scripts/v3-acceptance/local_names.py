"""NS-1 on an installed Home: a service of this Home is called by its localhost:// name.

One signed app makes the same calls under different manifests, and the owner answers what it asks for.
`prove` is one row of the v3 table: path-02 calls it. The Home runs `elastos gateway`, as people run it, so
the app and the service live in Home's second process.
"""
import re
import shutil
import time

from v3home import NoResult, edit_manifest

NEW, OLD = "localhost://did/get_did", "elastos://did/get_did"
# Names that look like the service: other capitals, one letter from another alphabet, and one more part.
LOOKALIKES = ["localhost://DID/get_did", "localhost://Did/get_did", "elastos://DID/get_did", "elastos://Did/get_did",
              "localhost://dіd/get_did", "elastos://dіd/get_did", "localhost://did.x/get_did"]
# What each step asks the owner for, then what it calls. Without a request there is no grant.
STEPS = ([("", NEW), ("", OLD), (NEW, NEW), (NEW, OLD), (OLD, NEW), (OLD, OLD)]
         + [(NEW, name) for name in LOOKALIKES] + [(name, name) for name in LOOKALIKES])
SERVED = range(2, 6)

APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
const STEPS: &[(&str, &str)] = &[STEP_LIST];
async fn step(ask: &str, name: &str) -> Result<String, String> {
    let grant = if ask.is_empty() { None } else {
        Some(elastos::bus::capabilities::request(
            ask.to_string(), vec!["execute".to_string()], "show my name".to_string(),
        ).await.map_err(|error| format!("request refused: {error:?}"))?.id)
    };
    let (status, body, trailer) = elastos::bus::providers::invoke(InvokeRequest {
        resource: name.to_string(), operation: "get_did".to_string(), grant, params: b"{}".to_vec(),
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
            let Some((ask, name)) = STEPS.get(number) else { break };
            let said = step(ask, name).await.unwrap_or_else(|refusal| refusal);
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
    steps = ", ".join(f'("{ask}", "{name}")' for ask, name in STEPS)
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


def answers(home, bundle, reply="approve", seconds=600):
    """Install the app, open it, answer its requests as the owner: ({step: what it was told}, cards answered)."""
    accepted, cid = home.install_app(bundle)
    assert accepted, f"the app {bundle.parent.name} is refused at install: {cid}"
    launched = home.launch(cid)
    assert launched.status == 200, f"the app {bundle.parent.name} does not start: {launched}"
    app, inbox, cards = launched.json["id"], home.open_app("inbox"), set()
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
            assert sorted(told) == list(range(len(STEPS))), f"the app did not show every step: {lines}"
            return told, len(cards)
        time.sleep(0.3)
    raise NoResult(f"the app never finished: {lines}")


def identity(line):
    """The identity a step was answered with, or None when it was refused."""
    found = re.fullmatch(r"answered ok .*?(did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44})\b.*", line)
    return found.group(1) if found else None


def refused(told, steps, why):
    for step in steps:
        assert re.match(r"(request|call) refused: ", told[step]), f"{why}, step {STEPS[step]}: {told[step]}"


def prove(home, proven):
    """The Home is installed, started and enrolled."""
    shown = re.search(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", home.run("identity", "show"))
    assert shown, "the Home shows no identity of its own"
    mine, built = shown.group(0), build(home)
    every = range(len(STEPS))

    # An app that asks by the new name, and one written with the old name: both names mean the same service.
    for name, asks in (("new-name", "localhost://did/*"), ("old-name", "elastos://did/*")):
        told, cards = answers(home, variant(home, built, name, asks=ask(asks)))
        for step in SERVED:
            assert identity(told[step]) == mine, \
                f"{name}, {STEPS[step]}: the answer is not this Home's identity {mine}: {told[step]}"
        refused(told, [step for step in every if step not in SERVED], f"{name} reached a service it must not")
        assert cards, "the owner was never asked"

    # No request in the manifest, or an owner who says no: every step is refused.
    told, cards = answers(home, variant(home, built, "never-asked", asks=ask("localhost://inspect/*")))
    refused(told, every, "an app that never named the service was served")
    assert not cards, "the owner was asked for something the app's manifest does not name"
    told, cards = answers(home, variant(home, built, "owner-said-no", asks=ask("localhost://did/*")), reply="deny")
    refused(told, every, "the owner said no, but the app was served")
    assert cards, "the owner was never asked"

    # At install: names that are not one exact local service, and names that belong to others.
    for number, name in enumerate(["localhost://DID/*", "elastos://Did/*", "localhost://dіd/*", "localhost://*",
                                   "elastos://*", "localhost://chain/*", "localhost://peer/*", "localhost://net/*",
                                   "elastos://net/*", "localhost://users/*"]):
        folder = variant(home, built, f"bad-ask-{number}", asks=ask(name))
        home.refused(folder, home.sign(folder)[1], "bundle_ask_too_wide", "bundle_manifest_invalid",
                     "bundle_walk_manifest_invalid")

    # A service another publisher offers cannot take this name, in any spelling. A free name is admitted.
    accepted, why = home.install_app(provider(home, built, "free-name", "localhost://my-service/*"))
    assert accepted, f"a service under its own free name is refused: {why}"
    for number, name in enumerate(["localhost://did/*", "elastos://did/*", "localhost://DID/*", "elastos://Did/*",
                                   "localhost://d\u0456d/*", "localhost://users/*"]):
        folder = provider(home, built, f"bad-claim-{number}", name)
        home.refused(folder, home.sign(folder)[1], "bundle_manifest_invalid", "bundle_walk_manifest_invalid")
    proven("an app with the owner's approval reaches a service of this Home by its localhost:// name and by its old "
           "elastos:// name and gets this Home's identity; without the approval, or under a name that only looks "
           "like it, it is refused")
