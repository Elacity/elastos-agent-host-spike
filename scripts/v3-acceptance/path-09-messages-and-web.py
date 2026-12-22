"""Path 9: messages to people and web access (BUS-2, WEB-1, CARRIER-1)."""
import base64
import contextlib
import http.client
import json
import os
import re
import select
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import v3home
from v3home import ROOT, Case, NoResult, NotConnected, edit_manifest, sha

WEB_LIST = "/api/apps/system/www-policy"
GATEWAY = "https://gateway.invalid"  # a name that never resolves: nothing can be sent there
ADDRESS = {"base-mainnet": "0x" + "ab" * 20, "btc-mainnet": "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"}


class WebServer:
    """A web server on this machine that stands in for an outside address, and counts who asks."""

    def __init__(self, name, certificate=None):
        server, self.asked, self.redirect, self.hold = self, [], None, False
        self.held, self.closed, self.release = threading.Event(), threading.Event(), threading.Event()

        class Handler(BaseHTTPRequestHandler):
            def answer(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                server.asked.append(self.path)
                if server.hold:  # answer only when the test says so
                    server.held.set()
                    if self.left_before(server.release):
                        server.closed.set()
                        self.close_connection = True
                        return
                if server.redirect:
                    self.send_response(307)
                    self.send_header("Location", server.redirect)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                if self.command == "POST":
                    reply = {"jsonrpc": "2.0", "id": json.loads(body)["id"], "result": "0x2a"}
                elif "address" in self.path:
                    spent = {"funded_txo_sum": 42, "spent_txo_sum": 0, "tx_count": 1}
                    reply = {"address": ADDRESS["btc-mainnet"], "chain_stats": spent, "mempool_stats": dict(spent, funded_txo_sum=0)}
                elif self.path == "/key":
                    reply = {"data": {"label": "test"}}
                else:
                    reply = {"data": [{"id": "test/model", "architecture": {"output_modalities": ["text"]}}]}
                sent = json.dumps(reply).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(sent)))
                self.end_headers()
                self.wfile.write(sent)

            def left_before(self, release):
                """Wait for the test's release. True when the other side goes away first."""
                deadline = time.monotonic() + 60
                while not release.is_set() and time.monotonic() < deadline:
                    if select.select([self.connection], [], [], 0.05)[0]:
                        try:
                            return not self.connection.recv(1)
                        except OSError:  # cut off instead of closed
                            return True
                return False

            do_GET = do_POST = answer

            def log_message(self, *_):
                pass

        self.http = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.http.daemon_threads = True
        if certificate:
            tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            tls.load_cert_chain(certificate)
            self.http.socket = tls.wrap_socket(self.http.socket, server_side=True, do_handshake_on_connect=False)
        self.url = f"http{'s' if certificate else ''}://{name}:{self.http.server_port}"
        threading.Thread(target=self.http.serve_forever, daemon=True).start()


def hold(server):
    """The next request to this server stays open until the test releases it."""
    server.hold = True
    for event in (server.held, server.closed, server.release):
        event.clear()


def reached(server, otherwise):
    if not server.held.wait(v3home.LIMIT / 10):
        raise NoResult(otherwise)
    server.since = time.monotonic()


def ended(server, began, otherwise):
    """The open request must end because the permission ended. By itself it would end 15 seconds after it began."""
    if began - server.since > 5:
        raise NoResult("this machine is too slow to tell a stopped request from one that ran out of time")
    assert server.closed.wait(8), otherwise


def certificate(folder):
    """A certificate for 127.0.0.1 and the authority that signed it, made for this test: (server file, authority)."""
    folder.mkdir()

    def openssl(*words):
        subprocess.run(["openssl", *map(str, words)], check=True, capture_output=True, cwd=folder)

    for name in ("ca", "server"):
        openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", f"{name}.key")
        openssl("req", "-new", "-key", f"{name}.key", "-subj", f"/CN=test {name}", "-out", f"{name}.csr")
    (folder / "ca.ext").write_text("basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n")
    (folder / "server.ext").write_text("basicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1\n")
    openssl("x509", "-req", "-sha256", "-in", "ca.csr", "-signkey", "ca.key", "-days", "2", "-extfile", "ca.ext", "-out", "ca.pem")
    openssl("x509", "-req", "-sha256", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2",
            "-extfile", "server.ext", "-out", "server.pem")
    both = folder / "both.pem"
    both.write_text((folder / "server.pem").read_text() + (folder / "server.key").read_text())
    return both, (folder / "ca.pem").read_text()


def key_of(did):
    """The 32 key bytes in a did:key address, as hex."""
    number = 0
    for letter in did[len("did:key:z"):]:
        number = number * 58 + "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".index(letter)
    return number.to_bytes(34, "big")[2:].hex()


def web_home(case, allowed, other):
    """A new Home whose Base address is `allowed` and whose Bitcoin address is `other`."""
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet")))
    home = case.home("web").install()
    sources = home.data / "sources.json"
    trusted = json.loads(sources.read_text())
    source = trusted["sources"][0]
    source.update(gateways=[GATEWAY], publisher_node_id=key_of(source["publisher_dids"][0]))
    sources.write_text(json.dumps(trusted))
    server, authority = certificate(home.folder / "certificate")
    home.models = WebServer("127.0.0.1", server)
    helper = home.data / "providers/model-provider"
    helper.mkdir(parents=True, exist_ok=True)
    os.chmod(helper.parent, 0o700)
    os.chmod(helper, 0o700)
    (helper / "validate-fixtures.json").write_text(json.dumps({
        "openrouter_key_url": f"{home.models.url}/key", "openrouter_models_url": f"{home.models.url}/models",
        "loopback_ca_pem": authority,
        "venice_rate_limits_url": f"{other.url}/limits", "venice_models_url": f"{other.url}/models"}))
    os.chmod(helper / "validate-fixtures.json", 0o600)
    home.addresses = {"BASE_RPC_URL": allowed.url, "BITCOIN_REST_URL": other.url}
    home.start(env=home.addresses)
    home.enrol()
    open_apps(home)
    return home


