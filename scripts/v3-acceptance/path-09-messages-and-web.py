"""Path 9: messages to people and web access (BUS-2, WEB-1, CARRIER-1).

BUS-2: An app reaches other people through messages only. There is no general call to another computer yet."""
import base64
import calendar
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
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from app_interfaces import WHOLE_APP, whole_interface
import connection_modules
import people_app
import v3home
from v3home import ROOT, Case, NoResult, Outside, edit_manifest, script, sha

WEB_LIST = "/api/apps/system/www-policy"
WALLET_NEEDS = "/api/apps/wallet/web-access"
ITEM = "Mountain film"
MODEL_ANSWER = "An answer from the online model."
GATEWAY = "https://gateway.invalid"  # a name that never resolves: nothing can be sent there
APPROVE_ITEMS = "marketplace-directory-http-approve:onchain-graphql"
ADDRESS = {"base-mainnet": "0x" + "ab" * 20, "btc-mainnet": "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"}
# For the public services: Base's own wrapped-ether contract, and the Bitcoin address that manuals use as their example.
KNOWN = {"base-mainnet": "0x4200000000000000000000000000000000000006", "btc-mainnet": ADDRESS["btc-mainnet"]}
PUBLIC = {"base-mainnet": "https://mainnet.base.org", "btc-mainnet": "https://mempool.space/api",
          "items": "https://base.ela.city/api/2.0/graphql"}
PUBLISHER = "https://elastos.elacitylabs.com"  # the web gateway of the ElastOS publisher, which says where to reach it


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
                if self.path == "/graphql":  # the list of other people's items
                    media = {"uri": "ipfs://Qma6zsq5rQXK1dwtF6xvFSGNvVY8q5yGGUugH3bVTst5m8", "contentType": "video"}
                    key = "27df70c564295e2fbc1967719ffdb12e"
                    reply = {"data": {"result": {"total": 1, "data": [{
                        "__typename": "ProtectedAsset", "contractAddress": "0x1431cf1924654df027d9d7184a9e721b42a10ce4",
                        "hexTokenID": "0xba7651", "name": ITEM, "contentType": None, "price": 0.1, "priceInUSD": None,
                        "tokenURI": "ipfs://Qmci4hRgVsUg2oN254FrnG1TBCPXwbkHc2v3KKDUHSxXYi/metadata.json", "views": 7,
                        "paymentToken": "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913", "createdAt": 1790138251000,
                        "metadata": {"kid": key, "media": media},
                        "operative": {"address": "0x1aa4dd2cb9c9b784eaccedf5c679fd267cab1033", "opType": 2,
                                      "contentId": key, "access": {"listings": []}}}]}}}
                elif self.path == "/chat":  # an online model: its answer comes as a stream of events
                    parts = [{"choices": [{"delta": {"content": MODEL_ANSWER}, "finish_reason": None}]},
                             {"choices": [{"delta": {}, "finish_reason": "stop"}]}]
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write("".join(f"data: {json.dumps(part)}\n\n" for part in parts).encode() + b"data: [DONE]\n\n")
                    return
                elif self.command == "POST":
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


def stop_earlier(case):
    """A person's start has one port, so only one Home at a time can have it. The end of a Home that another check used
    says nothing about how this check started its own."""
    for earlier in case.homes:
        earlier.told.add(v3home.CURRENT[0])
        earlier.stop()


def start_web(home, *needed):
    """Start Home. Two of its addresses can be changed only by settings that a person's start does not give to Home:
    the one for Bitcoin and the one for Marketplace's list of items. No file and no page of Home changes them. So with
    a person's start they are set only where a step names them in `needed`; v3home then uses the gateway for that start.
    That is why this is the second half of WEB-1 and not the one that says how Home was started. The quick way sets both
    at every start."""
    home.start(env={name: url for name, url in home.addresses.items() if name in needed or not v3home.PERSON})


def base_address(home, allowed):
    """Point Base at this machine in the file that Home keeps for it. Home writes the file when it starts with protected
    content switched on. Each address that Home compares answers with needs an origin of its own."""
    config = home.data / "config.toml"
    config.write_text("protected_content = true\n" + config.read_text())
    start_web(home)  # nothing is allowed, so nothing is asked
    home.stop()
    file = home.data / "protected-content/chain-provider.json"
    network = json.loads(file.read_text())["protected_content_network"]
    assert network["id"] == "base-mainnet", f"the file is about another network: {network['id']}"
    text = file.read_text()
    for url in sorted(set(re.findall(r'https?://[^"]+', text)), key=len, reverse=True):
        server = allowed
        if url != network["rpc_url"]:
            server = WebServer("127.0.0.1")
            home.compared.append(server)
        text = text.replace(f'"{url}"', f'"{server.url}"')
    file.write_text(text)


def web_home(case, allowed, other):
    """A new Home whose Base address is `allowed` and, where start_web() can set it, whose Bitcoin address is `other`."""
    stop_earlier(case)
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet", "marketplace", "assistant")))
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
        "openrouter_chat_url": f"{home.models.url}/chat",
        "loopback_ca_pem": authority,
        "venice_rate_limits_url": f"{other.url}/limits", "venice_models_url": f"{other.url}/models"}))
    os.chmod(helper / "validate-fixtures.json", 0o600)
    home.addresses = {"BITCOIN_REST_URL": other.url, "ELASTOS_ONCHAIN_GRAPHQL_URL": f"{allowed.url}/graphql"}
    home.compared = []
    base_address(home, allowed)
    # From the first start on: a request for Bitcoin that Home must not send would otherwise go where nobody here looks.
    start_web(home, "BITCOIN_REST_URL")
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
    home.opener = home.token, home.jar  # the page now has this session, and opens the keys with it after the next start
    open_apps(home)


def open_apps(home):
    """What the icons do: each app gets its own launch token."""
    home.system, home.wallet = home.open_app("system"), home.open_app("wallet")


def balance(home, network, address=None):
    """What Wallet does to show a balance."""
    return home.app("/api/provider/chain/balance", {"network": network, "address": address or ADDRESS[network]},
                    token=home.wallet)


