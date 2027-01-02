"""Path 6: a person and an agent each have an identity of their own (ID-1).

The Home runs `elastos gateway`, so the person's app runs in Home's second process. One small program is built
twice: as an app that the owner opens, and as an agent's program. Each says who Home tells it that it is.
An app learns the person's public identity only after the person allows it, and forgets it when they take it back.
Agents are off in a new Home. The owner turns them on, makes one and starts it with the passkey.
At the end the person's Recovery Kit is stolen: they exchange their identity key and stay the same person for their
contact, who was away meanwhile. An agent's key is exchanged the same way.
"""
import copy
import base64
import hashlib
import http.cookiejar
import json
import os
import re
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import people_app
import v3home
from app_interfaces import CORE_AND_SCREEN
from on_disk import Disk, below
from two_homes import DIRECT, fixed_address, fixed_home, join_homes
from v3home import ROOT, Case, NoResult, NotConnected, Passkey, edit_manifest, one_line, script

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "library", "chat-room")))  # people keep their files in Library
KIT_PASSWORD = "a password only for the kit"  # the release note tells people to give the Recovery Kit one
AGENTS, SUBMIT = "/api/apps/system/agents", "elastos://inspect/submit_agent_plan"
PERSON, DOCUMENTS = "localhost://people/self/identity", "localhost://Users/self/Documents"
PICTURES = "localhost://Users/self/Pictures/*"  # what the app may be given files from
NOT_OFFERED = "not-offered"
SHARED = "everyones-app"  # the app that is in this Home's release, so that every person here can open it
RECORDS = "ElastOS/System/Auth/agent-records.json"
IDENTITY_KEY, CHAT = "/api/apps/system/identity-key", "/api/apps/chat-room/direct"
OFF = "agents are not turned on for this Home"
CHANGED = "agents are unavailable: the agent file does not match this Home's signed record"
DID = r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}"

