"""Path 5: paid content (PAID-1).

A real paid app, a real signed Home, and a chain that exists only in this process: two local servers
that answer who holds the item. The wallets are made by Home for this test and are deleted with it.
Another Home then sends one payment from Wallet to such a chain, which must get what Wallet showed.
A last Home, with the settings that Home itself has for Base, only reads the real chain there: it asks about its
own new wallet and is told no. No money, no payment on a real chain, no key of a person. The shared runner builds the
shipped program and gives this file its Home.
--tree names the checkout to test, so run it from any checkout that has the runner:
  scripts/v3-installed-binary-acceptance.sh --tree THIS_CHECKOUT --path 5 --require-all
"""
import http.cookiejar
import http.server
import json
import os
import re
import shutil
import subprocess
import threading
import time
from pathlib import Path

import v3home
from app_workers import Watch, settled, workers
from two_homes import fixed_home, join_homes, publish
from v3home import LIMIT, ROOT, Case, NoResult, Outside, one_line, said, script

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet")))
APP = ROOT / "elastos/tests/fixtures/components/bus-v2-paid"
CONTRACT = "0x" + "ab" * 20
GATEWAY = "0x" + "01" * 20
DENIED = "this person does not hold the paid item"
INSTALLED = "paid-installed"
WASM = "bus-v2-paid.component.wasm"
OPEN = "paid-content-unlocked"
SOLD = "paid-market"  # the app that a person gets in Marketplace
LIST = "/api/apps/marketplace/capsules"
FREE = ROOT / "elastos/tests/fixtures/components/bus-v2"
# A real item of the ledger that Home's own Base settings name; the unit tests of Marketplace use the same one.
BASE_ITEM = int("59e6d0307920cf2c216ea96905e05a4f453416e2d606e5dda8b84c82d5f10504", 16)
v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "marketplace")))