def refused(reply):
    return "does not allow web access" in reply.text or "carrier_www_unavailable" in reply.text


def read_list(home):
    reply = home.app(WEB_LIST, token=home.system)
    assert reply.status == 200, f"System cannot read the web access list: {reply}"
    return reply.json


def save_list(home, enabled, hosts, route=WEB_LIST):
    """What System's Save button does."""
    change = {"enabled": enabled, "allowed_hosts": hosts}
    assert home.app(WEB_LIST, change, token=home.system).status == 403, "the list can be changed without a fresh passkey"
    proof = home.step_up("system.www.set", change, home.system)
    saved = home.app(route, dict(change, step_up_token=proof), token=home.system)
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


def allow_from_wallet(home, allowed, other):
    """What Wallet's Allow button does: it adds the one address Home named, and nothing a page made up."""
    seen = home.app(WALLET_NEEDS, token=home.wallet)
    assert seen.status == 200 and seen.json["can_allow"], f"Wallet cannot tell its owner what it needs: {seen}"
    need = {"host": "127.0.0.1", "purpose": "balances", "network": "base-mainnet"}
    assert need in seen.json["needs"], f"Wallet is not told which address it needs: {seen}"

    def press(hosts, proof=None):
        change = {"hosts": hosts}
        proof = home.step_up("web-access.allow", change, home.wallet) if proof is None else proof
        return home.app(WALLET_NEEDS, dict(change, step_up_token=proof), token=home.wallet)

    assert press(["127.0.0.1"], "").status == 403, "Allow works without a passkey"
    assert press(["made-up.example"]).status == 403, "a page can ask for an address Home did not name"
    assert refused(balance(home, "base-mainnet")) and not allowed.asked, "an Allow that was refused still opened access"
    done = press(["127.0.0.1"])
    assert done.status == 200 and done.json == {"allowed": ["127.0.0.1"]}, f"the owner's Allow is not accepted: {done}"
    reply = balance(home, "base-mainnet")
    assert reply.status == 200 and "0x2a" in reply.text, f"the balance is still refused after Allow: {reply}"
    assert refused(balance(home, "btc-mainnet")) and not other.asked, "Allow opened more than the address it named"
    assert read_list(home)["allowed_hosts"] == ["127.0.0.1"], "Allow saved more than the address it named"
    assert need not in home.app(WALLET_NEEDS, token=home.wallet).json["needs"], "Wallet keeps asking for an allowed address"
    save_list(home, False, [])
    allowed.asked.clear()


def approve_items(home):
    """Marketplace may read the list of items only after the owner approved that in Inbox. The approval is no permission
    for an address: the web access list still decides that."""
    inbox = home.open_app("inbox")
    seen = home.app("/api/apps/inbox/summary", token=inbox)
    assert seen.status == 200 and APPROVE_ITEMS in seen.text, f"Inbox does not ask the owner about the list of items: {seen}"
    done = home.app("/api/apps/inbox/actions", {"action_id": APPROVE_ITEMS}, token=inbox)
    assert done.status == 200, f"the owner cannot approve the list of items in Inbox: {done}"


def in_a_browser(home, item, hosts, gone=False):
    """The owner in Home's own page: reads the sentence, presses Allow, reads the box, uses the passkey, sees the item.
    With `gone` only the sentence, and no item. Returns the ended program."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = v3home.browser_node()
    if not node:
        raise Outside("tool", "this machine has no node or no browser library, so nobody pressed Allow")
    # The repository's own loader takes Playwright from where ELASTOS_PLAYWRIGHT_MODULE says; run.py sets it.
    names = ("ELASTOS_PLAYWRIGHT_MODULE", "BEHAVIOUR_INPUTS", "BROWSER_OPERATOR_PLAYWRIGHT_CORE", "RUNNER_TEMP", "BRAVE_BIN")
    chosen = {name: os.environ[name] for name in names if name in os.environ}
    key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                         check=True, capture_output=True).stdout
    home.passkey.count += 1000
    owner = {"name": "Owner", "id": base64.b64encode(home.passkey.id).decode(), "key": base64.b64encode(key).decode(),
             "count": home.passkey.count, "hosts": hosts, "gone": gone}
    pictures = home.folder / "pictures"
    pictures.mkdir(exist_ok=True)
    # The passkey goes through standard input: a command line can be read by others.
    done = subprocess.run([node, str(ROOT / "scripts/web-access-browser.mjs"), home.origin, item, str(pictures)],
                          env=dict(home.env, HOME=str(real), **chosen),
                          input=json.dumps(owner), capture_output=True, text=True, timeout=600)
    home.passkey.count += 1000
    home.record(home.running, "Marketplace in a browser")
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {done.stderr[-400:]}")
    return done


def seen_in_the_page(done, passes=2):
    assert done.returncode == 0, f"Marketplace in Home's page: {done.stderr[-900:]}"
    assert done.stdout.count("PASS ") == passes, f"not everything was tried: {done.stdout}"


def allow_from_marketplace(home, allowed):
    """What Marketplace does on an updated Home: its page asks, the owner allows, and other people's items appear."""
    home.stop()
    start_web(home, "ELASTOS_ONCHAIN_GRAPHQL_URL")
    sign_in(home)
    token, needs = home.open_app("marketplace"), "/api/apps/marketplace/web-access"

    def shelf():
        """What the page reads for Media: whether it shows Media at all, and the items it puts there."""
        policy = home.app("/api/capsules/catalog", token=token).json["policy"]
        reply = home.app("/api/apps/marketplace/items", token=token)
        assert reply.status == 200, f"Marketplace cannot ask for items: {reply}"
        return [item["displayName"] for item in reply.json["items"]] if policy["protected_content"] is True else None

    def nobody_asked():
        assert shelf() == [], "Media is off, or shows an item before the owner allowed its address"
        asked = [path for server in (allowed, *home.compared) for path in server.asked]
        assert not asked, f"Media asked an address nobody allowed: {asked}"

    for server in (allowed, *home.compared):
        server.asked.clear()
    nobody_asked()
    approve_items(home)
    nobody_asked()
    seen = home.app(needs, token=token)
    assert seen.status == 200 and seen.json["can_allow"], f"Marketplace cannot ask the owner: {seen}"
    asked_for = {(row["purpose"], row["host"]) for row in seen.json["needs"]}
    assert {("items", "127.0.0.1"), ("purchases", "127.0.0.1")} <= asked_for, f"Marketplace does not ask for what Media needs: {seen}"
    hosts = list(dict.fromkeys(row["host"] for row in seen.json["needs"]))  # the button sends all that the page names
    assert set(hosts) <= {"127.0.0.1", "localhost", "gateway.invalid"}, f"this test would reach a real address: {hosts}"
    seen_in_the_page(in_a_browser(home, ITEM, hosts))
    assert shelf() == [ITEM] and allowed.asked, "Media shows no item after the owner allowed its address"
    assert not home.app(needs, token=token).json["needs"], "Marketplace keeps asking for what the owner allowed"
    save_list(home, False, [])
    for server in (allowed, *home.compared):
        server.asked.clear()
    nobody_asked()


