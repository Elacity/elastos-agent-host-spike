"""Path 6: a person and an agent each have an identity of their own (ID-1).

The Home runs `elastos gateway`, so the person's app runs in Home's second process. One small program is built
twice: as an app that the owner opens, and as an agent's program. Each says who Home tells it that it is.
Agents are off in a new Home. The owner turns them on, makes one and starts it with the passkey.
"""
import base64
import hashlib
import json
import os
import re
import shutil
import sys
import time
from pathlib import Path

from v3home import ROOT, Case, NoResult, NotConnected, edit_manifest, one_line, script

AGENTS, SUBMIT = "/api/apps/system/agents", "elastos://inspect/submit_agent_plan"
RECORDS = "ElastOS/System/Auth/agent-records.json"
OFF = "agents are not turned on for this Home"
CHANGED = "agents are unavailable: the agent file does not match this Home's signed record"
DID = r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}"

PROGRAM = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
fn who() -> String {
    let me = elastos::bus::identity::context();
    let none = || "none".to_string();
    format!("principal={} identity={} device={}", me.principal.unwrap_or_else(none), IDENTITY,
        me.device.unwrap_or_else(none))
}
async fn submit(said: &str) -> Result<(), BusError> {
    let content: Vec<String> = said.bytes().map(|byte| byte.to_string()).collect();
    let grant = elastos::bus::capabilities::request(
        "SUBMIT".to_string(), vec!["write".to_string()], "hand in a plan".to_string()).await?;
    let plan = format!(r#"{{"steps":[{{"scheme":"localhost","operation":"write","request":{{"path":"localhost://UsersAI/self/Documents/who.txt","content":[{}]}}}}]}}"#, content.join(","));
    let (_, body, trailer) = elastos::bus::providers::invoke(InvokeRequest {
        resource: "SUBMIT".to_string(), operation: "submit_agent_plan".to_string(),
        grant: Some(grant.id), params: plan.into_bytes(),
    }, None).await?;
    body.collect().await;
    trailer.await
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let said = who();
        if AGENT {
            submit(&said).await?;
        } else {
            elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(said)])]).await?;
        }
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


# -- a signature, checked without Home's own code ---------------------------------------------------
P, Q = 2**255 - 19, 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P


def add(a, b):
    k = D * a[0] * b[0] * a[1] * b[1] % P
    return ((a[0] * b[1] + b[0] * a[1]) * pow(1 + k, P - 2, P) % P,
            (a[1] * b[1] + a[0] * b[0]) * pow(1 - k, P - 2, P) % P)


def times(point, number):
    total = (0, 1)
    while number:
        if number & 1:
            total = add(total, point)
        point, number = add(point, point), number >> 1
    return total


