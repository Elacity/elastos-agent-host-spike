"""NS-1 on an installed Home: a service of this Home is called by its localhost:// name.

One signed app makes the same calls under different manifests, and the owner answers what it asks for. A second one
uses every name that Home's own table and the release's manifests have for something local, under both spellings.
`prove` is one row of the v3 table: path-02 calls it. The Home runs `elastos gateway`, as people run it, so
the app and the service live in Home's second process.
"""
import json
import re
import shutil
import sys
import time

from app_interfaces import CORE_AND_SCREEN
from v3home import ROOT, NoResult, NotConnected, edit_manifest

NEW, OLD = "localhost://inspect/capsules", "elastos://inspect/capsules"
# Names that look like the service: other capitals, one letter from another alphabet, and one more part.
LOOKALIKES = ["localhost://INSPECT/capsules", "localhost://Inspect/capsules", "elastos://INSPECT/capsules",
              "elastos://Inspect/capsules", "localhost://\u0456nspect/capsules", "elastos://\u0456nspect/capsules",
              "localhost://inspect.x/capsules", "elastos://./inspect/capsules", "localhost:///inspect/capsules"]
# What the identity service of this Home can do. No app reaches it with the general call.
OTHER = ["get_did", "sign_chat_message", "get_nickname", "resolve"]
BESIDE = "localhost://inspect/nothing"
# What each step asks the owner for, what it calls and the operation. A right for one thing is none for another.
STEPS = ([(ask, name, "capsules") for ask, name in
          [(BESIDE, NEW), (BESIDE, OLD), (NEW, NEW), (NEW, OLD), (OLD, NEW), (OLD, OLD)]
          + [(NEW, name) for name in LOOKALIKES] + [(name, name) for name in LOOKALIKES]]
         + [(NEW, f"localhost://did/{other}", other) for other in OTHER])
SERVED = range(2, 6)
OTHERS = range(len(STEPS) - len(OTHER), len(STEPS))
NOT_REACHED = 'call refused: BusError::Denied("the general call does not reach this; docs/BUS_V2.md lists what it does reach")'