def public(what, body, good):
    """What a public service answers to this test itself. A service that is down proves nothing about Home."""
    try:
        request = urllib.request.Request(PUBLIC[what] + (f"/address/{KNOWN[what]}" if what == "btc-mainnet" else ""),
                                         data=json.dumps(body).encode() if body else None,
                                         headers={"Content-Type": "application/json", "User-Agent": "v3-acceptance"})
        with urllib.request.urlopen(request, timeout=30) as answer:
            found = good(json.load(answer))
    except OSError as error:
        raise Outside("service", f"not proven: the public service at {PUBLIC[what]} gives no answer: {error}") from error
    except (ValueError, LookupError, TypeError) as error:
        raise NoResult(f"not proven: the public service at {PUBLIC[what]} answers something else: {error}") from error
    if found is None:
        raise NoResult(f"not proven: the public service at {PUBLIC[what]} has nothing to show")
    return found


def same_item(contract, number):
    return contract.lower(), int(number, 16)


def public_items():
    """The items of the public list that a Home could show, as {(contract, number)}."""
    asked = {"query": "query($query: NFTItemQueryInput, $filters: FilterPaginationInput) { result: fetchNFTItems(query: "
                      "$query, filters: $filters) { data { __typename ... on ProtectedAsset { contractAddress hexTokenID "
                      "unpublished } } } }",
             "variables": {"query": {"type": "single", "variant": "drm", "filterby": []},
                           "filters": {"limit": 60, "offset": 0}}}
    return public("items", asked, lambda reply: {
        same_item(row["contractAddress"], row["hexTokenID"]) for row in reply["data"]["result"]["data"]
        if row.get("contractAddress") and row.get("hexTokenID") and not row.get("unpublished")} or None)


def public_base():
    asked = {"jsonrpc": "2.0", "id": 1, "method": "eth_getBalance", "params": [KNOWN["base-mainnet"], "latest"]}
    return public("base-mainnet", asked, lambda reply: int(reply["result"], 16))


def public_bitcoin():
    return public("btc-mainnet", None, lambda reply: sum(
        reply[part]["funded_txo_sum"] - reply[part]["spent_txo_sum"] for part in ("chain_stats", "mempool_stats")))


def real_answer(ask, good, service):
    """Home's answer from a public service that the owner allowed. A busy service gets a few tries. When Home still has
    none, the service itself is asked: if that is down nothing is proven, and if it answers, Home is wrong."""
    for _ in range(5):
        reply = ask()
        assert not refused(reply), f"Home still refuses what the owner allowed: {reply}"
        if reply.status == 200 and good(reply.json):
            return reply.json
        time.sleep(5)
    service()
    raise AssertionError(f"the public service answers this test, but Home shows nothing from it: {reply}")


def says_no(home, network, host):
    reply = balance(home, network, KNOWN[network])
    assert refused(reply) and f"This Home does not allow web access to {host}." in reply.text, \
        f"Home does not refuse {host} in plain words: {reply}"


def public_marketplace(home):
    """Other people's real items: none before the owner's yes, at least one after it, none once it is taken back."""
    token = home.open_app("marketplace")

    def items():
        return home.app("/api/apps/marketplace/items", token=token)

    def none(when):
        reply = items()
        assert reply.status == 200 and reply.json["items"] == [] and refused(reply), f"{when} Marketplace: {reply}"

    assert items().json["items"] == [], "Marketplace shows an item before the owner allowed anything"
    approve_items(home)
    none("before the owner's yes")
    seen = home.app("/api/apps/marketplace/web-access", token=token)
    assert seen.status == 200 and seen.json["can_allow"], f"Marketplace cannot ask the owner: {seen}"
    asked_for = {(row["purpose"], row["host"]) for row in seen.json["needs"]}
    assert ("items", PUBLIC["items"].split("/")[2]) in asked_for, f"Marketplace does not name the public list: {seen}"
    hosts = list(dict.fromkeys(row["host"] for row in seen.json["needs"]))
    public_items()  # nothing to see in the browser while the list is down
    done = in_a_browser(home, "-", hosts)
    if done.returncode:
        public_items()
    seen_in_the_page(done)
    listed = real_answer(items, lambda reply: reply["items"], public_items)["items"]
    known = public_items()
    assert any(same_item(item["ledger"], item["tokenId"]) in known for item in listed), \
        "none of the items that Home shows is on the public list"
    save_list(home, False, [])
    none("after the owner took the yes back")
    seen_in_the_page(in_a_browser(home, "-", hosts, gone=True), passes=1)


def public_balances(home, hosts):
    """Real balances: only from the addresses on the list, and at once when one is taken away or put back."""
    base, bitcoin = hosts["base-mainnet"], hosts["btc-mainnet"]

    def base_works():
        real_answer(lambda: balance(home, "base-mainnet", KNOWN["base-mainnet"]),
                    lambda reply: int((reply.get("data") or {}).get("balance_hex", "0"), 16) > 0, public_base)

    def bitcoin_works():
        for _ in range(3):  # somebody may send to this address between the two questions
            told = real_answer(lambda: balance(home, "btc-mainnet", KNOWN["btc-mainnet"]),
                               lambda reply: isinstance((reply.get("data") or {}).get("balance_sats"), int), public_bitcoin)
            real = public_bitcoin()
            if told["data"]["balance_sats"] == real:
                return
        raise AssertionError(f"Home shows {told['data']['balance_sats']} for Bitcoin, the public service {real}")

    save_list(home, True, [base, bitcoin])
    base_works()
    bitcoin_works()
    save_list(home, True, [base])
    says_no(home, "btc-mainnet", bitcoin)
    base_works()
    save_list(home, True, [base, bitcoin])
    bitcoin_works()