def sign_in(home):
    """The owner signs in to a Home that already has an owner, and opens System and Wallet."""
    begin = home.ok("/api/auth/passkey/authenticate/begin", {}, token="", headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
    done = home.ok("/api/auth/passkey/authenticate/complete", {
        "ceremony_id": begin["ceremony_id"],
        "response": home.passkey.sign(begin["options"]["publicKey"], home.origin)}, token="")
    home.token = done["home_token"]
    open_apps(home)


def open_apps(home):
    """What the icons do: each app gets its own launch token."""
    home.system, home.wallet = home.open_app("system"), home.open_app("wallet")


def balance(home, network):
    """What Wallet does to show a balance."""
    return home.app("/api/provider/chain/balance", {"network": network, "address": ADDRESS[network]}, token=home.wallet)


def refused(reply):
    return "does not allow web access" in reply.text or "carrier_www_unavailable" in reply.text


def read_list(home):
    reply = home.app(WEB_LIST, token=home.system)
    assert reply.status == 200, f"System cannot read the web access list: {reply}"
    return reply.json


def save_list(home, enabled, hosts):
    """What System's Save button does."""
    change = {"enabled": enabled, "allowed_hosts": hosts}
    assert home.app(WEB_LIST, change, token=home.system).status == 403, "the list can be changed without a fresh passkey"
    proof = home.step_up("system.www.set", change, home.system)
    saved = home.app(WEB_LIST, dict(change, step_up_token=proof), token=home.system)
    assert saved.status == 200, f"the owner cannot save the web access list in System: {saved}"
    assert (home.data / "carrier/www-policy.json").is_file(), "the owner's list was not saved where the web gate reads it"
    now = read_list(home)
    assert now["enabled"] == enabled and now["allowed_hosts"] == hosts, f"the saved list does not come back: {now}"
    return time.monotonic()


def another_app_cannot_save(home):
    """Wallet holds a real launch token of the same owner. It must not read or change the list."""
    before = read_list(home)
    change = {"enabled": True, "allowed_hosts": ["127.0.0.1", "localhost"]}
    proofs = ["", home.step_up("system.www.set", change, home.system)]
    with contextlib.suppress(AssertionError):  # Home may refuse Wallet the approval itself
        proofs.append(home.step_up("system.www.set", change, home.wallet))
    for route in (WEB_LIST, "/api/home/system/carrier-www"):
        for proof in proofs:
            reply = home.app(route, dict(change, step_up_token=proof), token=home.wallet)
            assert reply.status == 403, f"Wallet could change the web access list: {reply}"
    assert home.app(WEB_LIST, token=home.wallet).status == 403, "Wallet could read the web access list"
    assert read_list(home) == before, "the list changed"


def web_access(case):
    allowed, other = WebServer("127.0.0.1"), WebServer("localhost")
    home = web_home(case, allowed, other)

    first = read_list(home)
    for network in ADDRESS:
        reply = balance(home, network)
        assert refused(reply), f"a new Home asked an outside address for a {network} balance: {reply}"
    assert not first["enabled"], "a Home where nobody set a list answers that web access is on"
    assert not allowed.asked + other.asked, f"a new Home sent {allowed.asked + other.asked}"

    another_app_cannot_save(home)

    save_list(home, True, ["127.0.0.1"])
    another_app_cannot_save(home)
    home.stop()
    home.start(env=home.addresses)
    sign_in(home)
    kept = read_list(home)
    assert kept["enabled"] and kept["allowed_hosts"] == ["127.0.0.1"], f"the list did not survive a restart: {kept}"
    reply = balance(home, "base-mainnet")
    assert reply.status == 200 and reply.json["data"]["balance_hex"] == "0x2a", f"the allowed address fails: {reply}"
    assert allowed.asked, "the allowed address was not asked"
    reply = balance(home, "btc-mainnet")
    assert refused(reply) and not other.asked, f"an address that is not on the list was asked: {reply} {other.asked}"

    allowed.redirect = other.url + "/elsewhere"
    count = len(allowed.asked)
    reply = balance(home, "base-mainnet")
    assert len(allowed.asked) == count + 1, "the redirect test did not reach the allowed address"
    assert not other.asked, f"a redirect to an address that is not on the list was followed: {other.asked}"
    assert "0x2a" not in reply.text, f"a redirect gave an answer: {reply}"
    allowed.redirect = None

    ends_at_once(home, allowed, lambda: balance(home, "base-mainnet"))
    count = len(allowed.asked)
    assert refused(balance(home, "base-mainnet")) and len(allowed.asked) == count, "access continued after it was removed"
    save_list(home, True, ["127.0.0.1"])
    closed_page_ends_too(home, allowed)
    save_list(home, True, ["127.0.0.1", "localhost"])
    finished_page_disturbs_nothing(home, allowed, other)
    other.asked.clear()
    signed_gateways(home)
    save_list(home, True, ["127.0.0.1"])
    reply = balance(home, "base-mainnet")
    assert reply.status == 200 and "0x2a" in reply.text, f"allowing the address again does not work: {reply}"

    hosted = ""
    if sys.platform == "darwin":  # System sets up an online model on macOS only
        hosted_model(home, home.models, other)
        hosted = " and an online model connection"
    return ("a new Home refuses every outside request; the owner saves the list in System, it survives a restart and "
            "another app cannot change it; an address works once the owner allows it with a passkey, another "
            f"one, a redirect to it and a removed one are refused at once; proven with a wallet balance{hosted}")


def ends_at_once(home, server, ask):
    """Turn web access off while a request is open: the answer and the connection must end."""
    hold(server)
    answers = []
    asking = threading.Thread(target=lambda: answers.append(ask()))
    asking.start()
    reached(server, "the request to interrupt never reached the web server")
    began = save_list(home, False, [])
    ended(server, began, "the connection stayed open after the permission was removed")
    asking.join(8)
    assert answers, "a request stayed open after the owner removed the permission"
    assert refused(answers[0]) or "web access" in answers[0].text.lower(), f"the open request answered {answers[0]}"
    server.hold = False


def open_and_close_page(home, server):
    """Ask for a balance from a page, and close the page while the request is open."""
    hold(server)
    page = http.client.HTTPConnection("127.0.0.1", home.port, timeout=30)
    page.request("POST", "/api/provider/chain/balance", json.dumps({"network": "base-mainnet", "address": ADDRESS["base-mainnet"]}), {
        "Host": f"localhost:{home.port}", "Origin": "null", "Sec-Fetch-Site": "cross-site", "Content-Type": "application/json",
        "Cookie": "; ".join(f"{cookie.name}={cookie.value}" for cookie in home.jar), "x-elastos-home-token": home.wallet})
    reached(server, "the request of the page to close never reached the web server")
    page.close()


def closed_page_ends_too(home, server):
    """Removing the permission also ends a request whose page is already closed."""
    open_and_close_page(home, server)
    server.closed.wait(1)  # ending at once with the page is fine too
    ended(server, save_list(home, False, []), "the request of a closed page stayed open after the permission was removed")
    server.hold = False


def finished_page_disturbs_nothing(home, server, other):
    """A closed page's request finished. Removing its address must leave a request to another address alone."""
    open_and_close_page(home, server)
    server.release.set()
    server.hold = False
    reply = balance(home, "base-mainnet")  # answered after the page's request: that one is over
    assert reply.status == 200 and "0x2a" in reply.text, f"a request after a closed page fails: {reply}"
    hold(other)
    answers = []
    asking = threading.Thread(target=lambda: answers.append(balance(home, "btc-mainnet")))
    asking.start()
    reached(other, "the second request never reached its web server")
    save_list(home, True, ["localhost"])
    assert not other.closed.wait(2), "removing one address ended a request to another address that is still allowed"
    other.release.set()
    asking.join(v3home.LIMIT / 10)
    other.hold = False
    assert answers and answers[0].json["data"]["balance_sats"] == 42, f"the other request failed: {answers and str(answers[0])}"


def gateway_list(home):
    """The list of web gateways that Home signed: (file, its addresses). None when there is none."""
    file = home.data / "carrier/web-gateway-policy.sig.json"
    if not file.is_file():
        return file, None
    payload = json.loads(file.read_text())["payload_b64"]
    entries = json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))["allowlist"]
    return file, [entry["origin"] for entry in entries]