APP = CORE_AND_SCREEN + '''use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Span};
use exports::elastos::core::lifecycle::Event;
struct Capsule;
async fn step(ask: &str, name: &str, operation: &str, action: &str) -> Result<String, String> {
    let grant = elastos::core::handles::request(ask.to_string(), vec![action.to_string()], "show what is open".to_string())
        .await.map_err(|error| format!("request refused: {error:?}"))?;
    let (status, body, trailer) = elastos::core::providers::invoke(InvokeRequest {
        on: &grant, resource: name.to_string(), operation: operation.to_string(), params: b"{}".to_vec(),
    }, None).await.map_err(|error| format!("call refused: {error:?}"))?;
    let body = body.collect().await;
    trailer.await.map_err(|error| format!("call refused: {error:?}"))?;
    Ok(format!("answered {} {}", status.status, String::from_utf8_lossy(&body)))
}
// One span holds 1,000 bytes, and Home's answer about its open apps is longer.
fn spans(line: &str) -> Vec<Span> {
    let letters: Vec<char> = line.chars().filter(|letter| !letter.is_control()).collect();
    letters.chunks(240).map(|part| Span::Plain(part.iter().collect())).collect()
}
STEP_CODE
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut lines = vec!["working".to_string()];
        for number in 0..=STEPS.len() {
            elastos::ui::ui::present(
                lines.iter().map(|line| Block::Paragraph(spans(line))).collect(),
            ).await?;
            if number == STEPS.len() { break; }
            lines.push(format!("step {number} {}", said(number).await));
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
ONE_CALL = '''const STEPS: &[(&str, &str, &str)] = &[STEP_LIST];
async fn said(number: usize) -> String {
    let (ask, name, operation) = STEPS[number];
    step(ask, name, operation, "read").await.unwrap_or_else(|refusal| refusal)
}'''
# One name of something local: asked for by both spellings, and called by both with each of the two grants. The app
# compares the whole answers and shows the beginning.
BOTH_SPELLINGS = '''const STEPS: &[(&str, &str, &str)] = &[STEP_LIST];
async fn said(number: usize) -> String {
    let (name, operation, action) = STEPS[number];
    let mut all = Vec::new();
    for ask in ["localhost", "elastos"] {
        for call in ["localhost", "elastos"] {
            all.push(step(&format!("{ask}://{name}"), &format!("{call}://{name}"), operation, action)
                .await.unwrap_or_else(|refusal| refusal));
        }
    }
    let cut = |text: &String, most: usize| text.chars().take(most).collect::<String>();
    if all.iter().all(|one| *one == all[0]) { return format!("same {}", cut(&all[0], 200)); }
    format!("differs {}", all.iter().map(|one| cut(one, 90)).collect::<Vec<_>>().join(" | "))
}'''

# What an app is told under each name. A service on the closed list of the general call answers, or says what is missing: an
# installed app gets neither the files of Library nor the AI and hears so when it asks. No other name is reached.
NOT_YET = 'request refused: BusError::Denied("Installed apps cannot use Library or the AI of this Home yet.")'
ANSWERED = 'answered ok {'
SERVICES = {
    "assistant": ("workspace-v2", "get", "read", ANSWERED),
    "did": ("get_did", "get_did", "execute", NOT_REACHED), "wallet": ("meta/status", "status", "read", NOT_REACHED),
    "model": ("offers", "offers_list", "read", NOT_YET), "object": ("roots", "roots", "read", NOT_YET),
    "inspect": ("capsules", "capsules", "read", ANSWERED), "block-graph": ("status", "status", "read", NOT_REACHED),
    "browser-engine": ("meta/status", "status", "read", NOT_REACHED), "tunnel": ("status", "status", "admin", NOT_REACHED),
    "operator-drive-adapter": ("status", "status", "read", NOT_REACHED),
    "launch": ("content/01.png", "read", "read",
               'request refused: BusError::NotFound("no content launch binds this name for this capsule")')}
# Names for what Home's own pages do. No service behind them answers an app.
PAGES = ("archive", "browser", "capsules", "creator", "custody", "documents", "file-viewer", "home", "inbox", "library",
         "marketplace", "namespace", "storage")
SERVICES.update({name: ("status", "status", "read", NOT_REACHED) for name in PAGES})
# Home answers these only to an app of its own. Any other app may not even ask for them.
SERVICES.update({name: (path, operation, "read", f'request refused: BusError::Denied("only {whose} can ask for this")')
                 for name, path, operation, whose in (
                     ("people", "app/summary", "summary", "Home's own People app"),
                     ("chat", "app/news", "news", "Home's own Chat app"),
                     ("services", "offers", "list", "the app that comes with this Home"),
                     ("system", "home", "look", "the app that comes with this Home"))})
# No app may even ask for these.
SYSTEM_ONLY = ("exit", "ipfs", "net")


def manifests():
    """What the release says of its apps and services: {file: text}."""
    files = [path for folder in ("capsules", "elastos/capsules") for path in (ROOT / folder).rglob("capsule.json")]
    return {str(path.relative_to(ROOT)): path.read_text() for path in [ROOT / "components.json", *files]}


def local_names():
    """Every name of something local, as the product has them: its table, and what the release's manifests use."""
    source = (ROOT / "elastos/crates/elastos-common/src/localhost.rs").read_text()

    def table(name):
        found = re.search(rf"pub const {name}: &\[&str\] = &\[(.*?)\];", source, re.S)
        if not found:
            raise NoResult(f"the product's list {name} is not where this test looks for it")
        return set(re.findall(r'"([^"]+)"', found.group(1)))
    used = {name for text in manifests().values() for name in re.findall(r'"localhost://([^/"*]+)', text)}
    return (table("LOCAL_SERVICE_NAMES") | used) - table("ALL_ROOTS")


def build(home, name="local-names", code=ONE_CALL, steps=STEPS):
    """The app, built once with the installed program."""
    home.run("capsule", "init", name)
    project = home.folder / name
    rows = ", ".join("(" + ", ".join(json.dumps(word, ensure_ascii=False) for word in row) + ")" for row in steps)
    (project / "src/lib.rs").write_text(APP.replace("STEP_CODE", code.replace("STEP_LIST", rows)))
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
                   runtime_abi="elastos.provider-stdio/v1", wit_interfaces=None, asks=None,
                   provides=claim, authority={
                       "reason": "Test service", "audit_events": ["test.read"],
                       "capabilities": [{"resource": claim, "actions": ["read"], "operations": ["get"]}]})


def ask(resource):
    return [{"resource": resource, "actions": ["read"]}]


def install(home, bundle):
    accepted, cid = home.install_app(bundle)
    assert accepted, f"the app {bundle.parent.name} is refused at install: {cid}"
    return cid


def start(home, cid):
    launched = home.launch(cid)
    assert launched.status == 200, f"the app does not start: {launched}"
    return launched.json["id"]


def answers(home, app, reply="approve", seconds=600, steps=len(STEPS)):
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
            assert sorted(told) == list(range(steps)), f"the app did not show every step: {lines}"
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


def served(home, told, name):
    """The service that both spellings mean says what runs in this Home, itself among it."""
    for step in SERVED:
        running = re.findall(r'"name":"([^"]+)"', told[step])
        assert told[step].startswith("answered ok {") and {"inspect", "object"} <= set(running), f"{name}, {STEPS[step]}: Home " \
            f"does not say what runs in it. It names {running}: {told[step]}; {second_process_said(home)}"
    assert len({told[step] for step in SERVED}) == 1, f"{name}: the two spellings do not get the same answer: {told}"
    refused(told, [step for step in range(len(STEPS)) if step not in (*SERVED, *OTHERS)],
            f"{name} reached a service it must not")
    # The identity of this Home is a service too, and no app reaches it, whatever right it has.
    for step in OTHERS:
        assert told[step] == NOT_REACHED, f"{name}, {STEPS[step]}: an app reached the identity service: {told[step]}"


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


def local_offers(home):
    """Check the names Home returns before the app tries either spelling."""
    services = home.ok("/api/apps/home/summary")["services"]
    offers = services["local_offers"] + services["available_local_offers"]
    wanted = {"model": ("model", "offers"), "object-storage": ("object", "storage"),
              "webspace-hosting": ("WebSpaces", "hosting")}
    if home.platform_key() == "linux-amd64":
        assert all(row["service_kind"] != "browser_engine" for row in offers), "Home offers a stopped Browser Engine"
    else:
        wanted["browser-engine"] = ("browser-engine", "launch")
    for key, (name, operation) in wanted.items():
        found = [(row["service_uri"], row.get("provider_uri")) for row in offers
                 if row["offer_id"] == f"local:provider:{key}"]
        assert found == [(f"localhost://{name}/{operation}", f"localhost://{name}/*")], \
            f"Home returned these names for {key}: {found}"


def browser_providers(home):
    """Read Browser's own summary on a Home that runs Browser."""
    page = home.open_app("browser")
    reply = home.app("/api/apps/browser/summary?remote_services=omit", token=page)
    assert reply.status == 200, f"Browser did not answer: {reply.status}"
    summary = reply.json
    assert summary["schema"] == "elastos.browser.runtime/v1"
    engine, net, wallet = summary["engine_adapter"], summary["net"], summary["wallet_bridge"]
    exit_service = net["exit_provider"]
    for name, row in (("browser-engine", engine), ("net", net), ("exit", exit_service), ("wallet", wallet)):
        assert row and row.get("provider") == f"localhost://{name}/*", f"Browser did not name its local {name}"
    # A fresh Home can have an empty inventory. Only a successful status call supplies the counts.
    assert engine["protocol_version"] and engine["adapter_count"] == len(engine["adapters"])
    assert engine["status"] == ("configured" if engine["adapters"] else "unavailable")
    assert net["status"] == ("exit_configured" if net["exit_count"] else "fail_closed")
    backends = exit_service["backend_count"] + exit_service["remote_carrier_exit_count"]
    assert exit_service["status"] == ("backend_configured" if backends else "fail_closed")
    assert wallet["status"] == ("configured" if wallet["accounts"] else "no_accounts")


def every_name(home):
    """Each name of something local means the same under localhost:// and under its old elastos:// spelling, whichever
    of the two the app's manifest and its request use."""
    product, tried = local_names(), {*SERVICES, *SYSTEM_ONLY}
    if product != tried:
        raise NoResult(f"nobody tries these local names: {sorted(product - tried)}; gone from the product: "
                       f"{sorted(tried - product)}")
    # What Home itself does for an app has these exact names, and they have no other spelling.
    rules = (ROOT / "elastos/crates/elastos-frame-rules/src/v3/model.rs").read_text()
    exact = set(re.findall(r'=> "(elastos://home/[a-z]+)"', rules))
    assert exact, "the names of Home's services are not where this test looks for them"
    old = {file: found for file, text in manifests().items()
           if (found := [name for whole, name in re.findall(r'"(elastos://([^/"*]+)[^"]*)', text)
                         if name in product and whole not in exact])}
    assert not old, f"apps or services of this release still use old names for something local: {old}"
    services = SERVICES
    names = sorted(services)
    built = build(home, "every-name", BOTH_SPELLINGS, [
        (f"{name}/{services[name][0]}", *services[name][1:3]) for name in names])
    for scheme in ("localhost", "elastos"):
        cid = install(home, variant(home, built, f"every-{scheme}-name", asks=[
            {"resource": f"{scheme}://{name}/*", "actions": [services[name][2]]} for name in names]))
        told, _ = answers(home, start(home, cid), steps=len(names))
        wrong = {name: told[step] for step, name in enumerate(names)
                 if not told[step].startswith("same " + services[name][3])}
        assert not wrong, f"asked for as {scheme}://, these names do not get the same under both spellings: {wrong}"


def refused(told, steps, why):
    for step in steps:
        assert re.match(r"(request|call) refused: ", told[step]), f"{why}, step {STEPS[step]}: {told[step]}"


def records_get_new_names_without_a_v2_program(case, built):
    """This program made this Home, with an owner and their app, while its service records had the old names. Then the
    records get the new names. No older program runs here: a Home that release 2.0.2 made is UPG-1's to prove."""
    case.stop_earlier()
    older = case.home("older").install(old_records).start()
    older.enrol()
    before, cid = home_identity(older), install(older, variant(older, built, "old-name", asks=ask("elastos://inspect/*")))
    served(older, answers(older, start(older, cid))[0], "records with old names")
    older.stop()
    new_records(older)
    older.start()
    assert older.get("/api/apps/home/summary").status == 200, "the owner is not signed in after the records changed"
    assert home_identity(older) == before, "new names in the records changed the identity of the Home"
    served(older, answers(older, start(older, cid))[0], "records that got the new names")
    older.stop()


def prove(case, home, proven):
    """The Home is installed, started and enrolled."""
    built, every = build(home), range(len(STEPS))
    can_be_added = home.has_command("capsule", "install")

    # An app that asks by the new name, and one written with the old name: both names mean the same service.
    for name, asks in (("new-name", "localhost://inspect/*"), ("old-name", "elastos://inspect/*")):
        bundle = variant(home, built, name, asks=ask(asks))
        cid = install(home, bundle)
        told, cards = answers(home, start(home, cid))
        served(home, told, name)
        assert cards, "the owner was never asked"
        # The same app as a person opens it, once the installed program can add it to Home.
        if can_be_added:
            home.add_app(bundle, cid)
            try:
                opened = home.open_from_launcher(name, cid)
            except NotConnected as why:
                raise AssertionError(f"{name} was added to Home, but its owner cannot open it there: {why}") from None
            served(home, answers(home, opened)[0], f"{name}, opened from Home's launcher")

    local_offers(home)
    if home.platform_key() != "linux-amd64":
        browser_providers(home)
    every_name(home)
    records_get_new_names_without_a_v2_program(case, built)
    home.start(port=home.port)  # it ended for that Home, and its owner is still signed in

    # No request in the manifest, or an owner who says no: every step is refused.
    told, cards = answers(home, start(home, install(home, variant(
        home, built, "never-asked", asks=ask("localhost://assistant/*")))))
    refused(told, every, "an app that never named the service was served")
    assert not cards, "the owner was asked for something the app's manifest does not name"
    told, cards = answers(home, start(home, install(home, variant(
        home, built, "owner-said-no", asks=ask("localhost://inspect/*")))), reply="deny")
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
                *(f"{scheme}://{name}/*" for name in SYSTEM_ONLY for scheme in ("localhost", "elastos")))]):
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
           "elastos:// name and gets the same answer; without the approval, or under a name that only looks "
           f"like it, it is refused; and each of the {len(local_names())} local names of Home means the same in both "
           "spellings")