def public_gateway():
    """Which publisher the real gateway speaks for, asked by this test itself: its node, and the ticket that reaches it."""
    try:
        with urllib.request.urlopen(PUBLISHER + "/.well-known/elastos/carrier-bootstrap.json?role=publisher", timeout=30) as reply:
            told = json.load(reply)
        assert re.fullmatch(r"[0-9a-f]{64}", told["node_id"])
        return told["node_id"], told["ticket"].strip()
    except OSError as error:
        raise Outside("service", f"not proven: the public gateway at {PUBLISHER} gives no answer: {error}") from error
    except (ValueError, LookupError, AssertionError) as error:
        raise NoResult(f"not proven: the public gateway at {PUBLISHER} answers something else: {error}") from error


def out_of_date(node):
    """A ticket for the same publisher at an address where nobody answers, as an old installation may have it."""
    ticket = {"endpoints": [{"id": node, "addrs": [{"Ip": "127.0.0.1:9"}]}]}
    return base64.b32encode(json.dumps(ticket).encode()).decode().rstrip("=").lower()


def trust_the_publisher(home):
    """Before the first start: this Home's source is one whose publisher has the real gateway and has moved since."""
    home.node, _ = public_gateway()
    place = home.data / "sources.json"
    trusted = json.loads(place.read_text())
    trusted["sources"][0].update(gateways=[PUBLISHER], publisher_node_id=home.node, connect_ticket=out_of_date(home.node))
    place.write_text(json.dumps(trusted))


def real_gateway(home, allowed):
    """A person opens a content link that only the publisher could have. Home does not reach the publisher, and its gateway
    knows the new address. Home asks it only while the owner allows it, and tells the owner in Inbox what it would need."""
    place, host = home.data / "sources.json", PUBLISHER.split("/")[2]

    def ticket():
        return json.loads(place.read_text())["sources"][0]["connect_ticket"]

    def open_a_link():
        """The link names content that nobody has, so each one is new and Home keeps no answer from before."""
        content, began = script("holder-canary-fixture").raw_cid(os.urandom(32)), time.monotonic()
        reply = home.get(f"/ipfs/{content}")
        print(f"a link that only the publisher could have: {time.monotonic() - began:.0f} s, {reply}", file=sys.stderr)
        assert reply.status >= 400, f"content that nobody has was found: {reply}"

    def cards():
        reply = home.app("/api/apps/inbox/summary", token=home.open_app("inbox"))
        return [entry for entry in reply.json["notifications"]["entries"] if entry["kind"] == "carrier_www_refusal"]

    def refused_again(when):
        """A link opened now comes to Home's web gate, and the gate says no: Inbox has a new card that names the gateway.
        Home asks for a new address only when it could not reach the publisher, so a person may have to try again."""
        before, new = {card["id"] for card in cards()}, []

        def tells():
            open_a_link()
            new[:] = [card for card in cards() if host in card["body"] and card["id"] not in before]
            return new
        home.until(tells, 120)
        assert ticket() == old, f"Home asked a web gateway that its owner did not allow {when}"
        assert new and "Open System > Models > Web access." in new[0]["body"], \
            f"Home does not tell its owner about the gateway {when}: {cards()}"

    old = out_of_date(home.node)
    assert ticket() == old and not any(host in card["body"] for card in cards()), \
        "the gateway was asked before anybody opened a link"
    save_list(home, True, allowed)
    refused_again("before the yes")

    # What the gateway tells this test is what Home must have stored. It may give out a new ticket in between.
    given = {public_gateway()[1]}

    def refreshed():
        open_a_link()
        return ticket() != old
    save_list(home, True, sorted([*allowed, host]))
    learned = home.until(refreshed, 120)
    given.add(public_gateway()[1])
    assert learned, "the public gateway answers this test, but Home learns nothing from it after the owner's yes"
    assert ticket() in given, "Home stored something else than the ticket that the publisher's gateway gives out"
    padded = ticket().upper()
    known = json.loads(base64.b32decode(padded + "=" * (-len(padded) % 8)))
    assert {endpoint["id"] for endpoint in known["endpoints"]} == {home.node}, f"Home took a ticket for somebody else: {known}"

    # Taken back: with the old ticket in place again, Home stays without the new one, although the gateway still answers.
    save_list(home, True, allowed)
    trusted = json.loads(place.read_text())
    trusted["sources"][0]["connect_ticket"] = old
    place.write_text(json.dumps(trusted))
    refused_again("any more")
    public_gateway()


def web_access(case):
    """The half that says how Home was started: no setting and no address of this test, so Home has the real public ones."""
    stop_earlier(case)
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet", "marketplace")))
    home = case.home("public")
    # This Home looks for content that it does not have. A real kubo says so at once. The usual stand-in never answers,
    # and the time in which Home asks the publisher would run out before.
    home.kubo = "echo 'no kubo in this test' >&2; exit 1"
    home.install()
    config = home.data / "config.toml"  # Marketplace shows other people's items only with protected content switched on
    config.write_text("protected_content = true\n" + config.read_text())
    trust_the_publisher(home)
    home.start()
    home.enrol()
    open_apps(home)
    assert not read_list(home)["enabled"], "a Home where nobody set a list answers that web access is on"
    seen = home.app(WALLET_NEEDS, token=home.wallet)
    assert seen.status == 200, f"Wallet cannot tell its owner what it needs: {seen}"
    hosts = {need["network"]: need["host"] for need in seen.json["needs"] if need["purpose"] == "balances"}
    for network in KNOWN:
        assert hosts.get(network) == PUBLIC[network].split("/")[2], f"Wallet does not name the public address: {seen}"
        says_no(home, network, hosts[network])
    public_marketplace(home)
    public_balances(home, hosts)
    real_gateway(home, [hosts["base-mainnet"]])
    return ("with the real public addresses Marketplace shows no item before the owner's yes and says why, a real item "
            "after Allow in a browser, and none once the yes is taken back; Bitcoin's real balance comes only while its "
            "address is on the list, and Base goes on working without it; a content link makes Home ask the publisher's real "
            "web gateway only while the owner allows it, and Inbox names it before")


