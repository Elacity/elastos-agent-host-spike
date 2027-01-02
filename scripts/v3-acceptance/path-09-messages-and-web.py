"""Path 9: messages to people and web access (BUS-2, WEB-1, CARRIER-1).

BUS-2: An app reaches the apps of a person's contacts and nobody else: it sends messages, and it asks one of their apps a
question and gets the answer. It names the person, never a computer."""
import base64
import calendar
import concurrent.futures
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

from app_workers import workers
import connection_modules
import module_pass
import people_app
import same_computer
import v3home
from two_homes import fixed_address
from v3home import ROOT, Case, NoResult, NotConnected, Outside, edit_manifest, one_line, script, sha

WEB_LIST = "/api/apps/system/www-policy"
WALLET_NEEDS = "/api/apps/wallet/web-access"
ITEM = "Mountain film"
ANSWER = ("Good", " morning", ".")  # what the test's online model writes
GATEWAY = "https://gateway.invalid"  # a name that never resolves: nothing can be sent there
# What an app reads for whatever it writes in place of the word that Home gave it for a person.
UNKNOWN_PERSON = "this Home does not know this conversation any more, ask the person again whom they mean (people.choose)"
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
        server, self.asked, self.redirect, self.hold, self.keys = self, [], None, False, set()
        self.held, self.closed, self.release = threading.Event(), threading.Event(), threading.Event()

        class Handler(BaseHTTPRequestHandler):
            def answer(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                server.asked.append(self.path)
                server.keys.add(self.headers.get("Authorization"))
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
                elif self.path == "/chat":
                    server.prompt = json.loads(body)
                    return self.write_answer()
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

            def write_answer(self):
                """An online model writes its answer in pieces, and says at the end what it used."""
                pieces = [{"choices": [{"index": 0, "delta": {"role": "assistant", "content": word}}]} for word in ANSWER]
                pieces += [{"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
                           {"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}}]
                sent = "".join(f"data: {json.dumps(piece)}\n\n" for piece in pieces) + "data: [DONE]\n\n"
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(sent.encode())))
                self.end_headers()
                self.wfile.write(sent.encode())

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
    case.stop_earlier()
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
    # What went wrong stands first, and what Marketplace said at that moment last.
    why = done.stderr if len(done.stderr) < 1300 else f"{done.stderr[:700]} ... {done.stderr[-600:]}"
    assert done.returncode == 0, f"Marketplace in Home's page: {why}"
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
    # A publisher whose copy does not answer is named once Home was refused its address, which can be only now.
    still = [row for row in home.app(needs, token=token).json["needs"]
             if row["host"] in hosts or (row["purpose"], row["host"]) != ("apps", "gateway.invalid")]
    assert not still, f"Marketplace keeps asking for what the owner allowed: {still}"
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
            told = json.load(answer)
        if isinstance(told, dict) and told.get("error"):  # such as "over rate limit", with a status of 200
            raise Outside("service", f"not proven: the public service at {PUBLIC[what]} refuses this test too: {one_line(told['error'], 200)}")
        found = good(told)
    except urllib.error.HTTPError as error:
        raise Outside("service", f"not proven: the public service at {PUBLIC[what]} refuses this test too: {error}") from error
    except (OSError, http.client.HTTPException) as error:
        words = f"the public service at {PUBLIC[what]} gives no answer: {error}"
        raise Outside("service", f"not proven: {words}") if v3home.did_not_answer(error) else NoResult(words) from error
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
    """Home's answer from a public service that the owner allowed. A busy service gets a few tries. Beside each one this test
    asks it too, and takes no time of Home's tries for it. Home is wrong when the service answered the test beside two of
    them in a row: one good answer may come just when a busy service is free again. Else nothing is proven."""
    pool, beside = concurrent.futures.ThreadPoolExecutor(5), []
    try:
        for _ in range(5):
            reply = ask()
            assert not refused(reply), f"Home still refuses what the owner allowed: {reply}"
            if reply.status == 200 and good(reply.json):
                return reply.json
            beside.append(pool.submit(service))
            time.sleep(5)
    finally:
        pool.shutdown(wait=False)
    said = [one.exception() for one in beside]
    if not any(one is two is None for one, two in zip(said, said[1:])):
        raise min(filter(None, said), key=lambda why: isinstance(why, Outside))  # what is not outside Home goes first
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


def publisher_file(home):
    """The publisher stores this small file by its content ID. Only the test reads the original over the web."""
    try:
        with urllib.request.urlopen(PUBLISHER + "/release-head.json", timeout=30) as reply:
            original = reply.read(256 * 1024 + 1)
        if json.loads(original)["payload"]["schema"] != "elastos.release.head/v1":
            raise NoResult("the publisher returned a different file for the release head")
    except OSError as error:
        raise Outside("service", f"the publisher could not supply the release head: {error}") from error
    except (ValueError, LookupError, TypeError) as error:
        raise NoResult(f"the publisher returned an unreadable release head: {error}") from error
    content = script("release-signer").unixfs_metadata_cid(original)
    delivered = home.get(f"/ipfs/{content}")
    assert delivered.status == 200, f"Home did not deliver the publisher's file: {delivered}"
    assert delivered.body == original, "Home delivered different bytes for the publisher's file"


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
    assert ticket() == old, "the gateway was asked before anybody opened a link"
    # Marketplace can have looked for the publisher's apps already. Then Home refused the address, and the card says so.
    for card in cards():
        assert host not in card["body"] or "Open System > Models > Web access." in card["body"], \
            f"Home says something else about the gateway than that its owner did not allow it: {card}"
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
    publisher_file(home)

    # Taken back: with the old ticket in place again, Home stays without the new one, although the gateway still answers.
    save_list(home, True, allowed)
    trusted = json.loads(place.read_text())
    trusted["sources"][0]["connect_ticket"] = old
    place.write_text(json.dumps(trusted))
    refused_again("any more")
    public_gateway()


def web_access(case):
    """The half that says how Home was started: no setting and no address of this test, so Home has the real public ones."""
    case.stop_earlier()
    v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet", "marketplace")))
    home = case.home("public")
    # This Home looks for content that it does not have. A real kubo says so at once. The usual stand-in never answers,
    # and the time in which Home asks the publisher would run out before.
    home.kubo = "no kubo in this test"
    home.install()
    config = home.data / "config.toml"  # Marketplace shows other people's items only with protected content switched on
    # Every Home of a test speaks on this computer alone. This one has to reach the real publisher.
    here, outward = '"127.0.0.1:0"', '"0.0.0.0:0"'
    assert config.read_text().count(here) == 1, "the address of this test's Home stands elsewhere now"
    config.write_text("protected_content = true\n" + config.read_text().replace(here, outward))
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
            "web gateway only while the owner allows it, and Inbox names it before. Home delivers the exact bytes of "
            "the publisher's release head after learning the new address")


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
    hosted = (" and an encrypted online model connection; that model answers a prompt once per request, only while its "
              "address and its connection are allowed and its daily limit lasts, and its service never has the key")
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
    save_list(home, True, ["127.0.0.1"])
    online_answers(home, allowed, seen["openrouter"])


def online_answers(home, allowed, offer):
    """A person writes to the online model that was just connected. Its service sits in a closed box and has no way out
    of its own; Home sends the request, adds the key, and stops it when the owner or the daily limit says so."""
    route, page = "/api/apps/system/ai-provider", home.open_app("assistant")
    model = lambda operation, body: home.app(f"/api/provider/model/{operation}", body, token=page)

    def save(limit):
        body = {"provider": "openrouter", "api_key": "", "id": offer, "name": "Test model", "model": "test/model",
                "daily_requests": limit}
        reply = home.app(route, body, token=home.system)
        assert reply.status == 200, f"the online model cannot be saved: {reply}"

    def ask():
        """One prompt, and how it ended: (status, text, error code)."""
        asked = model("runs_create", {
            "offer_id": offer, "operation": "text.generate",
            "request_id": f"model-v1:{int(time.time() * 1000)}:{os.urandom(8).hex()}",
            "input": {"schema": "elastos.model.input.text/v1", "prompt": "Say good morning."}})
        assert asked.status == 200 and asked.json["status"] == "ok", f"the prompt was refused: {asked}"
        run, view = asked.json["data"]["run_id"], {}

        def over():
            told = model("runs_get", {"run_id": run,
                                      "request_id": f"model-v1:{int(time.time() * 1000)}:{os.urandom(8).hex()}"})
            view.update(told.json["data"] if told.status == 200 else {})
            return view.get("status") in ("completed", "failed", "cancelled")

        if not home.until(over):
            raise NoResult(f"the prompt never ended: {view}")
        end = view["terminal"]
        return view["status"], (end.get("output") or {}).get("text"), (end.get("error") or {}).get("code")

    def shown():
        """What System says about this connection, and whether it offers online models at all."""
        told = home.app(route, token=home.system).json
        assert told["hosted_external_https"] == "consent_required", f"System offers no online models: {told}"
        return [row["egress_state"] for row in told["connections"] if row["id"] == offer]

    save(3)
    # System names the service's public address, and this test's server stands in for it.
    assert shown() == ["web_access_required"], f"System does not ask for the address of the saved connection: {shown()}"
    save_list(home, True, ["127.0.0.1", "openrouter.ai"])
    assert shown() == ["ready"], f"System does not say that the connection can be used: {shown()}"
    save_list(home, True, ["127.0.0.1"])
    allowed.asked.clear()
    allowed.keys.clear()
    first = ask()
    if first[2] == "hosted_access_pending":  # the owner approves the way to the model once more, for prompts
        waiting = [row["id"] for row in home.app("/api/apps/inbox/summary", token=home.open_app("inbox")).json["hosted_routes"]
                   if row["status"] == "pending"]
        assert waiting and not allowed.asked, f"a prompt waits for nothing, or left before the yes: {allowed.asked}"
        for request in waiting:
            answer = home.app("/api/apps/inbox/actions", {"action_id": f"model-egress-approve:{request}"},
                              token=home.open_app("inbox"))
            assert answer.status == 200, f"the owner cannot approve the online model in Inbox: {answer}"
        first = ask()
    assert first == ("completed", "".join(ANSWER), None), f"the online model did not answer: {first}"
    assert allowed.asked == ["/chat"], f"one prompt was sent more than once, or somewhere else: {allowed.asked}"
    assert allowed.keys == {"Bearer test-key"}, "Home did not add the owner's key to the request"
    assert allowed.prompt["messages"] == [{"role": "user", "content": "Say good morning."}], f"another prompt: {allowed.prompt}"
    the_service_has_no_way_out(home)

    save_list(home, False, [])
    assert ask()[2] == "carrier_www_unavailable" and allowed.asked == ["/chat"], "a prompt left without web access"
    save_list(home, True, ["127.0.0.1"])
    assert [ask()[0], ask()[0]] == ["completed", "completed"], "the online model does not answer after access came back"
    assert ask()[2] == "hosted_daily_limit" and allowed.asked == ["/chat"] * 3, f"more than the daily limit: {allowed.asked}"
    limit = home.app(f"{route}/limit", {"id": offer, "daily_requests": 4}, token=home.system)
    assert limit.status == 200 and ask()[0] == "completed", f"raising the daily limit does not help: {limit}"


def the_service_has_no_way_out(home):
    """The running model service, seen from outside: no key where it can read, and no connection of its own."""
    running = workers(home, "model-provider")
    assert running, "no model service runs in this Home"
    folder = home.data / "providers/model-provider"
    for place in (folder / "journal", folder / "admitted"):  # what its box lets it read
        for file in place.rglob("*"):
            assert not file.is_file() or b"test-key" not in file.read_bytes(), f"the key is in {file.name}"
    if sys.platform != "linux":
        return
    for pid in running:
        status = Path(f"/proc/{pid}/status").read_text()
        assert re.search(r"^NoNewPrivs:\t1$", status, re.M) and re.search(r"^Seccomp:\t2$", status, re.M), \
            f"the model service is not in its box: {status}"


# An app that sends messages to people and waits for the next one. The test types one command at a time into it. It speaks
# the interface itself, without the app library: rights and people are the handles that Home gave it.
MESSAGE_APP = r'''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/messaging-0.1"],
    inline: "package test:chat; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:messaging/people@0.1.0; import elastos:messaging/inbox@0.1.0; }",
    world: "test:chat/app",
    generate_all,
});
use std::collections::BTreeMap;
use elastos::core::handles::{self, Grant, Person};
use elastos::core::providers::{self, InvokeRequest};
use elastos::core::types::BusError;
use elastos::messaging::types::{Delivery, InboxEvent, MessagingError};
use elastos::messaging::{inbox, people};
use elastos::ui::ui::{present, Block, Button, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Guest, Input};
struct Capsule;
#[derive(Default)]
struct Held { rights: BTreeMap<String, Grant>, people: BTreeMap<String, Person> }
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
fn state(delivery: Delivery) -> String {
    match delivery {
        Delivery::Waiting => "waiting".into(),
        Delivery::Delivered => "delivered".into(),
        Delivery::Shown => "shown".into(),
        Delivery::Failed(why) => format!("failed|{why}"),
        Delivery::Expired => "expired".into(),
    }
}
impl Held {
    fn right(&self, name: &str) -> Result<&Grant, String> {
        self.rights.get(name).ok_or_else(|| "this app has no such right".to_string())
    }
    fn meet(&mut self, person: Person) -> String {
        let (conversation, name) = (person.conversation(), person.name());
        self.people.insert(conversation.clone(), person);
        format!("{conversation}|{name}")
    }
    async fn ask(&mut self, name: &str, resource: String, action: &str) -> String {
        match handles::request(resource, vec![action.to_string()], "messages".to_string()).await {
            Ok(right) => { self.rights.insert(name.to_string(), right); "granted".to_string() }
            Err(error) => format!("ask refused|{error:?}"),
        }
    }
    async fn send(&self, to: &str, right: &str, body: String, files: Vec<String>) -> Result<String, String> {
        let person = self.people.get(to).ok_or("this app knows nobody by that")?;
        let sent = inbox::send(person, self.right(right)?, body, files).await;
        sent.map(|id| format!("sent|{id}")).map_err(refusal)
    }
    async fn answer(&mut self, command: &str) -> Result<String, String> {
        let mut words = command.splitn(3, '|');
        let (verb, first, rest) = (words.next().unwrap_or(""), words.next().unwrap_or(""), words.next().unwrap_or(""));
        Ok(match verb {
            "ask" => self.ask(first, format!("elastos://messaging/inbox/{first}"), "message").await,
            "ask for anything" => self.ask(first, first.to_string(), "message").await,
            "ask to read" => self.ask("read", first.to_string(), "read").await,
            "choose" => { let one = people::choose("whom to write to".to_string()).await.map_err(refusal)?; format!("chosen|{}", self.meet(one)) }
            "again" => { let one = people::again(first.to_string()).await.map_err(refusal)?; format!("again|{}", self.meet(one)) }
            // Read the object itself, with the right that the app got for it.
            "read" => {
                let call = InvokeRequest { on: self.right("read")?, resource: first.to_string(), operation: "read".to_string(), params: br#"{"max_bytes":1024}"#.to_vec() };
                match providers::invoke(call, None).await {
                    Ok((_, bytes, _)) => format!("read|{}", String::from_utf8_lossy(&bytes.collect().await)),
                    Err(BusError::Denied(why)) => format!("read refused|{why}"),
                    Err(error) => format!("read failed|{error:?}"),
                }
            }
            "crash" => panic!("the test asked for it"),
            "send" => self.send(first, "send", rest.to_string(), Vec::new()).await?,
            "send with the other right" => self.send(first, "next_event", rest.to_string(), Vec::new()).await?,
            "send large" => self.send(first, "send", "x".repeat(32 * 1024 + 1), Vec::new()).await?,
            "attach" => self.send(first, "send", "see this".to_string(), vec![rest.to_string()]).await?,
            // Around the messaging interface, through the call for any other service.
            "invoke" => {
                let call = InvokeRequest { on: self.right(first)?, resource: format!("elastos://messaging/inbox/{first}"), operation: first.to_string(), params: b"{}".to_vec() };
                match providers::invoke(call, None).await {
                    Ok(_) => "invoked".to_string(),
                    Err(error) => format!("invoke refused|{error:?}"),
                }
            }
            "look" => format!("look|{}", state(inbox::look_up(self.right("next_event")?, first.to_string()).await.map_err(refusal)?)),
            "shown" => { inbox::shown(self.right("shown")?, first.to_string()).await.map_err(refusal)?; "told".to_string() }
            "next" => {
                let next = inbox::next_event(self.right("next_event")?).await.map_err(refusal)?;
                match next {
                    InboxEvent::Changed((id, became)) => format!("changed|{id}|{}", state(became)),
                    InboxEvent::Received(message) => {
                        let files = message.attachments.iter().map(|file| format!("|{file}")).collect::<String>();
                        format!("received|{}|{}|{}{files}", message.id, self.meet(message.sender), message.body)
                    }
                }
            }
            _ => "unknown command".to_string(),
        })
    }
}
async fn show(text: String) -> Result<u64, BusError> {
    present(vec![
        Block::Paragraph(vec![Span::Plain(text)]),
        Block::Composer(Button { action: "command".to_string(), label: vec![Span::Plain("Command".to_string())], grant: None }),
    ]).await
}
impl Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let (mut count, mut held) = (0_u32, Held::default());
        show("#0 ready".to_string()).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Input(Input { deed: Deed::Text(text), .. }) => {
                    count += 1;
                    let text = held.answer(&text).await.unwrap_or_else(|why| why);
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

    LOOKS_AGAIN, LOOK_ENDS = 2, 60  # seconds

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

    def chooses(self, name):
        """The app asks whom its person means, and they choose this contact. The word of their conversation."""
        self.start("choose")
        inbox, found = self.home.open_app("inbox"), []

        def offered():
            shown = self.home.app("/api/apps/inbox/summary", token=inbox).json["notifications"]["entries"]
            found[:] = [one for card in shown for one in card.get("answers", ())]
            return any(one["label"] == name for one in found)
        assert self.home.until(offered), f"Home does not offer {name} when an app asks whom the person means: {found}"
        assert "did:" not in str(found), f"the answers to an app's question name somebody's identity: {found}"
        action, = [one["action_id"] for one in found if one["label"] == name]
        done = self.home.app("/api/apps/inbox/actions", {"action_id": action}, token=inbox)
        assert done.status == 200, f"choosing {name} was refused: {done}"
        word, shown = re.fullmatch(r"chosen\|([0-9a-f]{32})\|(.*)", self.finish()).groups()
        assert shown == name, f"the app heard of {shown} when {name} was chosen"
        return word

    def looks(self, in_front=True):
        """Home's page reads the screen of this app, and says whether its person has it in front of them."""
        self.home.ok(f"/api/apps/home/frame?app={self.app}" + ("&in_front=true" if in_front else ""))

    def types_in_front(self, command):
        """The same while the person has the app in front of them. Home's page says that again and again, also while the
        command is on its way, and Home believes one word of it for 6 seconds."""
        self.looks()
        over, wrong = threading.Event(), []

        def goes_on():
            while not over.wait(self.LOOKS_AGAIN):
                try:
                    self.looks()
                except Exception as error:  # noqa: BLE001 - told below, in the test's own thread
                    return wrong.append(error)
        page = threading.Thread(target=goes_on, daemon=True)
        page.start()
        try:
            said = self.type(command)
        finally:
            over.set()
            page.join(self.LOOK_ENDS)
        if wrong:
            raise wrong[0]
        if page.is_alive():
            raise NoResult("Home did not answer the last look at the app")
        return said

    def hears(self, *expected):
        """The next events of this app, which have to be these."""
        heard = [self.type("next") for _ in expected]
        assert heard == list(expected), f"the app heard {heard}, and not {list(expected)}"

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


def is_killed(home):
    """Every program of this Home is killed, and tidies nothing up. The computer goes on, so this is no power cut: what
    its system had not written to the disk yet is still there afterwards."""
    home.kill_everything()
    if not home.until(lambda: not home.children(), 30):
        raise NoResult("part of Home survived being killed")


def started_again(home, did, program):
    """Home runs again, and its person opens the message app and allows it to read."""
    home.start(env=DIRECT)
    assert person(home) == did, "Bob is somebody else after his Home started again"
    return started_again_already(home, program)


def started_again_already(home, program):
    """The person opens the message app in a Home that runs again, and allows it to read."""
    messenger = Messenger(home, program, "people-chat")
    assert messenger.type("ask|next_event") == "granted", "the owner allowed reading, but the app did not get it"
    return messenger


def reopened(messenger, cid):
    """The person opens the app again after it failed. It has to ask again for what it may do."""
    new = Messenger(messenger.home, cid, "people-chat")
    assert new.app != messenger.app, "Home opened the failed app again instead of a new one"
    assert new.type("ask|next_event") == "granted", "the owner allowed reading again, but the app did not get it"
    return new


def people_home(case, name):
    """An installed Home whose direct address stays the same when it starts again."""
    def edit(home):
        fixed_address(home)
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


def a_hidden_import_brings_no_messages(home):
    """A plain new app, whose finished program also asks for the messages interface that its manifest does not name."""
    _, plain = home.new_app("plain-app")
    imports = wasm(10, wasm_name("elastos:messaging/inbox@0.1.0") + b"\x03\x01")
    accepted, cid = home.install_app(variant(plain, "hidden-chat", program_of(plain) + imports), "hidden-chat")
    launched = home.launch(cid) if accepted else cid
    assert not accepted or launched.status != 200, "an app got messages that its manifest does not name"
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
    edit_manifest(project, wit_interfaces=pins, asks=[{"resource": INBOX + verb, "actions": ["message"]} for verb in ("send", "next_event", "shown")]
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


# An app that asks an app of another person, and one that answers. The test types one command at a time into it.
QUESTION_APP = r'''wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/messaging-0.1", "wit/carrier-0.1"],
    inline: "package test:echo; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:messaging/people@0.1.0; import elastos:carrier/call@0.1.0; }",
    world: "test:echo/app",
    generate_all,
});
use std::collections::BTreeMap;
use elastos::carrier::call::{self, Reply};
use elastos::core::handles::{self, Grant, Person};
use elastos::core::providers::{self, InvokeRequest};
use elastos::core::types::BusError;
use elastos::messaging::people;
use elastos::ui::ui::{present, Block, Button, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Guest, Input};
const SERVICE: &str = "echo.example";
struct Capsule;
#[derive(Default)]
struct Held { rights: BTreeMap<String, Grant>, people: BTreeMap<String, Person> }
fn refusal(error: BusError) -> String {
    let (kind, why) = match error {
        BusError::Denied(why) => ("denied", why),
        BusError::NotFound(why) => ("not-found", why),
        BusError::Invalid(why) => ("invalid", why),
        BusError::Unavailable(why) => ("unavailable", why),
        BusError::Timeout(why) => ("timeout", why),
        BusError::Conflict(why) => ("conflict", why),
        BusError::Internal(why) => ("internal", why),
    };
    format!("refused|{kind}|{why}")
}
impl Held {
    fn right(&self, name: &str) -> Result<&Grant, String> {
        self.rights.get(name).ok_or_else(|| "this app has no such right".to_string())
    }
    fn meet(&mut self, person: Person) -> String {
        let (conversation, name) = (person.conversation(), person.name());
        self.people.insert(conversation.clone(), person);
        format!("{conversation}|{name}")
    }
    async fn answer(&mut self, command: &str) -> Result<String, String> {
        let words: Vec<&str> = command.splitn(3, '|').collect();
        Ok(match words[..] {
            ["ask", part] => {
                let name = format!("elastos://connections/{part}/{SERVICE}");
                let right = handles::request(name, vec!["message".to_string()], "play".to_string()).await.map_err(refusal)?;
                self.rights.insert(part.to_string(), right);
                "granted".to_string()
            }
            // Another right than the one for this call.
            ["swap", ..] => {
                let (one, other) = (self.rights.remove("ask"), self.rights.remove("answer"));
                if let Some(right) = one { self.rights.insert("answer".to_string(), right); }
                if let Some(right) = other { self.rights.insert("ask".to_string(), right); }
                "swapped".to_string()
            }
            ["choose", ..] => {
                let one = people::choose("whom to ask".to_string()).await.map_err(|error| format!("{error:?}"))?;
                format!("chosen|{}", self.meet(one))
            }
            ["again", word] => {
                let one = people::again(word.to_string()).await.map_err(|error| format!("{error:?}"))?;
                format!("again|{}", self.meet(one))
            }
            ["call", to, text] => {
                let to = self.people.get(to).ok_or("this app knows nobody by that")?;
                let asked = call::ask(self.right("ask")?, to, SERVICE.to_string(), "echo".to_string(), text.as_bytes().to_vec());
                match asked.await.map_err(refusal)? {
                    Reply::Done(body) => format!("done|{}", String::from_utf8_lossy(&body)),
                    Reply::Failed(why) => format!("failed|{why}"),
                }
            }
            ["serve", ..] | ["hold", ..] => {
                let asked = call::next(self.right("answer")?, SERVICE.to_string()).await.map_err(refusal)?;
                let text = String::from_utf8_lossy(&asked.body).into_owned();
                if words[0] == "serve" {
                    let reply = if text == "no" { Reply::Failed("I will not".to_string()) } else { Reply::Done(text.to_uppercase().into_bytes()) };
                    call::answer(self.right("answer")?, SERVICE.to_string(), asked.id.clone(), reply).await.map_err(refusal)?;
                }
                format!("got|{}|{}|{text}", self.meet(asked.from), asked.operation)
            }
            ["crash", ..] => panic!("the test asked for it"),
            // Around the interface, through the call for any other service.
            ["invoke", to] => {
                let params = format!(r#"{{"to":"{to}","service":"{SERVICE}","operation":"echo","body":""}}"#);
                let call = InvokeRequest { on: self.right("ask")?, resource: format!("elastos://connections/ask/{SERVICE}"),
                    operation: "ask".to_string(), params: params.into_bytes() };
                providers::invoke(call, None).await.map_err(refusal)?;
                "invoked".to_string()
            }
            _ => "unknown command".to_string(),
        })
    }
}
''' + MESSAGE_APP[MESSAGE_APP.index("async fn show("):]
MAY_ASK = "ask apps of your contacts for “echo.example” as you"
MAY_ANSWER = "answer when apps of your contacts ask for “echo.example”"


def question_app(home):
    """A developer's app that uses the interface for connections, built with the installed program: its bundle."""
    home.run("capsule", "init", "echo-app")
    project = home.folder / "echo-app"
    (project / "src/lib.rs").write_text(QUESTION_APP)
    pins = {f"elastos:{package}": sha(project / "wit" / package.replace("@", "-") / "package.wit")
            for package in ("core@0.1", "ui@0.2", "messaging@0.1", "carrier@0.1")}
    edit_manifest(project, wit_interfaces=pins, asks=[
        {"resource": f"elastos://connections/{part}/echo.example", "actions": ["message"]} for part in ("ask", "answer")])
    home.build_app(project)
    return project / "dist/bundle"


def a_hidden_call_is_refused(home, bundle):
    """An app that asks another person's app names the interface for it, with its digest. A program that hides it is refused
    by its name, whatever else its manifest names."""
    call, kept = "elastos:carrier/call@0.1.0", json.loads((bundle / "capsule.json").read_text())["wit_interfaces"]
    _, plain = home.new_app("old-call")
    asks = wasm(10, wasm_name(call) + b"\x03\x01")
    for name, app in (("hidden-call", variant(plain, "hidden-call", program_of(plain) + asks)),
                      ("pinned-call", variant(bundle, "pinned-call", program_of(bundle) + asks))):
        accepted, cid = home.install_app(app, name)
        launched = home.launch(cid) if accepted else cid
        assert not accepted or launched.status != 200, "an app that hides that it asks other people's apps started"
        assert re.search(rf'component import \\?"{re.escape(call)}\\?" is not allowed', str(launched)), \
            f"refused, but not because of the call: {launched}"
    pins = dict(kept, **{"elastos:carrier@0.1": "0" * 64})
    accepted, why = home.install_app(variant(bundle, "named-call", wit_interfaces=pins), "named-call")
    assert not accepted and "elastos:carrier@0.1" in str(why), f"an app may name another interface for calls than Home's: {why}"


def questions_to_people(alice, bob, alice_did, bob_did):
    """An app of Alice asks an app of Bob, whom she chose in Home's own list, and gets its answer. Each of them allowed it in
    plain words. Neither app hears who the other person is. Whoever cannot know what happened says so."""
    bundle = question_app(alice)
    asker = Messenger(alice, install(alice, bundle, "echo-app", add=True), "echo-app")
    program = install(bob, bundle, "echo-app", add=True)
    to_bob = asker.chooses("Bob")
    reply = asker.type(f"call|{to_bob}|too early")
    assert reply == "this app has no such right", f"an app asked before its person allowed it: {reply}"
    assert asker.asks_in_words("ask", f"wants to {MAY_ASK}.") == "granted", "the owner allowed it, but the app did not get it"
    # Bob has the app and has not opened it. Then it is open and may not answer yet.
    nobody = "refused|unavailable|no app of this person answers this now, and nothing was done"
    reply = asker.type(f"call|{to_bob}|hello")
    assert reply == nobody, f"a question to a closed app of Bob: {reply}"
    server = Messenger(bob, program, "echo-app")
    assert server.type("serve") == "this app has no such right", "an app answers before its person allowed it"
    reply = asker.type(f"call|{to_bob}|hello")
    assert reply == nobody, f"a question to an app of Bob that he did not allow to answer: {reply}"
    assert server.asks_in_words("answer", f"wants to {MAY_ANSWER}.") == "granted", "the owner allowed it, but the app did not get it"

    for text, expected in (("hello " + os.urandom(8).hex(), None), ("no", "failed|I will not")):
        server.start("serve")
        reply = asker.type(f"call|{to_bob}|{text}")
        while reply == nobody and not server.answered():  # Bob's app has not begun to wait
            reply = asker.type(f"call|{to_bob}|{text}")
        assert reply == (expected or f"done|{text.upper()}"), f"Alice's app got another answer: {reply}"
        got = server.finish()
        told = re.fullmatch(r"got\|([0-9a-f]{32})\|Alice\|echo\|(.*)", got)
        assert told and told[2] == text, f"Bob's app was not told who asked what: {got}"
        assert alice_did not in got and told[1] != to_bob, f"an app learned who somebody is: {got}"

    # The person has a conversation of this app, and it is good for the same person after a restart. Nobody else is known by it.
    again = asker.type(f"again|{to_bob}")
    assert again == f"again|{to_bob}|Bob", f"the app does not find the same person again: {again}"
    for what, word in {"a stranger": STRANGER, "Bob by his ID": bob_did, "a word of Bob's app": told[1]}.items():
        reply = asker.type(f"again|{word}")
        assert reply.startswith("MessagingError::Rejected("), f"an app got {what} as a person: {reply}"
    # A right is for one call. The one to answer does not ask.
    assert server.type("swap") == "swapped"
    reply = server.type("serve")
    assert reply == "this app has no such right", f"an app waits for questions without the right for that: {reply}"
    assert server.type("swap") == "swapped"

    # Bob's app takes the question and fails. Nobody knows whether it was done, and nobody says no.
    server.start("hold")
    asker.start(f"call|{to_bob}|do it once")
    got = server.finish()
    assert got == f"got|{told[1]}|Alice|echo|do it once", f"Bob's app did not get the question: {got}"
    server.crash()
    reply = asker.finish()
    assert reply.startswith("refused|timeout|"), f"a question that somebody may have done is not called unknown: {reply}"

    # Bob takes the right back while his app waits, and then Alice hers.
    server = Messenger(bob, program, "echo-app")
    assert server.type("ask|answer") == "granted", "the owner allowed it again, but the app did not get it"
    server.start("serve")
    take_right_back(bob, server.app, MAY_ANSWER)
    reply = server.finish()
    assert reply.startswith("refused|denied|"), f"an app went on waiting after its right was taken back: {reply}"
    reply = asker.type(f"call|{to_bob}|hello")
    assert reply == nobody, f"a question to an app of Bob after he took the right back: {reply}"
    take_right_back(alice, asker.app, MAY_ASK)
    reply = asker.type(f"call|{to_bob}|hello")
    assert reply.startswith("refused|denied|"), f"an app asked after its right was taken back: {reply}"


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
        v3home.let_macos_check(place / name)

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


AFTER_BUS_V1 = "Name each interface that the app uses in wit_interfaces, as `elastos capsule init` does."


def the_first_interface_has_an_end(home):
    """Home names the day on which apps for elastos:bus@v1 end. They work until that day and not from it on, those that
    are installed included."""
    for page in ("CAPSULE_AUTHORING.md", "CAPSULE_MODEL.md"):
        told = [part for part in (ROOT / "docs" / page).read_text().split("\n\n") if "BUS_V1_REMOVAL_DATE" in part]
        assert told and all(set(re.findall(r"\d{4}-\d\d-\d\d", part)) == {BUS_V1_END} for part in told), \
            f"docs/{page} does not name {BUS_V1_END} as the end of elastos:bus@v1"
    notice = f"elastos:bus@v1 is deprecated and will be removed on {BUS_V1_END}. {AFTER_BUS_V1}"
    ended = f"elastos:bus@v1 was removed on {BUS_V1_END}. {AFTER_BUS_V1}"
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
    """What "Take back" in System does: one right less, and the app and its other rights stay. When it was sent."""
    path, system = "/api/apps/system/app-rights", home.open_app("system")
    listed = home.app(path, token=system)
    assert listed.status == 200, f"System does not show what the running apps may do: {listed}"
    rows = [row for row in listed.json["apps"] if row["launch"] == app]
    rights = [right["id"] for row in rows for right in row["rights"] if right["does"] == does]
    assert len(rights) == 1, f"System does not show this right once, in plain words: {listed.json}"
    change = {"launch": app, "right": rights[0]}
    other = home.app(path + "/withdraw", change, token=home.open_app("inbox"))
    assert other.status in (401, 403), f"another app than System could take a right back: {other}"
    began = time.monotonic()
    done = home.app(path + "/withdraw", change, token=system)
    assert done.status == 200 and "still" not in done.json, f"the person cannot take the right back: {done}"
    kept = [right["id"] for row in listed.json["apps"] for right in row["rights"] if right["id"] != rights[0]]
    left = [right["id"] for row in done.json["apps"] for right in row["rights"]]
    assert left == kept, f"not just this one right is gone: {done.json}"
    return began


def messages_to_people(case):
    alice, bob = people_home(case, "alice"), people_home(case, "bob")
    join_homes(alice, bob)
    become_contacts(alice, bob)
    alice_did, bob_did = person(alice), person(bob)
    bundle = message_app(alice)
    messaging_must_be_pinned(alice, bundle)
    a_hidden_import_brings_no_messages(alice)
    a_hidden_call_is_refused(alice, bundle)
    questions_to_people(alice, bob, alice_did, bob_did)
    the_first_interface_has_an_end(alice)

    socket_app = variant(bundle, "socket-chat", opens_a_connection(program_of(bundle)))
    accepted, cid = alice.install_app(socket_app, "socket-chat")
    launched = alice.launch(cid) if accepted else cid
    assert not accepted or launched.status != 200, "an app that opens its own connection started"
    assert "wasi:sockets/tcp@0.2.0" in str(launched), f"refused, but not because of the connection: {launched}"

    chat = install(alice, bundle, add=True)
    sender = Messenger(alice, chat, "people-chat")
    program = install(bob, bundle, add=True)

    # Alice chooses Bob in Home's own list. That gives the app a person and no right to write to him.
    to_bob = sender.chooses("Bob")
    reply = sender.type(f"send|{to_bob}|too early")
    assert reply == "this app has no such right", f"choosing somebody gave the app a right: {reply}"
    assert sender.asks_in_words("send", "wants to send messages to your contacts as you.") == "granted", \
        "the owner allowed sending, but the app did not get it"

    # Bob's app is closed when Alice sends. He opens it afterwards.
    early = "while you were away " + os.urandom(8).hex()
    reply = sender.type(f"send|{to_bob}|{early}")
    assert reply.startswith("sent|"), f"a message to Bob, whose app is closed, was not sent: {reply}"
    early_id = reply[5:]
    receiver = Messenger(bob, program, "people-chat")
    for messenger in (sender, receiver):
        assert messenger.asks_in_words("next_event", "wants to read messages that your contacts send to your apps.") == "granted", \
            "the owner allowed reading, but the app did not get it"

    got = receiver.type("next")
    named = re.fullmatch(rf"received\|{early_id}\|([0-9a-f]{{32}})\|Alice\|{re.escape(early)}", got)
    assert named, f"Bob's app did not get the message sent while it was closed, from Alice: {got}"
    to_alice = named[1]
    for who, told in ((alice_did, got), (bob_did, reply)):
        assert who not in told and who.removeprefix("did:key:") not in told, f"an app learned who somebody is: {told}"
    assert sender.type(f"look|{early_id}") == "look|delivered", "a message that Bob's app has is not called delivered"
    sender.hears(f"changed|{early_id}|delivered")

    # Each right is for its own calls. Without the one to tell, nobody hears that Bob saw anything.
    reply = sender.type(f"send with the other right|{to_bob}|hello")
    assert reply == "refused|no-capability|this is no right for send, or it is over", f"the right to read also sends: {reply}"
    receiver.looks(in_front=False)
    assert receiver.type(f"shown|{early_id}") == "this app has no such right"
    assert receiver.asks_in_words("shown", "wants to tell senders when you were shown their message.") == "granted", \
        "the owner allowed telling, but the app did not get it"
    receiver.looks(in_front=False)
    told = receiver.type(f"shown|{early_id}")
    assert told == "refused|rejected|nobody looks at this app now", f"Bob works in another window, and his app says he saw it: {told}"
    assert receiver.types_in_front(f"shown|{early_id}") == "told", "Bob's app cannot tell that he was shown the message"
    sender.hears(f"changed|{early_id}|shown")
    assert sender.type(f"look|{early_id}") == "look|shown"

    # Bob answers to the sender of the message, whom he never chose. Alice's app knows him by the word it has.
    assert receiver.type("ask|send") == "granted"
    answer = "hello Alice " + os.urandom(8).hex()
    reply = receiver.type(f"send|{to_alice}|{answer}")
    assert reply.startswith("sent|"), f"Bob's app cannot answer the sender of a message: {reply}"
    kept = f"received|{reply[5:]}|{to_bob}|Bob|{answer}"
    sender.hears(kept)
    receiver.hears(f"changed|{reply[5:]}|delivered")

    # Bob's app waits while Alice's app sends. A body that names somebody else changes nothing about who sent it.
    receiver.start("next")
    body = f"from {STRANGER}: hello " + os.urandom(8).hex()
    reply = sender.type(f"send|{to_bob}|{body}")
    assert reply.startswith("sent|") and len(reply) > 5, f"the message to Bob was not sent: {reply}"
    got = receiver.finish()
    assert got == f"received|{reply[5:]}|{to_alice}|Alice|{body}", f"Bob's app did not get Alice's message under her name: {got}"

    # Both apps fail, Bob's with this message in its hands. Alice's app hears what happened to it when she opens it again.
    # Neither has a right any more, and the word of a conversation still finds the same person.
    sent = reply[5:]
    receiver.crash()
    sender.crash()
    receiver, sender = reopened(receiver, program), reopened(sender, chat)
    assert sender.type(f"send|{to_bob}|hello") == "this app knows nobody by that", "a person's handle came back by itself"
    assert sender.type(f"again|{to_bob}") == f"again|{to_bob}|Bob", "the word of a conversation does not find Bob again"
    assert sender.type(f"send|{to_bob}|hello") == "this app has no such right", "a right came back by itself"
    assert sender.type("ask|send") == "granted", "the owner allowed sending again, but the app did not get it"
    # What it held when it failed comes back as well.
    sender.hears(f"changed|{sent}|delivered", kept)
    reply = sender.type("next")
    assert reply.startswith("refused|timeout|"), f"Alice's app heard more than there is to say: {reply}"
    # The message is not lost: Bob's app gets it again.
    again = receiver.type("next")
    assert again == got, f"Bob's app did not get the message back that it held when it failed: {again}"

    # Two of Bob's apps wait. One of them gets the message, and it stays there while the other one asks again. That an
    # old call cannot take it away needs calls that overtake each other, which only the program's own tests can force.
    second = Messenger(bob, install(bob, variant(bundle, "second-chat"), "second-chat"))
    assert second.type(f"again|{to_alice}").startswith("refused|rejected|"), "the word of one app finds a person in another app"
    assert second.type("ask|next_event") == "granted", "the owner allowed reading, but the second app did not get it"
    receiver.start("next")
    second.start("next")
    one = "only one of you gets this " + os.urandom(8).hex()
    reply = sender.type(f"send|{to_bob}|{one}")
    assert reply.startswith("sent|"), f"a message to Bob's two apps was not sent: {reply}"
    assert bob.until(lambda: receiver.answered() or second.answered()), "neither of Bob's apps got the message"
    winner, other = (receiver, second) if receiver.answered() else (second, receiver)
    got = winner.finish()
    here = re.fullmatch(rf"received\|{reply[5:]}\|([0-9a-f]{{32}})\|Alice\|{re.escape(one)}", got)
    assert here and (here[1] == to_alice) == (winner is receiver), f"Bob's app got something else: {got}"
    for nothing in (other.finish(), other.type("next")):
        assert nothing.startswith("refused|timeout|"), f"both of Bob's apps got one message: {nothing}"
    sender.hears(f"changed|{reply[5:]}|delivered")
    nothing = winner.type("next")
    assert nothing.startswith("refused|timeout|"), f"Bob's app got a message that nobody sent: {nothing}"
    second.crash()

    # Bob's Home stands still, as on a computer that sleeps. Alice's Home has the message at once and goes on trying. When
    # Bob's Home wakes up he has it once.
    late = "while your Home was asleep " + os.urandom(8).hex()
    with asleep(bob):
        reply = sender.type(f"send|{to_bob}|{late}")
        assert reply.startswith("sent|"), f"Alice's Home did not take the message over: {reply}"
        assert sender.type(f"look|{reply[5:]}") == "look|waiting", "a message to a Home that sleeps is not called waiting"
    sender.hears(f"changed|{reply[5:]}|delivered")
    receiver.hears(f"received|{reply[5:]}|{to_alice}|Alice|{late}")
    nothing = receiver.type("next")
    assert nothing.startswith("refused|timeout|"), f"Bob's app got a message twice: {nothing}"

    # An attachment that the app may read arrives as a reference.
    assert sender.type(f"ask to read|{PHOTO}") == "granted", "the owner allowed the object, but the app did not get it"
    reply = sender.type(f"attach|{to_bob}|{PHOTO}")
    assert reply.startswith("sent|"), f"an attachment that the app may read was not sent: {reply}"
    receiver.hears(f"received|{reply[5:]}|{to_alice}|Alice|see this|{PHOTO}")
    sender.hears(f"changed|{reply[5:]}|delivered")

    # Its own interface is the only way to messages, also for an app that may use them.
    for verb in ("send", "next_event"):
        reply = sender.type(f"invoke|{verb}")
        assert reply.startswith("invoke refused|") and "own interface" in reply, \
            f"an app reached messages without the messaging interface: {reply}"

    # An app cannot name anybody. Whatever it writes instead of a word that Home gave it gets the same answer, and so does
    # the right that would answer whom the person means.
    device = re.search(r"DID:\s*(did:key:\S+)", bob.run("identity", "show")).group(1)
    names = {"Bob himself": bob_did, "a stranger": STRANGER, "Bob's device": device, "an address": "127.0.0.1:8080",
             "a web address": "https://example.com", "another word": "0" * 32, "nobody": ""}
    answers = {what: sender.type(f"again|{name}") for what, name in names.items()}
    assert set(answers.values()) == {"refused|rejected|" + UNKNOWN_PERSON}, \
        f"not every unknown name gets the one same refusal: {answers}"
    reply = sender.type("ask for anything|elastos://messaging/people/choose")
    assert reply.startswith("ask refused|") and "people.choose" in reply, f"an app got the person's choice as a right: {reply}"

    # Alice takes sending back from the running app. The app can ask again, and she is asked again.
    sending = "send messages to your contacts as you"
    take_right_back(alice, sender.app, sending)
    reply = sender.type(f"send|{to_bob}|after the withdrawal")
    assert reply == "refused|no-capability|this is no right for send, or it is over", f"an app still sent after its right was withdrawn: {reply}"
    approvals = len(alice.approved)
    assert sender.type("ask|send") == "granted", "the owner allowed sending again, but the app did not get it"
    assert len(alice.approved) == approvals + 1, "a withdrawn right came back without a new request in Inbox"
    again = "after a new approval " + os.urandom(8).hex()
    reply = sender.type(f"send|{to_bob}|{again}")
    assert reply.startswith("sent|"), f"a message after a new approval was not sent: {reply}"
    receiver.hears(f"received|{reply[5:]}|{to_alice}|Alice|{again}")
    sender.hears(f"changed|{reply[5:]}|delivered")

    # Bob takes reading back while his app holds that message. The app hears it. When he allows it once more, the app goes
    # on after the message it had, and the next message comes once.
    reads = "read messages that your contacts send to your apps"
    take_right_back(bob, receiver.app, reads)
    reply = receiver.type("next")
    assert reply == "refused|no-capability|this is no right for next_event, or it is over", \
        f"an app still read messages after its right was withdrawn: {reply}"
    assert receiver.type("ask|next_event") == "granted", "the owner allowed reading again, but the app did not get it"
    receiver.start("next")
    following = "the one after it " + os.urandom(8).hex()
    reply = sender.type(f"send|{to_bob}|{following}")
    assert reply.startswith("sent|"), f"the next message was not sent: {reply}"
    got = receiver.finish()
    assert got == f"received|{reply[5:]}|{to_alice}|Alice|{following}", f"Bob's app got something else than the next message: {got}"
    sender.hears(f"changed|{reply[5:]}|delivered")

    # He takes it back again while the app waits. The wait ends at once, not after its 25 seconds, and says why.
    receiver.start("next")
    time.sleep(3)
    assert not receiver.answered(), "the app does not wait"
    began = take_right_back(bob, receiver.app, reads)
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
    reply = sender.type(f"attach|{to_bob}|{PHOTO}")
    assert reply == "refused|no-capability|this app may not read an attachment", f"an app attached an object it may not read any more: {reply}"

    # A message has a size limit, and an app attaches only what it may read itself.
    reply = sender.type(f"send large|{to_bob}")
    assert reply.startswith("refused|payload-too-large|"), f"a message over 32 KiB was not refused for its size: {reply}"
    reply = sender.type(f"attach|{to_bob}|localhost://WebSpaces/../escape")
    assert reply == "refused|rejected|an attachment is not a WebSpace reference", f"a path that leaves the WebSpaces was attached: {reply}"
    reply = sender.type(f"attach|{to_bob}|localhost://WebSpaces/Photos/private.png")
    assert reply == "refused|no-capability|this app may not read an attachment", f"an app attached what it may not read: {reply}"

    # The same program in an app whose manifest does not ask for messaging. Its person is not even asked whom they mean.
    silent = Messenger(alice, install(alice, variant(bundle, "silent-chat", asks=None), "silent-chat"))
    reply = silent.type("ask|send")
    assert reply.startswith("ask refused|"), f"an app that never declared messaging got it: {reply}"
    reply = silent.type("choose")
    assert reply.startswith("refused|no-capability|"), f"an app that never declared messaging asked for a person: {reply}"

    # Three messages wait in Bob's Home, because none of his apps asks. Alice's app heard that they are delivered, and
    # that stays true: his Home is stopped for a while, and then all its programs are killed while his app holds the second
    # message. He gets each one, and none that his app was finished with comes back.
    waiting = []
    for body in ("the first one waits ", "the second one waits ", "the third one waits "):
        body += os.urandom(8).hex()
        reply = sender.type(f"send|{to_bob}|{body}")
        assert reply.startswith("sent|"), f"a message to Bob, whose app does not ask, was not sent: {reply}"
        sender.hears(f"changed|{reply[5:]}|delivered")
        waiting.append(f"received|{reply[5:]}|{to_alice}|Alice|{body}")
    bob.stop()

    # While Bob's Home is stopped, so that nothing of it can be on its way, Alice takes sending back while a message waits.
    # It ends there and then, her app hears why, and `waiting` below shows that Bob never gets it.
    reply = sender.type(f"send|{to_bob}|you never get this")
    held = reply[5:]
    assert reply.startswith("sent|") and sender.type(f"look|{held}") == "look|waiting", f"it does not wait: {reply}"
    take_right_back(alice, sender.app, sending)
    ended = lambda: sender.type(f"look|{held}").startswith("look|failed|you took back")
    assert alice.until(ended), "a message still waits to go out after its right was taken back"
    over = f"changed|{held}|failed|you took back that this app may send messages"
    sender.hears(over)
    assert sender.type("ask|send") == "granted", "the owner allowed sending again, but the app did not get it"

    # Alice writes to him again. Her Home takes the message over and is then killed itself. Nobody opens her app again
    # before it goes out.
    away = "your Home was stopped " + os.urandom(8).hex()
    reply = sender.type(f"send|{to_bob}|{away}")
    assert reply.startswith("sent|"), f"a message to a Home that is stopped was not taken over: {reply}"
    assert sender.type(f"look|{reply[5:]}") == "look|waiting", "a message to a Home that is stopped is not called waiting"
    is_killed(alice)
    alice.start(env=DIRECT)
    waiting.append(f"received|{reply[5:]}|{to_alice}|Alice|{away}")

    receiver = started_again(bob, bob_did, program)
    receiver.hears(*waiting[:2])
    is_killed(bob)
    receiver = started_again(bob, bob_did, program)
    receiver.hears(*waiting[1:3])
    # Alice's Home tries again by itself, at the latest five minutes after the last time.
    late = lambda: not (got := receiver.type("next")).startswith("refused|timeout|") and waiting.append(got) is None
    assert bob.until(late, 400), "a message that waited in Alice's Home did not go out after both Homes started again"
    assert waiting[4] == waiting[3], f"Bob's app got something else than what waited for him: {waiting[4]}"
    assert person(alice) == alice_did, "Alice is somebody else after her Home started again"
    sender = started_again_already(alice, chat)
    # Her app had not asked for the next event when her Home was killed, so it hears the last one again.
    sender.hears(over, f"changed|{reply[5:]}|delivered")
    assert sender.type(f"again|{to_bob}") == f"again|{to_bob}|Bob"
    assert sender.type("ask|send") == "granted"

    # Bob removes Alice. What she writes from now on waits in her Home and does not reach him, and his app cannot write to
    # her either. Her Home is not told why.
    people_app.People(bob).remove("Alice")
    reply = sender.type(f"send|{to_bob}|after removal")
    got = receiver.type("next")
    assert got.startswith("refused|timeout|"), f"a removed person's message reached Bob's app: {got}"
    if reply.startswith("sent|"):
        assert not sender.type(f"look|{reply[5:]}").startswith("look|delivered"), "a message that Bob's Home refused is called delivered"
    else:
        assert reply.startswith("refused|rejected|"), f"writing to somebody who removed her failed in another way: {reply}"
    assert receiver.type(f"again|{to_alice}").startswith("refused|rejected|"), "a person who was removed can still be found"
    return ("an app that a person opened from Home's launcher gets the contact that this person chooses in Home's own list, as a handle that names nobody, and sends to them with a right of its own; the app on their Home gets the message from a sender whom Home names, and answers; no app sees who somebody is; the word of a conversation finds the same person after the app failed and after Home was killed, in that app alone, and rights do not come back with it; a sender hears that a message was delivered, and that it was shown only when that person allowed it and an app said so; a message waits for a closed app and comes back after an app failed with it; of two apps that wait one gets it; a message to a Home that sleeps or is stopped waits in the sender's Home, also after that Home was killed, and arrives once; one that waits ends when its person takes the right to send back; a message that is delivered is still in a Home that was stopped, and in one whose programs were all killed, until an app is finished with it; an attachment the app may read arrives; whatever an app writes instead of a word that Home gave it gets the same refusal; after a contact is removed nothing reaches them; an app that was not allowed, "
            "did not declare or did not pin messaging is refused, and so are the generic call for messages, one that opens its own connection, a message that is too "
            "large, and an attachment the app may not read; a person takes sending, reading and an object back from a running "
            "app in System, one by one, and the app must ask again. An app asks a contact's open app a question and gets its answer. "
            "Home reports that a closed app cannot answer and does not save the question. "
            f"Home names {BUS_V1_END} as the end of elastos:bus@v1, such an app "
            "runs until the day before, and from that day on it is neither begun, installed nor run")


with Case("BUS-2", "WEB-1", "CARRIER-1") as case:
    with case.check("BUS-2") as proven:
        proven(messages_to_people(case))

    with case.check("WEB-1") as proven:
        proven(web_access(case))

    with case.check("WEB-1/B") as proven:  # its second half, see HALVES in run.py
        proven(own_servers(case))

    with case.check("CARRIER-1") as proven:
        case.stop_earlier()
        missing = None
        try:
            told = connection_modules.prove(case)
        except NotConnected as why:
            missing = why
        case.stop_earlier()
        pipe = same_computer.prove(case)  # two Homes have a pipe also where Home cannot load a module
        if missing:
            raise missing
        proven(f"{told}; {pipe}")

    with case.check("CARRIER-1/PASS") as proven:  # its second half, see HALVES in run.py
        case.stop_earlier()
        proven(module_pass.prove(case))