def point(raw):
    y = int.from_bytes(raw, "little")
    sign, y = y >> 255, y & (2**255 - 1)
    square = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(square, (P + 3) // 8, P)
    if (x * x - square) % P:
        x = x * pow(2, (P - 1) // 4, P) % P
    assert y < P and (x * x - square) % P == 0, "this is not a public key"
    return (P - x if x % 2 != sign else x), y


def public_key(did):
    number = 0
    for char in did.removeprefix("did:key:z"):
        number = number * 58 + "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".index(char)
    raw = number.to_bytes(34, "big")
    assert raw[:2] == b"\xed\x01", f"not a signing key: {did}"
    return raw[2:]


def signed_by(envelope, did, domain):
    """The signed content, when `did` signed this envelope for this purpose."""
    assert envelope["signer_did"] == did, f"signed by {envelope['signer_did']}, not by {did}"
    content = base64.urlsafe_b64decode(envelope["payload_b64"] + "==")
    signature, = envelope["signatures"]
    raw, key = bytes.fromhex(signature["sig"]), public_key(did)
    told = hashlib.sha256(b"elastos.sig.v1\0" + domain.encode() + b"\0" + len(content).to_bytes(4, "big") + content).digest()
    scalar, half = int.from_bytes(raw[32:], "little"), int.from_bytes(hashlib.sha512(raw[:32] + key + told).digest(), "little")
    base = point((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))
    good = scalar < Q and times(base, scalar) == add(point(raw[:32]), times(point(key), half % Q))
    assert good, "the signature is wrong"
    return json.loads(content)


# -- what is installed ------------------------------------------------------------------------------
def build(home, name, agent):
    """The program above, built with the installed `elastos`: its bundle folder."""
    home.run("capsule", "init", name)
    project = home.folder / name
    told = "principal-did" in (project / "wit/elastos-bus-v2.wit").read_text()
    code = PROGRAM.replace("IDENTITY", "me.principal_did.unwrap_or_else(none)" if told else '"not-offered"')
    (project / "src/lib.rs").write_text(code.replace("SUBMIT", SUBMIT).replace("AGENT", str(agent).lower()))
    if agent:
        edit_manifest(project, agent={"kind": "agent"}, asks=[
            {"resource": SUBMIT, "actions": ["write"]},
            {"resource": "localhost://UsersAI/self/Documents/*", "actions": ["write"]}])
    home.build_app(project)
    return project / "dist/bundle"


def install(home):
    """A Home whose signed release holds one more package, the agent's program, signed by the same publisher."""
    def add_program(home):
        shutil.copytree(build(home, "agent-probe", True), home.data / "capsules/agent-probe")
        rows = home.data / "components.json"
        manifest = json.loads(rows.read_text())
        manifest["external"]["agent-probe"] = {"install_path": "capsules/agent-probe", "platforms": {"*": {}}}
        people = json.loads((ROOT / "components.json").read_text())["external"]["people"]
        manifest["external"]["people"] = people
        shutil.copytree(ROOT / "capsules/people", home.data / "capsules/people",
                        ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
        rows.write_text(json.dumps(manifest, sort_keys=True) + "\n")

    def sign_release():
        signer, helper = script("holder-canary-fixture"), script("release-fixture-records")
        prepare = signer.prepare_installed_components

        def with_program(data, **options):
            # The publisher's key exists only while the release is signed.
            home.run("sign", data / "capsules/agent-probe", "--key", data / ".ci-publisher.key")
            prepare(data, **options)
        signer.prepare_installed_components = with_program
        pinned = helper.stage_bundle_helper(Path(os.environ["V3_BIN"]) / "bundle-cid", parent=Path(os.environ["V3_SAFE"]))
        signer.sign_install(home.folder, home.data, home.elastos, lambda _home: home.env,
                            freeze_installed=True, bundle_cid_bin=pinned)
    home.sign_release = sign_release
    return home.install(add_program)


# -- what Home says ---------------------------------------------------------------------------------
def who(said):
    found = re.search(r'principal=([^\s"]+) identity=([^\s"]+) device=([^\s"]+)', said)
    assert found, f"the program did not say who it is: {one_line(said)}"
    return dict(zip(("principal", "identity", "device"), found.groups()))


def in_token(token):
    """What Home signed into a launch token."""
    envelope = json.loads(base64.urlsafe_b64decode(token + "=="))
    return json.loads(base64.urlsafe_b64decode(envelope["payload_b64"] + "=="))


def identities(home):
    """This computer's identity, and the owner's as the People app shows it."""
    computer = re.search(DID, home.run("identity", "show"))
    assert computer, "the Home shows no identity of its own"
    person = home.app("/api/apps/people/summary", token=home.open_app("people")).json.get("profile_id")
    assert person != computer.group(0), "the owner's identity is the computer's"
    return computer.group(0), person or "the owner's own"


def approve_until(home, sign, what, seconds=300):
    """Answer the agent's requests in the Inbox, as the owner, until sign() gives something."""
    deadline, inbox, done = time.monotonic() + seconds, home.open_app("inbox"), set()
    while time.monotonic() < deadline:
        found = sign()
        if found:
            return found
        summary = home.app("/api/apps/inbox/summary", token=inbox).text
        for action in set(re.findall(r'"(capability-approve-request:agent:[^"]+)"', summary)) - done:
            answer = home.app("/api/apps/inbox/actions", {"action_id": action}, token=inbox)
            assert answer.status == 200, f"the owner's yes was not taken: {answer}"
            done.add(action)
        time.sleep(0.3)
    raise NoResult(f"{what} never came; {len(done)} requests approved; {home.last_log()}")


def start_agent(home, agent):
    """As a person does: System opened from Home, Start, the passkey."""
    system = home.open_app("system")
    proof = home.step_up("agent.start", {"agent_id": agent}, app_token=system)
    return home.app(f"{AGENTS}/launch", {"agent_id": agent, "step_up_token": proof}, token=system)


def person_half(home, done, computer, person, look):
    """The person's identity, from sign-in to the app that they open."""
    look("People shows the owner their own identity", re.sub(DID, "shown", person), "shown")
    look("sign-in answers with the person's identity", done.get("principal_did"), person)
    look("Home's signed launch token carries it", in_token(home.token).get("principal_did"), person)
    accepted, cid = home.install_app(build(home, "person-probe", False), "person-probe")
    assert accepted, f"the app was refused: {cid}"
    launched = home.launch(cid)
    assert launched.status == 200, f"the app does not start: {launched}"
    told = who(json.dumps(home.frame(launched.json["id"], "principal=")))
    look("an app learns which account opened it", told["principal"], home.principal)
    look("an app learns the person's identity", told["identity"], person)
    look("an app learns this computer's identity", told["device"], computer)


def agent_half(home, computer, person, look):
    """The agent's identity, from the owner's choice to a signed plan, and what Home refuses."""
    records = home.data / RECORDS
    answer = home.app(AGENTS)
    assert answer.status == 409 and answer.text == OFF, f"agents are not off in a new Home: {answer}"
    answer = home.app(f"{AGENTS}/enable", {})
    assert answer.status == 200, f"the owner cannot turn agents on: {answer}"
    made = home.app(f"{AGENTS}/create", {"display_name": "Scout", "agent_host": "agent-probe", "request_id": "path-6"})
    assert made.status == 200, f"the owner cannot make an agent: {made}"
    agent, did = made.json["agent_id"], made.json.get("agent_did") or "none"
    assert re.fullmatch(DID, did) and did not in (computer, person), f"the agent has no identity of its own: {did}"
    older = records.read_bytes()
    assert b"signing_seed" not in b"".join(
        path.read_bytes() for path in (home.data / "UsersAI").rglob("*") if path.is_file()), "the key is readable"
    answer = home.app(f"{AGENTS}/activate", {"agent_id": agent, "active": True})
    assert answer.status == 200, f"the owner cannot turn the agent on: {answer}"

    started = start_agent(home, agent)
    assert started.status == 200, f"the agent does not start: {started}"
    actions = home.data / "inspect-actions"
    kept = approve_until(home, lambda: next(iter(actions.glob("*.json")), None), "the agent's plan")
    record = json.loads(kept.read_text())
    signed = signed_by(record["agent_envelope"], did, "elastos.agent.plan.v1")
    assert (signed["owner_id"], signed["requester_id"], signed["session_id"], signed["plan"]["steps"]) == \
        (home.principal, agent, started.json["session_id"], [record["request"]]), f"another plan was signed: {signed}"
    told = who(bytes(record["request"]["request"]["content"]).decode())
    look("an agent's program learns which agent it is", told["principal"], agent)
    look("an agent's program learns the agent's identity", told["identity"], did)
    look("an agent's program learns this computer's identity", told["device"], computer)

    # Someone puts an older list of agents back, or takes it away: Home refuses until the right one returns.
    newest = records.read_bytes()
    assert newest != older, "turning the agent on did not change its record"
    for what, content in (("an older record", older), ("no record", None)):
        records.unlink()
        if content is not None:
            records.write_bytes(content)
            records.chmod(0o600)
        for answer in (home.app(AGENTS), home.app(f"{AGENTS}/enable", {})):
            assert answer.status == 409 and answer.text == CHANGED, f"Home goes on with {what} of its agents: {answer}"
    records.write_bytes(newest)
    records.chmod(0o600)
    listed = home.app(AGENTS)
    assert listed.status == 200, f"Home refuses its own newest record: {listed}"

    answer = home.app(f"{AGENTS}/retire", {"agent_id": agent})
    assert answer.status == 200, f"the owner cannot retire the agent: {answer}"
    begun = home.send("/api/auth/passkey-step-up/begin", {
        "schema": "elastos.auth.passkey-step-up.begin.request/v1", "app_token": home.open_app("system"),
        "operation": "agent.start", "request": {"agent_id": agent}})
    answer = begun if begun.status != 200 else start_agent(home, agent)
    assert answer.status != 200, "a retired agent starts"


with Case("ID-1") as case:
    with case.check("ID-1") as proven:
        wrong, home = [], case.home()

        def look(what, seen, want):
            """Note every link before judging, so that one run shows all that is missing."""
            print(f"LOOK {'ok  ' if seen == want else 'NOT '} {what}: {seen} (expected {want})", file=sys.stderr, flush=True)
            if seen != want:
                wrong.append((what, seen))
        install(home).start()
        done = home.enrol()
        computer, person = identities(home)
        person_half(home, done, computer, person, look)
        agent_half(home, computer, person, look)
        swapped = [what for what, seen in wrong if re.fullmatch(DID, str(seen))]
        assert not swapped, f"Home gives another identity in its place: {'; '.join(swapped)}"
        if wrong:
            raise NotConnected("; ".join(what for what, _ in wrong) + ": not yet")
        proven("the owner and an agent each have an identity of their own, apart from the computer's: sign-in, the "
               "app's launch and its program carry the owner's, the agent signs its plan with its own, and an older "
               "or missing agent record and a retired agent are refused")