class LocalChain:
    """Answers `hasAccess(wallet, contract, item)` for the wallets in `holders`, at its newest block.

    It knows the exact calls Home should make for the wallets in `wallets`. Any other question is kept in
    `wrong` and gets no answer. After `sell_after` more answers of yes, the item is sold. `odd` names one server, 0 or 1,
    that tells something else than the other: about the "access", or about which "block" is the newest."""

    def __init__(self):
        self.holders, self.wallets, self.down, self.delay, self.sell_after = set(), [], False, 0, None
        self.asked, self.wrong, self.servers, self.lock = 0, [], [], threading.Lock()
        self.odd = None  # (which server, "access" or "block")
        self.order = []  # the wallets asked about, in the order of their first question
        self.height = 43
        self.new_block()
        chain = self

        class Node(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                query = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                time.sleep(chain.delay)
                many = isinstance(query, list)
                which = chain.servers.index(self.server)
                answers = [chain.answer(one, which) for one in (query if many else [query])]
                body = json.dumps(answers if many else answers[0]).encode()
                self.send_response(503 if chain.down else 200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        for _ in range(2):  # Home asks two servers and believes them only when they agree
            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Node)
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.servers.append(server)
        self.urls = [f"http://127.0.0.1:{server.server_port}" for server in self.servers]

    @staticmethod
    def call(wallet, item, contract=CONTRACT):
        """The one call that asks this chain's gateway contract whether `wallet` has access to `item`."""
        return "0xcf56b4eb" + wallet[2:].rjust(64, "0") + contract[2:].rjust(64, "0") + f"{item:064x}"

    def new_block(self):
        """The next block, the same from both servers, its time too. Call it while nobody asks. Home takes no answer
        from a block older than 30 minutes."""
        self.height += 1
        self.block = {"number": hex(self.height), "timestamp": hex(int(time.time())), "hash": f"0x{self.height:064x}"}

    def answer(self, query, which):
        method, params = query["method"], query.get("params")
        odd = self.odd[1] if self.odd and self.odd[0] == which else None
        block = dict(self.block, hash=f"0x{self.height + 2 ** 64:064x}") if odd == "block" else self.block
        known = {self.call(wallet, item): (wallet, item) for wallet in self.wallets for item in (7, 8)}
        if method == "eth_chainId":
            result = hex(31337)
        elif method == "eth_getBlockByNumber" and params == ["latest", False]:
            result = block
        elif method == "eth_getBlockByNumber" and self.odd and self.odd[1] == "block" and params == [block["number"], False]:
            result = block  # two servers with different newest blocks are asked again about one height, and disagree there too
        elif (method == "eth_call" and self.odd and self.odd[1] == "block" and len(params) == 2
              and params[1].get("blockHash") != block["hash"]):
            # As a real server answers about a block that it does not have.
            return {"jsonrpc": "2.0", "id": query["id"], "error": {"code": -32000, "message": "unknown block"}}
        elif (method == "eth_call" and len(params) == 2 and params[0]["to"] == GATEWAY
              and params[0]["data"] in known and params[1].get("blockHash") == block["hash"]):
            with self.lock:
                self.asked += 1
                if known[params[0]["data"]][0] not in self.order:
                    self.order.append(known[params[0]["data"]][0])
                yes = known[params[0]["data"]] in self.holders and self.sell_after != 0
                if yes and self.sell_after:
                    self.sell_after -= 1
            result = f"0x{int(yes != (odd == 'access')):064x}"
        else:
            self.wrong.append(query)
            return {"jsonrpc": "2.0", "id": query["id"], "error": {"code": -32601, "message": "not here"}}
        return {"jsonrpc": "2.0", "id": query["id"], "result": result}


def new_wallets(home, count):
    """Every wallet the signed-in person has after `count` more are made. With none, the one that Home makes for an owner by
    itself, and for anybody else when it is asked."""
    for _ in range(count or 1):
        made = home.app("/api/apps/system/wallet/managed", dict({"chain_namespace": "eip155:8453"}, **({"create_new": True} if count else {})))
        assert made.status == 200, f"no new wallet: {made}"
    return sorted({address.lower() for address in re.findall(r'"(0x[0-9a-fA-F]{40})"', made.text)})


class Person:
    """One signed-in person of this Home, with their own cookies, passkey and wallet."""

    def __init__(self, home, name):
        self.home = home
        with self:
            self.passkey_id = home.enrol(name)["proof_binding_id"]
            self.kept = home.passkey, home.token, home.system_token, home.principal
            self.wallet, = new_wallets(home, 0)

    def __enter__(self):
        home = self.home
        self.before = home.jar, home.passkey, home.token, home.system_token, getattr(home, "principal", None)
        home.jar = self.__dict__.setdefault("jar", http.cookiejar.CookieJar())
        if hasattr(self, "kept"):
            home.passkey, home.token, home.system_token, home.principal = self.kept
        return self

    def __exit__(self, *_):
        home = self.home
        home.jar, home.passkey, home.token, home.system_token, home.principal = self.before


def press(home, app, action, revision):
    """The request Home's own page sends when a person presses a button (pressHomeV2Frame)."""
    return home.post("/api/apps/home/press", {"app": app, "revision": revision, "action": action})


class Screen:
    """The paid app's screen in Home, as its person sees and uses it."""

    def __init__(self, home, app):
        self.home, self.app, self.revision = home, app, -1
        self.read()

    def read(self):
        deadline = time.monotonic() + LIMIT
        while time.monotonic() < deadline:
            reply = self.home.get(f"/api/apps/home/frame?app={self.app}")
            if reply.status == 200 and reply.json.get("nodes") and reply.json["revision"] != self.revision:
                self.revision, nodes = reply.json["revision"], json.dumps(reply.json["nodes"])
                self.open = OPEN in nodes
                self.why = (re.search(r"Locked: ([^\"]*)", nodes) or [None, ""])[1]
                self.proof = (re.search(r'"([0-9a-f]{300,})"', nodes) or [None, ""])[1]
                return self
            time.sleep(0.2)
        raise NoResult(f"the paid app shows nothing new: {reply}")

    def press(self, action):
        reply = press(self.home, self.app, action, self.revision)
        assert reply.status == 204, f"Home's page cannot press {action}: {reply}"
        return self.read()

    def paste(self, proof):
        reply = self.home.post("/api/apps/home/frame/submit", {
            "app": self.app, "action": "other", "revision": self.revision, "text": proof})
        assert reply.status == 200, f"the text was not taken: {reply}"
        return self.read()

    def locked(self, words, what):
        assert words and not self.open and words in self.why, f"{what}: open={self.open}, the app says {self.why!r}"


def allow_chain(home, hosts=("127.0.0.1",)):
    """The owner lets this Home reach the test's own chain, as System's web access page does. A Home that does
    not have that list yet reaches the chain without it."""
    page, path = home.open_app("system"), "/api/apps/system/www-policy"
    now = home.app(path, token=page)
    if now.status == 404:
        return
    assert now.status == 200, f"System cannot read the web access list: {now}"
    change = {"enabled": True, "allowed_hosts": list(hosts)}
    saved = home.app(path, dict(change, step_up_token=home.step_up("system.www.set", change, page)), token=page)
    assert saved.status == 200, f"the owner cannot allow the test's chain: {saved}"


def add_app(home, program):
    """Add the paid app to the apps this Home's release brings, and keep the release's key for `accept_app`.

    A signed Home starts an app from its folder only when the release's own key vouches for it."""
    write_app(home.data / "capsules" / INSTALLED, INSTALLED, program)
    path, place = home.data / "components.json", f"capsules/{INSTALLED}"
    release = json.loads(path.read_text())
    release["external"][INSTALLED] = {
        "install_path": place, "description": "A paid test app", "platforms": {"*": {
            "cid": "", "checksum": "", "size": 0, "release_path": f"{INSTALLED}.tar.gz",
            "extract_path": INSTALLED, "install_path": place}}}
    path.write_text(json.dumps(release, sort_keys=True) + "\n")
    command = home.elastos
    home.release_key = home.folder / "release.key"

    # The release is signed with a key that is made for this Home and then deleted. Copy it while it is in use.
    def environment(_home):
        key = home.data / ".ci-publisher.key"
        if key.is_file() and not home.release_key.exists():
            shutil.copy(key, home.release_key)
            home.release_key.chmod(0o600)
        return home.env

    def sign_release():
        helper = script("release-fixture-records").stage_bundle_helper(
            Path(os.environ["V3_BIN"]) / "bundle-cid", parent=Path(os.environ["V3_SAFE"]))
        script("holder-canary-fixture").sign_install(home.folder, home.data, command, environment,
                                                     freeze_installed=True, bundle_cid_bin=helper)

    home.sign_release = sign_release


def accept_app(home):
    """Home records the exact bytes it downloads. This Home has no place to download from, so it is given the same
    folder as a bundle that the release's key signed."""
    folder = home.data / "capsules" / INSTALLED
    cid = subprocess.run([str(Path(os.environ["V3_BIN"]) / "bundle-cid"), str(folder)], check=True,
                         capture_output=True, text=True).stdout.strip()
    signed = json.loads(home.run("sign-payload", "--domain", "elastos.capsule.bundle.v1", "--key",
                                 home.release_key, stdin=cid.encode()))
    signature = home.folder / f"{INSTALLED}.sig.json"
    signature.write_text(json.dumps({"schema": "elastos.capsule.bundle-signature/v1", "cid": cid, **signed}))
    accepted, why = home.stage(folder, signature)
    assert accepted, f"the app folder is not accepted: {why}"


def open_installed(home):
    """What the app's icon does. Home answers how its launch from the installed folder went."""
    opened = home.ok("/api/apps/home/launch", {"target": INSTALLED})
    return opened.get("launch_status"), opened.get("launch_detail") or "", opened.get("capsule_id")


def build_app(home):
    """The app compiled now from its Rust source, not the copy the unit tests use."""
    out = home.folder / "built"
    out.mkdir()
    env = dict(home.env, HOME=os.environ.get("V3_REAL_HOME", os.environ["HOME"]), COMPONENT_CAPSULE_OUT_DIR=str(out),
               CARGO_TARGET_DIR=str(home.folder / "app-target"), CARGO_BUILD_BUILD_DIR=str(home.folder / "app-build"))
    done = subprocess.run(["bash", str(APP / "build.sh")], env=env, capture_output=True, text=True)
    if done.returncode:
        raise NoResult(f"the paid app did not build: {done.stderr[-400:]}")
    return (out / WASM).read_bytes()


def write_app(folder, name, wasm, item="7", **access):
    folder.mkdir()
    manifest = json.loads((APP / "capsule.json").read_text())
    manifest["name"], manifest["access"]["item_id"] = name, item
    manifest["access"].update(access)
    (folder / "capsule.json").write_text(json.dumps(manifest, indent=2) + "\n")
    (folder / WASM).write_bytes(wasm)


def app_bundle(home, name, wasm, item="7", **access):
    """The paid app as its publisher ships it: a folder and its signature."""
    folder = home.folder / name
    write_app(folder, name, wasm, item, **access)
    signature = home.folder / f"{name}.sig.json"
    signed = json.loads(home.run("sign-bundle", folder, "--out", signature).splitlines()[-1])
    return folder, signature, signed


def refused(home, cid, status, words, what):
    """The launch is refused, and no worker process was started for it.

    Every app runs in a worker process of its own, and a worker compiles it before that and then ends. So this looks
    all the time, and not only afterwards. It waits first until Home compiles no other app ahead."""
    settled(home)
    before = set(workers(home))
    with Watch(home) as watch:
        reply = home.launch(cid)
    assert reply.status == status and words in reply.text, f"{what}: {reply}"
    assert not watch.seen, f"{what}: {len(watch.seen)} worker processes were started"
    assert set(workers(home)) == before, f"{what}: the running apps changed"


def get_and_open(home, seller, chain, holder, visitor):
    """A person gets a paid app as people do: Marketplace shows it, Install checks the pass, Home's launcher opens it."""
    def offer():
        page = home.open_app("marketplace")
        reply = home.app(LIST, token=page)
        assert reply.status == 200, f"Marketplace cannot list published apps: {reply}"
        return page, next((row for row in reply.json["capsules"] if row["name"] == SOLD), None)

    def install():
        page, row = offer()
        settled(home)
        with Watch(home) as watch:
            reply = home.app(LIST + "/install", row["announcement"], token=page)
        return reply, watch.seen

    def kept_out(told, what):
        reply, started = install()
        assert reply.status == 400 and reply.json["message"] == told, f"{what}: {reply}"
        assert not started and not slot.exists(), f"{what}: the app was started or stored"

    def icon():
        reply = home.ok("/api/apps/home/launch", {"target": SOLD, "query": {"home_origin": home.origin}})
        return reply.get("launch_status"), reply.get("launch_detail"), reply.get("capsule_id")

    app_bundle(seller, "first", seller.program)  # makes the seller's publisher key
    write_app(seller.folder / SOLD, SOLD, seller.program)
    sold = publish(seller, seller.folder / SOLD)
    slot = home.data / "capsules/by-cid" / sold["bundle_cid"]
    chain.new_block()
    with holder:
        if not home.until(lambda: offer()[1], 120):
            raise NoResult("the paid app never appeared in Marketplace")
        assert install()[0].json["code"] == "publisher_trust_required", "Home does not ask about a new publisher"
        home.trust_publisher({"signer_did": sold["publisher_did"]}, SOLD)
        # Nobody has the pass yet, and a chain that does not answer is not a yes. Nothing is stored or started.
        kept_out("You need the pass for this app. Add the wallet that holds it to Home, then install the app.",
                 "an install without the pass")
        chain.holders, chain.down = {(holder.wallet, 7)}, True
        kept_out("Home could not check your pass right now. The app was not installed. Try again.",
                 "an install while the chain does not answer")
        chain.down = False
        # The person has the pass now. Buying it happens outside Home, so here the test's chain just says so.
        reply, started = install()
        assert reply.status == 200 and slot.is_dir(), f"who has the pass cannot install the app: {reply}"
        assert started, "the installed app was never tried"
        app = Screen(home, home.open_from_launcher(SOLD, sold["bundle_cid"]))
        assert app.open and app.proof, f"the installed app did not accept its proof: {app.why!r}"
    with visitor:
        assert icon() == ("failed", "access_not_held", None), f"another person opens the installed app: {icon()}"
        chain.holders = {(visitor.wallet, 7)}
        theirs = Screen(home, home.open_from_launcher(SOLD, sold["bundle_cid"]))
        assert theirs.open, f"another person with a pass of their own stays locked out: {theirs.why!r}"
    with holder:
        app.press("again").locked(DENIED, "a pass that was given away")
        assert icon() == ("failed", "access_not_held", None), f"the app opens after its pass was given away: {icon()}"
        chain.down = True
        assert icon() == ("failed", "access_unchecked", None), f"the icon while the chain does not answer: {icon()}"
        chain.down, chain.holders = False, set()


def install_in_terminal(home, chain, holder, folder, cid):
    """The other way to get an app: `elastos capsule install`, which waits for the owner's yes in Home."""
    words = json.loads((folder / "capsule.json").read_text())
    ask = f"Install {words['name']} {words['version']}.", "capsule", "install", cid
    code, _, err = home.run_approved(*ask)
    assert code and "You need the pass for this app." in err, f"the terminal installs without the pass: {said(err)}"
    chain.holders = {(holder.wallet, 8)}
    code, out, err = home.run_approved(*ask)
    assert code == 0 and cid in out, f"who has the pass cannot install in the terminal: {said(err or out)}"
    chain.holders = set()


def open_free(home):
    """An app that costs nothing opens on this Home."""
    folder = home.folder / "free"
    shutil.copytree(FREE, folder, ignore=lambda _, names: [name for name in names if name not in (
        "capsule.json", "bus-v2-conformance.component.wasm")])
    signature = home.folder / "free.sig.json"
    signed = json.loads(home.run("sign-bundle", folder, "--out", signature).splitlines()[-1])
    home.trust_publisher(signed, "free")
    accepted, cid = home.stage(folder, signature)
    assert accepted, f"the free app cannot be installed: {cid}"
    reply = home.launch(cid)
    assert reply.status == 200, f"the free app does not start: {reply}"
    home.frame(reply.json["id"], "bus-v2")


def staged(home, name, program, item, **access):
    accepted, cid = home.stage(*app_bundle(home, name, program, item, **access)[:2])
    assert accepted, f"the app {name} cannot be stored: {cid}"
    return cid


def without_rights(home, program):
    """The core asks a rights check and does not know which one. This Home's release has no chain helper, so it has no
    such check: everything else works, and a paid app is refused before it is compiled."""
    def smaller(home):
        place = home.data / "components.json"
        release = json.loads(place.read_text())
        assert release["external"].pop("chain-provider"), "this release has no chain helper anyway"
        place.write_text(json.dumps(release, sort_keys=True) + "\n")
        (home.data / "bin/chain-provider").unlink()
        shutil.rmtree(home.data / "capsules/chain-provider")
    home.install(smaller).start()
    home.enrol("Owner")
    open_free(home)
    cid = staged(home, "paid-demo", program, "7")
    refused(home, cid, 503, "this Home has no rights check configured", "a Home without a rights check")


def real_answer(words, market, wallet, item, ledger):
    """The real contract, asked by this test itself: no result unless two public servers answer with these words."""
    data, gateway = LocalChain.call(wallet, item, ledger), market["authority_gateway_contract"]
    ask = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "eth_call", "params": [{"to": gateway, "data": data}, "latest"]})
    heard = 0
    for url in market["evidence_rpc_urls"]:
        done = subprocess.run(["curl", "-s", "-m", "20", "-H", "content-type: application/json", "--data", ask, url],
                              capture_output=True, text=True)
        heard += words in done.stdout
    if heard < 2:
        raise Outside("service", f"fewer than two public servers of the real chain answer {words} about a new wallet")