PROGRAM = CORE_AND_SCREEN + '''use elastos::core::handles::Grant;
use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Button, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Input};
struct Capsule;
fn who() -> String {
    let me = elastos::core::identity::context();
    let none = || "none".to_string();
    format!("principal={} identity={} device={} end", me.principal.unwrap_or_else(none),
        IDENTITY, me.device.unwrap_or_else(none))
}
async fn show(when: &str) -> Result<(), BusError> {
    let mut page = vec![Block::Paragraph(vec![Span::Plain(format!("{when} {}", who()))])];
    if PICKS {
        page.push(Block::FilePickerIntent(Button {
            action: "choose".to_string(), label: vec![Span::Plain("Choose a file".to_string())], grant: None }));
    }
    elastos::ui::ui::present(page).await.map(|_| ())
}
async fn picked(file: Grant) -> String {
    match elastos::core::providers::invoke(InvokeRequest {
        on: &file, resource: "elastos://picker/selection".to_string(), operation: "read".to_string(),
        params: br#"{"max_bytes":100}"#.to_vec(),
    }, None).await {
        Err(error) => format!("{error:?}"),
        Ok((_, body, trailer)) => {
            let body = body.collect().await;
            match trailer.await {
                Err(error) => format!("{error:?}"),
                Ok(()) => String::from_utf8_lossy(&body).to_string(),
            }
        }
    }
}
async fn received() -> String {
    let asked = elastos::core::handles::request(
        "DOCUMENTS".to_string(), vec!["read".to_string()], "list your documents".to_string()).await;
    let mut all = format!("{:?} {asked:?}", elastos::core::identity::context());
    if let Ok(grant) = asked {
        match elastos::core::providers::invoke(InvokeRequest {
            on: &grant, resource: "DOCUMENTS".to_string(), operation: "list".to_string(),
            params: br#"{"path":"DOCUMENTS"}"#.to_vec(),
        }, None).await {
            Err(error) => all += &format!(" {error:?}"),
            Ok((status, body, trailer)) => {
                let body = body.collect().await;
                all += &format!(" {status:?} {:?} {:?}", String::from_utf8_lossy(&body), trailer.await);
            }
        }
    }
    all
}
async fn ask(name: &str, action: &str) -> Result<Grant, BusError> {
    elastos::core::handles::request(
        name.to_string(), vec![action.to_string()], "say who I am".to_string()).await
}
async fn submit(said: &str) -> Result<(), BusError> {
    let content: Vec<String> = said.bytes().map(|byte| byte.to_string()).collect();
    let grant = ask("SUBMIT", "write").await?;
    let plan = format!(r#"{{"steps":[{{"scheme":"localhost","operation":"write","request":{{"path":"localhost://UsersAI/self/Documents/who.txt","content":[{}]}}}}]}}"#, content.join(","));
    let (_, body, trailer) = elastos::core::providers::invoke(InvokeRequest {
        on: &grant, resource: "SUBMIT".to_string(), operation: "submit_agent_plan".to_string(), params: plan.into_bytes(),
    }, None).await?;
    body.collect().await;
    trailer.await
}
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        if AGENT {
            let person = ask("PERSON", "read").await.is_ok();
            submit(&format!("{} person={}", who(), if person { "given" } else { "refused" })).await?;
        } else {
            let all: Vec<char> = received().await.chars().collect();
            let mut text = vec![Span::Plain(format!("before {}", who()))];
            text.extend(all.chunks(240).take(60).map(|part| Span::Plain(part.iter().collect())));
            elastos::ui::ui::present(vec![Block::Paragraph(text)]).await?;
            let allowed = ask("PERSON", "read").await.is_ok();
            show(if allowed { "allowed" } else { "refused" }).await?;
        }
        while let Some(event) = events.next().await {
            match event {
                Event::GrantRevoked(_) => show("withdrawn").await?,
                Event::Input(Input { deed: Deed::FilePicked(file), .. }) => show(&format!("picked [{}]", picked(file).await)).await?,
                Event::StopRequested => break,
                _ => {}
            }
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


def signature(seed, message):
    """An Ed25519 signature, and the public key of that seed."""
    wide = hashlib.sha512(seed).digest()
    secret = int.from_bytes(wide[:32], "little") & (2**254 - 8) | 2**254
    base = point((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))

    def packed(number):
        x, y = times(base, number)
        return (y | (x & 1) << 255).to_bytes(32, "little")

    def scalar(*parts):
        return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little") % Q
    public, once = packed(secret), scalar(wide[32:], message)
    start = packed(once)
    return start + ((once + scalar(start, public, message) * secret) % Q).to_bytes(32, "little"), public


def to_sign(content, domain):
    return hashlib.sha256(b"elastos.sig.v1\0" + domain.encode() + b"\0" + len(content).to_bytes(4, "big") + content).digest()


def signed_by(envelope, did, domain):
    """The signed content, when `did` signed this envelope for this purpose."""
    assert envelope["signer_did"] == did, f"signed by {envelope['signer_did']}, not by {did}"
    content = base64.urlsafe_b64decode(envelope["payload_b64"] + "==")
    only, = envelope["signatures"]
    raw, key = bytes.fromhex(only["sig"]), public_key(did)
    told = to_sign(content, domain)
    scalar, half = int.from_bytes(raw[32:], "little"), int.from_bytes(hashlib.sha512(raw[:32] + key + told).digest(), "little")
    base = point((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))
    good = scalar < Q and times(base, scalar) == add(point(raw[:32]), times(point(key), half % Q))
    assert good, "the signature is wrong"
    return json.loads(content)


def signed_anew(envelope, content, domain):
    """This content in an envelope of the same shape, signed well with a key that belongs to nobody here."""
    raw = json.dumps(content).encode()
    sig, public = signature(b"\7" * 32, to_sign(raw, domain))
    number, name = int.from_bytes(b"\xed\x01" + public, "big"), ""
    while number:
        number, digit = divmod(number, 58)
        name = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"[digit] + name
    kid = base64.urlsafe_b64encode(b"\x12\x20" + hashlib.sha256(public).digest()).decode().rstrip("=")
    return dict(envelope, payload_b64=base64.urlsafe_b64encode(raw).decode().rstrip("="),
                signer_did=f"did:key:z{name}", signatures=[dict(envelope["signatures"][0], sig=sig.hex(), kid=kid)])


# -- what is installed ------------------------------------------------------------------------------
def build(home, name, agent):
    """The program above, built with the installed `elastos`: its bundle folder."""
    home.run("capsule", "init", name)
    project = home.folder / name
    # KIT-1 brings the interface's field for the identity. Without it the program can only say that it is not there.
    offered = "principal-did" in (project / "wit/core-0.1/package.wit").read_text()
    code = PROGRAM.replace("IDENTITY", "me.principal_did.unwrap_or_else(none)" if offered else f'"{NOT_OFFERED}"')
    code = code.replace("DOCUMENTS", DOCUMENTS).replace("SUBMIT", SUBMIT).replace("PERSON", PERSON).replace("AGENT", str(agent).lower())
    code = code.replace("PICKS", str(not agent).lower())
    (project / "src/lib.rs").write_text(code)
    if agent:
        edit_manifest(project, agent={"kind": "agent"}, asks=[
            {"resource": SUBMIT, "actions": ["write"]},
            {"resource": PERSON, "actions": ["read"]},
            {"resource": "localhost://UsersAI/self/Documents/*", "actions": ["write"]}])
    else:
        edit_manifest(project, asks=[{"resource": name, "actions": ["read"]} for name in (PERSON, PICTURES)])
    home.build_app(project)
    return project / "dist/bundle"


def install(home, more=None):
    """A Home whose signed release holds one more package, the agent's program, signed by the same publisher.

    `more(home, manifest)` adds what else a test needs."""
    def add_program(home):
        shutil.copytree(build(home, "agent-probe", True), home.data / "capsules/agent-probe")
        rows = home.data / "components.json"
        manifest = json.loads(rows.read_text())
        manifest["external"]["agent-probe"] = {"install_path": "capsules/agent-probe", "platforms": {"*": {}}}
        shutil.copytree(build(home, SHARED, False), home.data / "capsules" / SHARED)
        manifest["external"][SHARED] = {"install_path": f"capsules/{SHARED}", "platforms": {home.platform_key(): {}}}
        if more:
            more(home, manifest)
        rows.write_text(json.dumps(manifest, sort_keys=True) + "\n")
        people_app.lay_out(home)
        fixed_address(home)

    def sign_release():
        signer, helper = script("holder-canary-fixture"), script("release-fixture-records")
        prepare = signer.prepare_installed_components

        def with_program(data, **options):
            # The publisher's key exists only while the release is signed.
            home.run("sign", data / "capsules/agent-probe", "--key", data / ".ci-publisher.key")
            shutil.copy(data / ".ci-publisher.key", home.folder / "release.key")
            prepare(data, **options)
        signer.prepare_installed_components = with_program
        pinned = helper.stage_bundle_helper(Path(os.environ["V3_BIN"]) / "bundle-cid", parent=Path(os.environ["V3_SAFE"]))
        signer.sign_install(home.folder, home.data, home.elastos, lambda _home: home.env,
                            freeze_installed=True, bundle_cid_bin=pinned)
    home.sign_release = sign_release
    home.install(add_program)
    people_app.record(home)
    # Home records the exact bytes it downloads. This Home has no place to download from, so it is given the same
    # folder as a bundle that the release's key signed.
    folder, key, note = home.data / "capsules" / SHARED, home.folder / "release.key", home.folder / "shared.sig.json"
    cid = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], check=True,
                         capture_output=True, text=True).stdout.strip()
    signed = json.loads(home.run("sign-payload", "--domain", "elastos.capsule.bundle.v1", "--key", key,
                                 stdin=cid.encode()))
    note.write_text(json.dumps({"schema": "elastos.capsule.bundle-signature/v1", "cid": cid, **signed}))
    key.unlink()
    accepted, why = home.stage(folder, note)
    assert accepted, f"the shared app was refused: {why}"
    return home


# -- what Home says ---------------------------------------------------------------------------------
def holds(received, did):
    """Whether this identity is anywhere in what an app received, as it is or inside something encoded."""
    texts = [received.encode()]
    for run in re.findall(r"[A-Za-z0-9+/_-]{16,}", received):
        run = run.replace("-", "+").replace("_", "/")
        for start in range(4):
            part = run[start:]
            texts.append(base64.b64decode(part[:len(part) // 4 * 4]))
        if re.fullmatch(r"[0-9a-fA-F]+", run):
            texts.append(bytes.fromhex(run[:len(run) // 2 * 2]))
    return any(did.encode() in text or public_key(did) in text for text in texts)


def who(said):
    found = re.search(r"principal=(\S+) identity=(\S+) device=(\S+) end", said)
    assert found, f"the program did not say who it is: {one_line(said)}"
    return dict(zip(("principal", "identity", "device"), found.groups()))


def in_token(token):
    """What Home signed into a launch token."""
    envelope = json.loads(base64.urlsafe_b64decode(token + "=="))
    return json.loads(base64.urlsafe_b64decode(envelope["payload_b64"] + "=="))


def computer_of(home):
    """This computer's identity."""
    shown = re.search(DID, home.run("identity", "show"))
    assert shown, "the Home shows no identity of its own"
    return shown.group(0)


def person_of(home):
    """The identity that People shows the signed-in person."""
    person = people_app.People(home).own_id()
    assert re.fullmatch(DID, person), f"People does not show the person their identity: {person}"
    return person


def attached(home, scope="shell"):
    """Ask the process that runs the apps, as Home's own shell does, or as a "client": a program that somebody runs
    beside Home. The answer is (status, JSON or text)."""
    coords = json.loads((home.data / "home-runtime-coords.json").read_text())

    def call(path, method="GET", body=None, **headers):
        sent = {"Content-Type": "application/json", **{name.replace("_", "-"): value for name, value in headers.items()}}
        request = urllib.request.Request(coords["api_url"] + path, method=method, headers=sent,
                                         data=None if body is None else json.dumps(body).encode())
        try:
            answer = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60)
        except urllib.error.HTTPError as error:
            answer = error
        with answer:
            raw = answer.read()
        try:
            return answer.status, json.loads(raw)
        except ValueError:
            return answer.status, raw.decode(errors="replace")
    status, session = call("/api/auth/attach", "POST", {"secret": coords["attach_secret"], "scope": scope})
    assert status == 200, f"the process that runs the apps lets nobody in: {status} {session}"
    return lambda path, method="GET", body=None, **headers: call(
        path, method, body, Authorization=f"Bearer {session['token']}", **headers)


def runtime(home, path, method="GET", body=None):
    status, answer = attached(home)(path, method, body)
    assert status == 200, f"{method} {path} answered {status}: {answer}"
    return answer


def live_grants(home):
    return runtime(home, "/api/capability/list?scope=all_sessions_live")["capabilities"]


def bare_grant(home, session, resource):
    """A good grant to read this resource, as it is: every field right, and signed with the key that signs this Home's
    grants. Home gives nobody such a thing; the test makes it from the files of the Home."""
    child, = {path.parent for path in home.data.glob("managed-runtimes/home/**/signing_key")}
    seed, epoch = (child / "signing_key").read_bytes(), child / "capability_store/epoch"
    epoch = int(epoch.read_text()) if epoch.exists() else 0
    _, issuer = signature(seed, b"")
    long = lambda value: value.to_bytes(8, "little")
    text = lambda value: long(len(value.encode())) + value.encode()
    name, issued = os.urandom(16), long(int(time.time())) + long(1)
    head = b"\2" + name + text(session)
    limits = long(epoch) + b"\0\0\0"  # nobody else may use it, no class of data, no number of uses
    told = hashlib.sha256(head + b"\0" + issuer + text(resource) + b"\0" + limits + issued + b"\0").digest()
    signed, _ = signature(seed, told)
    return base64.b64encode(head + issuer + text(resource) + bytes(4) + limits + issued + b"\0"
                            + text(base64.b64encode(signed).decode()) + b"\0").decode()


def bare_grant_answers(home):
    """What a program beside Home gets when it reads with the id of its grant, and with the same right as it is."""
    program, resource = attached(home, "client"), "localhost://MyWebSite/path-6.txt"
    session = program("/api/session")[1]["session_id"]
    status, asked = program("/api/capability/request", "POST", {"resource": resource, "action": "read", "reason": "path 6"})
    assert status == 200 and asked.get("request_id"), f"the program cannot ask: {status} {asked}"
    runtime(home, "/api/capability/grant", "POST", {"request_id": asked["request_id"], "duration": "session"})
    held = program(f"/api/capability/request/{asked['request_id']}")[1]["token"]
    return [program("/api/localhost/MyWebSite/path-6.txt", X_Capability_Token=grant)[0]
            for grant in (held, bare_grant(home, session, resource))]


def pick(person, app, words):
    """The person chooses one of their files for this app: what the app read, and whose the grant for it is."""
    root = person.ok("/api/apps/home/summary")["browser_state"]["localhost_root"]
    kept = person.app("/api/provider/object/write", {"uri": f"{root}/Pictures/path-6.txt", "data": base64.b64encode(
        words.encode()).decode()}, token=person.open_app("library"))
    assert kept.status == 200 and kept.json.get("status") == "ok", f"the person cannot save a file: {kept}"
    chosen = person.post("/api/apps/home/frame/picker", {
        "app": app, "action": "choose", "revision": person.frame(app)["revision"],
        "choice": {"kind": "selected", "uri": "Pictures/path-6.txt"}})
    assert chosen.status == 200, f"the person cannot choose their file: {chosen}"
    screen = person.frame(app, "picked [")
    text = "".join(span["text"] for node in screen["nodes"] for span in node.get("spans", ()))
    return re.search(r"picked \[(.*?)\] principal=", text).group(1), [
        row.get("principal_did") for row in live_grants(person)
        if row["session_id"] == app and row["resource"].endswith("/Pictures/path-6.txt")]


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


def asked_for(person):
    """The Inbox of this person, when an app asks something there."""
    summary = person.app("/api/apps/inbox/summary", token=person.open_app("inbox"))
    assert summary.status == 200, f"the person cannot read their Inbox: {summary}"
    return re.search(r'"capability-approve-request:([^"]+)"', summary.text) and summary.text


def answer_probe(person, app, name, answer, owner=None):
    """Read what the app says before the person answers it, give the answer, read what it says after:
    (before, after, the request's id). With an `owner`, somebody else must not see or answer the request."""
    inbox, asked = person.open_app("inbox"), None

    def shown():
        # What the app asks before it asks who the person is, the person allows.
        first = asked_for(person)
        if first and "your public identity" not in first:
            allowed = re.search(r'"(capability-approve-request:[^"]+)"', first).group(1)
            given = person.app("/api/apps/inbox/actions", {"action_id": allowed}, token=inbox)
            assert given.status == 200, f"the person's yes to the app's first request was not taken: {given}"
        return "before principal=" in person.get(f"/api/apps/home/frame?app={app}").text
    if answer:
        assert person.until(shown, 120), f"the app never came to its question: {one_line(person.frame(app))}"
    screen = person.frame(app, "before principal=" if answer else "refused principal=")
    before = who(json.dumps(screen))
    before["received"] = "".join(span["text"] for node in screen["nodes"] for span in node.get("spans", ()))
    if answer:
        if not person.until(lambda: asked_for(person), 120):
            raise NoResult(f"the person was never asked; the app shows {one_line(person.frame(app))}")
        text = asked_for(person)
        assert "wants to know your public identity" in text, f"the card does not say what is asked: {one_line(text)}"
        assert json.dumps(json.dumps(name))[1:-1] in text, f"the card does not name the app: {one_line(text)}"
        asked = re.search(r'"capability-approve-request:([^"]+)"', text).group(1)
        action = {"action_id": f"capability-{answer}-request:{asked}"}
        if owner:
            assert not asked_for(owner), "the owner sees what another person's app asks that person"
            taken = owner.app("/api/apps/inbox/actions", action, token=owner.open_app("inbox"))
            assert taken.status == 403, f"the owner answered for another person: {taken}"
        done = person.app("/api/apps/inbox/actions", action, token=inbox)
        assert done.status == 200, f"the person's answer was not taken: {done}"
    after = "allowed" if answer == "approve" else "refused"
    return before, who(json.dumps(person.frame(app, f"{after} principal="))), asked


def open_probe(home, bundle, name, answer, **changes):
    """The owner adds a copy of the app, opens it and answers it: (app id, what it said before, after, the request)."""
    folder = home.folder / name / "copy"
    shutil.copytree(bundle, folder)
    edit_manifest(folder, name=name, **changes)
    accepted, cid = home.install_app(folder, name)
    assert accepted, f"the app was refused: {cid}"
    launched = home.launch(cid)
    assert launched.status == 200, f"the app does not start: {launched}"
    app = launched.json["id"]
    return app, *answer_probe(home, app, name, answer)


def enrol_to_recover(home):
    """Sign in as somebody who brings a Recovery Kit: with a passkey, and without a Profile."""
    intent, home.passkey = {"purpose": "recover"}, Passkey(home.folder / "passkey-recover.pem")
    begin = home.ok("/api/auth/passkey/register/begin", {"intent": intent})
    done = home.ok("/api/auth/passkey/register/complete", {
        "ceremony_id": begin["ceremony_id"], "intent": intent,
        "response": home.passkey.create(begin["options"]["publicKey"], home.origin)})
    home.token, home.system_token, home.principal = done["home_token"], done["system_token"], done["principal_id"]
    return done


def of_path_9():
    """How two people become contacts in the test of path 9, without its journeys."""
    text = Path(__file__).with_name("path-09-messages-and-web.py").read_text().split("\nwith Case(")[0]
    names = {"__name__": "path_9"}
    exec(compile(text, "path-09-messages-and-web.py", "exec"), names)
    return names


def what_they_have(home):
    """The networks and the address of the person's Wallet account, which Home makes when there is none, and whom they have
    as contacts. As in 2.1, the account that a new owner gets has one address on two networks."""
    account = home.app("/api/apps/system/wallet/managed", {"chain_namespace": "eip155:20"})
    assert account.status == 200, f"the person's Wallet account does not open: {account}"
    return sorted((row["chain_namespace"], row["address"]) for row in account.json["accounts"]), [
        (row["display_name"], row["contact_id"]) for row in of_path_9()["contacts_of"](home)]


def person_half(case, home, done, bundle, look):
    """The person's identity, from sign-in to the app that they open."""
    computer, person = computer_of(home), person_of(home)
    look("the person's identity is not the computer's", person != computer, True)
    look("sign-in answers with the person's identity", done.get("principal_did"), person)
    look("Home's signed launch token carries it", in_token(home.token).get("principal_did"), person)
    again = home.ok("/api/auth/sessions/refresh", {})
    home.token, home.system_token = again["home_token"], again["system_token"]
    look("after the sign-in is refreshed it is the same", (again.get("principal_did"),
                                                           in_token(home.token).get("principal_did")), (person, person))

    # Allowed, then taken back.
    app, before, after, asked = open_probe(home, bundle, "asks", "approve", asks=[
        {"resource": name, "actions": ["read"]} for name in (PERSON, DOCUMENTS, PICTURES)])
    look("an app learns which account opened it", before["principal"], home.principal)
    look("an app learns this computer's identity", before["device"], computer)
    look("before the person says yes, an app does not learn who they are", before["identity"], "none", of_identity=True)
    assert holds(base64.b64encode(b"." + person.encode()).decode(), person), "this test cannot find an identity"
    assert "Grant {" in before["received"] and computer in before["received"], \
        f"this test does not see what the app received: {one_line(before['received'])}"
    look("nor is it in anything else that the app received by then", holds(before["received"], person), False)
    look("after the person says yes, it does", after["identity"], person, of_identity=True)
    held = live_grants(home)
    look("the approval belongs to that person", [row.get("principal_did") for row in held
                                                 if row["request_id"] == asked], [person])
    runtime(home, f"/api/capability/{asked}", "DELETE")
    look("once it is taken back, the app no longer learns it",
         who(json.dumps(home.frame(app, "withdrawn principal=")))["identity"], "none", of_identity=True)
    look("a file that the person picks is read, and the grant for it is theirs",
         pick(home, app, "the owner's words"), ("the owner's words", [person]))

    # A no, and an app whose manifest never asked.
    _, _, after, _ = open_probe(home, bundle, "gets-no", "deny")
    look("after a no, an app does not learn it", after["identity"], "none", of_identity=True)
    _, _, after, _ = open_probe(home, bundle, "never-asks", None, asks=None)
    look("an app that did not declare it cannot ask", after["identity"], "none", of_identity=True)

    # Another person on the same Home is somebody else.
    home.allow_guests()
    guest = copy.copy(home)
    guest.jar, guest.token = http.cookiejar.CookieJar(), ""
    joined = guest.enrol("Guest")
    guest.binding, other_person = joined["proof_binding_id"], joined.get("principal_did")
    look("another person has another identity", other_person in (None, person, computer), False)
    opened = guest.ok("/api/apps/home/launch", {"target": SHARED, "query": {"home_origin": guest.origin}})
    assert opened.get("capsule_id"), f"a guest cannot open an app of this Home: {one_line(opened)}"
    before, after, _ = answer_probe(guest, opened["capsule_id"], SHARED, "approve", owner=home)
    look("their app learns their account", before["principal"], guest.principal)
    look("before they say yes, it does not learn who they are", before["identity"], "none", of_identity=True)
    look("after they say yes, it learns them, not the owner", after["identity"], other_person, of_identity=True)
    look("a file that they pick is theirs too", pick(guest, opened["capsule_id"], "the guest's words"),
         ("the guest's words", [other_person]))
    look("beside Home, the id of a grant is taken, and the same right as a bare grant is not",
         [status in (200, 404) or status for status in bare_grant_answers(home)], [True, 403])

    # The same person on another Home.
    system = home.open_app("system")
    status = home.app("/api/auth/recovery/status", token=system)
    assert status.status == 200, f"System does not say how this person can recover: {status}"
    kit = {"principal_id": status.json["principal_id"], "localhost_root": status.json["localhost_root"]}
    theirs = what_they_have(home)
    assert len({address for _, address in theirs[0]}) == len(theirs[1]) == 1, f"the person has no Wallet account or no contact to bring: {theirs}"
    wanted = dict(kit, label="Recovery Kit", download_password=KIT_PASSWORD)
    proof = home.step_up("auth.full-recovery-bundle.export", wanted, app_token=system)
    saved = home.app("/api/auth/recovery/full-export", dict(
        wanted, schema="elastos.full-recovery-bundle.export.request/v1", step_up_token=proof), token=system)
    assert saved.status == 200, f"the person cannot save their Recovery Kit: {saved.status}"
    look("a kit with a password can only be read with it",
         (saved.json["schema"], "wallet_recovery_keys" in saved.text, person in saved.text),
         ("elastos.full-recovery-bundle.package/v1", False, False))
    other = case.home("other").install()
    shutil.copy(home.data / "collaboration-network-v1.json", other.data)  # every Home of a release has the same community
    other.start(env=DIRECT)
    signed_in = enrol_to_recover(other)
    look("before they have a Profile there, they have no identity",
         (signed_in.get("principal_did"), in_token(other.token).get("principal_did")), (None, None))
    _, _, told, _ = open_probe(other, bundle, "no-profile", None)
    look("and an app is not given another one in its place", told["identity"], "none", of_identity=True)
    # Home's page asks for the passphrase before it brings a Recovery Kit back.
    assert other.set_passphrase(), "the other Home had its keys already"
    look("the passphrase alone gives them no identity either", in_token(other.token).get("principal_did"), None)
    system = other.open_app("system")
    here = other.app("/api/auth/recovery/status", token=system)
    assert here.status == 200, f"System does not say who recovers here: {here}"
    wrong, moved = (other.import_kit({
        "principal_id": here.json["principal_id"],
        "localhost_root": here.json["localhost_root"], "reassign_to_current_principal": True,
        "package": saved.json, "password": password}, token=system) for password in ("not this password", KIT_PASSWORD))
    look("with a wrong password the kit brings nothing", (400 <= wrong.status < 500, "home_token" in wrong.text), (True, False))
    assert moved.status == 200, f"the Recovery Kit is refused on another Home: {moved}"
    other.token, other.system_token, other.principal = (moved.json[key] for key in (
        "home_token", "system_token", "principal_id"))
    device = computer_of(other)
    look("the other Home is another computer", device != computer, True)
    look("the same person has the same identity there", in_token(other.token).get("principal_did"), person)
    look("and the same Wallet account and contact", what_they_have(other), theirs)
    _, before, after, _ = open_probe(other, bundle, "asks", "approve")
    look("before they say yes, an app there does not learn who they are", before["identity"], "none", of_identity=True)
    look("after they say yes, it learns the same person", after["identity"], person, of_identity=True)
    look("and the other computer's identity", after["device"], device)
    none_yet = other.app(f"{AGENTS}/apps")

    # Their Profile is damaged there. Home and System still open, so that they can bring it back.
    records = list((other.data / "Users").rglob("profile-authority.json"))
    assert records, "the other Home has no Profile to damage"
    for record in records:
        record.write_bytes(b"not a Profile")
    opened = other.ok("/api/apps/home/launch", {"target": "system"})
    token = v3home.token_of(opened)
    look("with a damaged Profile, Home and System still open",
         (other.get("/api/apps/home/summary").status, opened.get("launch_status") == "failed",
          other.app("/api/auth/recovery/status", token=token).status), (200, False, 200))
    other.stop()
    return computer, person, none_yet, guest, dict(kit, package=saved.json, password=KIT_PASSWORD)


# -- a stolen key -----------------------------------------------------------------------------------
def conversation(person):
    """The person's only conversation with somebody, as Chat lists it, and the token of Chat that listed it."""
    chat = person.open_app("chat-room")
    listed = person.app(f"{CHAT}/conversations", token=chat)
    assert listed.status == 200 and len(listed.json["conversations"]) == 1, f"Chat lists no conversation: {listed}"
    return chat, listed.json["conversations"][0]


def say(person, words):
    """What sending answers. A contact who is away gets it later."""
    chat, place = conversation(person)
    return person.app(f"{CHAT}/messages/send", {"request_id": "path-6-" + os.urandom(8).hex(), "text": words,
                                                "conversation_id": place["conversation_id"]}, token=chat)


def heard(person):
    chat, place = conversation(person)
    told = person.app(f"{CHAT}/conversations/{urllib.parse.quote(place['conversation_id'], safe='')}/messages", token=chat)
    assert told.status == 200, f"Chat does not show the messages: {told}"
    return [row["text"] for row in told.json["messages"] if row["direction"] == "incoming"]


def renewal_file(home, system, after_exchange):
    made = home.app(f"{IDENTITY_KEY}/file", {"after_exchange": after_exchange}, token=system)
    assert made.status == 200, f"Home makes no renewal file: {made}"
    return made.json["file"]


def digest(file):
    return hashlib.sha256(file.encode()).hexdigest()


def keep_renewal_file(home, friend, look):
    """The person makes a renewal file while nothing is wrong, and their contact's Home hears of it. The file, and
    whom the contact's Home knows them as."""
    system = home.open_app("system")
    file = renewal_file(home, system, False)
    look("a renewal file counts only once the person gave it back",
         home.app(IDENTITY_KEY, token=system).json["renewal_file_kept"], False)
    proof = home.step_up("system.identity_key.keep_file", {"file": digest(file)}, app_token=system)
    kept = home.app(f"{IDENTITY_KEY}/keep", {"file": file, "step_up_token": proof}, token=system)
    assert kept.status == 200 and kept.json["renewal_file_kept"], f"Home does not take the renewal file: {kept}"
    secret = json.loads(file)["renewal_secret_hex"].encode()
    look("Home keeps nothing of the renewal file", [name for name, content in Disk(home.data).files()
                                                    if content and secret in content], [])
    if not friend.until(lambda: any(path.name == "identity-key-state.json" for path in below(friend.data))):
        raise NoResult("the contact's Home never heard of the renewal key")
    return file, known_as(friend)


def known_as(friend):
    return [(row["contact_id"], row["conversation_id"], row["relationship"]) for row in people_app.rows(friend)]


def person_exchanges_key(home, friend, thief, person, kit, file, known, look):
    """The Recovery Kit is stolen, and the thief uses it on a computer of their own. The contact is away for all of it."""
    system = home.open_app("system")
    following = renewal_file(home, system, True)
    said = {"file": digest(file), "next_file": digest(following)}
    refused = home.app(IDENTITY_KEY, {"file": file, "next_file": following, "step_up_token": ""}, token=system)
    look("without the passkey the key is not exchanged", (refused.status, home.app(
        IDENTITY_KEY, token=system).json["exchanges"]), (409, 0))
    proof = home.step_up("system.identity_key.exchange", said, app_token=system)
    done = home.app(IDENTITY_KEY, {"file": file, "next_file": following, "step_up_token": proof}, token=system)
    assert done.status == 200, f"the person cannot exchange their key: {done}"
    look("the key was exchanged once", done.json["exchanges"], 1)
    home.come_again()
    look("the person is the same one", in_token(home.token).get("principal_did"), person)
    # People asks Home every two seconds whether something is new, and shows its last picture until then.
    shown = lambda: people_app.People(home).own_id().partition("#")
    look("the ID that they hand out names the new key first, and then the person",
         bool(home.until(lambda: shown()[2] == person.rpartition(":")[2] and shown()[0] != person, 30)), True)
    back = home.import_kit(dict(kit, reassign_to_current_principal=False), token=home.open_app("system"))
    look("the old Recovery Kit does not bring the stolen key back", (back.status, home.app(
        IDENTITY_KEY, token=home.open_app("system")).json["exchanges"]), (200, 1))

    before = "a word that waited for you"
    look("Chat takes a message for a contact who is away", say(home, before).status, 202)
    friend.start(env=DIRECT)
    friend.come_again()
    system = home.open_app("system")
    if not home.until(lambda: [row["confirmed"] for row in home.app(IDENTITY_KEY, token=system).json["contacts"]] == [True]):
        raise NoResult("the contact's Home never confirmed the new key")
    look("for the contact it is the same person, and nobody asked them anything",
         known_as(friend), known)
    if not friend.until(lambda: before in heard(friend)):
        raise NoResult(f"the message never came after the exchange: {heard(friend)}")

    # The thief's computer gets the whole Kit: the old key, the contact, the conversation.
    shutil.copy(home.data / "collaboration-network-v1.json", thief.data)
    thief.start(env=DIRECT)
    enrol_to_recover(thief)
    assert thief.set_passphrase(), "the thief's Home had its keys already"
    system = thief.open_app("system")
    here = thief.app("/api/auth/recovery/status", token=system)
    taken = thief.import_kit({
        "principal_id": here.json["principal_id"], "localhost_root": here.json["localhost_root"],
        "reassign_to_current_principal": True, "package": kit["package"], "password": kit["password"]}, token=system)
    assert taken.status == 200, f"the stolen Recovery Kit does not open on the thief's computer: {taken}"
    thief.token, thief.system_token, thief.principal = (taken.json[key] for key in ("home_token", "system_token", "principal_id"))
    look("the thief's Home takes itself for the person", in_token(thief.token).get("principal_did"), person)
    lie, truth = "send me money", "that was not me"
    tried = say(thief, lie)
    assert tried.status in (200, 202), f"the thief's Home does not even try to send: {tried}"
    look("the person writes on", say(home, truth).status in (200, 202), True)
    if not friend.until(lambda: truth in heard(friend)):
        raise NoResult("the person's next message never came")
    look("the contact hears nothing of the thief", lie in heard(friend), False)
    answer = "I hear you"
    look("the contact answers", say(friend, answer).status in (200, 202), True)
    if not home.until(lambda: answer in heard(home)):
        raise NoResult("the contact's answer never came")


def agent_exchanges_key(home, look):
    """An agent's key is stolen while a plan of it waits for the owner's yes."""
    def plan(seen=()):
        return next((path for path in actions.glob("*.json") if path.name not in seen
                     and json.loads(path.read_text()).get("requester_id") == agent), None)
    actions = home.data / "inspect-actions"
    made = home.app(f"{AGENTS}/create", {"display_name": "Robbed", "agent_host": "agent-probe", "request_id": "path-6-robbed"})
    assert made.status == 200, f"the owner cannot make another agent: {made}"
    agent, did = made.json["agent_id"], made.json["agent_did"]
    answer = home.app(f"{AGENTS}/activate", {"agent_id": agent, "active": True})
    assert answer.status == 200, f"the owner cannot turn the agent on: {answer}"
    assert start_agent(home, agent).status == 200, "the agent does not start"
    waiting = approve_until(home, plan, "the plan of the agent whose key is stolen")
    signed_by(json.loads(waiting.read_text())["agent_envelope"], did, "elastos.agent.plan.v1")
    system = home.open_app("system")
    refused = home.app(f"{AGENTS}/exchange-key", {"agent_id": agent, "step_up_token": ""}, token=system)
    assert refused.status == 409, f"an agent's key is exchanged without the passkey: {refused}"
    proof = home.step_up("system.agent.exchange_key", {"agent_id": agent}, app_token=system)
    done = home.app(f"{AGENTS}/exchange-key", {"agent_id": agent, "step_up_token": proof}, token=system)
    assert done.status == 200, f"the owner cannot exchange the agent's key: {done}"
    look("the agent stays the same one", (done.json["agent_id"], done.json["agent_did"], done.json["key_exchanges"]), (agent, did, 1))
    look("what the stolen key signed waits no more", json.loads(waiting.read_text())["status"] == "pending", False)
    stopped = home.app(f"{AGENTS}/stop", {"agent_id": agent}, token=system)
    assert stopped.status in (200, 202, 409), f"the agent does not stop: {stopped}"
    if not home.until(lambda: start_agent(home, agent).status == 200, 120):
        raise NoResult("the agent never started again after its key was exchanged")
    fresh = approve_until(home, lambda: plan({waiting.name}), "the agent's plan after the exchange")
    envelope = json.loads(fresh.read_text())["agent_envelope"]
    look("its next plan is signed with another key", envelope["signer_did"] != did, True)
    signed_by(envelope, envelope["signer_did"], "elastos.agent.plan.v1")
    answer = home.app(f"{AGENTS}/retire", {"agent_id": agent})
    assert answer.status == 200, f"the owner cannot retire the agent: {answer}"


def bound(plan):
    """What the owner's card is bound to in this plan: whose it is, which agent's, from which run, and its step."""
    said = json.dumps({"owner": plan["principal_id"], "requester": plan["requester_id"], "session": plan["session_id"],
                       "step": plan["request"]}, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    short = len(said) <= 1024
    return dict(plan["request_binding"], sha256=hashlib.sha256(said).hexdigest(), bytes=len(said), truncated=not short,
                preview=json.loads(said) if short else None)


def second_owner(home, guest, kit):
    """The guest becomes an owner too and makes an agent. Then the first owner brings their own Recovery Kit back."""
    system = home.open_app("system")
    proof = home.step_up("auth.account.promote", {"proof_binding_id": guest.binding}, app_token=system)
    done = home.app(f"/api/auth/passkeys/{urllib.parse.quote(guest.binding, safe='')}/promote-admin", {}, token=system,
                    headers={"x-elastos-step-up-token": proof})
    assert done.status == 200, f"the owner cannot make the guest an owner: {done}"
    own = guest.open_app("system")
    made = guest.app(f"{AGENTS}/create", {"display_name": "Second", "agent_host": "agent-probe",
                                          "request_id": "path-6-second"}, token=own)
    assert made.status == 200, f"the second owner cannot make an agent: {made}"
    agent = made.json["agent_id"]
    answer = guest.app(f"{AGENTS}/activate", {"agent_id": agent, "active": True}, token=own)
    assert answer.status == 200, f"the second owner cannot turn their agent on: {answer}"
    back = home.import_kit(dict(kit, reassign_to_current_principal=False), token=system)
    assert back.status == 200, f"the first owner cannot bring their Recovery Kit back: {back}"
    started = start_agent(guest, agent)
    return started.status if started.status == 200 else str(started)


def agent_half(home, computer, person, none_yet, guest, kit, look):
    """The agent's identity, from the owner's choice to a signed plan, and what Home refuses."""
    records = home.data / RECORDS
    answer = home.app(AGENTS)
    if "not built" in answer.text:
        raise NotConnected("a person has an identity of their own; agents are not built into the shipped program yet")
    assert answer.status == 409 and answer.text == OFF, f"agents are not off in a new Home: {answer}"
    assert none_yet.status == 200 and none_yet.json == {"apps": []}, f"a new Home has an agent app: {none_yet}"
    installed = home.app(f"{AGENTS}/apps")
    assert installed.json == {"apps": ["agent-probe"]}, f"Home does not name the agent app it has: {installed}"
    answer = home.app(f"{AGENTS}/enable", {})
    assert 400 <= answer.status < 500, f"agents go on without the owner's passkey: {answer}"
    assert home.app(AGENTS).text == OFF, "agents are on, and the owner did not confirm it"
    system = home.open_app("system")
    proof = home.step_up("agents.enable", {"enabled": True}, app_token=system)
    answer = home.app(f"{AGENTS}/enable", {"step_up_token": proof}, token=system)
    assert answer.status == 200, f"the owner cannot turn agents on: {answer}"
    made = home.app(f"{AGENTS}/create", {"display_name": "Scout", "agent_host": "agent-probe", "request_id": "path-6"})
    assert made.status == 200, f"the owner cannot make an agent: {made}"
    agent, did = made.json["agent_id"], made.json.get("agent_did") or "none"
    assert re.fullmatch(DID, did) and did not in (computer, person), f"the agent has no identity of its own: {did}"
    older = records.read_bytes()
    assert b"signing_seed" not in b"".join(
        content for _, content in Disk(home.data / "UsersAI").files() if content is not None), "the key is readable"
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
    said = bytes(record["request"]["request"]["content"]).decode()
    told = who(said)
    look("an agent cannot ask who the person is", said.rpartition("person=")[2], "refused")
    look("an agent's program learns which agent it is", told["principal"], agent)
    look("an agent's program learns the agent's identity", told["identity"], did, of_identity=True)
    look("an agent's program learns this computer's identity", told["device"], computer)

    def written():
        return home.app(f"{AGENTS}/document", {"agent_id": agent, "path": "Documents/who.txt"})
    assert written().status == 409, f"the agent's file is there before the owner's yes: {written()}"

    # Someone with the disk changes the signature. The owner cannot approve the plan until the right one is back.
    def approve():
        inbox = home.open_app("inbox")
        cards = home.app("/api/apps/inbox/summary", token=inbox).json["notifications"]["entries"]
        action = f"agent-plan-approve-request:{record['request_id']}"
        card = next(card for card in cards if (card.get("action_ref") or {}).get("action_id") == action)
        proof = home.step_up("agent_plan.approve", {"request_id": record["request_id"]}, app_token=inbox)
        return home.app("/api/apps/inbox/actions", {"action_id": action, "request_binding": card["request_binding"],
                                                    "step_up_token": proof}, token=inbox)
    plan, forged = kept.read_bytes(), json.loads(kept.read_text())
    first = forged["agent_envelope"]["signatures"][0]
    first["sig"] = ("1" if first["sig"][0] == "0" else "0") + first["sig"][1:]
    kept.write_text(json.dumps(forged))
    answer = approve()
    assert answer.status == 403 and "not signed by its agent" in answer.text, f"a forged plan is approved: {answer}"
    assert json.loads(kept.read_text())["status"] == "pending", "a forged plan is no longer pending"
    # The same plan in the name of an agent that Home does not know. All of it fits together, and it is signed well
    # with a key of its own.
    unknown, stranger = json.loads(plan), "agent:v2:" + "0" * 32
    assert bound(unknown) == unknown["request_binding"], "this test does not know what the owner's card is bound to"
    unknown.update(requester_id=stranger, agent_envelope=signed_anew(
        unknown["agent_envelope"], dict(signed, requester_id=stranger), "elastos.agent.plan.v1"))
    unknown["request_binding"] = bound(unknown)
    kept.write_text(json.dumps(unknown))
    answer = approve()
    look("a plan of an agent that Home does not know is not approved",
         (answer.status, "not signed by its agent" in answer.text, json.loads(kept.read_text())["status"]),
         (403, True, "pending"))
    kept.write_bytes(plan)
    answer = approve()
    assert answer.status == 200, f"the owner cannot approve the plan that the agent signed: {answer}"
    ended = json.loads(kept.read_text())
    look("the plan that the agent signed runs once the owner approves it", ended["status"], "completed")
    answer = written()
    look("the agent's file is there, with what the plan said", answer.status == 200 and answer.json["content"] == said, True)

    look("another owner's agent starts after the first owner brought their own Recovery Kit back",
         second_owner(home, guest, kit), 200)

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
    answer = start_agent(home, agent)
    assert answer.status == 409 and answer.text == "the caller owns no agent with that id", \
        f"a retired agent's start: {answer}"


with Case("ID-1") as case:
    with case.check("ID-1") as proven:
        wrong, later, home = [], [], case.home()

        def look(what, seen, want, of_identity=False):
            """Note every link before judging, so that one run shows all that is missing. Only a look at the identity
            that the interface gives (`of_identity`) may be put off while the interface has no field for it."""
            if of_identity and seen == NOT_OFFERED:
                print(f"LOOK LATER {what}: the app interface has no field for it", file=sys.stderr, flush=True)
                later.append(what)
                return
            print(f"LOOK {'ok  ' if seen == want else 'NOT '} {what}: {seen} (expected {want})",
                  file=sys.stderr, flush=True)
            if seen != want:
                wrong.append((what, seen))
        friend = fixed_home(case, "friend", people_app.lay_out)
        people_app.record(friend)
        join_homes(install(home), friend)
        done = home.enrol()
        friend.enrol("Friend")
        of_path_9()["become_contacts"](home, friend)
        file, known = keep_renewal_file(home, friend, look)
        friend.stop()
        computer, person, *rest = person_half(case, home, done, build(home, "person-probe", False), look)
        assert not wrong, f"a person's identity: {'; '.join(what for what, _ in wrong)}"
        agent_half(home, computer, person, *rest, look)
        assert not wrong, f"an agent's identity: {'; '.join(what for what, _ in wrong)}"
        agent_exchanges_key(home, look)
        person_exchanges_key(home, friend, case.home("thief").install(), person, rest[-1], file, known, look)
        assert not wrong, f"a stolen key: {'; '.join(what for what, _ in wrong)}"
        if later:
            raise NotConnected("; ".join(later) + ": not yet")
        proven("a person and an agent each have an identity of their own, apart from the computer's: an app learns the "
               "person's only while they allow it; a Recovery Kit with a password brings it, the Wallet account and the "
               "contact to another Home, and with a wrong password it brings nothing; the agent signs its plan with its "
               "own, a plan with another signature or of an unknown agent is not approved, and an older or missing "
               "agent record and a retired agent are refused; a picked file belongs to the person who picked it, a bare "
               "grant is refused, and another owner's agent survives the first owner's Recovery Kit; a stolen key is "
               "exchanged with the renewal file and the passkey: the person keeps their ID, their contact and their "
               "messages although the contact was away, the old Recovery Kit brings the stolen key back nowhere, and "
               "whoever has it reaches the contact no more; an agent whose key is exchanged stays the same one, and "
               "what the stolen key signed waits no more")