def signed_gateways(home):
    """Allowing the gateway of a trusted source signs it. Home starts with that list and with no changed one."""
    file, listed = gateway_list(home)
    assert listed is None, f"Home named gateways before the owner allowed one: {listed}"
    save_list(home, True, ["127.0.0.1", "gateway.invalid"])
    assert gateway_list(home)[1] == [GATEWAY], f"the owner allowed the source's gateway, but Home signed {gateway_list(home)[1]}"
    home.stop()
    signed = file.read_bytes()
    middle = signed.index(b'"sig"') + 10  # inside the signature
    file.write_bytes(signed[:middle] + (b"1" if signed[middle:middle + 1] == b"0" else b"0") + signed[middle + 1:])
    try:
        home.start(env=home.addresses)
    except AssertionError:
        assert "gateway signature is invalid" in home.log.read_text(errors="replace"), f"Home stopped for another reason: {home.last_log()}"
    else:
        raise AssertionError("Home started with a gateway list that was changed after it was signed")
    home.stop()
    file.write_bytes(signed)
    home.start(env=home.addresses)
    sign_in(home)
    assert gateway_list(home)[1] == [GATEWAY], "the signed gateways did not survive a restart"


def hosted_model(home, allowed, other):
    """Connect an online model the way System does, with the web server above as the service."""
    seen = {}

    def connect(provider):
        body = {"provider": provider, "api_key": "test-key", "id": seen.setdefault(provider, "model:hosted-" + os.urandom(16).hex())}
        return home.app("/api/apps/system/ai-provider/validate", body, token=home.system)

    save_list(home, False, [])
    allowed.asked.clear()
    reply = connect("openrouter")
    assert reply.status >= 400 and "Web access" in reply.text and not allowed.asked, f"model setup without permission: {reply}"
    save_list(home, True, ["127.0.0.1"])
    inbox = home.open_app("inbox")
    for _ in range(3):  # the key check and the model list
        reply = connect("openrouter")
        if reply.status == 200:
            break
        routes = home.app("/api/apps/inbox/summary", token=inbox).json["hosted_routes"]
        waiting = [route["id"] for route in routes if route["status"] == "pending"]
        assert waiting, f"the connection was refused and Inbox asks nothing: {reply}"
        for request in waiting:
            answer = home.app("/api/apps/inbox/actions", {"action_id": f"model-egress-approve:{request}"}, token=inbox)
            assert answer.status == 200, f"the owner cannot approve the connection in Inbox: {answer}"
    assert reply.status == 200 and "test/model" in reply.text, f"the allowed model service fails: {reply}"
    reply = connect("venice")
    assert reply.status >= 400 and "This host is not allowed" in reply.text and not other.asked, f"another service: {reply}"
    allowed.redirect = other.url + "/elsewhere"
    reply = connect("openrouter")
    assert reply.status >= 400 and not other.asked, f"model setup followed a redirect: {reply} {other.asked}"
    allowed.redirect = None
    ends_at_once(home, allowed, lambda: connect("openrouter"))


