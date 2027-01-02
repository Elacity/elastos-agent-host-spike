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
import urllib.parse
from pathlib import Path
from types import SimpleNamespace

import v3home
from app_workers import Watch, settled, workers
from large_screen import Page, answer
from two_homes import fixed_home, join_homes, publish
from v3home import LIMIT, ROOT, Case, NoResult, Outside, said, script

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "wallet")))
APP = ROOT / "elastos/tests/fixtures/components/bus-v2-paid"
WITNESSED = APP.with_name("bus-v2-witnessed")  # believes three other nodes and not its Home
CONTRACT = "0x" + "ab" * 20
GATEWAY = "0x" + "01" * 20
# A core module more, as a part of the component: its one function takes a value from an empty stack.
NOT_COMPILED = bytes.fromhex("0119" "0061736d01000000" "010401600000" "03020100" "0a05010300" "1a0b")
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

    Home asks for the newest block and then about that one, and another may come in between. So it still knows who had
    access in each block before.
    It knows the exact calls Home should make for the wallets in `wallets`. Any other question is kept in
    `wrong` and gets no answer. After `sell_after` more answers of yes, the item is sold. `odd` names one server, 0 or 1,
    that tells something else than the other: about the "access", or about which "block" is the newest."""

    def __init__(self):
        self.holders, self.wallets, self.down, self.delay, self.sell_after = set(), [], False, 0, None
        self.asked, self.wrong, self.servers, self.lock = 0, [], [], threading.Lock()
        self.odd = None  # (which server, "access" or "block")
        self.order = []  # the wallets asked about, in the order of their first question
        self.height, self.block, self.past = 43, None, {}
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

    def new_block(self, change=None):
        """The next block, the same from both servers, its time too. Home takes no answer from a block older than 30
        minutes. `change()` says who has access from this block on; the one before goes on saying what it said."""
        with self.lock:
            if self.block:
                self.past[self.block["hash"]] = frozenset(self.holders)
            if change:
                change()
            self.height += 1
            self.block = {"number": hex(self.height), "timestamp": hex(int(time.time())), "hash": f"0x{self.height:064x}"}

    def gives(self, *holders):
        """From the next block on these have access, each a wallet and an item, and nobody else."""
        self.new_block(lambda: setattr(self, "holders", set(holders)))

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
              and params[0]["data"] in known and params[1].get("blockHash") in (block["hash"], *self.past)):
            with self.lock:
                self.asked += 1
                if known[params[0]["data"]][0] not in self.order:
                    self.order.append(known[params[0]["data"]][0])
                before = self.past.get(params[1]["blockHash"])
                yes = known[params[0]["data"]] in (self.holders if before is None else before)
                yes = yes and (self.sell_after != 0 or before is not None)
                if yes and before is None and self.sell_after:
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


def with_bytes_of_its_own(program, name):
    """Home compiles the same bytes only once, for whichever app. One section more, which says nothing, makes them other
    bytes, so the first start of this app has to compile it, and that takes long enough to be seen."""
    return program + bytes([0, len(name) + 1, len(name)]) + name.encode()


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
    all the time, and not only afterwards. It waits first until Home compiles no other app ahead. The answer is how many
    seconds the launch itself took: that wait and these looks are the test's own and say nothing about the chain."""
    settled(home)
    before = set(workers(home))
    with Watch(home) as watch:
        began = time.monotonic()
        reply = home.launch(cid)
        took = time.monotonic() - began
    assert reply.status == status and words in reply.text, f"{what}: {reply}"
    assert not watch.seen, f"{what}: {len(watch.seen)} worker processes were started"
    assert set(workers(home)) == before, f"{what}: the running apps changed"
    return took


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
    write_app(seller.folder / SOLD, SOLD, with_bytes_of_its_own(seller.program, SOLD))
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
        chain.gives((holder.wallet, 7))
        chain.down = True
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
        chain.gives((visitor.wallet, 7))
        theirs = Screen(home, home.open_from_launcher(SOLD, sold["bundle_cid"]))
        assert theirs.open, f"another person with a pass of their own stays locked out: {theirs.why!r}"
    with holder:
        app.press("again").locked(DENIED, "a pass that was given away")
        assert icon() == ("failed", "access_not_held", None), f"the app opens after its pass was given away: {icon()}"
        chain.down = True
        assert icon() == ("failed", "access_unchecked", None), f"the icon while the chain does not answer: {icon()}"
        chain.gives()
        chain.down = False