def real_chain(home, program):
    """The settings for Base that Home itself has, and the real contract. A new Home does not have them on."""
    home.install().start()
    owner = Person(home, "Owner")
    ledger = re.search(r'PROVEN_BASE_MINT_LEDGER: &str = "(0x\w{40})"', (
        ROOT / "elastos/crates/elastos-server/src/protected_content_config.rs").read_text())[1]
    with owner:
        open_free(home)
        real = staged(home, "paid-real", program, str(BASE_ITEM), chain="base-mainnet", contract=ledger)
        unknown = staged(home, "paid-unknown", program, "7", chain="base-mainnet")
        what = "a new Home, which has no settings for a chain with passes"
        refused(home, real, 503, "this Home has no rights check for chain base-mainnet", what)
        home.stop()
        home.run("config", "set", "protected_content", "true")
        home.start()
        network = json.loads((home.data / "protected-content/chain-provider.json").read_text())["protected_content_network"]
        market = network["protected_content_market"]
        urls = [network["rpc_url"], *market["evidence_rpc_urls"]]
        assert network["chain_id"] == 8453 and all(url.startswith("https://") for url in urls), f"not Base: {network}"
        refused(home, real, 503, "the rights check is unavailable", "a chain that the owner did not allow yet")
        allow_chain(home, sorted({url.split("/")[2] for url in urls}))
        real_answer(f'"0x{0:064x}"', market, owner.wallet, BASE_ITEM, ledger)
        for _ in range(6):  # public servers sometimes answer nobody for a moment
            reply = home.launch(real)
            if reply.status != 503:
                break
            time.sleep(10)
        else:
            raise NoResult(f"the real chain answers this test, and Home could not ask it: {reply}")
        refused(home, real, 403, DENIED, "a new wallet on the real chain")
        # The real contract gives no answer about an item that it does not know, and that is not a no. Home says the same
        # when the servers are silent, so they must tell this test, before and after, that it is the contract.
        unanswered = "execution reverted", market, owner.wallet, 7, CONTRACT
        real_answer(*unanswered)
        refused(home, unknown, 503, "the chain could not confirm ownership", "an item that the real chain does not know")
        real_answer(*unanswered)