# An app that sends a message to a person and waits for the next one. The test types one command at a time into it.
MESSAGE_APP = r'''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/messaging-0.1"],
    inline: "package test:chat; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:messaging/inbox@0.1.0; }",
    world: "test:chat/app",
    generate_all,
});
use elastos::core::types::{BusError, Event};
use elastos::ui::ui::{present, Block, Button, Span};
use elastos::messaging::inbox::{next_event, send};
use elastos::messaging::types::{InboxEvent, MessagingError};
static OBJECT_GRANT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
struct Capsule;
fn refusal(error: MessagingError) -> String {
    let (kind, text) = match error {
        MessagingError::Unreachable(text) => ("unreachable", text),
        MessagingError::Busy(text) => ("busy", text),
        MessagingError::Rejected(text) => ("rejected", text),
        MessagingError::NoCapability(text) => ("no-capability", text),
        MessagingError::Offline(text) => ("offline", text),
        MessagingError::Timeout(text) => ("timeout", text),
        MessagingError::PayloadTooLarge(text) => ("payload-too-large", text),
    };
    format!("refused|{kind}|{text}")
}
async fn answer(command: &str) -> String {
    let mut words = command.splitn(3, '|');
    match (words.next(), words.next(), words.next()) {
        (Some("ask"), Some(verb), _) => {
            let asked = elastos::core::capabilities::request(
                format!("elastos://messaging/inbox/{verb}"), vec!["message".to_string()], "messages".to_string()).await;
            match asked { Ok(_) => "granted".to_string(), Err(error) => format!("ask refused|{error:?}") }
        }
        (Some("ask to read"), Some(object), _) => {
            let asked = elastos::core::capabilities::request(object.to_string(), vec!["read".to_string()], "attachments".to_string()).await;
            match asked {
                Ok(held) => { *OBJECT_GRANT.lock().unwrap() = held.id; "granted".to_string() }
                Err(error) => format!("ask refused|{error:?}"),
            }
        }
        // Read the object itself, with the grant that the app got for it.
        (Some("read"), Some(object), _) => {
            let grant = OBJECT_GRANT.lock().unwrap().clone();
            let call = elastos::core::types::InvokeRequest {
                resource: object.to_string(), operation: "read".to_string(), grant: Some(grant), params: br#"{"max_bytes":1024}"#.to_vec() };
            match elastos::core::providers::invoke(call, None).await {
                Ok((_, bytes, _)) => format!("read|{}", String::from_utf8_lossy(&bytes.collect().await)),
                Err(BusError::Denied(why)) => format!("read refused|{why}"),
                Err(error) => format!("read failed|{error:?}"),
            }
        }
        (Some("crash"), _, _) => panic!("the test asked for it"),
        (Some("send"), Some(to), Some(body)) => match send(to.to_string(), body.to_string(), Vec::new()).await {
            Ok(id) => format!("sent|{id}"),
            Err(error) => refusal(error),
        },
        (Some("send large"), Some(to), _) => match send(to.to_string(), "x".repeat(32 * 1024 + 1), Vec::new()).await {
            Ok(id) => format!("sent|{id}"),
            Err(error) => refusal(error),
        },
        (Some("attach"), Some(to), Some(object)) => match send(to.to_string(), "see this".to_string(), vec![object.to_string()]).await {
            Ok(id) => format!("sent|{id}"),
            Err(error) => refusal(error),
        },
        // Around the messaging interface, through the call for any other service.
        (Some("invoke"), Some(verb), Some(grant)) => {
            let asked = elastos::core::capabilities::request(
                format!("elastos://messaging/inbox/{verb}"), vec!["message".to_string()], "messages".to_string()).await;
            let id = match asked { Ok(held) => held.id, Err(_) => grant.to_string() };
            let call = elastos::core::types::InvokeRequest {
                resource: format!("elastos://messaging/inbox/{verb}"), operation: verb.to_string(), grant: Some(id), params: b"{}".to_vec() };
            match elastos::core::providers::invoke(call, None).await {
                Ok(_) => "invoked".to_string(),
                Err(error) => format!("invoke refused|{error:?}"),
            }
        }
        (Some("next"), _, _) => match next_event().await {
            Ok(InboxEvent::Received((id, from, body, objects))) if objects.is_empty() => format!("received|{id}|{from}|{body}"),
            Ok(InboxEvent::Received((id, from, body, objects))) => format!("received|{id}|{from}|{body}|{}", objects.join(" ")),
            Ok(InboxEvent::Delivered(id)) => format!("delivered|{id}"),
            Ok(InboxEvent::Read(id)) => format!("read|{id}"),
            Err(error) => refusal(error),
        },
        _ => "unknown command".to_string(),
    }
}
async fn show(text: String) -> Result<(), BusError> {
    present(vec![
        Block::Paragraph(vec![Span::Plain(text)]),
        Block::Composer(Button { action: "command".to_string(), label: vec![Span::Plain("Command".to_string())], grant: None }),
    ]).await
}
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut count = 0_u32;
        show("#0 ready".to_string()).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::TextSubmitted((_, text)) => {
                    count += 1;
                    let text = answer(&text).await;
                    show(format!("#{count} {text}")).await?;
                }
                Event::StopRequested => break,
                _ => {}
            }
        }
        Ok(())
    }
}
export!(Capsule);
'''
INBOX = "elastos://messaging/inbox/"
NOTE = "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt"  # and a file of the Home
PHOTO = "localhost://WebSpaces/Photos/holiday.png"  # an object that the message app asks to read
DIRECT = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes find each other on this machine only
STRANGER = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"  # a valid key that belongs to no contact


class Messenger:
    """The message app of one person, open in their Home."""

    def __init__(self, home, cid):
        launched = home.launch(cid)
        assert launched.status == 200, f"the message app does not start: {launched}"
        self.home, self.app, self.count = home, launched.json["id"], 0
        self.home.settle(self.app, ("#0 ready",))

    def type(self, command):
        """Type a command into the app, as its person does. The owner approves what the app asks for."""
        self.start(command)
        return self.finish()

    def start(self, command):
        frame = self.home.ok(f"/api/apps/home/frame?app={self.app}")
        self.count += 1
        reply = self.home.post("/api/apps/home/frame/submit", {
            "app": self.app, "revision": frame["revision"], "action": "command", "text": command})
        assert reply.status == 200, f"typing into the app answered {reply}"

    def finish(self):
        mark = f"#{self.count} "
        return self.home.settle(self.app, (mark,)).split(mark, 1)[1].removesuffix("Command").strip()

    def answered(self):
        """Whether the app has answered the last command."""
        nodes = self.home.ok(f"/api/apps/home/frame?app={self.app}")["nodes"]
        return any(f"#{self.count} " in span["text"] for node in nodes for span in node.get("spans", ()))

    def crash(self):
        """The app ends by a fault of its own, with whatever it holds."""
        self.start("crash")
        def ended():
            frame = self.home.ok(f"/api/apps/home/frame?app={self.app}")
            return frame["revision"] == 0 and not frame["nodes"]  # how Home shows an app that is gone
        assert self.home.until(ended), "the app still runs after its fault"