def own_servers(case):
    """The half that counts who was asked, with this test's own servers in place of the public ones."""
    allowed, other = WebServer("127.0.0.1"), WebServer("localhost")
    home = web_home(case, allowed, other)

    assert not notices(home), "a new Home shows the notice for updated Homes"
    first = read_list(home)
    for network in ADDRESS:
        reply = balance(home, network)
        assert refused(reply), f"a new Home asked an outside address for a {network} balance: {reply}"
        assert reply.json["code"] == "carrier_www_unavailable", f"a new Home refused for another reason: {reply}"
    assert not first["enabled"], "a Home where nobody set a list answers that web access is on"
    sent = [path for server in (allowed, other, *home.compared) for path in server.asked]
    assert not sent, f"a new Home sent {sent}"

    another_app_cannot_save(home)
    allow_from_wallet(home, allowed, other)

    save_list(home, True, ["127.0.0.1"], route="/api/home/system/carrier-www")
    another_app_cannot_save(home)
    home.stop()
    start_web(home, "BITCOIN_REST_URL")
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
    home.stop()
    start_web(home, "BITCOIN_REST_URL")
    sign_in(home)
    save_list(home, True, ["127.0.0.1"])
    reply = balance(home, "btc-mainnet")
    assert refused(reply) and not other.asked, f"an address that is not on the list was asked: {reply} {other.asked}"
    save_list(home, True, ["127.0.0.1", "localhost"])
    finished_page_disturbs_nothing(home, allowed, other)
    other.asked.clear()
    save_list(home, True, ["127.0.0.1"])
    reply = balance(home, "btc-mainnet")
    assert refused(reply) and not other.asked, f"an address was asked after the owner took it back: {reply} {other.asked}"
    signed_gateways(home)
    save_list(home, True, ["127.0.0.1"])
    reply = balance(home, "base-mainnet")
    assert reply.status == 200 and "0x2a" in reply.text, f"allowing the address again does not work: {reply}"

    hosted_model(home, home.models, other)
    updated_home_says_so_once(home)
    allow_from_marketplace(home, allowed)
    return ("a new Home refuses every outside request; Wallet's Allow adds only the address Home named; an updated Home tells its owner once, and in a real browser the owner presses Allow in Marketplace, confirms with the passkey, and the item appears; the owner saves the list in System, it survives a restart and "
            "another app cannot change it; an address works once the owner allows it with a passkey, another "
            f"one, a redirect to it and a removed one are refused at once; proven with a wallet balance, an encrypted online model "
            "connection and the answers of that model in Assistant")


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
        start_web(home)
    except AssertionError:
        logs = (home.folder / "home.log", home.data / "update-controller/runtime.log")  # the quick way, a person's start
        said = "".join(log.read_text(errors="replace") for log in logs if log.is_file())
        assert "gateway signature is invalid" in said, f"Home stopped for another reason: {home.last_log()}"
    else:
        raise AssertionError("Home started with a gateway list that was changed after it was signed")
    home.stop()
    file.write_bytes(signed)
    start_web(home)
    sign_in(home)
    assert gateway_list(home)[1] == [GATEWAY], "the signed gateways did not survive a restart"
    # A Home from before this list was signed has the owner's hosts and no such file.
    home.stop()
    file.unlink()
    start_web(home)
    sign_in(home)
    assert gateway_list(home)[1] == [GATEWAY], "an updated Home lost a gateway that its owner already allowed"


def notices(home):
    reply = home.app("/api/apps/inbox/summary", token=home.open_app("inbox"))
    assert reply.status == 200, f"the owner cannot read Inbox: {reply}"
    return [entry["id"] for entry in reply.json["notifications"]["entries"] if entry["kind"] == "web_access_notice"]


def updated_home_says_so_once(home):
    """A Home from before owners were asked has an owner and no list. Its owner gets one notice, and can put it away."""
    home.stop()
    for file in ("web-access-notice.json", "carrier/www-policy.json"):
        (home.data / file).unlink()
    start_web(home)
    sign_in(home)
    shown = notices(home)
    assert len(shown) == 1, f"an updated Home does not tell its owner that apps wait for permission: {shown}"
    put_away = home.app("/api/apps/inbox/actions", {"action_id": f"notification-dismiss:{shown[0]}"}, token=home.open_app("inbox"))
    assert put_away.status == 200, f"the notice cannot be put away: {put_away}"
    home.stop()
    start_web(home)
    sign_in(home)
    assert not notices(home), "the notice came back after the owner put it away"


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
    count = len(allowed.asked)
    reply = connect("openrouter")
    assert len(allowed.asked) == count + 1, f"the redirect test did not reach the model service: {reply}"
    assert "Runtime blocked this hosted route" in reply.text, f"the redirect was not what stopped model setup: {reply}"
    assert not other.asked, f"model setup followed a redirect: {other.asked}"
    allowed.redirect = None
    ends_at_once(home, allowed, lambda: connect("openrouter"))
    answers_of_online_model(home, allowed, seen["openrouter"])