def paid_path(case, chain):
    built = {}

    def with_app(home):
        built["program"] = build_app(home)
        add_app(home, built["program"])

    home, seller = fixed_home(case, "home", with_app), fixed_home(case, "seller")
    program = seller.program = built["program"]
    # The paid app needs none of the product's own apps: this release has none.
    names = json.loads((home.data / "components.json").read_text())["external"]
    assert INSTALLED in names and not [name for name in names if "elacity" in name], f"the release has {sorted(names)}"
    chain_arguments = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,
             "--id", "local-test", "--display-name", "Local test", "--chain-id", "31337",
             "--rpc-url", chain.urls[0], *chain_arguments, "--rights-contract", GATEWAY,
             "--authority-gateway-contract", GATEWAY, "--mint-ledger", CONTRACT,
             "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    # Home itself starts as a person starts it; the seller's, which only offers an app, is the second one beside it.
    join_homes(seller, first=home)
    holder = Person(home, "Holder")
    with holder:
        home.allow_guests()
        allow_chain(home)
    visitor = Person(home, "Visitor")
    assert holder.wallet != visitor.wallet, "both people have one wallet"
    chain.wallets = [holder.wallet, visitor.wallet]

    with holder:
        # Home lets only its admins start such an app, so the second person is one too. The item decides.
        system = home.open_app("system")
        proof = home.step_up("auth.account.promote", {"proof_binding_id": visitor.passkey_id}, app_token=system)
        promoted = home.app(f"/api/auth/passkeys/{visitor.passkey_id}/promote-admin", {}, token=system,
                            headers={"x-elastos-step-up-token": proof})
        assert promoted.status == 200, f"the second person cannot become an admin: {promoted}"
        folder, signature, signed = app_bundle(home, "paid-demo", program)
        home.trust_publisher(signed, "paid-demo")
        accepted, cid = home.stage(folder, signature)
        assert accepted, f"the paid app cannot be installed: {cid}"
        # The same policy on bytes that are no program at all. Only a compiler could tell.
        accepted, broken = home.stage(*app_bundle(home, "paid-broken", b"not a program")[:2])
        assert accepted, f"the broken paid app cannot be installed: {broken}"
        accepted, other = home.stage(*app_bundle(home, "paid-other", program, item="8")[:2])
        assert accepted, f"the second paid app cannot be installed: {other}"

        accept_app(home)
        install_in_terminal(home, chain, holder, home.folder / "paid-other", other)
    get_and_open(home, seller, chain, holder, visitor)
    seller.stop()

    with holder:
        # 1. Nobody holds the item yet, and a chain that does not answer is not a yes.
        denied = DENIED
        refused(home, cid, 403, denied, "a person without the item")
        count = chain.asked
        refused(home, broken, 403, denied, "a refusal before the program is read")
        one_check = chain.asked - count  # the questions of one rights check
        assert one_check == 2, f"one rights check asked {one_check} questions, not one to each server"
        # Home's page has its own words for each of these two names.
        opened = open_installed(home)
        assert opened == ("failed", "access_not_held", None), f"the icon for a person without the item: {opened}"
        chain.holders = {(holder.wallet, 7), (holder.wallet, 8)}
        chain.down = True
        refused(home, cid, 503, "the rights check is unavailable", "a chain that does not answer")
        opened = open_installed(home)
        assert opened == ("failed", "access_unchecked", None), f"the icon while the chain does not answer: {opened}"
        chain.down = False
        # Two servers that disagree are no yes, whichever of them says it, for a person who holds the item and for one who
        # does not. Neither are two servers that do not have the same newest block.
        for held in (chain.holders, set()):
            truth, chain.holders = chain.holders, held
            for which in (0, 1):
                for about in ("access", "block"):
                    chain.odd = which, about
                    what = f"server {which} tells something else about the {about}, item {'held' if held else 'not held'}"
                    refused(home, cid, 503, "the rights check is unavailable", what)
                    opened = open_installed(home)
                    assert opened == ("failed", "access_unchecked", None), f"the icon while {what}: {opened}"
            chain.odd, chain.holders = None, truth
        reply = home.launch(broken)
        broke = "bundle_not_a_component", "failed to parse component entrypoint"
        assert reply.status == 400 and all(words in reply.text for words in broke), f"the holder's broken app: {reply}"

        # 2. The holder starts it, and the app itself verifies the proof.
        settled(home)
        with Watch(home) as watch:
            reply = home.launch(cid)
        assert reply.status == 200, f"the holder cannot start the paid app: {reply}"
        # The look that found no worker at each refusal does find one: it compiles this app, and another runs it.
        compiled, running = watch.split()
        assert compiled and running, f"the holder's app has {len(compiled)} ended and {len(running)} running workers"
        first = Screen(home, reply.json["id"])
        assert first.open and first.proof, f"the app did not accept its proof: {first.why!r}"
        old = first.proof
        assert first.press("again").open and first.proof != old, "a second check gave no new proof"
        first.paste(old).locked("does not match the expected challenge nonce", "an earlier proof")
        assert first.press("again").open, "a good proof no longer opens the app"

    # 3. Another person on this Home is refused, though the item's holder uses the app now.
    with visitor:
        refused(home, cid, 403, denied, "another person on this Home")
        seen = home.get(f"/api/apps/home/frame?app={first.app}")
        assert seen.status == 200 and seen.json == {"revision": 0, "nodes": []}, f"another person's screen: {seen}"
        pressed = press(home, first.app, "again", first.revision)
        assert pressed.status == 409 and "belongs to another principal" in pressed.text, f"another's press: {pressed}"

    with holder:
        still = home.get(f"/api/apps/home/frame?app={first.app}")
        assert still.status == 200 and OPEN in still.text and still.json["revision"] == first.revision, \
            f"the holder's screen was not open all that time: {still}"

        # The proof says that this Home signed it, and not who the person is.
        signed = bytes.fromhex(first.proof)
        assert signed.count(b"did:") == 1 and signed.count(b"holder:") == 1, f"the proof names a person: {signed}"

        # 4. A proof made for another session or for another app opens nothing.
        reply = home.launch(other)
        assert reply.status == 200, f"the second paid app does not start: {reply}"
        second = Screen(home, reply.json["id"])
        second.locked("item does not match", "an app whose code sells another item")
        first.paste(second.proof).locked("item does not match", "a proof from another app")
        unknown = press(home, first.app, "none", first.revision)
        assert unknown.status == 409 and "does not declare this action" in unknown.text, f"an unknown button: {unknown}"
        reply = home.launch(cid)
        assert reply.status == 200 and reply.json["id"] != first.app, f"no second session: {reply}"
        again = Screen(home, reply.json["id"])
        assert again.open, f"the second session is locked: {again.why!r}"
        again.paste(old).locked("holder", "a proof from another session")
        assert again.press("again").open, "a good proof no longer opens the app"
        assert again.paste(again.proof).open, "the app refuses its own newest proof"
        changed = again.proof[:-128] + ("00" if again.proof[-128:-126] != "00" else "01") + again.proof[-126:]
        again.paste(changed).locked("signature is invalid", "a proof with a changed signature")

        # 5. A proof ends after 60 seconds, though everything else in it is right.
        began = time.monotonic()
        reply = home.launch(cid)
        assert reply.status == 200, f"no third session: {reply}"
        third = Screen(home, reply.json["id"])
        opened, dated = time.monotonic(), time.time()  # the first proof was made between `began` and now
        good = third.press("first")
        if time.monotonic() - began > 55:
            raise NoResult("this machine is too slow to use a proof within its minute")
        assert good.open, f"the first proof was refused while it was still good: {good.why!r}"
        # The proof names its end by the date. A computer that sets its clock back gets there later.
        if not home.until(lambda: min(time.monotonic() - opened, time.time() - dated) >= 62):
            raise NoResult("this machine's clock does not go on")
        third.press("first").locked("has expired", "a proof older than a minute")
        assert third.press("again").open, "a fresh proof is refused"

        # 6. The item is sold while the app runs. The next check says so, and it does not start again.
        chain.holders = set()
        first.press("again").locked(denied, "an item that was lost")
        assert not first.proof, "Home signed a proof for a lost item"
        refused(home, cid, 403, denied, "a start after the item was lost")
        chain.holders = {(holder.wallet, 7)}
        assert first.press("again").open, "the item came back and the app stays locked"

        # 7. The item is sold after Home let the app start and before the app's own first check.
        chain.sell_after = one_check
        reply = home.launch(cid)
        assert reply.status == 200, f"the holder's start before the sale: {reply}"
        sold = Screen(home, reply.json["id"])
        sold.locked(denied, "an item sold between the start and the first check")
        assert chain.sell_after == 0 and not sold.proof, "Home signed a proof for a sold item"
        chain.sell_after = None
        assert sold.press("again").open, "the item came back and the app stays locked"

        chain.new_block()
        # 8. The other way to start an app: a person clicks its icon in Home's launcher. It starts from its folder.
        icon = Screen(home, home.open_from_launcher(INSTALLED, INSTALLED))
        assert icon.open, f"the installed app did not accept its proof: {icon.why!r}"
        chain.holders = set()
        icon.press("again").locked(denied, "an item lost while the installed app runs")

    # An ordinary person, who runs nothing on this Home. The icon asks for the item and not for a role: without it the
    # app does not open, with it it does, and starting an app by its content ID stays with the people who run Home.
    ordinary = Person(home, "Ordinary")
    chain.wallets.append(ordinary.wallet)
    with ordinary:
        opened = open_installed(home)
        assert opened == ("failed", "access_not_held", None), f"the icon for an ordinary person without the item: {opened}"
        chain.holders = {(ordinary.wallet, 7)}
        # The item is there, so only the missing role can refuse this: this person does not run the Home.
        by_cid = home.launch(cid)
        assert by_cid.status == 403 and denied not in by_cid.text, f"a person without a role here starts by CID: {by_cid}"
        theirs = Screen(home, home.open_from_launcher(INSTALLED, INSTALLED))
        assert theirs.open and theirs.proof, f"an ordinary holder stays locked out: {theirs.why!r}"
        chain.holders = set()
        theirs.press("again").locked(denied, "an item that an ordinary person lost")

    with holder:

        # 9. The holder has eight wallets, the item is in the one Home asks about last, and the chain is slow. A check
        # takes about 80 seconds: once at each start, by CID and by icon, and once more for the app that asks itself.
        # That is longer than every limit a single step ever had, and half of what Home gives one wallet.
        chain.wallets += new_wallets(home, 7)
        chain.new_block()
        chain.order, began = [], time.monotonic()
        refused(home, cid, 403, denied, "eight wallets without the item")
        fixed = time.monotonic() - began  # what a check takes when the chain answers at once
        assert len(chain.order) == 8, f"Home asked about {len(chain.order)} of the holder's eight wallets"
        chain.holders, chain.delay, began = {(chain.order[-1], 7)}, 0.5, time.monotonic()
        refused(home, other, 403, denied, "eight wallets without the other item")
        slow, took = 0.5 * (80 - fixed) / (time.monotonic() - began - fixed), []
        if slow > 4.5:  # Home takes an answer after 5 seconds for none
            raise NoResult(f"the chain would have to take {slow:.1f} seconds for one answer")

        def timed(work):
            began, chain.delay = time.monotonic(), slow
            done = work()
            took.append(time.monotonic() - began)
            chain.delay = 0
            return done
        reply = timed(lambda: home.launch(cid))
        assert reply.status == 200, f"the holder's slow start by CID after {took[-1]:.0f} seconds: {reply}"
        late = Screen(home, reply.json["id"])
        assert late.open, f"the holder started the app but stays locked out of it: {late.why!r}"
        app = timed(lambda: home.open_from_launcher(INSTALLED, INSTALLED))
        late = timed(lambda: Screen(home, app))
        assert late.open, f"the holder started the app but stays locked out of it: {late.why!r}"
        if min(took) < 71:  # the app is open, but the check was not slow enough to show anything
            raise NoResult(f"the slow checks took {', '.join(f'{one:.0f}' for one in took)} seconds, not about 80")
    assert not chain.wrong, f"Home asked the chain something else: {chain.wrong[:2]}"
    return program


