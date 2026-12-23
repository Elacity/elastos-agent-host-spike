"""Path 9: messages to people and web access (BUS-2, WEB-1, CARRIER-1)."""
import base64
import contextlib
import http.client
import json
import os
import re
import select
import shutil
import ssl
import subprocess
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import v3home
from v3home import ROOT, Case, NoResult, NotConnected, edit_manifest, sha

WEB_LIST = "/api/apps/system/www-policy"
WALLET_NEEDS = "/api/apps/wallet/web-access"
ITEM = "Mountain film"
GATEWAY = "https://gateway.invalid"  # a name that never resolves: nothing can be sent there
APPROVE_ITEMS = "marketplace-directory-http-approve:onchain-graphql"
ADDRESS = {"base-mainnet": "0x" + "ab" * 20, "btc-mainnet": "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"}
# For the public services: Base's own wrapped-ether contract, and the Bitcoin address that manuals use as their example.
KNOWN = {"base-mainnet": "0x4200000000000000000000000000000000000006", "btc-mainnet": ADDRESS["btc-mainnet"]}
PUBLIC = {"base-mainnet": "https://mainnet.base.org", "btc-mainnet": "https://mempool.space/api",
          "items": "https://base.ela.city/api/2.0/graphql"}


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
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet", "marketplace")))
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
    home.addresses = {"BITCOIN_REST_URL": other.url, "ELASTOS_ONCHAIN_GRAPHQL_URL": f"{allowed.url}/graphql"}
    home.compared = []
    base_address(home, allowed)
    start_web(home)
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
    node = shutil.which("node") or next((str(path) for path in (real / ".local/bin/node",) if path.is_file()), None)
    if not node:
        raise NoResult("this machine has no node, so nobody pressed Allow")
    # The repository's own loader finds Playwright: where `scripts/test-behaviour.sh inputs` installs it, or where
    # ELASTOS_PLAYWRIGHT_MODULE says.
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
        raise NoResult(f"the browser for tests did not start: {done.stderr[-400:]}")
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
    except (OSError, ValueError, LookupError, TypeError) as error:
        raise NoResult(f"not proven: the public service at {PUBLIC[what]} gives no answer: {error}") from error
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


def web_access(case):
    """The half that says how Home was started: no setting and no address of this test, so Home has the real public ones."""
    stop_earlier(case)
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet", "marketplace")))
    home = case.home("public").install()
    config = home.data / "config.toml"  # Marketplace shows other people's items only with protected content switched on
    config.write_text("protected_content = true\n" + config.read_text())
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
    return ("with the real public addresses Marketplace shows no item before the owner's yes and says why, a real item "
            "after Allow in a browser, and none once the yes is taken back; Bitcoin's real balance comes only while its "
            "address is on the list, and Base goes on working without it")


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
    start_web(home)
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
    start_web(home, "BITCOIN_REST_URL")  # from here a second address can be watched, and can answer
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

    hosted = " over plain http; the encrypted model connection is set up on macOS only and was not tried here"
    if sys.platform == "darwin":  # System sets up an online model on macOS only
        hosted_model(home, home.models, other)
        hosted = " and an encrypted online model connection"
    updated_home_says_so_once(home)
    allow_from_marketplace(home, allowed)
    return ("a new Home refuses every outside request; Wallet's Allow adds only the address Home named; an updated Home tells its owner once, and in a real browser the owner presses Allow in Marketplace, confirms with the passkey, and the item appears; the owner saves the list in System, it survives a restart and "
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


with Case("BUS-2", "WEB-1", "CARRIER-1") as case:
    home = case.home().install().start()
    home.enrol()

    with case.check("BUS-2") as proven:
        _, bundle = home.new_app("chat-demo")
        packages = {path.parent.name.rsplit("-", 1)[0]: path for path in (ROOT / "elastos/wit/packages").glob("*/package.wit")}
        if "messaging" not in packages:
            packages["messaging"] = bundle / "capsule.json"  # any bytes: the name alone is the question here
        edit_manifest(bundle, bus_contract=None, wit_world_sha256=None, wit_interfaces={
            "elastos:core@0.1": sha(packages["core"]), "elastos:messaging@0.1": sha(packages["messaging"])})
        accepted, why = home.install_app(bundle, "chat-demo")
        if not accepted:
            raise NotConnected(f"an app that sends messages to people is refused: {why}")
        raise NotConnected("an app with the messaging interface installs; the BUS-2 owner adds the test: an app on "
                             "one Home sends to a person and the app on their Home receives it")

    with case.check("WEB-1") as proven:
        proven(web_access(case))

    with case.check("WEB-1/B") as proven:  # its second half, see HALVES in run.py
        proven(own_servers(case))

    with case.check("CARRIER-1"):
        raise NotConnected("a connection library can be signed and stored for the owner's review, but the installed "
                           "program has no loader that starts one")