def answers_of_online_model(home, service, offer):
    """The owner saves the connection in System and writes to the model in Assistant. Here the confined model helper asks,
    and Home sends the request for it: each prompt is held against the owner's list again, also while it is answered."""
    def ask():
        """Assistant's answer from the model: the ended run as its page reads it."""
        def model(call, **body):
            number = f"model-v1:{int(time.time() * 1000)}:{os.urandom(8).hex()}"
            return home.app(f"/api/provider/model/{call}", dict(body, request_id=number), token=assistant)

        begun = model("runs_create", offer_id=offer, operation="text.generate", input={
            "schema": "elastos.model.input.text/v1", "prompt": "Say something."})
        assert begun.status == 200 and begun.json["status"] == "ok", f"Assistant's prompt was not taken: {begun}"
        told = []

        def finished():
            told[:] = [model("runs_get", run_id=begun.json["data"]["run_id"])]
            return told[0].status == 200 and told[0].json["data"].get("terminal")
        assert home.until(finished, v3home.LIMIT), f"the run of the online model does not end: {told}"
        return told[0]

    def shown():
        """What System says about this connection, and whether it offers online models at all."""
        told = home.app("/api/apps/system/ai-provider", token=home.system).json
        assert told["hosted_external_https"] == "consent_required", f"System offers no online models: {told}"
        return [row["egress_state"] for row in told["connections"] if row["id"] == offer]

    save_list(home, True, ["127.0.0.1"])
    saved = home.app("/api/apps/system/ai-provider", {"provider": "openrouter", "api_key": "test-key", "model": "test/model",
                                                      "id": offer}, token=home.system)
    assert saved.status == 200, f"the owner cannot save the checked connection: {saved}"
    assistant = home.open_app("assistant")
    service.asked.clear()
    reply = ask()
    # System names the service's public address, and this test's server stands in for it.
    assert shown() == ["web_access_required"], f"System does not ask for the address of the saved connection: {shown()}"
    assert MODEL_ANSWER in reply.text and service.asked == ["/chat"], f"the online model does not answer: {reply.json['data']['terminal']} {service.asked}"
    save_list(home, True, ["openrouter.ai"])
    assert shown() == ["ready"], f"System does not say that the connection can be used: {shown()}"
    service.asked.clear()
    reply = ask()
    assert refused(reply) and not service.asked, f"a prompt left Home without permission: {reply} {service.asked}"
    save_list(home, True, ["127.0.0.1"])
    ends_at_once(home, service, ask)
    service.asked.clear()
    assert refused(ask()) and not service.asked, f"prompts leave Home after the permission was removed: {service.asked}"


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
BUS_V1_END = "2027-03-31"  # the first day on which apps for the first app interface, elastos:bus@v1, are refused
STRANGER = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"  # a valid key that belongs to no contact


class Messenger:
    """The message app of one person, open in their Home. With its name, that person opened it among the apps that Home
    shows. Without one, a developer started it by its content ID."""

    def __init__(self, home, cid, name=None):
        if name:
            app = home.open_from_launcher(name, cid)
        else:
            launched = home.launch(cid)
            assert launched.status == 200, f"the message app does not start: {launched}"
            app = launched.json["id"]
        self.home, self.app, self.count = home, app, 0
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

    def asks_in_words(self, verb, sentence):
        """The app asks for a right of messaging, and Inbox tells its person in words what they are about to allow."""
        self.start(f"ask|{verb}")
        inbox = self.home.open_app("inbox")
        shown = lambda: self.home.app("/api/apps/inbox/summary", token=inbox).text
        assert self.home.until(lambda: "capability-approve-request:" in shown()), "the app's question is not in Inbox"
        assert sentence in shown(), f"Inbox does not say what the person is about to allow: {sentence}"
        return self.finish()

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
    new = Messenger(messenger.home, cid, "people-chat")
    assert new.app != messenger.app, "Home opened the failed app again instead of a new one"
    assert new.type("ask|next_event") == "granted", "the owner allowed reading again, but the app did not get it"
    return new


def people_home(case, name):
    """An installed Home whose direct address stays the same when it starts again."""
    with contextlib.closing(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]

    def edit(home):
        (home.data / "config.toml").write_text(f'carrier_bind_addr = "127.0.0.1:{port}"\n')
        people_app.lay_out(home)
    home = case.home(name).install(edit)
    people_app.record(home)
    return home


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


def person(home):
    """The name other people use to add this person: what People shows as "Your ID"."""
    return people_app.People(home).own_id()


def contacts_of(home):
    return people_app.connected(home)


def become_contacts(alice, bob):
    """Alice adds Bob in People and Bob accepts in Inbox."""
    people_app.People(alice).ask(person(bob))
    people_app.accept(bob)
    for home in (alice, bob):
        if not home.until(lambda: contacts_of(home)):
            raise NoResult("the two people never became contacts")


def the_old_contract_brings_no_messages(home):
    """An app on the Bus v2 contract that also imports the messaging interface."""
    home.run("capsule", "init", "old-contract")
    project = home.folder / "old-contract"
    whole_interface(project)
    (project / "src/lib.rs").write_text(WHOLE_APP)
    home.build_app(project)
    plain = project / "dist/bundle"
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
        pins[f"elastos:{package}"] = sha(project / "wit" / name / "package.wit")
    edit_manifest(project, wit_interfaces=pins, asks=[{"resource": INBOX + verb, "actions": ["message"]} for verb in ("send", "next_event")]
                  + [{"resource": object, "actions": ["read"]} for object in (PHOTO, NOTE)])
    home.build_app(project)
    return project / "dist/bundle"


def variant(bundle, name, component=None, **manifest):
    """The same built app under another name, with another manifest or program file."""
    folder = bundle.parent.parent.parent / name / "bundle"
    shutil.copytree(bundle, folder, ignore=shutil.ignore_patterns("record.json"))
    edit_manifest(folder, name=name, **manifest)
    if component is not None:
        program = folder / json.loads((folder / "capsule.json").read_text())["entrypoint"]
        program.chmod(0o644)
        program.write_bytes(component)
    return folder


def program_of(bundle):
    return (bundle / json.loads((bundle / "capsule.json").read_text())["entrypoint"]).read_bytes()


def install(home, bundle, name="people-chat", add=False):
    """Each Home signs with its own publisher's key, so it signs a copy without the record of another publisher. With
    `add` its owner also adds the app to Home, so that Home shows it."""
    folder = home.folder / "to-sign" / name / "bundle"
    shutil.copytree(bundle, folder, ignore=shutil.ignore_patterns("record.json"))
    bundle = folder
    accepted, cid = home.install_app(bundle, name)
    assert accepted, f"the app is refused at install: {cid}"
    if add:
        home.add_app(bundle, cid)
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