@contextlib.contextmanager
def asleep(home):
    """The Home's own process stands still for a while. Its connections stay open."""
    home.process.send_signal(signal.SIGSTOP)
    try:
        yield
    finally:
        home.process.send_signal(signal.SIGCONT)


def reopened(messenger, cid):
    """The person opens the app again after it failed. It has to ask again for what it may do."""
    new = Messenger(messenger.home, cid)
    assert new.app != messenger.app, "Home opened the failed app again instead of a new one"
    assert new.type("ask|next_event") == "granted", "the owner allowed reading again, but the app did not get it"
    return new


def people_home(case, name):
    """An installed Home whose direct address stays the same when it starts again."""
    with contextlib.closing(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "people")))
    return case.home(name).install(
        lambda home: (home.data / "config.toml").write_text(f'carrier_bind_addr = "127.0.0.1:{port}"\n'))


def join_homes(alice, bob):
    """Put both Homes in one community, with the installed program's own commands."""
    work = alice.folder / "community"
    work.mkdir(mode=0o700)
    tool = lambda *words: alice.run("collaboration-config", *words)
    alice.start(env=DIRECT)
    tool("create-authority-key", "--key", work / "authority.key")
    tool("export-local-bootstrap-receipt", "--data-root", alice.data, "--runtime-kind", "gateway", "--output", work / "peer.json")
    tool("generate-initial", "--authority-key", work / "authority.key", "--network-id", "test.people", "--conversation-id",
         "community", "--bootstrap-peer", work / "peer.json", "--output", work / "community.json")
    alice.stop()
    for home in (alice, bob):
        shutil.copyfile(work / "community.json", home.data / "collaboration-network-v1.json")
        os.chmod(home.data / "collaboration-network-v1.json", 0o600)
        home.start(env=DIRECT)
    alice.enrol("Alice")
    bob.enrol("Bob")


def people(home):
    reply = home.app("/api/apps/people/summary", token=home.open_app("people"))
    assert reply.status == 200, f"People does not open: {reply}"
    return reply.json


def person(home):
    """The name other people use to add this person: what People shows as "Your DID"."""
    if not home.until(lambda: people(home).get("profile_id")):
        raise NoResult("People never showed the person's own identity")
    return people(home)["profile_id"]


def contacts_of(home):
    return [row for row in people(home)["people"]["contacts"] if row["relationship"] == "connected"]


def become_contacts(alice, bob):
    """Alice adds Bob in People and Bob accepts in Inbox."""
    asked = alice.app("/api/apps/people/contacts/request", {"profile_id": person(bob)}, token=alice.open_app("people"))
    assert asked.status == 200, f"Alice cannot ask Bob to be a contact: {asked}"
    inbox, found = bob.open_app("inbox"), []

    def arrived():
        found[:] = re.findall(r'"(contact-accept-request:[^"]+)"', bob.app("/api/apps/inbox/summary", token=inbox).text)
        return found

    if not bob.until(arrived):
        raise NoResult("the contact request never reached Bob's Inbox")
    accepted = bob.app("/api/apps/inbox/actions", {"action_id": found[0]}, token=inbox)
    assert accepted.status == 200, f"Bob cannot accept the request: {accepted}"
    for home in (alice, bob):
        if not home.until(lambda: contacts_of(home)):
            raise NoResult("the two people never became contacts")


def the_old_contract_brings_no_messages(home):
    """An app on the Bus v2 contract that also imports the messaging interface."""
    _, plain = home.new_app("old-contract")
    imports = wasm(10, wasm_name("elastos:messaging/inbox@0.1.0") + b"\x03\x01")
    accepted, cid = home.install_app(variant(plain, "old-chat", program_of(plain) + imports), "old-chat")
    launched = home.launch(cid) if accepted else cid
    assert not accepted or launched.status != 200, "an app got messages from the Bus v2 contract"
    assert re.search(r'component import \\?"elastos:messaging/inbox@0\.1\.0\\?" is not allowed', str(launched)), \
        f"refused, but not because of messaging: {launched}"


def message_app(home, name="people-chat"):
    """A developer's app that uses the messaging interface, built with the installed program: its bundle."""
    home.run("capsule", "init", name)
    project = home.folder / name
    (project / "src/lib.rs").write_text(MESSAGE_APP)
    pins = {}
    for package in ("core@0.1", "ui@0.2", "messaging@0.1"):
        name = package.replace("@", "-")
        (project / "wit" / name).mkdir()
        wit = shutil.copyfile(ROOT / "elastos/wit/packages" / name / "package.wit", project / "wit" / name / "package.wit")
        pins[f"elastos:{package}"] = sha(wit)
    edit_manifest(project, bus_contract=None, wit_world_sha256=None, wit_interfaces=pins, asks=[{"resource": INBOX + verb, "actions": ["message"]} for verb in ("send", "next_event")]
                  + [{"resource": object, "actions": ["read"]} for object in (PHOTO, NOTE)])
    home.build_app(project)
    return project / "dist/bundle"


def variant(bundle, name, component=None, **manifest):
    """The same built app under another name, with another manifest or program file."""
    folder = bundle.parent.parent.parent / name / "bundle"
    shutil.copytree(bundle, folder)
    edit_manifest(folder, name=name, **manifest)
    if component is not None:
        program = folder / json.loads((folder / "capsule.json").read_text())["entrypoint"]
        program.chmod(0o644)
        program.write_bytes(component)
    return folder


def program_of(bundle):
    return (bundle / json.loads((bundle / "capsule.json").read_text())["entrypoint"]).read_bytes()


def install(home, bundle, name="people-chat"):
    accepted, cid = home.install_app(bundle, name)
    assert accepted, f"the app is refused at install: {cid}"
    return cid


def wasm(section, *items):
    """One section of a component file. Every length here is under 128, so it is one byte."""
    body = bytes([len(items)]) + b"".join(items)
    assert len(body) < 128
    return bytes([section, len(body)]) + body


def wasm_name(name):
    return bytes([0, len(name)]) + name.encode()


def opens_a_connection(program):
    """The same app, which also imports the interface that opens connections."""
    return program + wasm(10, wasm_name("wasi:sockets/tcp@0.2.0") + b"\x03\x01")