def install_in_terminal(home, chain, holder, folder, cid):
    """The other way to get an app: `elastos capsule install`, which waits for the owner's yes in Home."""
    words = json.loads((folder / "capsule.json").read_text())
    ask = f"Install {words['name']} {words['version']}.", "capsule", "install", cid
    code, _, err = home.run_approved(*ask)
    assert code and "You need the pass for this app." in err, f"the terminal installs without the pass: {said(err)}"
    chain.gives((holder.wallet, 8))
    code, out, err = home.run_approved(*ask)
    assert code == 0 and cid in out, f"who has the pass cannot install in the terminal: {said(err or out)}"
    chain.gives()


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


def chain_settings(home, chain):
    """Tell this Home about the test's chain, with the installed program's own command."""
    servers = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,
             "--id", "local-test", "--display-name", "Local test", "--chain-id", "31337",
             "--rpc-url", chain.urls[0], *servers, "--rights-contract", GATEWAY,
             "--authority-gateway-contract", GATEWAY, "--mint-ledger", CONTRACT,
             "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)


def say_yes(home, item):
    """What the person does in Wallet with the one request that waits: read it, and confirm it with the passkey."""
    page = home.open_app("wallet")
    waiting = [one for one in home.app("/api/apps/wallet/wallet/summary", token=page).json["wallet_approvals"]
               ["approval_requests"] if one["status"] == "pending"]
    assert len(waiting) == 1, f"{len(waiting)} requests wait in Wallet and not one: {waiting}"
    text = waiting[0]["review"]["text"]
    assert text.startswith(f"Open the paid item {item} in the Home did:key:") and "moves no money" in text, text
    intent = {"request_id": waiting[0]["request_id"], "reason": "Approved in Wallet",
              "review_hash": waiting[0]["review_hash"]}
    done = home.app(f"/api/apps/wallet/wallet/managed-approvals/{urllib.parse.quote(intent['request_id'], safe='')}/approve",
                    {"reason": intent["reason"], "review_hash": intent["review_hash"],
                     "step_up_token": home.step_up("wallet.approve", intent, page)}, token=page)
    assert done.status == 200, f"the person cannot say yes in Wallet: {done}"