def keccak(data):
    """Keccak-256, the hash that names a payment on the chain. Python has only its successor, SHA3-256."""
    state, whole = [0] * 25, (1 << 64) - 1
    turn = lambda number, by: (number << by | number >> 64 - by) & whole
    data += b"\1"  # SHA3 has a 6 here, and nothing else is different
    data = bytearray(data.ljust(-(-len(data) // 136) * 136, b"\0"))
    data[-1] |= 128
    for block in range(0, len(data), 136):
        for at in range(17):
            state[at] ^= int.from_bytes(data[block + 8 * at:block + 8 * at + 8], "little")
        register = 1
        for _ in range(24):
            odd = [state[x] ^ state[x + 5] ^ state[x + 10] ^ state[x + 15] ^ state[x + 20] for x in range(5)]
            state = [lane ^ odd[(at + 4) % 5] ^ turn(odd[(at + 1) % 5], 1) for at, lane in enumerate(state)]
            x, y, lane = 1, 0, state[1]
            for step in range(24):
                x, y = y, (2 * x + 3 * y) % 5
                lane, state[x + 5 * y] = state[x + 5 * y], turn(lane, (step + 1) * (step + 2) // 2 % 64)
            state = [state[at] ^ ~state[at - at % 5 + (at + 1) % 5] & state[at - at % 5 + (at + 2) % 5] for at in range(25)]
            for bit in range(7):
                state[0] ^= (register & 1) << (1 << bit) - 1
                register = register << 1 ^ (register >> 7) * 0x171
    return b"".join(lane.to_bytes(8, "little") for lane in state[:4])


def fields(raw):
    """What a signed payment says to the chain: number, price of a unit, units, to, amount, instruction, signature."""
    def size(at, short):
        """Where the content that begins at `at` starts and ends."""
        if raw[at] < short + 56:
            return at + 1, at + 1 + raw[at] - short
        start = at + 1 + raw[at] - short - 55
        return start, start + int.from_bytes(raw[at + 1:start], "big")
    at, end = size(0, 192)
    assert end == len(raw), f"the chain cannot read this payment: {raw.hex()}"
    found = []
    while at < end:
        start, at = (at, at + 1) if raw[at] < 128 else size(at, 128)
        found.append(raw[start:at])
    return found


class PaymentChain(LocalChain):
    """The same two servers as the chain on which Wallet pays. Signed payments that arrive are kept in `paid`."""
    ANSWERS = {"eth_chainId": hex(8453), "eth_getTransactionCount": hex(7), "eth_gasPrice": hex(1_234_567_890),
               "eth_estimateGas": hex(21_000), "eth_getBalance": hex(10 ** 18)}
    # Home asks Base's own contract for the most that its extra charge can be (getL1FeeUpperBound), before it says
    # whether the address can pay.
    EXTRA_CHARGE = "0x420000000000000000000000000000000000000f", "0xf1c7a58b"

    def __init__(self):
        self.paid = []
        super().__init__()

    def answer(self, query, _which=None):
        result = self.ANSWERS.get(query["method"])
        if query["method"] == "eth_sendRawTransaction":
            self.paid.append(bytes.fromhex(query["params"][0][2:]))
            result = "0x" + keccak(self.paid[-1]).hex()
        elif query["method"] == "eth_call":
            asked = query["params"][0]
            if (asked["to"].lower(), asked["data"][:10]) == self.EXTRA_CHARGE:
                result = f"0x{10 ** 12:064x}"
        if result is None:
            self.wrong.append(query)
        return {"jsonrpc": "2.0", "id": query["id"], "result": result}


# Wallet's own page code draws the review, on a page that only keeps the text. It prints [kind of element, text].
DRAW = """import { readFileSync } from "node:fs";
class Element { children = []; textContent = ""; constructor(tag) { this.tag = tag; } append(...nodes) { this.children.push(...nodes); } }
globalThis.document = { createElement: (tag) => new Element(tag) };
const { signingReview } = await import(process.argv[1]);
const all = (node) => [node, ...node.children.flatMap(all)];
const drawn = signingReview(JSON.parse(readFileSync(0, "utf8")));
console.log(JSON.stringify(drawn ? all(drawn).map((node) => [node.tag, node.textContent]) : []));"""


def on_screen(home, shown):
    """What Wallet shows the person before they sign: {label: value}, drawn by the page of the installed Wallet."""
    real = os.environ.get("V3_REAL_HOME", os.environ["HOME"])
    node = shutil.which("node") or shutil.which("node", path=f"{real}/.local/bin:/opt/homebrew/bin")
    if not node:
        raise Outside("tool", "this machine has no node, so nobody saw what Wallet shows before a payment")
    page = home.folder / "wallet-page"
    shutil.copytree(home.data / "capsules/wallet/browser", page)
    (page / "package.json").write_text('{"type": "module"}')
    drawn = subprocess.run([node, "--input-type=module", "-e", DRAW, str(page / "wallet-signing-review.js")],
                           input=json.dumps(shown), capture_output=True, text=True, timeout=LIMIT)
    if drawn.returncode:
        raise NoResult(f"Wallet's page did not draw the payment: {one_line(drawn.stderr)}")
    rows = json.loads(drawn.stdout)
    return {label: value for (kind, label), (_, value) in zip(rows, rows[1:]) if kind == "dt"}


def one_payment(home, chain):
    """The person sends money from Wallet once. The chain gets one payment: the one that Wallet showed."""
    home.install()
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,  # by itself this is Base
             "--rpc-url", chain.urls[0], *[part for url in chain.urls for part in ("--evidence-rpc-url", url)],
             "--mint-ledger", CONTRACT, "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    home.start()
    home.enrol()
    allow_chain(home)
    pay(home, chain, home.open_app("wallet"))


def pay(home, chain, page):
    wallet, coins = "/api/apps/wallet/wallet/", lambda units: f"{units // 10 ** 18}.{units % 10 ** 18:018}".rstrip("0") + " ETH"
    made = home.app(wallet + "managed", {"chain_namespace": "eip155:8453"}, token=page)
    assert made.status == 200, f"Wallet makes no account: {made}"
    account, = [row for row in made.json["accounts"] if row["chain_namespace"] == "eip155:8453"]
    asked = {"account_id": account["account_id"], "chain_namespace": "eip155:8453", "to": "0x" + "5e" * 20,
             "amount": "0.012345678901234567"}
    shown = home.app(wallet + "send/review", asked, token=page)
    assert shown.status == 200, f"Wallet does not show the payment: {shown}"
    screen = on_screen(home, shown.json)
    assert screen.get("To") == asked["to"] and screen.get("Amount") == f"{asked['amount']} ETH", \
        f"Wallet shows another payment than the person typed: {screen}"
    assert not chain.paid, "the payment left before the person confirmed it"
    asked["review_hash"] = shown.json["review_hash"]
    sent = home.app(wallet + "send", dict(asked, step_up_token=home.step_up("wallet.send", asked, page)), token=page)
    assert sent.status == 200 and sent.json["completion_status"] == "complete", f"the payment did not leave: {sent}"
    assert len(chain.paid) == 1, f"the chain got {len(chain.paid)} payments for one confirmation"
    number, price, units, to, amount, instruction = (int.from_bytes(field, "big") for field in fields(chain.paid[0])[:6])
    got = {"To": f"0x{to:040x}", "Amount": coins(amount),
           "Highest fee, without Base's extra charge": f"{coins(units * price)} ({units} units at {price} wei)",
           "From": account["address"], "Payment number": f"{number} (counted by Home for this address)"}
    other = {label: (screen.get(label), value) for label, value in got.items() if screen.get(label) != value}
    assert not other, f"Wallet showed another payment than the chain got, as (shown, got): {other}"
    assert not instruction, "the payment carries an instruction that Wallet did not show"
    assert sent.json["transaction_hash"] == "0x" + keccak(chain.paid[0]).hex(), "Wallet names another payment"
    assert not chain.wrong, f"Home asked the chain something else: {chain.wrong[:2]}"


with Case("PAID-1") as case:
    with case.check("PAID-1") as proven:
        program = paid_path(case, LocalChain())
        case.homes[0].stop()
        without_rights(case.home("bare"), program)
        case.homes[-1].stop()
        one_payment(case.home("payer"), PaymentChain())
        case.homes[-1].stop()  # the person's start has one port
        real_chain(case.home("real"), program)
        proven("a person finds a paid app in Marketplace, installs it only with the pass and opens it; "
               "a holder opens the paid app by CID and by icon, and the app verifies the proof; others are refused and "
               "get no app; two chain servers that disagree are no yes; an ordinary person with the item opens it by "
               "icon; old, foreign and expired proofs and a sold item lock it; a slow check does not; "
               "a Home without a rights check runs free apps and refuses the paid one; "
               "a payment from Wallet reaches the chain once, with the address, amount and highest fee that Wallet showed; "
               "a Home with its own settings for Base gets a clear no from the real chain. "
               "A real purchase is not tried: the test's chain says who holds the pass")
