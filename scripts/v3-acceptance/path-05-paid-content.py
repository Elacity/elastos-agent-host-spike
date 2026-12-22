"""Path 5: paid content (PAID-1).

A real paid app, a real signed Home, and a chain that exists only in this process: two local servers
that answer who holds the item. The wallets are made by Home for this test and are deleted with it.
No live chain, no money. The shared runner builds the shipped program and gives this file its Home.
--tree names the checkout to test, so run it from any checkout that has the runner:
  scripts/v3-installed-binary-acceptance.sh --tree THIS_CHECKOUT --path 5 --require-all
"""
import http.cookiejar
import http.server
import json
import os
import re
import subprocess
import threading
import time

from v3home import LIMIT, ROOT, Case, NoResult

APP = ROOT / "elastos/tests/fixtures/components/bus-v2-paid"
CONTRACT = "0x" + "ab" * 20
GATEWAY = "0x" + "01" * 20
WASM = "bus-v2-paid.component.wasm"
OPEN = "paid-content-unlocked"
WORKER = "elastos-component-worker"


class LocalChain:
    """Answers `hasAccess(wallet, contract, item)` for the wallets in `holders`."""

    def __init__(self):
        self.holders, self.down, self.asked, self.servers = set(), False, 0, []
        chain = self

        class Node(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                query = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                many = isinstance(query, list)
                answers = [chain.answer(one) for one in (query if many else [query])]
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

    def answer(self, query):
        block = "0x" + "aa" * 32
        if query["method"] == "eth_chainId":
            result = hex(31337)
        elif query["method"] == "eth_getBlockByNumber":
            result = {"number": "0x2c", "timestamp": hex(int(time.time())), "hash": block}
        elif query["method"] == "eth_call" and query["params"][0]["to"] == GATEWAY:
            data = query["params"][0]["data"]
            wallet, contract, item = "0x" + data[34:74], "0x" + data[98:138], int(data[138:202], 16)
            self.asked += 1
            result = "0x" + f"{int((wallet, item) in self.holders and contract == CONTRACT):064x}"
        else:
            return {"jsonrpc": "2.0", "id": query["id"], "error": {"code": -32601, "message": "not here"}}
        return {"jsonrpc": "2.0", "id": query["id"], "result": result}


class Person:
    """One signed-in person of this Home, with their own cookies, passkey and wallet."""

    def __init__(self, home, name):
        self.home = home
        with self:
            self.passkey_id = home.enrol(name)["proof_binding_id"]
            self.kept = home.passkey, home.token, home.system_token, home.principal
            made = home.app("/api/apps/system/wallet/managed", {"chain_namespace": "eip155:8453"})
            assert made.status == 200, f"no wallet for {name}: {made}"
            self.wallet = re.search(r'"(0x[0-9a-fA-F]{40})"', made.text).group(1).lower()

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
        self.home.press(self.app, action, self.revision)
        return self.read()

    def paste(self, proof):
        reply = self.home.post("/api/apps/home/frame/submit", {
            "app": self.app, "action": "other", "revision": self.revision, "text": proof})
        assert reply.status == 200, f"the text was not taken: {reply}"
        return self.read()

    def locked(self, words, what):
        assert words and not self.open and words in self.why, f"{what}: open={self.open}, the app says {self.why!r}"


def allow_chain(home):
    """The owner lets this Home reach the test's own chain, as System's web access page does. A Home that does
    not have that list yet reaches the chain without it."""
    page, path = home.open_app("system"), "/api/apps/system/www-policy"
    now = home.app(path, token=page)
    if now.status == 404:
        return
    assert now.status == 200, f"System cannot read the web access list: {now}"
    change = {"enabled": True, "allowed_hosts": ["127.0.0.1"]}
    saved = home.app(path, dict(change, step_up_token=home.step_up("system.www.set", change, page)), token=page)
    assert saved.status == 200, f"the owner cannot allow the test's chain: {saved}"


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


def app_bundle(home, name, wasm, item="7"):
    """The paid app as its publisher ships it: staged and signed."""
    folder = home.folder / name
    folder.mkdir()
    manifest = json.loads((APP / "capsule.json").read_text())
    manifest["name"], manifest["access"]["item_id"] = name, item
    (folder / "capsule.json").write_text(json.dumps(manifest, indent=2) + "\n")
    (folder / WASM).write_bytes(wasm)
    signature = home.folder / f"{name}.sig.json"
    signed = json.loads(home.run("sign-bundle", folder, "--out", signature).splitlines()[-1])
    return folder, signature, signed


def refused(home, cid, status, words, what):
    """The launch is refused, and nothing of the app exists afterwards."""
    before = [pid for pid, command in home.children() if WORKER in command]
    reply = home.launch(cid)
    assert reply.status == status and words in reply.text, f"{what}: {reply}"
    after = [pid for pid, command in home.children() if WORKER in command]
    assert after == before, f"{what}: an app process was started"


def paid_path(home, chain):
    chain_arguments = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
    home.run("protected-content-config", "generate-chain-config", "--data-dir", home.data,
             "--id", "local-test", "--display-name", "Local test", "--chain-id", "31337",
             "--rpc-url", chain.urls[0], *chain_arguments, "--rights-contract", GATEWAY,
             "--authority-gateway-contract", GATEWAY, "--mint-ledger", CONTRACT,
             "--mint-pay-token", "0x" + "02" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)
    program = build_app(home)
    home.start()
    holder = Person(home, "Holder")
    with holder:
        home.allow_guests()
        allow_chain(home)
    visitor = Person(home, "Visitor")
    assert holder.wallet != visitor.wallet, "both people have one wallet"

    with holder:
        # Home lets only its admins start such an app, so the second person is one too. The item decides.
        promoted = home.app(f"/api/auth/passkeys/{visitor.passkey_id}/promote-admin", {})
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

        # 1. Nobody holds the item yet, and a chain that does not answer is not a yes.
        denied = "this person does not hold the paid item"
        refused(home, cid, 403, denied, "a person without the item")
        refused(home, broken, 403, denied, "a refusal before the program is read")
        chain.holders = {(holder.wallet, 7), (holder.wallet, 8)}
        chain.down = True
        refused(home, cid, 503, "the rights check is unavailable", "a chain that does not answer")
        chain.down = False
        reply = home.launch(broken)
        assert reply.status == 400 and denied not in reply.text, f"the holder's broken app: {reply}"

        # 2. The holder starts it, and the app itself verifies the proof.
        reply = home.launch(cid)
        assert reply.status == 200, f"the holder cannot start the paid app: {reply}"
        first = Screen(home, reply.json["id"])
        assert first.open and first.proof, f"the app did not accept its proof: {first.why!r}"
        old = first.proof
        assert first.press("again").open and first.proof != old, "a second check gave no new proof"
        first.paste(old).locked("does not match the expected challenge nonce", "an earlier proof")

    # 3. Another person on this Home is refused, though the item's holder uses the app now.
    with visitor:
        refused(home, cid, 403, denied, "another person on this Home")
        seen = home.get(f"/api/apps/home/frame?app={first.app}")
        assert OPEN not in seen.text and first.proof not in seen.text, f"another person sees the paid screen: {seen}"

    with holder:
        # 4. A proof made for another session or for another app opens nothing.
        reply = home.launch(other)
        assert reply.status == 200, f"the second paid app does not start: {reply}"
        second = Screen(home, reply.json["id"])
        second.locked("item does not match", "an app whose code sells another item")
        first.paste(second.proof).locked("item does not match", "a proof from another app")
        unknown = home.post("/api/apps/home/frame/press", {"app": first.app, "action": "none",
                                                           "revision": first.revision})
        assert unknown.status != 200 and "does not declare this action" in unknown.text, f"an unknown button: {unknown}"
        reply = home.launch(cid)
        assert reply.status == 200 and reply.json["id"] != first.app, f"no second session: {reply}"
        again = Screen(home, reply.json["id"])
        assert again.open, f"the second session is locked: {again.why!r}"
        again.paste(old).locked("session does not match", "a proof from another session")
        assert again.press("again").open, "a good proof no longer opens the app"
        assert again.paste(again.proof).open, "the app refuses its own newest proof"
        changed = again.proof[:-128] + ("00" if again.proof[-128:-126] != "00" else "01") + again.proof[-126:]
        again.paste(changed).locked("signature is invalid", "a proof with a changed signature")

        # 5. A proof ends after 60 seconds, though everything else in it is right.
        began = time.monotonic()
        reply = home.launch(cid)
        assert reply.status == 200, f"no third session: {reply}"
        third = Screen(home, reply.json["id"])
        opened = time.monotonic()  # the first proof was made between `began` and now
        good = third.press("first")
        if time.monotonic() - began > 55:
            raise NoResult("this machine is too slow to use a proof within its minute")
        assert good.open, f"the first proof was refused while it was still good: {good.why!r}"
        time.sleep(max(0, 62 - (time.monotonic() - opened)))
        third.press("first").locked("has expired", "a proof older than a minute")
        assert third.press("again").open, "a fresh proof is refused"

        # 6. The item is sold while the app runs. The next check says so, and it does not start again.
        chain.holders = set()
        first.press("again").locked(denied, "an item that was lost")
        assert not first.proof, "Home signed a proof for a lost item"
        refused(home, cid, 403, denied, "a start after the item was lost")
        chain.holders = {(holder.wallet, 7)}
        assert first.press("again").open, "the item came back and the app stays locked"
    assert chain.asked, "the local chain was never asked"


with Case("PAID-1") as case:
    with case.check("PAID-1") as proven:
        paid_path(case.home().install(), LocalChain())
        proven("a holder opens the paid app and the app verifies the proof; others are refused before any app code "
               "is read; old, foreign and expired proofs and a lost item lock it")