def with_witnesses(case):
    """An app that names three other Homes. They look at the real chain of this test. The Home of the person asks two
    servers of its own, which say that the pass is there when it is not: a Home that lies, without a changed program."""
    truth, lie, nodes = LocalChain(), LocalChain(), []
    for number in range(3):
        node = fixed_home(case, f"witness{number}")
        chain_settings(node, truth)
        node.run("config", "set", "paid_witness", "true")
        node.start()
        node.enrol()
        allow_chain(node)
        name = re.search(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", node.run("identity", "show"))[0]
        nodes.append((node, {"key": name, "address": f"http://127.0.0.1:{node.port}"}))
    witnesses = [named for _, named in nodes]
    home = fixed_home(case, "asker")
    # The names are compiled into the app, so it is built for these three.
    source = home.folder / "witnessed"
    shutil.copytree(WITNESSED, source)
    up = "../" * (len(WITNESSED.relative_to(ROOT).parts) - 1)
    for name in ("src/lib.rs", "Cargo.toml"):
        text = (source / name).read_text()
        for path in ("wit/packages-earlier/core-0.1", "wit/packages-earlier/ui-0.2", "wit/packages-earlier/access-0.1", "crates/elastos-common"):
            text = text.replace(f'"{up}{path}"', f'"{ROOT / "elastos" / path}"')
        (source / name).write_text(text)
    manifest = json.loads((source / "capsule.json").read_text())
    manifest["access"]["witnesses"] = witnesses
    (source / "capsule.json").write_text(json.dumps(manifest, indent=2) + "\n")
    env = dict(home.env, HOME=os.environ.get("V3_REAL_HOME", os.environ["HOME"]),
               CARGO_TARGET_DIR=str(home.folder / "app-target"), CARGO_BUILD_BUILD_DIR=str(home.folder / "app-build"))
    made = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(source)], env=env,
                          capture_output=True, text=True)
    if made.returncode:
        raise NoResult(f"the app with witnesses did not build: {made.stderr[-400:]}")
    folder = home.folder / "bundle"
    folder.mkdir()
    for name in ("capsule.json", "bus-v2-witnessed.component.wasm"):
        shutil.copy(source / name, folder)

    chain_settings(home, lie)
    home.start()
    person = Person(home, "Holder")
    with person:
        allow_chain(home)
        truth.wallets, lie.wallets = [person.wallet], [person.wallet]
        # Home takes no block that is older than half an hour, and four Homes and an app were made since the first one.
        truth.new_block(), lie.new_block()
        signature = home.folder / "witnessed.sig.json"
        signed = json.loads(home.run("sign-bundle", folder, "--out", signature).splitlines()[-1])
        home.trust_publisher(signed, "bus-v2-witnessed")
        accepted, cid = home.stage(folder, signature)
        assert accepted, f"the app with witnesses is not accepted: {cid}"
        refused(home, cid, 403, DENIED, "an app with witnesses without the pass")
        lie.gives((person.wallet, 7)), truth.new_block()  # both go on together
        # Wallet has to say yes first. Pressing twice asks it once, and an install waits for the same yes.
        for _ in range(2):
            refused(home, cid, 503, "has to say yes first", "an app with witnesses before the wallet said yes")
        words = json.loads((folder / "capsule.json").read_text())
        code, _, err = home.run_approved(f"Install {words['name']} {words['version']}.", "capsule", "install", cid)
        assert code and "Your wallet has to say yes once for this app" in err, f"no word about the wallet: {said(err)}"
        say_yes(home, f"local-test:{CONTRACT}:7")
        reply = home.launch(cid)
        assert reply.status == 200, f"the app does not start after the yes: {reply}"
        app = Screen(home, reply.json["id"])
        app.locked(DENIED, "a Home whose own servers say that the pass is there")
        truth.gives((person.wallet, 7)), lie.new_block()
        assert app.press("again").open, f"the witnesses find the pass and the app stays locked: {app.why!r}"
        nodes[2][0].stop()  # the first one started as a person starts Home and goes on, so the second keeps its way of start
        assert app.press("again").open, f"two of three witnesses are not enough: {app.why!r}"
        nodes[1][0].stop()
        app.press("again").locked("unavailable", "one witness of three")
        nodes[1][0].start(port=nodes[1][0].port)  # the app knows the address of this node
        assert app.press("again").open, f"the second witness is back and the app stays locked: {app.why!r}"
        truth.gives(), lie.new_block()
        app.press("again").locked(DENIED, "a pass that was sold, while the person's Home says that it is there")
    assert not truth.wrong and not lie.wrong, f"a Home asked something else: {(truth.wrong + lie.wrong)[:2]}"
    for running in case.homes[-4:]:
        running.stop()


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
    chain_settings(home, chain)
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
        folder, signature, signed = app_bundle(home, "paid-demo", with_bytes_of_its_own(program, "paid-demo"))
        home.trust_publisher(signed, "paid-demo")
        accepted, cid = home.stage(folder, signature)
        assert accepted, f"the paid app cannot be installed: {cid}"
        # Home refuses bytes that are no component at once, whoever holds what. The same policy on a program with one
        # function that is none is taken: only a compiler could tell.
        accepted, why = home.stage(*app_bundle(home, "paid-nothing", b"not a program")[:2])
        assert not accepted and "bundle_not_a_component" in why, f"bytes that are no program are taken as an app: {why}"
        accepted, broken = home.stage(*app_bundle(home, "paid-broken", program + NOT_COMPILED)[:2])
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
        both = (holder.wallet, 7), (holder.wallet, 8)
        chain.gives(*both)
        chain.down = True
        refused(home, cid, 503, "the rights check is unavailable", "a chain that does not answer")
        opened = open_installed(home)
        assert opened == ("failed", "access_unchecked", None), f"the icon while the chain does not answer: {opened}"
        chain.down = False
        # Two servers that disagree are no yes, whichever of them says it, for a person who holds the item and for one who
        # does not. Neither are two servers that do not have the same newest block.
        for held in (both, ()):
            chain.gives(*held)
            for which in (0, 1):
                for about in ("access", "block"):
                    chain.odd = which, about
                    what = f"server {which} tells something else about the {about}, item {'held' if held else 'not held'}"
                    refused(home, cid, 503, "the rights check is unavailable", what)
                    opened = open_installed(home)
                    assert opened == ("failed", "access_unchecked", None), f"the icon while {what}: {opened}"
            chain.odd = None
        chain.gives(*both)
        reply = home.launch(broken)
        assert reply.status == 400 and "its program could not be compiled" in reply.text, f"the holder's broken app: {reply}"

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
        assert first.press("again").open and first.proof != old, f"a second check gave no new proof: {first.why!r}"
        first.paste(old).locked("does not match the expected challenge nonce", "an earlier proof")
        assert first.press("again").open, f"a good proof no longer opens the app: {first.why!r}"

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
        assert again.press("again").open, f"a good proof no longer opens the app: {again.why!r}"
        assert again.paste(again.proof).open, f"the app refuses its own newest proof: {again.why!r}"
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
        assert third.press("again").open, f"a fresh proof is refused: {third.why!r}"

        # 6. The item is sold while the app runs. The next check says so, and it does not start again.
        chain.gives()
        first.press("again").locked(denied, "an item that was lost")
        assert not first.proof, "Home signed a proof for a lost item"
        refused(home, cid, 403, denied, "a start after the item was lost")
        chain.gives((holder.wallet, 7))
        assert first.press("again").open, f"the item came back and the app stays locked: {first.why!r}"

        # 7. The item is sold after Home let the app start and before the app's own first check.
        chain.sell_after = one_check
        reply = home.launch(cid)
        assert reply.status == 200, f"the holder's start before the sale: {reply}"
        sold = Screen(home, reply.json["id"])
        sold.locked(denied, "an item sold between the start and the first check")
        assert chain.sell_after == 0 and not sold.proof, "Home signed a proof for a sold item"
        chain.sell_after = None
        assert sold.press("again").open, f"the item came back and the app stays locked: {sold.why!r}"

        chain.new_block()
        # 8. The other way to start an app: a person clicks its icon in Home's launcher. It starts from its folder.
        icon = Screen(home, home.open_from_launcher(INSTALLED, INSTALLED))
        assert icon.open, f"the installed app did not accept its proof: {icon.why!r}"
        chain.gives()
        icon.press("again").locked(denied, "an item lost while the installed app runs")

    # An ordinary person, who runs nothing on this Home. The icon asks for the item and not for a role: without it the
    # app does not open, with it it does, and starting an app by its content ID stays with the people who run Home.
    ordinary = Person(home, "Ordinary")
    chain.wallets.append(ordinary.wallet)
    with ordinary:
        opened = open_installed(home)
        assert opened == ("failed", "access_not_held", None), f"the icon for an ordinary person without the item: {opened}"
        chain.gives((ordinary.wallet, 7))
        # The item is there, so only the missing role can refuse this: this person does not run the Home.
        by_cid = home.launch(cid)
        assert by_cid.status == 403 and denied not in by_cid.text, f"a person without a role here starts by CID: {by_cid}"
        theirs = Screen(home, home.open_from_launcher(INSTALLED, INSTALLED))
        assert theirs.open and theirs.proof, f"an ordinary holder stays locked out: {theirs.why!r}"
        chain.gives()
        theirs.press("again").locked(denied, "an item that an ordinary person lost")

    with holder:

        # 9. The holder has eight wallets, the item is in the one Home asks about last, and the chain is slow. A check
        # takes about 80 seconds: once at each start, by CID and by icon, and once more for the app that asks itself.
        # That is longer than every limit a single step ever had, and half of what Home gives one wallet.
        chain.wallets += new_wallets(home, 7)
        chain.new_block()
        chain.order = []
        fixed = refused(home, cid, 403, denied, "eight wallets without the item")  # when the chain answers at once
        assert len(chain.order) == 8, f"Home asked about {len(chain.order)} of the holder's eight wallets"
        chain.gives((chain.order[-1], 7))
        chain.delay = 0.5
        half = refused(home, other, 403, denied, "eight wallets without the other item")
        slow, took = 0.5 * (80 - fixed) / (half - fixed), []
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