def a_general_call_is_refused(home, bundle):
    """Apps reach a person through messages only. A general call to another computer is refused by its name, whichever way
    an app asks for it: with the Bus v2 contract, beside the interfaces it pins, or as an interface it pins."""
    call, kept = "elastos:carrier/call@0.1.0", json.loads((bundle / "capsule.json").read_text())["wit_interfaces"]
    _, plain = home.new_app("old-call")
    asks = wasm(10, wasm_name(call) + b"\x03\x01")
    for name, app in (("bus2-call", variant(plain, "bus2-call", program_of(plain) + asks)),
                      ("pinned-call", variant(bundle, "pinned-call", program_of(bundle) + asks))):
        accepted, cid = home.install_app(app, name)
        launched = home.launch(cid) if accepted else cid
        assert not accepted or launched.status != 200, "an app that asks for a general call to another computer started"
        assert re.search(rf'component import \\?"{re.escape(call)}\\?" is not allowed', str(launched)), \
            f"refused, but not because of the call: {launched}"
    pins = dict(kept, **{"elastos:carrier@0.1": "0" * 64})
    accepted, why = home.install_app(variant(bundle, "named-call", wit_interfaces=pins), "named-call")
    assert not accepted and "elastos:carrier@0.1" in str(why), f"an app may pin an interface that Home does not have: {why}"


def another_day(home):
    """A way to run the installed program as if it were another day: run(moment, *words) gives (exit code, output,
    errors). The program itself and this computer's clock stay as they are; other_day.c says how."""
    place, source = home.folder / "other-day", ROOT / "scripts/v3-acceptance/other_day.c"
    place.mkdir()
    mac = sys.platform == "darwin"
    if not shutil.which("cc"):
        raise Outside("tool", "this machine has no C compiler, so nobody could see what Home does on another day")
    for name, options in (("moved", ["-dynamiclib"] if mac else []), ("show", ["-DSHOW"])):
        built = subprocess.run(["cc", "-O1", *options, "-o", str(place / name), str(source)], capture_output=True, text=True)
        if built.returncode:
            raise NoResult(f"the helper for another day does not build: {built.stderr[-300:]}")

    def on(moment, *program):
        seconds = str(calendar.timegm(time.strptime(moment, "%Y-%m-%d %H:%M")) - int(time.time()))
        settings = dict(home.env, OTHER_DAY=seconds, DYLD_INSERT_LIBRARIES=str(place / "moved")) if mac else home.env
        start = [] if mac else [str(place / "moved"), seconds]
        return subprocess.run([*start, *map(str, program)], stdin=subprocess.DEVNULL, capture_output=True, text=True,
                              env=settings, cwd=home.folder, timeout=v3home.LIMIT)

    def run(moment, *words):
        heard = on(moment, place / "show").stdout.strip()
        if not heard.isdigit() or time.strftime("%Y-%m-%d", time.gmtime(int(heard))) != moment.split()[0]:
            raise NoResult(f"a program cannot be shown another day on this machine: {heard}")
        home.tell()
        program = home.installed()
        done = on(moment, home.elastos, *words)
        home.record(program, f"command {words[0]} on another day")
        assert done.returncode >= 0 and "panicked at" not in done.stderr, \
            f"`elastos {words[0]}` crashed: {v3home.said(done.stderr)}"
        return done.returncode, done.stdout, done.stderr
    return run


def the_first_interface_has_an_end(home):
    """Home names the day on which apps for elastos:bus@v1 end. They work until that day and not from it on, those that
    are installed included."""
    for page in ("CAPSULE_AUTHORING.md", "CAPSULE_MODEL.md"):
        told = [part for part in (ROOT / "docs" / page).read_text().split("\n\n") if "BUS_V1_REMOVAL_DATE" in part]
        assert told and all(set(re.findall(r"\d{4}-\d\d-\d\d", part)) == {BUS_V1_END} for part in told), \
            f"docs/{page} does not name {BUS_V1_END} as the end of elastos:bus@v1"
    notice = f"elastos:bus@v1 is deprecated and will be removed on {BUS_V1_END}. Use elastos:bus@2.0.0."
    ended = f"elastos:bus@v1 was removed on {BUS_V1_END}. Use elastos:bus@2.0.0."
    assert notice in home.run("init", "--type", "wasm", "first-today"), "a developer who begins such an app is not told when it ends"
    bundle = home.folder / "first-app/bundle"
    shutil.copytree(ROOT / "elastos/tests/fixtures/components/asks-nothing/bundle", bundle)
    accepted, cid = home.install_app(bundle, "asks-nothing")
    assert accepted, f"an app for elastos:bus@v1 is refused before its end: {cid}"
    code, out, err = home.command("run", "--bundle", cid)
    assert code == 0 and notice in out + err, \
        f"an app for elastos:bus@v1 does not run, or nobody is told when it ends: {v3home.said(err or out)}"

    on = another_day(home)
    signed, signature = home.sign(bundle)
    steps = {"an installed app runs": ("run", "--bundle", cid),
             "an app is installed": ("stage-bundle", bundle, "--signature", signature),
             "an app is begun": ("init", "--type", "wasm", "first-other-day")}
    for what, words in steps.items():
        code, out, err = on("2027-03-30 23:00", *words)
        assert code == 0 and notice in out + err, \
            f"not so on the last day of elastos:bus@v1, or without its notice: {what}: {v3home.said(err or out)}"
    shutil.rmtree(home.folder / "first-other-day")
    for moment in (f"{BUS_V1_END} 00:00", "2028-02-29 12:00"):
        for what, words in steps.items():
            code, out, err = on(moment, *words)
            assert code != 0, f"{what} for elastos:bus@v1 on {moment}, although it ended on {BUS_V1_END}"
            assert ended in out + err, \
                f"on {moment} the refusal does not say that elastos:bus@v1 has ended: {v3home.said(err or out)}"
        assert not (home.folder / "first-other-day").exists(), "a refused start of an app left a project behind"
    code, out, err = on(f"{BUS_V1_END} 00:00", "capsule", "init", "next-interface")
    assert code == 0 and BUS_V1_END not in out + err, \
        f"the next app interface ended with the first one: {v3home.said(err or out)}"