def messaging_must_be_pinned(home, bundle):
    """The same program, whose manifest does not list the messaging interface."""
    pins = json.loads((bundle / "capsule.json").read_text())["wit_interfaces"]
    del pins["elastos:messaging@0.1"]
    loose = variant(bundle, "unpinned-chat", wit_interfaces=pins)
    signed, signature = home.sign(loose)
    if signed["signer_did"] not in home.trusted:
        home.trust_publisher(signed, "unpinned-chat")
    home.refused(loose, signature, "bundle_not_a_component")
    _, why = home.stage(loose, signature)
    assert re.search(r'component import "elastos:messaging/\w+@0\.1\.0" is not allowed', why), \
        f"refused, but not because of messaging: {why}"


def take_right_back(home, app, sentence):
    """What the Withdraw button in System does: the person's running apps, and one right less."""
    path, system = "/api/apps/system/app-rights", home.open_app("system")
    listed = home.app(path, token=system)
    assert listed.status == 200, f"System does not show what the running apps may do: {listed}"
    rows = [row for row in listed.json["apps"] if row["launch"] == app]
    rights = [right["id"] for row in rows for right in row["rights"] if right["sentence"] == sentence]
    assert len(rights) == 1, f"System does not show this right once, in the words of its card: {listed.json}"
    change = {"launch": app, "right": rights[0]}
    other = home.app(path + "/withdraw", change, token=home.open_app("inbox"))
    assert other.status in (401, 403), f"another app than System could withdraw a right: {other}"
    done = home.app(path + "/withdraw", change, token=system)
    assert done.status == 200, f"the person cannot take the right back: {done}"
    left = [right["id"] for row in done.json["apps"] for right in row["rights"]]
    assert rights[0] not in left, f"the right is still shown: {done.json}"