def on_screen(page):
    """What Wallet shows the person before they pay, on its own screen: {label: value}."""
    shown = {}
    for id, element in page.windows[0]["elements"].items():
        spans = element["body"].get("text", {}).get("spans", []) if isinstance(element["body"], dict) else []
        if re.fullmatch(r"review\.\d+\.\d+", id) and len(spans) == 2 and spans[0]["text"].endswith(": "):
            shown[spans[0]["text"][:-2]] = spans[1]["text"]
    return shown


def one_payment(home, chain):
    """The person sends money from Wallet once. The chain gets one payment: the one that Wallet showed."""
    home.install()
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,  # by itself this is Base
             "--rpc-url", chain.urls[0], *[part for url in chain.urls for part in ("--evidence-rpc-url", url)],
             "--mint-ledger", CONTRACT, "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    home.start()
    home.enrol()
    allow_chain(home)
    pay(home, chain, Page(SimpleNamespace(home=home, name="The payer"), "wallet",
                          home.ok("/api/apps/home/launch", {"target": "wallet", "query": {"home_origin": home.origin}})))


def pay(home, chain, page):
    """On Wallet's screen, as a person: an address, the amount, the review, and yes to Home's own question."""
    coins = lambda units: f"{units // 10 ** 18}.{units % 10 ** 18:018}".rstrip("0") + " ETH"
    to, amount = "0x" + "5e" * 20, "0.012345678901234567"
    page.say({"window_shown": "wide"})
    page.see("Addresses")
    page.does({"pressed": "create"}, "Your passkey protects both.")
    page.does({"pressed": "create.evm"}, "Create an EVM address")
    page.does({"form_sent": ["sheet.form", [{"id": "name", "value": {"text": "Main"}}]]},
              "A Recovery Kit you saved before does not hold this address.")
    page.does({"left": "told"})
    main, = [row for row in page.rows("addresses") if page.line(row).startswith("Main |")]
    page.does({"rows_chosen": ["addresses", [main["key"]]]})
    page.does({"pressed": "send"}, "From", "Main")
    if page.body("asset.0")[0]:  # the other chain does not answer here, so the coin is a choice
        page.does({"pressed": "asset.0"})
    page.see("Send ETH")
    page.does({"form_sent": ["sheet.form", [{"id": "send.amount", "value": {"text": amount}},
                                            {"id": "send.to", "value": {"text": to}}]]},
              "Money you send cannot be called back.")
    accounts = home.app("/api/apps/wallet/wallet/summary", token=page.token).json["wallet_accounts"]["accounts"]
    payer, = {row["address"] for row in accounts if row["label"] == "Main"}
    screen = on_screen(page)
    assert screen.get("To") == to and screen.get("Amount") == f"{amount} ETH", \
        f"Wallet shows another payment than the person typed: {screen}"
    page.does({"pressed": "pay"}, "do not send it again")
    assert not chain.paid, "the payment left before the person confirmed it"
    answer(page, f"{amount} ETH", to)
    page.see("Transaction sent")
    assert len(chain.paid) == 1, f"the chain got {len(chain.paid)} payments for one confirmation"
    number, price, units, paid_to, value, instruction = (int.from_bytes(field, "big") for field in fields(chain.paid[0])[:6])
    got = {"To": f"0x{paid_to:040x}", "Amount": coins(value),
           "Highest fee, without Base's extra charge": f"{coins(units * price)} ({units} units at {price} wei)",
           "From": payer, "Payment number": f"{number} (counted by Home for this address)"}
    other = {label: (screen.get(label), value) for label, value in got.items() if screen.get(label) != value}
    assert not other, f"Wallet showed another payment than the chain got, as (shown, got): {other}"
    assert not instruction, "the payment carries an instruction that Wallet did not show"
    # The name by which everybody finds this payment stands beside these words.
    page.see("Transaction sent", "0x" + keccak(chain.paid[0]).hex())
    assert not chain.wrong, f"Home asked the chain something else: {chain.wrong[:2]}"


with Case("PAID-1") as case:
    with case.check("PAID-1") as proven:
        program = paid_path(case, LocalChain())
        case.homes[0].stop()
        with_witnesses(case)
        without_rights(case.home("bare"), program)
        case.homes[-1].stop()
        one_payment(case.home("payer"), PaymentChain())
        case.homes[-1].stop()  # the person's start has one port
        real_chain(case.home("real"), program)
        proven("a person finds a paid app in Marketplace, installs it only with the pass and opens it; "
               "a holder opens the paid app by CID and by icon, and the app verifies the proof; others are refused and "
               "get no app; two chain servers that disagree are no yes; an ordinary person with the item opens it by "
               "icon; old, foreign and expired proofs and a sold item lock it; a slow check does not; "
               "an app that names three other Homes opens when two of them find the pass, after the wallet said yes once, "
               "and stays closed when only the person's own Home says so; "
               "a Home without a rights check runs free apps and refuses the paid one; "
               "a payment from Wallet reaches the chain once, with the address, amount and highest fee that Wallet showed; "
               "a Home with its own settings for Base gets a clear no from the real chain. "
               "A real purchase is not tried: the test's chain says who holds the pass")