def read_of(object):
    """The words of System for the right to read this object."""
    return f'read "{object}"'


def take_right_back(home, app, does):
    """What "Take back" in System does: one right less, and the app and its other rights stay."""
    path, system = "/api/apps/system/app-rights", home.open_app("system")
    listed = home.app(path, token=system)
    assert listed.status == 200, f"System does not show what the running apps may do: {listed}"
    rows = [row for row in listed.json["apps"] if row["launch"] == app]
    rights = [right["id"] for row in rows for right in row["rights"] if right["does"] == does]
    assert len(rights) == 1, f"System does not show this right once, in plain words: {listed.json}"
    change = {"launch": app, "right": rights[0]}
    other = home.app(path + "/withdraw", change, token=home.open_app("inbox"))
    assert other.status in (401, 403), f"another app than System could take a right back: {other}"
    done = home.app(path + "/withdraw", change, token=system)
    assert done.status == 200 and "still" not in done.json, f"the person cannot take the right back: {done}"
    kept = [right["id"] for row in listed.json["apps"] for right in row["rights"] if right["id"] != rights[0]]
    left = [right["id"] for row in done.json["apps"] for right in row["rights"]]
    assert left == kept, f"not just this one right is gone: {done.json}"


def messages_to_people(case):
    alice, bob = people_home(case, "alice"), people_home(case, "bob")
    join_homes(alice, bob)
    become_contacts(alice, bob)
    alice_did, bob_did = person(alice), person(bob)
    bundle = message_app(alice)
    messaging_must_be_pinned(alice, bundle)
    the_old_contract_brings_no_messages(alice)
    a_general_call_is_refused(alice, bundle)
    the_first_interface_has_an_end(alice)

    socket_app = variant(bundle, "socket-chat", opens_a_connection(program_of(bundle)))
    accepted, cid = alice.install_app(socket_app, "socket-chat")
    launched = alice.launch(cid) if accepted else cid
    assert not accepted or launched.status != 200, "an app that opens its own connection started"
    assert "wasi:sockets/tcp@0.2.0" in str(launched), f"refused, but not because of the connection: {launched}"

    chat = install(alice, bundle, add=True)
    sender = Messenger(alice, chat, "people-chat")
    program = install(bob, bundle, add=True)
    reply = sender.type(f"send|{bob_did}|too early")
    assert reply.startswith("refused|no-capability|"), f"the app sent a message before the owner allowed it: {reply}"
    assert sender.asks_in_words("send", "wants to send messages to your contacts as you.") == "granted", \
        "the owner allowed sending, but the app did not get it"

    # Bob's app is closed when Alice sends. He opens it afterwards.
    early = "while you were away " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{early}")
    assert reply.startswith("sent|"), f"a message to Bob, whose app is closed, was not sent: {reply}"
    early_id = reply[5:]
    receiver = Messenger(bob, program, "people-chat")
    reply = receiver.type("next")
    assert reply.startswith("refused|no-capability|"), f"the app read messages before the owner allowed it: {reply}"
    for messenger in (sender, receiver):
        assert messenger.asks_in_words("next_event", "wants to read messages that your contacts send to your apps.") == "granted", \
            "the owner allowed reading, but the app did not get it"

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
    take_right_back(alice, sender.app, "send messages to your contacts as you")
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
    reads = "read messages that your contacts send to your apps"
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
    assert reply == "refused|no-capability|this right was taken back", f"a wait went on after the withdrawal: {reply}"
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
    take_right_back(alice, sender.app, read_of(NOTE))
    after = sender.type(f"read|{NOTE}")
    assert after == "read refused|the grant is closed", f"an app still read a file after its right was withdrawn: {after}"
    take_right_back(alice, sender.app, read_of(PHOTO))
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
    receiver = Messenger(bob, program, "people-chat")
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
    receiver = Messenger(bob, program, "people-chat")
    assert receiver.type("ask|next_event") == "granted", "the owner allowed reading, but the app did not get it"
    back = "you were quick " + os.urandom(8).hex()
    reply = sender.type(f"send|{bob_did}|{back}")
    assert reply.startswith("sent|"), f"the next message after Bob's Home started again was not sent: {reply}"
    got = receiver.type("next")
    assert got == f"received|{reply[5:]}|{alice_did}|{back}", f"Bob's app got something else after his Home started again: {got}"

    # Bob removes Alice, so Alice is no longer a verified person for Bob.
    people_app.People(bob).remove("Alice")
    reply = sender.type(f"send|{bob_did}|after removal")
    assert reply.startswith("refused|rejected|"), f"a removed person could still send: {reply}"
    got = receiver.type("next")
    assert got.startswith("refused|timeout|"), f"a refused message reached Bob's app: {got}"
    return ("an app that a person opened from Home's launcher sends to a person and the app on their Home gets it, named by the Runtime, and the sender hears that it was delivered, and that it was read only once that app is finished with it; a message waits for a closed app and comes back after an app failed with it; of two apps that wait one gets it; a message whose answer comes too late is called unconfirmed, and its ID settles it; a computer that is off is unreachable, and the first message after it is on again arrives; an attachment the app may read arrives; every name that "
            "is no verified contact gets the same refusal, also after a contact is removed; an app that was not allowed, "
            "did not declare or did not pin messaging is refused, and so are the generic call for messages, one that opens its own connection, a message that is too "
            "large, and an attachment the app may not read; a person takes sending, reading and an object back from a running "
            "app in System, one by one, and the app must ask again; a general call to another computer, elastos:carrier/call, does not "
            f"exist in this version and is refused by name; Home names {BUS_V1_END} as the end of elastos:bus@v1, such an app "
            "runs until the day before, and from that day on it is neither begun, installed nor run")


with Case("BUS-2", "WEB-1", "CARRIER-1") as case:
    with case.check("BUS-2") as proven:
        proven(messages_to_people(case))

    with case.check("WEB-1") as proven:
        proven(web_access(case))

    with case.check("WEB-1/B") as proven:  # its second half, see HALVES in run.py
        proven(own_servers(case))

    with case.check("CARRIER-1") as proven:
        stop_earlier(case)
        proven(connection_modules.prove(case))