def messages_to_people(case):
    alice, bob = people_home(case, "alice"), people_home(case, "bob")
    join_homes(alice, bob)
    become_contacts(alice, bob)
    alice_did, bob_did = person(alice), person(bob)
    bundle = message_app(alice)
    messaging_must_be_pinned(alice, bundle)
    the_old_contract_brings_no_messages(alice)

    socket_app = variant(bundle, "socket-chat", opens_a_connection(program_of(bundle)))
    accepted, cid = alice.install_app(socket_app, "socket-chat")
    launched = alice.launch(cid) if accepted else cid
    assert not accepted or launched.status != 200, "an app that opens its own connection started"
    assert "wasi:sockets/tcp@0.2.0" in str(launched), f"refused, but not because of the connection: {launched}"

    chat = install(alice, bundle)
    sender = Messenger(alice, chat)
    program = install(bob, bundle)
    reply = sender.type(f"send|{bob_did}|too early")
    assert reply.startswith("refused|no-capability|"), f"the app sent a message before the owner allowed it: {reply}"
    assert sender.type("ask|send") == "granted", "the owner allowed sending, but the app did not get it"

    # Bob's app is closed when Alice sends. He opens it afterwards.
    early = "while you were away " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{early}")
    assert reply.startswith("sent|"), f"a message to Bob, whose app is closed, was not sent: {reply}"
    early_id = reply[5:]
    receiver = Messenger(bob, program)
    reply = receiver.type("next")
    assert reply.startswith("refused|no-capability|"), f"the app read messages before the owner allowed it: {reply}"
    for messenger in (sender, receiver):
        assert messenger.type("ask|next_event") == "granted", "the owner allowed reading, but the app did not get it"

    got = receiver.type("next")
    assert got == f"received|{early_id}|{alice_did}|{early}", f"Bob's app did not get the message sent while it was closed: {got}"
    reply = sender.type("next")
    assert reply == f"delivered|{early_id}", f"Alice's app was not told that the message arrived: {reply}"
    # Bob's app has the message and has not asked for another: nobody may say that it is read.
    reply = sender.type("next")
    assert reply.startswith("refused|timeout|"), f"Alice's app heard more than there is to say: {reply}"

    # Bob's app asks again, so it is finished with the first message. It waits when Alice's app sends.
    receiver.start("next")
    reply = sender.type("next")
    assert reply == f"read|{early_id}", f"Alice's app was not told that Bob's app is finished: {reply}"
    body = f"from {STRANGER}: hello " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{body}")
    assert reply.startswith("sent|") and len(reply) > 5, f"the message to Bob was not sent: {reply}"
    got = receiver.finish()
    assert got == f"received|{reply[5:]}|{alice_did}|{body}", f"Bob's app did not get Alice's message under her name: {got}"

    # Both apps fail, Bob's with this message in its hands. Alice's app hears what happened to it when she opens it
    # again. Nobody says that it is read, because Bob's new app has not got it yet.
    sent = reply[5:]
    receiver.crash()
    sender.crash()
    receiver, sender = reopened(receiver, program), reopened(sender, chat)
    assert sender.type("ask|send") == "granted", "the owner allowed sending again, but the app did not get it"
    reply = sender.type("next")
    assert reply == f"read|{early_id}", f"Alice's reopened app did not get the event back that it held when it failed: {reply}"
    reply = sender.type("next")
    assert reply == f"delivered|{sent}", f"Alice's reopened app was not told that its message arrived: {reply}"
    reply = sender.type("next")
    assert reply.startswith("refused|timeout|"), f"Alice's app heard more than there is to say: {reply}"
    # The message is not lost: Bob's app gets it again.
    again = receiver.type("next")
    assert again == got, f"Bob's app did not get the message back that it held when it failed: {again}"
    receiver.start("next")
    reply = sender.type("next")
    assert reply == f"read|{sent}", f"Alice's app was not told that Bob's app is finished: {reply}"

    # Two of Bob's apps wait. One of them gets the message, and it stays there while the other one asks again. That an
    # old call cannot take it away needs calls that overtake each other, which only the program's own tests can force.
    second = Messenger(bob, install(bob, variant(bundle, "second-chat"), "second-chat"))
    assert second.type("ask|next_event") == "granted", "the owner allowed reading, but the second app did not get it"
    nothing = receiver.finish()
    assert nothing.startswith("refused|timeout|"), f"Bob's app got a message that nobody sent: {nothing}"
    receiver.start("next")
    second.start("next")
    one = "only one of you gets this " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{one}")
    assert reply.startswith("sent|"), f"a message to Bob's two apps was not sent: {reply}"
    assert bob.until(lambda: receiver.answered() or second.answered()), "neither of Bob's apps got the message"
    winner, other = (receiver, second) if receiver.answered() else (second, receiver)
    got = winner.finish()
    assert got == f"received|{reply[5:]}|{alice_did}|{one}", f"Bob's app got something else: {got}"
    for nothing in (other.finish(), other.type("next")):
        assert nothing.startswith("refused|timeout|"), f"both of Bob's apps got one message: {nothing}"
    winner.start("next")
    heard = [sender.type("next"), sender.type("next")]
    assert heard == [f"delivered|{reply[5:]}", f"read|{reply[5:]}"], f"Alice's app was not told what became of it: {heard}"
    nothing = winner.finish()
    assert nothing.startswith("refused|timeout|"), f"Bob's app got a message that nobody sent: {nothing}"
    second.crash()

    # Bob's Home stands still, as on a computer that sleeps. It gets Alice's message and answers too late for her app,
    # which hears that nobody knows, with the message's ID. When Bob's Home wakes up, that ID settles it. Bob has the
    # message once.
    late = "while your Home was asleep " + os.urandom(8).hex()
    with asleep(bob):
        reply = sender.type(f"send|{bob_did}|{late}")
    unknown = re.fullmatch(r"refused\|timeout\|([0-9a-f]{32})", reply)
    assert unknown, f"a message without an answer is not called unconfirmed, with its ID: {reply}"
    reply = sender.type("next")
    assert reply == f"delivered|{unknown[1]}", f"Alice's app was not told that the message arrived after all: {reply}"
    got = receiver.type("next")
    assert got == f"received|{unknown[1]}|{alice_did}|{late}", f"Bob's app got something else after his Home woke up: {got}"
    receiver.start("next")
    reply = sender.type("next")
    assert reply == f"read|{unknown[1]}", f"Alice's app was not told that Bob's app is finished: {reply}"
    nothing = receiver.finish()
    assert nothing.startswith("refused|timeout|"), f"Bob's app got a message twice: {nothing}"

    # An attachment that the app may read arrives as a reference.
    assert sender.type(f"ask to read|{PHOTO}") == "granted", "the owner allowed the object, but the app did not get it"
    reply = sender.type(f"attach|{bob_did}|{PHOTO}")
    assert reply.startswith("sent|"), f"an attachment that the app may read was not sent: {reply}"
    got = receiver.type("next")
    assert got == f"received|{reply[5:]}|{alice_did}|see this|{PHOTO}", f"Bob's app did not get the attachment: {got}"

    # Its own interface is the only way to messages, also for an app that may use them.
    for verb in ("send", "next_event"):
        reply = sender.type(f"invoke|{verb}|none")
        assert reply.startswith("invoke refused|") and "own interface" in reply, \
            f"an app reached messages without the messaging interface: {reply}"

    # Only a verified contact can be named. Every other name gets the same answer.
    device = re.search(r"DID:\s*(did:key:\S+)", bob.run("identity", "show")).group(1)
    assert device != bob_did, "the test needs a device name that differs from the person's name"
    names = {"a stranger": STRANGER, "Bob's device": device, "an address": "127.0.0.1:8080",
             "a web address": "https://example.com", "another kind of name": "did:web:example.com", "nobody": ""}
    answers = {what: sender.type(f"send|{name}|hello") for what, name in names.items()}
    assert set(answers.values()) == {"refused|rejected|this person is not one of your verified contacts"}, \
        f"not every unknown name gets the one same refusal: {answers}"

    # Alice takes sending back from the running app. It can ask again, and she is asked again.
    take_right_back(alice, sender.app, "people-chat wants to send messages to your contacts as you.")
    reply = sender.type(f"send|{bob_did}|after the withdrawal")
    assert reply == "refused|no-capability|missing message capability for send", f"an app still sent after its right was withdrawn: {reply}"
    approvals = len(alice.approved)
    assert sender.type("ask|send") == "granted", "the owner allowed sending again, but the app did not get it"
    assert len(alice.approved) == approvals + 1, "a withdrawn right came back without a new request in Inbox"
    again = "after a new approval " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{again}")
    assert reply.startswith("sent|"), f"a message after a new approval was not sent: {reply}"
    got = receiver.type("next")
    assert got == f"received|{reply[5:]}|{alice_did}|{again}", f"Bob's app got something else than the message after the new approval: {got}"

    held = reply[5:]
    drained = {sender.type("next") for _ in range(3)}
    assert f"delivered|{held}" in drained and f"read|{held}" not in drained, \
        f"Alice's app did not hear that the message arrived, or heard that it was read: {drained}"

    # Bob takes reading back while his app holds that message. The app hears it. When he allows it once more, the app goes
    # on after the message it had: that is when Alice's app hears `read`, and the next message comes once.
    reads = "people-chat wants to read messages that your contacts send to your apps."
    take_right_back(bob, receiver.app, reads)
    reply = receiver.type("next")
    assert reply == "refused|no-capability|missing message capability for next_event", \
        f"an app still read messages after its right was withdrawn: {reply}"
    assert receiver.type("ask|next_event") == "granted", "the owner allowed reading again, but the app did not get it"
    receiver.start("next")
    reply = sender.type("next")
    assert reply == f"read|{held}", f"Alice's app was not told that Bob's app is finished with the message it held: {reply}"
    following = "the one after it " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{following}")
    assert reply.startswith("sent|"), f"the next message was not sent: {reply}"
    got = receiver.finish()
    assert got == f"received|{reply[5:]}|{alice_did}|{following}", f"Bob's app got something else than the next message: {got}"

    # He takes it back again while the app waits. Alice's app hears `read` for the last message only once Bob's app has
    # asked for another, so then it does wait. The wait ends at once, not after its 25 seconds, and says why.
    receiver.start("next")
    heard = [sender.type("next"), sender.type("next")]
    assert heard == [f"delivered|{reply[5:]}", f"read|{reply[5:]}"], f"Alice's app was not told what became of it: {heard}"
    began = time.monotonic()
    take_right_back(bob, receiver.app, reads)
    reply = receiver.finish()
    assert reply == "refused|no-capability|the person took this right back", f"a wait went on after the withdrawal: {reply}"
    took = time.monotonic() - began
    assert took < 10, f"the wait ended {took:.0f} s after the withdrawal"
    assert receiver.type("ask|next_event") == "granted", "the owner allowed reading again, but the app did not get it"

    # The same button takes back a file that has nothing to do with messages, and what the app may attach.
    note = "a note of this Home " + os.urandom(8).hex()
    apps_home = alice.data / "managed-runtimes/home/home" / alice.data.relative_to(alice.folder)  # of the process that runs apps
    file = apps_home / NOTE.removeprefix("localhost://")
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(note)
    assert sender.type(f"ask to read|{NOTE}") == "granted", "the owner allowed the file, but the app did not get it"
    before = sender.type(f"read|{NOTE}")
    assert before == f"read|{note}", f"the app may read the file, and did not get its text: {before}"
    take_right_back(alice, sender.app, f"people-chat requests read access to {NOTE}.")
    after = sender.type(f"read|{NOTE}")
    assert after == "read refused|the grant is closed", f"an app still read a file after its right was withdrawn: {after}"
    take_right_back(alice, sender.app, f"people-chat requests read access to {PHOTO}.")
    reply = sender.type(f"attach|{bob_did}|{PHOTO}")
    assert reply == "refused|no-capability|this app may not read an attachment", f"an app attached an object it may not read any more: {reply}"

    # A message has a size limit, and an app attaches only what it may read itself.
    reply = sender.type(f"send large|{bob_did}")
    assert reply.startswith("refused|payload-too-large|"), f"a message over 32 KiB was not refused for its size: {reply}"
    reply = sender.type(f"attach|{bob_did}|localhost://WebSpaces/../escape")
    assert reply == "refused|rejected|an attachment is not a WebSpace reference", f"a path that leaves the WebSpaces was attached: {reply}"
    reply = sender.type(f"attach|{bob_did}|localhost://WebSpaces/Photos/private.png")
    assert reply == "refused|no-capability|this app may not read an attachment", f"an app attached what it may not read: {reply}"

    # The same program in an app whose manifest does not ask for messaging.
    silent = Messenger(alice, install(alice, variant(bundle, "silent-chat", asks=None), "silent-chat"))
    reply = silent.type("ask|send")
    assert reply.startswith("ask refused|"), f"an app that never declared messaging got it: {reply}"
    reply = silent.type(f"send|{bob_did}|undeclared")
    assert reply.startswith("refused|no-capability|"), f"an app that never declared messaging sent a message: {reply}"

    # Bob's computer is off, and then on again. While it is off nothing leaves, and Alice's app hears that. Her first
    # message after that reaches him: Home does not use the connection from before.
    bob.stop()
    reply = sender.type(f"send|{bob_did}|your computer is off")
    assert reply.startswith("refused|unreachable|"), f"a message to a computer that is off was not called unreachable: {reply}"
    bob.start(env=DIRECT)
    assert person(bob) == bob_did, "Bob is somebody else after his Home started again"
    receiver = Messenger(bob, program)
    assert receiver.type("ask|next_event") == "granted", "the owner allowed reading, but the app did not get it"
    back = "you are back " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{back}")
    assert reply.startswith("sent|"), f"the first message after Bob's Home started again was not sent: {reply}"
    got = receiver.type("next")
    assert got == f"received|{reply[5:]}|{alice_did}|{back}", f"Bob's app got something else after his Home started again: {got}"

    # Bob's computer starts again and nobody sent anything meanwhile. Alice's Home still remembers the connection from
    # before, and her next message arrives all the same.
    bob.stop()
    bob.start(env=DIRECT)
    assert person(bob) == bob_did, "Bob is somebody else after his Home started again"
    receiver = Messenger(bob, program)
    assert receiver.type("ask|next_event") == "granted", "the owner allowed reading, but the app did not get it"
    back = "you were quick " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{back}")
    assert reply.startswith("sent|"), f"the next message after Bob's Home started again was not sent: {reply}"
    got = receiver.type("next")
    assert got == f"received|{reply[5:]}|{alice_did}|{back}", f"Bob's app got something else after his Home started again: {got}"

    # Bob removes Alice, so Alice is no longer a verified person for Bob.
    row = contacts_of(bob)[0]
    removed = bob.app("/api/apps/people/contacts/remove", {"contact_id": row["contact_id"]}, token=bob.open_app("people"))
    assert removed.status == 200, f"Bob cannot remove Alice: {removed}"
    reply = sender.type(f"send|{bob_did}|after removal")
    assert reply.startswith("refused|rejected|"), f"a removed person could still send: {reply}"
    got = receiver.type("next")
    assert got.startswith("refused|timeout|"), f"a refused message reached Bob's app: {got}"
    return ("an app on one Home sends to a person and the app on their Home gets it, named by the Runtime, and the sender hears that it was delivered, and that it was read only once that app is finished with it; a message waits for a closed app and comes back after an app failed with it; of two apps that wait one gets it; a message whose answer comes too late is called unconfirmed, and its ID settles it; a computer that is off is unreachable, and the first message after it is on again arrives; an attachment the app may read arrives; every name that "
            "is no verified contact gets the same refusal, also after a contact is removed; an app that was not allowed, "
            "did not declare or did not pin messaging is refused, and so are the generic call for messages, one that opens its own connection, a message that is too "
            "large, and an attachment the app may not read; a person takes sending, reading and an object back from a running "
            "app in System, and the app must ask again")


with Case("BUS-2", "WEB-1", "CARRIER-1") as case:
    with case.check("BUS-2") as proven:
        proven(messages_to_people(case))

    with case.check("WEB-1") as proven:
        proven(web_access(case))

    with case.check("CARRIER-1"):
        raise NotConnected("a connection library can be signed and stored for the owner's review, but the installed "
                           "program has no loader that starts one")
