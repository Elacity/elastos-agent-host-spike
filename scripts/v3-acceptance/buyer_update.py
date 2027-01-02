"""A buyer of two films updates their Home from 2.1.0-rc.5 to this source, and plays both again without paying again.

  python3 scripts/v3-acceptance/buyer_update.py --bin DIR --later DIR --media-tools DIR --work DIR [--targets DIR]
      [--browser-without-decoder]

2.1.0-rc.5 and 2.1.0-rc.4 are compiled from their own source, as path 10 does with rc.4. Each of them has a seller and two
more Homes, which together keep the keys of that seller's films. The seller of rc.5 publishes film A, the seller of rc.4
film B. The buyer has rc.5, buys both films and plays them. Then the buyer updates Home in System, as a person does.
Before that the update is stopped in the middle, and after it undone, with the steps of scripts/update-hop-compare.py.
After the update the buyer also opens both films once on Home's page, in a real browser.
Then the seller of rc.5, who listed film A and bought nothing, updates too and keeps the apps of protected content.
The chain is film_market.py's, which exists only in this process, and the wallets are made by these Homes for this test.

--bin and --later are the programs of path 10 (V3_BIN and V3_LATER). --media-tools is the folder that
scripts/media-tools-build.py makes. --targets keeps the Cargo folders of the two earlier releases for the next run.
--browser-without-decoder is for a machine whose browser for tests cannot decode H.264: the films then open on Home's page
and the Player says that this browser cannot play them. The result names what such a run did not show.
The result is WORK/buyer-update.json.
"""
import argparse
import base64
import contextlib
import hashlib
import http.client
import http.cookiejar
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import traceback
import urllib.parse
import uuid
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
TREE = HERE.parents[1]
RC5, RC4 = "2.1.0-rc.5", "2.1.0-rc.4"
PURSE, PRICE = 10 ** 17, "0.01"
TERM = 365
STORAGE = 4 * 1024 ** 3
RIGHTS = "protected_content_rights_signature"
PAYMENT = "transaction_intent"
OFFER = ("source_name", "channel", "publisher_did", "current_version", "new_version", "head_cid", "release_cid")
BOUGHT = "elastos.marketplace.buy-offer-complete/v1"
LATER = 95  # LATER_SECONDS of scripts/lib/update-hop-seen.mjs
# What a Home of these releases would ask outside this computer, unless it is told otherwise.
ALONE = {"ELASTOS_CARRIER_MDNS": "0", "ELASTOS_DISABLE_DEFAULT_CUSTODY_POOL_AUTOCONNECT": "1",
         "ELASTOS_ONCHAIN_GRAPHQL_URL": "http://127.0.0.1:9/graphql", "BITCOIN_REST_URL": "http://127.0.0.1:9/api",
         "BASE_RPC_URL": "http://127.0.0.1:9"}


def say(words):
    print(time.strftime("%H:%M:%S ") + words, file=sys.stderr, flush=True)


def need(condition, words):
    if not condition:
        raise ValueError(words)


def wait(what, sign, seconds=180, every=2):
    """The first true answer of sign()."""
    deadline = time.monotonic() + seconds
    while True:
        found = sign()
        if found:
            return found
        need(time.monotonic() < deadline, f"{what}: not within {seconds} s")
        time.sleep(every)


def shown(reply):
    return f"{reply.status} {reply.text[:1500]}"


class Place:
    """One installed Home of the update journey, and the person who uses it."""

    def __init__(self, journey, steps, name, person, port=None):
        self.journey, self.steps, self.name, self.person = journey, steps, name, person
        self.hop = journey.hop
        self.folder = steps.output / "homes" / name
        self.folder.mkdir(mode=0o700)
        manifest = steps.manifest
        old = {manifest["files"][manifest["publications"]["old"]["binary"]]["sha256"]}
        for place in (self.folder / ".local/bin/elastos", self.folder / self.hop.CLI_DATA / "bin/elastos"):
            steps.processes.roots[str(place)] = set(old)
        label = name + "-install"
        need(self.hop.cli_success(steps.processes, label, steps.install(self.folder, label, "old")), f"{name} did not install")
        self.binary = self.hop.cli_runtime(self.folder)
        steps.setup(self.folder, name + "-setup", "old")
        steps.verify(self.folder, "old", name + "-version", fresh=True)
        steps.prepare(self.folder, name, "old")
        self.hop.cli_fixed_carrier(self.folder)
        self.home = journey.v3home.Home(self.folder)
        self.home.elastos = self.binary
        self.home.port = port or self.hop.cli_free_port(socket.SOCK_STREAM)
        self.data = self.home.data
        self.count, self.apps, self.asked = 0, {}, {}
        self.allowed = {PAYMENT, RIGHTS}
        self.env = {**self.hop.cli_environment(self.folder), **ALONE}
        self.setting(public_metadata=False)
        if manifest["old"]["version"] == RC4:
            self.setting(protected_content=True)
        chain, five = journey.chain, journey.five
        servers = [part for url in chain.urls for part in ("--evidence-rpc-url", url)]
        self.command("protected-content-config", "generate-chain-config", "--data-dir", self.data,
                     "--id", "base-mainnet", "--display-name", "Base", "--chain-id", "8453",
                     "--rpc-url", chain.urls[0], *servers, "--rights-contract", five["GATEWAY"],
                     "--authority-gateway-contract", five["GATEWAY"], "--mint-ledger", five["CONTRACT"],
                     "--mint-pay-token", "0x" + "00" * 20, "--mint-asset-created-emitter", "0x" + "03" * 20)

    def setting(self, **values):
        config = self.data / "config.toml"
        lines = "".join(f"{key} = {str(value).lower()}\n" for key, value in values.items())
        config.write_text(lines + config.read_text())
        config.chmod(0o600)

    def label(self, what):
        self.count += 1
        return f"{self.name}-{what}-{self.count}"

    def command(self, *words, timeout=300):
        label = self.label(str(words[0]))
        processes = self.steps.processes
        reply = processes.command([str(self.binary), *map(str, words)], self.env, self.folder, label, timeout=timeout)
        need(reply["exit"] == 0, f"{self.name}: `{' '.join(map(str, words[:2]))}` ended with {reply['exit']}: "
             + (processes.text(label, "stderr") + processes.text(label))[-1500:])
        return processes.text(label)

    def beside(self, release="old"):
        """The helpers that this Home's release serves outside its Home profile."""
        view = self.hop.cli_support_view(self.steps.manifest, release)
        artifacts = view["setup"]["artifacts"]
        self.steps.track(self.folder, {f"{self.hop.CLI_DATA}/bin/{name}": artifacts[name]
                                       for name in ("custody-provider", *self.hop.CLI_CONTENT_BESIDE)})

    def keeper(self):
        self.beside()
        self.command("custody", "host", "init", "--wci-operated", "--max-storage-bytes", STORAGE)

    def seller(self):
        self.keeper()
        self.command("setup", "--with", "media-provider", timeout=600)

    def join(self, community):
        target = self.data / "collaboration-network-v1.json"
        shutil.copyfile(community, target)
        target.chmod(0o600)

    def start(self, signed=True, **more):
        label = self.label("start")
        processes = self.steps.processes
        process = processes.spawn([str(self.binary), "gateway", "--addr", f"127.0.0.1:{self.home.port}"],
                                  {**self.env, **more}, self.folder, label)
        self.home.process = process
        wait(f"{self.name} starts", lambda: process.poll() is not None or self.hop.health(self.home.port), 180, .2)
        need(process.poll() is None, f"{self.name} did not start: {processes.text(label, 'stderr')[-1500:]}")
        processes.observe_providers(process.pid)
        if self.home.passkey and signed:
            self.sign_in()

    def stop(self):
        processes, process = self.steps.processes, self.home.process
        if process is None:
            return
        if process.poll() is None:
            processes.observe_providers(process.pid)
            processes.signal_process(process.pid, signal.SIGTERM, group=True)
        need(process.wait(timeout=60) == 0, f"{self.name} did not stop cleanly")
        self.home.process = None

    def restart(self):
        self.stop()
        self.start()

    def enrol(self):
        self.home.enrol(self.person, passphrase=False)
        self.apps = {}

    def sign_in(self):
        home = self.home
        home.jar, home.token, self.apps = http.cookiejar.CookieJar(), "", {}
        begin = home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                        headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
        done = home.ok("/api/auth/passkey/authenticate/complete", {
            "ceremony_id": begin["ceremony_id"],
            "response": home.passkey.sign(begin["options"]["publicKey"], home.origin)}, token="")
        need(done["principal_id"] == home.principal, f"{self.name}: another person signed in")
        home.token, home.system_token = done["home_token"], done["system_token"]
        keys = home.get("/api/auth/home/lock-status")
        if keys.status == 200 and keys.json["locked"]:
            home.opener = home.token, home.jar
            home.open_keys()
            done = home.ok("/api/auth/sessions/refresh", {})  # the page loads again and does this
            home.token, home.system_token = done["home_token"], done["system_token"]
            home.opener = home.token, home.jar

    def app(self, name, **query):
        key = (name, tuple(sorted(query.items())))
        if key not in self.apps:
            opened = self.home.post("/api/apps/home/launch", {"target": name, "query": {"home_origin": self.home.origin, **query}})
            need(opened.status == 200, f"{self.name}: {name} does not open: {shown(opened)}")
            token = self.tab(opened.json) if opened.json.get("destination") == "tab" else self.journey.v3home.token_of(opened.json)
            need(token, f"{self.name}: {name} opens without a token: {shown(opened)}")
            self.apps[key] = token
        return self.apps[key]

    def tab(self, opened):
        """The app has a browser tab of its own, which asks Home with the name of its opening (capsules/home/browser/tab-client.js)."""
        opening = opened["opening"]

        def said(action, **more):
            reply = self.home.app("/api/apps/home/tab", {"opening": opening, "action": action, **more}, token=opening)
            need(reply.status == 200, f"{self.name}: the tab of {opened['target']} cannot {action}: {shown(reply)}")
            return reply.json
        begun = said("start")
        need(begun["status"] == "pending" and begun.get("visit"), f"{self.name}: the tab of {opened['target']} does not start: {begun}")
        need(said("ready", visit=begun["visit"])["status"] == "ready", f"{self.name}: the tab of {opened['target']} is not ready")
        return opening

    def ask(self, name, path, body=None, headers=None):
        return self.home.app(path, body, token=self.app(name), headers=headers)

    def ok(self, name, path, body=None, headers=None):
        reply = self.ask(name, path, body, headers)
        need(reply.status == 200, f"{self.name}: {path} answered {shown(reply)}")
        return reply.json

    def approved(self, name, path, operation, request):
        token = self.app(name)
        proof = self.home.step_up(operation, request, token)
        return self.ok(name, path, {**request, "step_up_token": proof})

    def custody(self, what, body=None):
        return self.ok("custody", "/api/apps/custody/" + what, body)

    def custody_approved(self, what, operation, request):
        return self.approved("custody", "/api/apps/custody/" + what, operation, request)

    def objects(self, name, operation, body, token=None, action=None):
        """The answer of the object provider, whole."""
        headers = {"x-elastos-action-id": action} if action else None
        reply = self.home.app("/api/provider/object/" + operation, body, token=token or self.app(name), headers=headers)
        try:
            answer = reply.json
        except ValueError:
            raise ValueError(f"{self.name}: {operation} answered {shown(reply)}") from None
        need(isinstance(answer, dict), f"{self.name}: {operation} answered {shown(reply)}")
        return reply.status, answer

    def object(self, name, operation, body, token=None, action=None):
        status, answer = self.objects(name, operation, body, token, action)
        need(status == 200 and answer.get("status") != "error", f"{self.name}: {operation} answered {status} {json.dumps(answer)[:1500]}")
        return answer.get("data", answer)

    # -- people ----------------------------------------------------------------------------------------------------
    def profile(self):
        return wait(f"{self.name} has a profile", lambda: self.ok("people", "/api/apps/people/summary").get("profile_id"), 120)

    def inbox(self, prefix):
        found = []

        def look(value):
            if isinstance(value, dict):
                action = (value.get("action_ref") or {}).get("action_id") if isinstance(value.get("action_ref"), dict) else None
                if isinstance(action, str) and action.startswith(prefix):
                    found.append(value)
                for one in value.values():
                    look(one)
            elif isinstance(value, list):
                for one in value:
                    look(one)
        look(self.ok("inbox", "/api/apps/inbox/summary"))
        return found

    def befriend(self, other):
        profile = other.profile()
        wait(f"{self.name} asks {other.name} to be a contact",
             lambda: self.ask("people", "/api/apps/people/contacts/request", {"profile_id": profile}).status == 200, 180)
        entry = wait(f"{other.name} sees the request of {self.name}", lambda: (other.inbox("contact-accept-request:") or [None])[0], 180)
        other.ok("inbox", "/api/apps/inbox/actions", {"action_id": entry["action_ref"]["action_id"]})
        for one, two in ((self, other), (other, self)):
            wait(f"{one.name} can write to {two.name}", lambda one=one, two=two: any(
                row.get("display_name") == two.person and row.get("can_message") is True
                for row in (one.ok("people", "/api/apps/people/summary").get("people") or {}).get("contacts") or []), 180)

    # -- wallet ----------------------------------------------------------------------------------------------------
    def wallet(self):
        made = self.home.app("/api/apps/system/wallet/managed", {"chain_namespace": "eip155:8453"})
        need(made.status == 200, f"{self.name}: no wallet: {shown(made)}")
        addresses = sorted({one.lower() for one in re.findall(r'"(0x[0-9a-fA-F]{40})"', made.text)})
        need(len(addresses) == 1, f"{self.name}: {len(addresses)} wallets")
        self.address = addresses[0]
        self.journey.chain.money[self.address] = PURSE
        return self.address

    def requests(self):
        summary = self.ok("wallet", "/api/apps/wallet/wallet/summary")
        rows = (summary.get("wallet_approvals") or {}).get("approval_requests") or []
        for row in rows:
            self.asked.setdefault(row["request_id"], row["intent"])
        return rows

    def approve(self):
        """Say yes in Wallet to each request that waits, when it is one that this person expects."""
        for row in self.requests():
            if row["status"] != "pending":
                continue
            need(row["intent"] in self.allowed, f"{self.name}: Wallet asks for {row['intent']}: {json.dumps(row)[:1000]}")
            page = self.app("wallet")
            intent = {"request_id": row["request_id"], "reason": "Approved in Wallet"}
            if row.get("review_hash"):
                intent["review_hash"] = row["review_hash"]
            body = {key: value for key, value in intent.items() if key != "request_id"}
            body["step_up_token"] = self.home.step_up("wallet.approve", intent, page)
            done = self.home.app(f"/api/apps/wallet/wallet/managed-approvals/{urllib.parse.quote(row['request_id'], safe='')}/approve",
                                 body, token=page)
            need(done.status == 200, f"{self.name}: Wallet did not take the yes: {shown(done)}")
            say(f"{self.name} approved {row['intent']}")

    def meanwhile(self, work):
        """work() while this person looks at Wallet and says yes to what waits there."""
        result = {}

        def run():
            try:
                result["value"] = work()
            except BaseException as error:  # raised again in the caller's thread
                result["error"] = error
        self.app("wallet")
        thread = threading.Thread(target=run, daemon=True)
        thread.start()
        while thread.is_alive():
            thread.join(2)
            if thread.is_alive():
                self.approve()
        if "error" in result:
            raise result["error"]
        self.approve()
        return result["value"]


def pool(owner, members):
    """The owner and two contacts form a pool that keeps the keys of the owner's films. Its address."""
    everyone = (owner, *members)
    for one in everyone:
        one.profile()
        if not one.custody("offer").get("messages_enabled"):
            one.custody_approved("messages/enable", "custody.messages.enable", {})
    owner.custody("signing-key", {})
    owner.custody_approved("local-node", "custody.local_node.include", {"run_by": owner.person, "location": "Place 0"})
    owner.restart()
    for number, member in enumerate(members, 1):
        member.custody("offer", {"enabled": True, "run_by": member.person, "location": f"Place {number}"})
        owner.befriend(member)
    cards = []
    for member in members:
        def offering(member=member):
            contacts = owner.custody("nodes/find", {})["contacts"]
            return next((row for row in contacts if row["name"] == member.person and row["status"] == "offering"), None)
        contact = wait(f"{owner.name} finds that {member.name} offers to keep keys", offering, 240, 5)
        sent = owner.custody("node-requests", {"profile_did": contact["profile_did"], "term_days": TERM})
        entry = wait(f"{member.name} sees the request of {owner.name}",
                     lambda member=member: (member.inbox("custody-approve-request:") or [None])[0], 240)
        request = entry["step_up_request"]
        proof = member.home.step_up("custody.node_request.approve", request, member.app("inbox"))
        member.ok("inbox", "/api/apps/inbox/actions", {"action_id": entry["action_ref"]["action_id"],
                                                        "step_up_token": proof, "step_up_request": request})

        def card(sent=sent):
            rows = owner.custody("summary")["node_requests"]
            return next((row.get("card") for row in rows if row["request_id"] == sent["request_id"] and row["state"] == "approved"), None)
        cards.append(wait(f"{owner.name} has the card of {member.name}", card, 240))
        member.restart()
    slots = [{"this_home": True}, *({"card": card} for card in cards)]
    checks = owner.custody("pool/check", {"slots": slots})["checks"]
    failed = [row for row in checks if row["result"] == "fail"]
    need(not failed, f"{owner.name}: the pool is refused: {failed}")
    installed = owner.custody_approved("pool", "custody.pool.install", {"slots": slots, "term_days": TERM})
    need(installed["verified"] and all(row["ok"] for row in installed["registered"]), f"{owner.name}: the pool: {installed}")

    def told():
        notices = owner.custody("summary").get("pool_notices") or owner.custody("pool/notify", {})
        states = [row["state"] for row in notices["members"]]
        return states.count("delivered") == len(members) and "pending" not in states
    wait(f"{owner.name} told the members of the pool", told, 300, 5)
    for one in everyone:
        one.restart()
    own = owner.custody("summary").get("own_pool")
    if own and not own["publisher_confirmed"]:
        owner.custody_approved(f"pools/served/{own['pool_fingerprint']}/publisher", "custody.served_pool.confirm_publisher",
                               {"pool": own["pool_fingerprint"]})
    for member in members:
        served = wait(f"{member.name} serves the pool", lambda member=member: next(
            (row for row in member.custody("pools/served") if row["status"] == "serving"), None), 180)
        if not served["publisher_confirmed"]:
            member.custody_approved(f"pools/served/{served['pool_fingerprint']}/publisher",
                                    "custody.served_pool.confirm_publisher", {"pool": served["pool_fingerprint"]})
    wait(f"the pool of {owner.name} is healthy", lambda: owner.custody("pool/health")["status"] == "healthy", 240, 5)
    return wait(f"the pool of {owner.name} has an address", lambda: owner.custody("summary").get("pool_address"), 120)


def publish(seller, title, film):
    """The seller publishes a film in Creator. What the chain and the seller's Home say of it."""
    journey, chain = seller.journey, seller.journey.chain
    chain.makers.add(seller.address)
    roots = seller.object("creator", "roots", {})["roots"]
    root = next(row["uri"] for row in roots if row["id"] == "home")
    uri = root.rstrip("/") + f"/Creator/{title}.mp4"
    status, raw, _ = journey.games.request(seller.home, "PUT", "/api/provider/object/upload?" + urllib.parse.urlencode({"uri": uri}),
                                           seller.app("creator"), film, **{"Content-Type": "video/mp4"})
    need(200 <= status < 300 and json.loads(raw).get("status") != "error", f"{seller.name}: the upload answered {status} {raw[:800]}")
    protection = {"mode": "runtime_custody", "copies": hex(3), "price": PRICE, "channel": journey.five["CONTRACT"],
                  "pay_token": "0x" + "00" * 20,
                  "listing": {"title": title, "description": "A film of a test", "category": "video", "tags": [], "adult": False,
                              "licensing": {"ai_training": False}, "legal_attestation": {"owns_distribution_rights": True},
                              "access_method": "buy_once"}}
    before = set(chain.films)
    deadline, first, last = time.monotonic() + 900, True, None
    while True:
        revision = seller.object("creator", "stat", {"uri": uri})["object"]["revision"]
        body = {"uri": uri, "if_revision": revision, "protection": {**protection, **({"new_attempt": True} if first else {})}}
        first = False
        status, answer = seller.meanwhile(lambda body=body: seller.objects("creator", "publish", body))
        if status == 200 and answer.get("status") != "error":
            break
        pending = answer.get("effect_pending")
        need(pending and not answer.get("approval_closed"), f"{seller.name}: publishing answered {status} {json.dumps(answer)[:2000]}")
        if pending.get("reason") != last:
            last = pending.get("reason")
            say(f"{seller.name}: publishing waits for {last}")
        need(time.monotonic() < deadline, f"{seller.name}: publishing did not end: {json.dumps(answer)[:2000]}")
        time.sleep(2)
    data = answer["data"]
    security = data["content_security"]
    need(security["status"] == "runtime_custody_available", f"{seller.name}: published as {json.dumps(data)[:1500]}")
    new = set(chain.films) - before
    need(len(new) == 1, f"{seller.name}: {len(new)} new films on the chain")
    made = chain.films[new.pop()]
    need(made.seller == seller.address and made.price == 10 ** 16, f"{seller.name}: the film on the chain is {made}")
    return SimpleNamespace(title=title, item=made.item, mint=security["mint_id"], seller=seller.address)


def claim(item):
    return {key: item[key] for key in ("chain_namespace", "network", "ledger", "token_id", "kid") if item.get(key)}


def listing(buyer, film):
    ledger = buyer.journey.five["CONTRACT"]
    start = {"start": {"item": {"ledger": ledger, "token_id": hex(film.item)}}}
    seen = []

    def read():
        reply = buyer.ask("marketplace", "/api/apps/marketplace/listing", start, {"x-elastos-action-id": str(uuid.uuid4())})
        seen[:] = [shown(reply)]
        return reply.json if reply.status == 200 and reply.json.get("custody_route") == "pool" else None
    try:
        return wait(f"the buyer sees film {film.title} and its pool", read, 240, 5)
    except ValueError as error:
        raise ValueError(f"{error}; last answer {seen[0]}") from None


def buy(buyer, film, mode):
    chain = buyer.journey.chain
    found = listing(buyer, film)
    need(found.get("delivery_mode") == mode, f"film {film.title} is delivered as {found.get('delivery_mode')}, not {mode}")
    need(found["access_state"] == "available", f"film {film.title} is {found['access_state']}")
    offer, = found["offers"]
    need(offer["seller"].lower() == film.seller and int(offer["price"], 16) == 10 ** 16, f"film {film.title} is offered as {offer}")
    body = {"item": claim(found["item"]), "asset_uri": found["asset"]["uri"], "seller": offer["seller"],
            "agreed": {"price": offer["price"], "pay_token": offer["pay_token"], "quantity": "0x1"}}
    action, paid = str(uuid.uuid4()), chain.payments(buyer.address)
    deadline, last = time.monotonic() + 900, None
    while True:
        status, answer = buyer.meanwhile(lambda: buyer.objects("marketplace", "buy_offer", body, action=action))
        data = answer.get("data", answer) if status == 200 and answer.get("status") != "error" else answer.get("error") or answer
        data = data if isinstance(data, dict) else answer
        if data.get("schema") == BOUGHT:
            break
        progress = data.get("buy_progress")
        need(progress and progress.get("resumable"), f"buying film {film.title} answered {status} {json.dumps(answer)[:2000]}")
        if progress["stage"] != last:
            last = progress["stage"]
            say(f"buying film {film.title}: {last}")
        need(time.monotonic() < deadline, f"buying film {film.title} did not end: {json.dumps(answer)[:2000]}")
        time.sleep(2)
    need(chain.payments(buyer.address) == paid + 1, f"film {film.title} took {chain.payments(buyer.address) - paid} payments")
    need((buyer.address, film.item) in chain.holders, f"the chain does not give film {film.title} to the buyer")
    if data["adoption"] == "pending":
        buyer.meanwhile(lambda: buyer.object("marketplace", "download_owned_copy", {"item": body["item"]}, action=str(uuid.uuid4())))
    else:
        need(data["adoption"] == "adopted", f"film {film.title} was bought and is {data['adoption']}")
    row = owned(buyer, film)
    film.held = row["mint_id"]
    return {"delivery_mode": mode, "adoption": data["adoption"], "price": offer["price"]}


def owned(buyer, film):
    ledger = buyer.journey.five["CONTRACT"]

    def row():
        rows = buyer.object("marketplace", "list_runtime_custody", {})["listings"]
        return next((one for one in rows if one["ledger"].lower() == ledger and int(one["token_id"], 16) == film.item
                     and one["access_state"] == "purchased"), None)
    return wait(f"the buyer's Home holds film {film.title}", row, 120)


def purchases(data):
    """The records of purchases that a Home keeps."""
    root = data / "protected-content"
    return sorted(str(path.relative_to(root)) for store in ("runtime-purchases", "market-purchases")
                  for path in (root / store).glob("*/*.json") if path.is_file())


def unset(data):
    """Whether the owner of this Home never set protected_content."""
    return not re.search(r"^\s*protected_content\s*=", (data / "config.toml").read_text(), re.M)


def listed(seller, film):
    """The seller's own film, as Marketplace's shelf shows it."""
    ledger = seller.journey.five["CONTRACT"]
    rows = seller.object("marketplace", "list_runtime_custody", {})["listings"]
    found = [row for row in rows if row["ledger"].lower() == ledger and int(row["token_id"], 16) == film.item]
    need(len(found) == 1 and found[0]["mint_id"] == film.mint and found[0]["access_state"] == "creator"
         and not found[0]["purchase_in_flight"], f"{seller.name}: film {film.title} is shown as {json.dumps(rows)[:1500]}")
    return found[0]


def surface(person):
    """Whether Home shows the apps of protected content, and which of them it shows."""
    catalog = person.home.ok("/api/capsules/catalog")
    names = {row["name"] for row in catalog["capsules"]}
    return catalog["policy"]["protected_content"], sorted(names & {"creator", "elacity-player"})


def play(buyer, film):
    """Open the film in the player, read all of it and close it. What was read."""
    buyer.requests()
    known = set(buyer.asked)
    token = buyer.app("elacity-player", mint_id=film.held)
    deadline, last = time.monotonic() + 600, None
    while True:
        status, answer = buyer.meanwhile(lambda: buyer.objects("elacity-player", "open_viewer", {"mint_id": film.held}, token))
        if status == 200 and answer.get("status") == "ok":
            break
        progress = answer.get("open_progress") or {}
        need(progress.get("resumable") and progress.get("stage") in ("rights_approval", "unavailable", "finalizing"),
             f"opening film {film.title} answered {status} {json.dumps(answer)[:2000]}")
        if progress["stage"] != last:
            last = progress["stage"]
            say(f"opening film {film.title}: {last}")
        need(time.monotonic() < deadline, f"film {film.title} did not open: {json.dumps(answer)[:2000]}")
        time.sleep(2)
    session = answer["data"]
    need(session["mint_id"] == film.held and session["content_kind"] == "media", f"film {film.title} opened as {session}")
    tracks = sorted(session["renditions"], key=lambda row: ("video", "audio").index(row["rendition"])) \
        if "renditions" in session else [session]
    handle = {"mint_id": film.held, "viewer_session_handle": session["viewer_session_handle"]}
    parts = [bytearray() for _ in tracks]

    def part(index=None):
        body = handle if index is None else {**handle, "segment_index": index}
        for attempt in range(4):
            status, answer = buyer.objects("elacity-player", "read_viewer", body, token)
            if status == 200 and answer.get("status") == "ok":
                data = answer["data"]
                need(data["encoding"] == "base64" and data["viewer_session_handle"] == handle["viewer_session_handle"], "another part")
                raw = base64.b64decode(data["data"], validate=True)
                need(raw, f"an empty part of film {film.title}")
                return raw
            need(answer.get("code") == "pool_read_unavailable" and attempt < 3,
                 f"reading film {film.title} answered {status} {json.dumps(answer)[:1500]}")
            time.sleep(5)
    try:
        for track in parts:
            track += part()
        for index in range(max(row["segment_count"] for row in tracks)):
            for row, track in zip(tracks, parts):
                if index < row["segment_count"]:
                    track += part(index)
    finally:
        buyer.object("elacity-player", "close_viewer", handle, token)
    buyer.requests()
    asked = [intent for key, intent in buyer.asked.items() if key not in known]
    need(asked and set(asked) == {RIGHTS}, f"playing film {film.title} asked Wallet for {asked}")
    for track in parts:
        buyer.journey.decodes(bytes(track))
    return {"schema": session["schema"], "parts": [hashlib.sha256(track).hexdigest() for track in parts],
            "bytes": sum(map(len, parts)), "wallet": asked}


def updates(journey, person, home, steps):
    """The steps of an update in System, on one person's Home."""
    hop, manifest, processes = journey.hop, steps.manifest, steps.processes
    directory, binary = person.data, person.binary
    status_path = directory / "update-controller/status.json"
    home.stages.mkdir(mode=0o700)
    releases = ("old", "new", hop.CLI_SYSTEM_PHASE, hop.CLI_NEVER_READY)
    bindings = {name: manifest["files"][manifest["publications"][name]["binary"]] for name in releases}

    def admit():
        for path in (binary, directory / "update-controller/runtime"):
            processes.roots[str(path)] = {binding["sha256"] for binding in bindings.values()}

    def version(name):
        return manifest[name]["version"]

    def installed(name):
        return (hop.digest(binary) == bindings[name]["sha256"]
                and hop.source_for_home(person.folder)["installed_version"] == version(name))

    def system():
        """System's page of updates, as Home opens it."""
        return person.app("system") if installed("old") else person.app("system", settings="about", focus="update")

    def summary():
        """What System says, or None while Home finishes an update."""
        reply = person.home.app("/api/apps/system/summary", token=system())
        if reply.status == 503 and reply.text == "Home is finishing the update.":
            return None
        need(reply.status == 200, f"System does not answer: {shown(reply)}")
        update = reply.json["runtime_update"]
        need(not update.get("start_needed"), f"System says {update.get('start_needed')}")
        return update

    def offer(name, seconds=240):
        seen = [{}]

        def ready():
            update = summary()
            if update is None:
                return None
            seen[:] = [update]
            return update if (update.get("configured") and update.get("available") and update.get("can_apply")
                              and update.get("new_version") == version(name) and update.get("head_cid") == home.head(name)
                              and (update.get("controller") or {}).get("phase") in ("ready", "updated", "restored", "failed")) else None
        if not installed("old"):
            # An open window of this source's System keeps its last answer for ten minutes. When that is an older
            # one, the person closes System and comes back later, as in path 10.
            def looked():
                ready()
                return seen[0] if seen[0] and not seen[0].get("checking") else None
            if wait("System has looked for updates", looked, 120, 3).get("head_cid") != home.head(name):
                person.apps.clear()
                time.sleep(LATER)
        try:
            return wait(f"System offers {version(name)}", ready, seconds, 3)
        except ValueError as error:
            raise ValueError(f"{error}; System says {json.dumps(seen[0])[:1500]}") from None

    def apply(update):
        admit()
        intent = {"action": "apply", "request_id": uuid.uuid4().hex, **{key: update[key] for key in OFFER}}
        token = system()
        proof = person.home.step_up("system.update.apply", intent, token)
        reply = person.home.app("/api/apps/system/summary", {**intent, "step_up_token": proof}, token=token)
        need(reply.status == 200 and reply.json.get("id") == intent["request_id"] and reply.json.get("phase") == "queued",
             f"System did not take the update: {shown(reply)}")
        return intent["request_id"]

    def updated(name, request):
        def done():
            status = hop.cli_private_json(status_path)
            if status.get("id") != request:
                return None
            need(status["phase"] not in ("failed", "restored", "recovery_required"), f"the update ended as {status}")
            return status if status["phase"] == "updated" else None
        status = wait(f"Home is updated to {version(name)}", done, 600, .5)
        left = (directory / "update-controller/active-request.json", binary.parent / ".elastos.update-journal.json")
        wait(f"the update to {version(name)} is over", lambda: not any(path.exists() for path in left), 300, .5)

        signed, refused = [], []

        def settled():
            """Home may start once more after an update. Until then System says that the update is being finished."""
            need(home.current().poll() is None, f"Home stopped after the update to {version(name)}")
            try:
                try:
                    if not signed:
                        person.sign_in()
                        signed.append(True)
                    page = system()
                except (AssertionError, ValueError) as error:
                    refused[:] = [str(error)]
                    signed.clear()
                    return None
                reply = person.home.app("/api/apps/system/summary", token=page)
                if reply.status in (401, 403, 423):
                    signed.clear()
                    return None
                if reply.status == 503 and reply.text == "Home is finishing the update.":
                    return None
                need(reply.status == 200, f"System does not answer after the update: {shown(reply)}")
                update = reply.json["runtime_update"]
                need(not update.get("start_needed"), f"System says {update.get('start_needed')}")
                return update
            except (OSError, http.client.HTTPException) as error:
                refused[:] = [repr(error)]
                signed.clear()
                return None
        try:
            wait(f"Home has settled on {version(name)}", settled, 300, 2)
        except ValueError as error:
            raise ValueError(f"{error}; last answer {''.join(refused)[:800]}") from None
        host = hop.cli_process_identity(status["host_pid"])
        need(status["current_version"] == version(name) and installed(name) and host
             and hop.cli_executable_matches(host["pid"], binary, bindings[name]), f"Home did not start on {version(name)}")
        home.identities.append(host)
        processes.observe_providers(host["pid"])
        hop.cli_verify_setup_support(steps.root, hop.cli_support_view(manifest, "new"), person.folder)
        return status

    return SimpleNamespace(directory=directory, binary=binary, status_path=status_path, admit=admit, version=version,
                           offer=offer, apply=apply, updated=updated)


class Journey:
    def __init__(self, options):
        self.options = options
        self.work = Path(options.work).resolve()
        self.work.mkdir(mode=0o700, parents=True)
        self.tools = Path(options.media_tools).resolve()
        commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=TREE, text=True).strip()
        safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
        safe.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.temp = tempfile.mkdtemp(prefix="buy-")
        os.environ.update(V3_TREE=str(TREE), V3_WORK=str(self.work), V3_SAFE=str(safe), V3_COMMIT=commit,
                          V3_BIN=str(Path(options.bin).resolve()), V3_LATER=str(Path(options.later).resolve()),
                          ELASTOS_UPDATE_HOP_CONTENT=str(self.tools), ELASTOS_UPDATE_HOP_TMPDIR=self.temp,
                          PYTHONDONTWRITEBYTECODE="1")
        os.chdir(TREE)
        sys.path.insert(0, str(HERE))
        import games_app
        import run
        import v3home
        from film_market import film_market
        from path_parts import of_path
        self.v3home, self.games, self.runner, self.safe = v3home, games_app, run, safe
        self.ten, self.five = of_path(10), of_path(5)
        self.hop = self.ten["HOP"]
        self.chain = film_market(self.five)
        self.local = f"local-rehearsal:{commit}:buyer-update"
        self.result = {"commit": commit, "steps": {}}

    def note(self, name, value):
        self.result["steps"][name] = value
        self.hop.write(self.work / "buyer-update.json", self.result)
        say(f"done: {name}")
        return value

    def film(self, frequency):
        out = self.work / f"film-{frequency}.mp4"
        picture = "testsrc2" if frequency == 440 else "smptebars"
        subprocess.run([str(self.tools / "bin/ffmpeg"), "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                        f"{picture}=size=320x240:rate=24:duration=4", "-f", "lavfi", "-i", f"sine=frequency={frequency}:duration=4",
                        "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-c:a", "aac",
                        "-profile:a", "aac_low", "-ac", "2", "-ar", "48000", "-f", "mp4", str(out)], check=True, timeout=120)
        return out.read_bytes()

    def decodes(self, media):
        """The media tools read every frame of what the player was given."""
        done = subprocess.run([str(self.tools / "bin/ffprobe"), "-v", "error", "-count_frames", "-show_entries",
                               "stream=nb_read_frames", "-of", "json", "-i", "pipe:0"], input=media, capture_output=True, timeout=120)
        streams = json.loads(done.stdout or b"{}").get("streams") or []
        need(done.returncode == 0 and streams and all(int(row.get("nb_read_frames", 0)) > 0 for row in streams),
             f"what the player was given is no film: {done.stderr[-500:]}")

    def earlier(self, version):
        hop = self.hop
        hop.CLI_SOURCE_RELEASE = hop.CLI_SOURCE_RELEASES[version]
        source = hop.CLI_SOURCE_RELEASE["source"]["commit"]
        need(subprocess.run(["git", "cat-file", "-e", source + "^{commit}"], cwd=TREE, capture_output=True).returncode == 0,
             f"the source of {version} is not in this repository")
        inputs = self.ten["SAFE"] / "inputs"
        target = Path(self.options.targets).resolve() / version if self.options.targets else None
        kept = hop.cli_keep_source_release(inputs / "source-release", self.work / ("build-" + version), inputs / "kubo", target)
        previous = self.work / ("from-" + version)
        with tarfile.open(Path(kept["folder"]) / "release.tar") as packed:
            packed.extractall(previous)
        built = json.loads((previous / "previous.json").read_text())
        self.note("built " + version, {"source": source, "sha256": kept["sha256"], "compiler": built["compiler"]})
        return previous

    def fixture(self, version, previous, support, target, made):
        hop = self.hop
        root = self.work / ("h5" if version == RC5 else "h4")
        root.mkdir(mode=0o700)
        os.environ[hop.CLI_PIN_ENV] = str(previous / "pin.json")
        os.environ[hop.CLI_TARGET_ENV] = target
        inputs = root / "inputs"
        hop.cli_build_hop(inputs, None, previous, self.local, never_ready=True,
                          programs={"new": made["new"], hop.CLI_SYSTEM_PHASE: made["next"], hop.CLI_NEVER_READY: made["never-ready"]})
        made_fixture = hop.cli_generate_hop(root / "package", inputs / "elastos-old", inputs / "elastos-new", inputs / "elastos-system",
                                            inputs / "build.json", support, previous, self.local,
                                            never_ready_runtime=inputs / "elastos-never-ready",
                                            bundle_cid=Path(os.environ["V3_BIN"]) / "bundle-cid")
        return SimpleNamespace(root=root / "package", pin=str(previous / "pin.json"), sha256=made_fixture["manifest_sha256"])

    def run_in(self, fixture, own):
        hop = self.hop
        os.environ.update({hop.CLI_PIN_ENV: fixture.pin, "ELASTOS_CI_FIXTURE_MANIFEST_SHA256": fixture.sha256,
                           "ELASTOS_CI_REQUIRE_REAL_RUNTIME": "1", "ELASTOS_CI_FIXTURE_SCOPE": "local-rehearsal"})

        def guarded(steps):
            try:
                return own(steps)
            except Exception as error:
                traceback.print_exc()
                self.result["chain_refused"] = [str(one)[:500] for one in self.chain.wrong[-10:]]
                raise ValueError(f"{type(error).__name__}: {error}") from error
        results = fixture.root / "results"
        code = hop.cli_run(hop.read(fixture.root / "fixture.json"), results, self.local, guarded)
        ended = json.loads((results / "result.json").read_text())
        need(code == 0 and ended["status"] == "passed", f"the journey failed: {ended.get('failure') or ended['cleanup']}")
        self.result.setdefault("content_lookups", {})[ended["old"]["version"]] = ended["content_lookups"]
        return ended

    def main(self):
        version, made = self.ten["programs"]()
        need(made["new"].stat().st_size <= 200 * 1024 ** 2, "the program is larger than the updaters take")
        releases = {name: self.earlier(name) for name in (RC5, RC4)}
        case = self.v3home.Case()
        signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt("terminated")))
        env = dict(os.environ)
        support = self.ten["support"](case, env)
        fixtures = {name: self.fixture(name, releases[name], support, version, made) for name in (RC5, RC4)}
        self.films = {"A": self.film(440), "B": self.film(660)}
        turn, late = self.runner.alone(self.safe, "home")
        need(turn, late)
        with turn:
            self.ten["need_the_port"]()
            ended = self.run_in(fixtures[RC5], lambda five: self.run_in(fixtures[RC4], lambda four: self.walk(five, four))["own"])
        for name, path in made.items():
            need(ended["build"][name]["sha256"] == self.v3home.sha(path), f"the {name} program of the journey is another one")
        need(not self.chain.wrong, f"the chain was asked what it does not know: {self.chain.wrong[:5]}")
        self.result["status"] = "passed"
        self.hop.write(self.work / "buyer-update.json", self.result)

    def walk(self, five, four):
        places = []
        try:
            def place(steps, name, person, **more):
                places.append(Place(self, steps, name, person, **more))
                return places[-1]
            # Seller A is updated later on the person's port, so its passkey is made there.
            seller_a = place(five, "seller", "Seller A", port=self.v3home.PERSON_PORT)
            keepers_a = [place(five, f"keeper{n}", f"Keeper A{n}") for n in (1, 2)]
            seller_b = place(four, "seller", "Seller B")
            keepers_b = [place(four, f"keeper{n}", f"Keeper B{n}") for n in (1, 2)]
            buyer = place(five, "buyer", "Buyer", port=self.v3home.PERSON_PORT)
            for seller, keepers in ((seller_a, keepers_a), (seller_b, keepers_b)):
                seller.seller()
                for keeper in keepers:
                    keeper.keeper()
            for one in (seller_a, buyer):
                self.hop.cli_browser_settings(one.folder)
            community = self.community(seller_a)
            for one in places:
                one.join(community)
            self.note("installed", {one.person: one.steps.manifest["old"]["version"] for one in places})
            pools = {}
            with five.content(), four.content():
                for seller, keepers in ((seller_a, keepers_a), (seller_b, keepers_b)):
                    for one in (seller, *keepers):
                        one.start()
                        one.enrol()
                    seller.wallet()
                    pools[seller.person] = pool(seller, keepers)
                    self.note("pool of " + seller.person, True)
                a = publish(seller_a, "A", self.films["A"])
                self.note("published A", {"item": a.item, "release": RC5})
                b = publish(seller_b, "B", self.films["B"])
                self.note("published B", {"item": b.item, "release": RC4})
                # Seller A goes on keeping the keys of film A on another port while the buyer has the person's port.
                seller_a.stop()
                seller_a.home.port = self.hop.cli_free_port(socket.SOCK_STREAM)
                seller_a.start(signed=False)
                # The buyer's account is made before the person's start, so that this Home knows both pools from its first start.
                buyer.start(ELASTOS_CUSTODY_UI="1")
                buyer.enrol()
                buyer.wallet()
                for address in pools.values():
                    def known(address=address):
                        request = {"address": address}
                        proof = buyer.home.step_up("custody.known_pool.add", request, buyer.app("custody"))
                        reply = buyer.ask("custody", "/api/apps/custody/pools/known", {**request, "step_up_token": proof})
                        if reply.status != 200:
                            say(f"the buyer cannot add a pool yet: {shown(reply)}")
                        return reply.status == 200
                    wait("the buyer knows the pool", known, 180, 10)
                buyer.stop()
            hop, manifest = self.hop, five.manifest
            five.track(buyer.folder, {f"{hop.CLI_DATA}/{target}": relative
                                      for target, relative in hop.cli_setup_files(hop.cli_support_view(manifest, "new")).items()})

            def own(home):
                try:
                    return self.buyer(buyer, home, five, a, b)
                except Exception:
                    traceback.print_exc()
                    raise
            with four.content():  # the Homes of rc.4 are never updated
                proof = hop.cli_initial_home(five.processes, manifest, buyer.folder, {}, five.phase, five.root, own=own)
            self.note("home", proof["cleanup"])

            # The seller who listed a film and bought none updates too.
            seller_a.stop()
            seller_a.home.port = self.v3home.PERSON_PORT
            new = hop.cli_support_view(manifest, "new")
            five.track(seller_a.folder, {f"{hop.CLI_DATA}/{target}": relative
                                         for target, relative in hop.cli_setup_files(new).items()})
            seller_a.beside("new")
            five.phase("old")

            def later(home):
                try:
                    return self.seller(seller_a, home, five, a)
                except Exception:
                    traceback.print_exc()
                    raise
            proof = hop.cli_initial_home(five.processes, manifest, seller_a.folder, {}, five.phase, five.root, own=later,
                                         second="seller-")
            self.note("seller's home", proof["cleanup"])
            return {"films": [a.item, b.item], "seller": proof["own"]}
        finally:
            for one in reversed(places):
                if one.name != "buyer":
                    with contextlib.suppress(Exception):
                        one.stop()

    def community(self, first):
        folder = self.work / "community"
        folder.mkdir(mode=0o700)
        first.start()
        first.command("collaboration-config", "create-authority-key", "--key", folder / "authority.key")
        first.command("collaboration-config", "export-local-bootstrap-receipt", "--data-root", first.data,
                      "--runtime-kind", "gateway", "--output", folder / "peer.json")
        first.command("collaboration-config", "generate-initial", "--authority-key", folder / "authority.key",
                      "--network-id", "test.buyer", "--conversation-id", "community", "--bootstrap-peer", folder / "peer.json",
                      "--output", folder / "community.json")
        first.stop()
        return folder / "community.json"

    def buyer(self, buyer, home, steps, a, b):
        hop, manifest, processes = self.hop, steps.manifest, steps.processes
        steps_of = updates(self, buyer, home, steps)
        directory, binary, status_path = steps_of.directory, steps_of.binary, steps_of.status_path
        admit, version, offer, apply, updated = steps_of.admit, steps_of.version, steps_of.offer, steps_of.apply, steps_of.updated

        def both(stage):
            played = {}
            with steps.content():
                for film in (a, b):
                    need(owned(buyer, film)["mint_id"] == film.held, f"film {film.title} is another one at {stage}")
                    played[film.title] = play(buyer, film)
                    need(played[film.title]["parts"] == before[film.title]["parts"], f"film {film.title} plays otherwise at {stage}")
            need(self.chain.payments() == payments, f"a payment was made by {stage}: {self.chain.payments()} after {payments}")
            return self.note(stage, {"payments": self.chain.payments(), "buyer_payments": self.chain.payments(buyer.address),
                                     "films": played})

        def kept(stage):
            with steps.content():
                for film in (a, b):
                    need(owned(buyer, film)["mint_id"] == film.held, f"film {film.title} is gone at {stage}")
            need(self.chain.payments() == payments, f"a payment was made by {stage}")

        def stand_in(name, update, data=None):
            """What the page of path 10 does while a step of the journey waits for it."""
            class Page:
                failure = None

                def __init__(self):
                    self.thread = threading.Thread(target=self.go, daemon=True)
                    self.thread.start()

                def go(self):
                    try:
                        apply(update)
                        if data:
                            wait(f"{name} is back", lambda: (home.stages / data[0]).exists(), 900, .2)
                            buyer.sign_in()
                            kept(name)
                            hop.write(home.stages / (name + ".json"), {"version": update["new_version"]})
                            hop.write(home.stages / data[1], {"films": [a.held, b.held]})
                    except Exception as error:  # poll() tells it
                        traceback.print_exc()
                        self.failure = error

                def poll(self):
                    return 1 if self.failure else None

                def wait(self, timeout):
                    self.thread.join(timeout)
                    return 1 if self.failure or self.thread.is_alive() else 0
            return Page()

        # The steps of the journey start Home again by themselves. Requests go to the Home that runs now.
        buyer.home.process = SimpleNamespace(poll=lambda: home.current().poll())
        buyer.sign_in()
        with steps.content():
            self.note("bought A", buy(buyer, a, "local_provider"))
            self.note("bought B", buy(buyer, b, "pool_served"))
            buyer.allowed = {RIGHTS}
            buyer.requests()
            paid = set(buyer.asked)
            before = {film.title: play(buyer, film) for film in (a, b)}
        payments = self.chain.payments()
        need(self.chain.payments(buyer.address) == 2, "the buyer did not pay exactly twice")
        self.note("played before", {"payments": payments, "buyer_payments": self.chain.payments(buyer.address), "films": before})
        admit()

        # The update is stopped while it is prepared, and Home comes back as it was.
        home.publish("new")
        update = offer("new")
        page = stand_in("rollback", update)
        wait("the first update is approved", lambda: page.failure or not page.thread.is_alive()
             or hop.cli_private_json(status_path)["phase"] != "ready", 120, .01)
        need(not page.failure, f"the first update was not approved: {page.failure}")
        home.recover_home()
        need(page.wait(60) == 0, f"the first update was not approved: {page.failure}")
        buyer.sign_in()
        kept("rollback")
        self.note("stopped while prepared", home.proof["interruption"])

        # Three more stops in the middle of the update.
        approvals, stages = {}, home.stages

        def reached(stage, seconds, message):
            if stage.startswith("data-"):
                name = stage.removeprefix("data-")
                need(name in approvals and approvals[name].wait(60) == 0, f"{message}: {getattr(approvals.get(name), 'failure', '')}")
                buyer.sign_in()
                kept(name)
            else:
                offer("new", seconds)

        def watch():
            for name in ("staging", "automatic", "cold"):
                while not (stages / (name + "-ready.json")).exists():
                    if over.wait(.05):
                        return
                try:
                    approvals[name] = stand_in(name, offer("new"))
                except Exception:  # the journey then misses its checkpoint
                    traceback.print_exc()
                    return
        over = threading.Event()
        watcher = threading.Thread(target=watch, daemon=True)
        watcher.start()
        session = SimpleNamespace(current=home.current, start=home.start, wait_ready=home.wait_ready, stop=home.stop,
                                  released=home.released, command=home.command, identities=home.identities, stages=stages,
                                  reached=reached, observe_data=lambda name: hop.cli_check_sentinels(manifest, directory),
                                  publish=home.publish, cli_only=False)
        try:
            crashes = hop.cli_crash_rollback_journey(processes, manifest, buyer.folder, steps.root, session)
        finally:
            over.set()
        self.note("stopped in the middle", crashes)

        # A release that never becomes ready.
        hop.write(stages / "data-before.json", {"films": [a.held, b.held]})
        home.publish(hop.CLI_NEVER_READY)
        page = stand_in(hop.CLI_NEVER_READY + "-first", offer(hop.CLI_NEVER_READY),
                        (f"controller-{hop.CLI_NEVER_READY}-first.json", f"data-{hop.CLI_NEVER_READY}-first.json"))
        broken = home.never_ready(page, "old", hop.CLI_NEVER_READY + "-first", "before")
        need(page.wait(60) == 0, f"the broken release: {page.failure}")
        self.note("never ready", broken)

        # The update itself.
        home.publish("new")
        status = updated("new", apply(offer("new")))
        home.expect("new")
        need(not hop.cli_old_helpers(buyer.folder), "the update left a helper of the release before")
        buyer.sign_in()
        self.passphrase(buyer)
        hop.cli_check_v3_data(home.before["preserved"]["data"], hop.cli_home_snapshot(manifest, buyer.folder)["preserved"]["data"],
                              cutover=True)
        self.note("updated", {"from": version("old"), "to": status["current_version"]})
        self.allow(buyer)
        both("played after")
        with steps.content():
            self.note("on Home's page", self.on_page(buyer, (a, b)))
        buyer.sign_in()
        need(self.chain.payments() == payments, "a payment was made on Home's page")

        # Home is started again, so that its own updater is beside it.
        need(home.stop() == 0, "Home did not stop")
        home.released()
        home.start("fresh-home-start", "new")
        buyer.sign_in()
        kept("fresh start")

        # The next release, and Undo.
        home.publish(hop.CLI_SYSTEM_PHASE)
        updated(hop.CLI_SYSTEM_PHASE, apply(offer(hop.CLI_SYSTEM_PHASE)))
        home.expect(hop.CLI_SYSTEM_PHASE)
        buyer.sign_in()
        kept("next")
        hop.cli_check_v3_data(home.before["preserved"]["data"], hop.cli_home_snapshot(manifest, buyer.folder)["preserved"]["data"])
        self.note("undo", self.undo(buyer, home, steps))
        buyer.sign_in()
        both("played after undo")

        # The next release is stopped as it starts.
        home.publish(hop.CLI_SYSTEM_PHASE)
        hop.write(stages / "data-undo.json", {"films": [a.held, b.held]})
        page = stand_in("crash", offer(hop.CLI_SYSTEM_PHASE), ("restart-crash.json", "data-crash.json"))
        crashed = home.post_update_rollback(page)
        self.note("stopped after undo", crashed)
        kept("crash")
        buyer.requests()
        later = [intent for key, intent in buyer.asked.items() if key not in paid]
        need(set(later) == {RIGHTS}, f"after the two purchases Wallet was asked for {sorted(set(later))}")
        self.note("chain", {"payments_before": payments, "payments_after": self.chain.payments(),
                            "buyer_payments": self.chain.payments(buyer.address), "rights_asked_of_wallet": len(later)})
        return {"payments": payments}

    def seller(self, seller, home, steps, film):
        """A Home that listed a film of its own and bought none keeps the apps of protected content after its update."""
        hop, manifest = self.hop, steps.manifest
        steps_of = updates(self, seller, home, steps)
        seller.home.process = SimpleNamespace(poll=lambda: home.current().poll())
        seller.sign_in()

        def alone(stage):
            need(unset(seller.data), f"the seller's protected_content is set at {stage}")
            need(not purchases(seller.data), f"the seller's Home holds purchases at {stage}: {purchases(seller.data)}")
            with steps.content():
                return listed(seller, film)["mint_id"]
        held = alone("before")
        payments = self.chain.payments()
        steps_of.admit()
        home.publish("new")
        status = steps_of.updated("new", steps_of.apply(steps_of.offer("new")))
        home.expect("new")
        need(not hop.cli_old_helpers(seller.folder), "the seller's update left a helper of the release before")
        new = hop.cli_support_view(manifest, "new")["setup"]["artifacts"]
        for name in ("custody-provider", *hop.CLI_CONTENT_BESIDE):
            need(hop.digest(seller.data / "bin" / name) == manifest["files"][new[name]]["sha256"],
                 f"the seller's update kept the earlier {name}")
        seller.sign_in()
        self.passphrase(seller)
        hop.cli_check_v3_data(home.before["preserved"]["data"], hop.cli_home_snapshot(manifest, seller.folder)["preserved"]["data"],
                              cutover=True)
        self.allow(seller)
        on, apps = surface(seller)
        need(on is True and apps == ["creator", "elacity-player"], f"the seller's Home shows protected content {on} with {apps}")
        seller.app("creator")
        need(alone("after") == held, "the seller's film is another one after the update")
        need(self.chain.payments() == payments, "a payment was made by the seller's update")
        return self.note("seller updated", {"from": steps_of.version("old"), "to": status["current_version"], "listed": film.item,
                                            "purchases": 0, "protected_content": on, "apps": apps})

    def on_page(self, buyer, films):
        """The buyer opens each film once in Home's own page, in a real browser: scripts/buyer-update-browser.mjs."""
        home = buyer.home
        real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
        node, module = self.runner.node_program(), self.runner.browser_module(TREE)
        need(node and module, "this machine has no browser for tests, so nobody looked at Home's page")
        key = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", str(home.passkey.path)],
                             check=True, capture_output=True).stdout
        home.passkey.count += 1000
        person = {"name": buyer.person, "id": base64.b64encode(home.passkey.id).decode(), "key": base64.b64encode(key).decode(),
                  "count": home.passkey.count, "passphrase": self.v3home.PASSPHRASE,
                  "films": [{"title": film.title, "mint": film.held} for film in films],
                  "decoder": not self.options.browser_without_decoder}
        pictures = self.work / "pictures"
        pictures.mkdir(mode=0o700)
        names = ("BEHAVIOUR_INPUTS", "BROWSER_OPERATOR_PLAYWRIGHT_CORE", "RUNNER_TEMP", "BRAVE_BIN", "PLAYWRIGHT_BROWSERS_PATH")
        env = dict(home.env, HOME=str(real), ELASTOS_PLAYWRIGHT_MODULE=module,
                   **{name: os.environ[name] for name in names if name in os.environ})
        # The passkey goes through standard input: a command line can be read by others.
        done = subprocess.run([node, str(TREE / "scripts/buyer-update-browser.mjs"), home.origin, str(pictures)], env=env,
                              input=json.dumps(person), capture_output=True, text=True, timeout=1200)
        home.passkey.count += 1000  # the browser counted on from the number it was given
        (pictures / "browser.log").write_text(done.stdout + done.stderr)
        said = [line.removeprefix("PASS ") for line in done.stdout.splitlines() if line.startswith("PASS ")]
        need(done.returncode == 0 and len(said) == 1, f"Home's page: {(done.stderr or done.stdout)[:3000]}")
        played = json.loads(said[0])
        need(sorted(played) == sorted(film.title for film in films), f"Home's page played {played}")
        if self.options.browser_without_decoder:
            self.result["not_shown"] = ["a film that plays on Home's page: this browser has no decoder for it"]
        return played

    def passphrase(self, buyer):
        """The owner of the updated Home sets a passphrase on Home's page, and answers its question about a Recovery Kit."""
        home = buyer.home
        keys = home.ok("/api/auth/home/lock-status")
        need(keys["kek_backend"] == "legacy-plaintext" and keys["locked"] is False, f"the updated Home's keys are {keys}")
        path, key = "/api/auth/home/wrap-keys", {"passphrase": self.v3home.PASSPHRASE}

        def wrap(body):
            def settled():
                reply = home.post(path, body)
                finishing = reply.status == 409 and reply.text.startswith("Home is finishing an update")
                return None if finishing else reply
            return wait("Home has finished its update", settled, 300, 3)
        wrapped = wrap(key)
        if wrapped.status == 428:
            answer = "recovery_kit_saved" if wrapped.text.startswith("Check that these people") else "without_recovery_kit"
            wrapped = wrap({**key, answer: True})
        need(wrapped.status == 200 and wrapped.json["locked"] is True, f"the passphrase was not set: {shown(wrapped)}")
        home.opener = home.token, home.jar
        home.open_keys()
        buyer.sign_in()

    def allow(self, buyer):
        """The owner allows the one address of this test's chain."""
        page = buyer.app("marketplace")
        path = "/api/apps/marketplace/web-access"
        seen = buyer.home.app(path, token=page)
        need(seen.status == 200, f"Marketplace cannot read what it needs: {shown(seen)}")
        hosts = sorted({row["host"] for row in seen.json.get("needs") or []})
        need("127.0.0.1" in hosts, f"Marketplace does not ask for the address of the chain: {shown(seen)}")
        change = {"hosts": ["127.0.0.1"]}
        proof = buyer.home.step_up("web-access.allow", change, page)
        done = buyer.home.app(path, {**change, "step_up_token": proof}, token=page)
        need(done.status == 200 and done.json == {"allowed": ["127.0.0.1"]}, f"the owner cannot allow the chain: {shown(done)}")
        self.note("allowed", {"asked": hosts, "allowed": ["127.0.0.1"]})

    def undo(self, buyer, home, steps):
        hop, manifest, processes, folder = self.hop, steps.manifest, steps.processes, buyer.folder

        def said(label):
            return processes.text(label, "stderr") + processes.text(label)
        need(home.stop() == 0, "Home did not stop cleanly before Undo")
        home.released()
        need(hop.cli_home_snapshot(manifest, folder) == home.before, "stopping Home changed the updated installation")
        home.publish("old")
        refused = home.command("undo-plain-update", ["update", "--yes"])
        need(refused["exit"] != 0 and "older than installed release" in said("undo-plain-update")
             and hop.cli_home_snapshot(manifest, folder) == home.before, "a plain update to the older release was not refused")

        def everything():
            return hop.cli_rollback_release_snapshot(folder, (folder / ".local/bin", buyer.data))
        kept = everything()
        sentence = hop.cli_passphrase_undo_refusal(manifest[hop.CLI_SYSTEM_PHASE]["version"], manifest["old"]["version"])
        closed = home.command("undo-closed-home", ["update", "--rollback-to", home.head("old"), "--yes"])
        need(closed["exit"] == 1 and sentence in said("undo-closed-home"), f"Undo to the older release: {said('undo-closed-home')[-800:]}")
        need(everything() == kept, "a refused Undo changed Home")
        home.publish("new")
        back = home.command("undo-rollback", ["update", "--rollback-to", home.head("new"), "--yes"])
        need(hop.cli_success(processes, "undo-rollback", back) and "Rollback plan" in processes.text("undo-rollback"),
             f"Undo failed: {said('undo-rollback')[-800:]}")
        home.expect("new")
        need(hop.cli_home_snapshot(manifest, folder) == home.before, "Undo changed user data or installed another release")
        hop.cli_verify_setup_support(steps.root, hop.cli_support_view(manifest, "new"), folder)
        ready = home.start("undo-home-start", "new")
        buyer.sign_in()
        older = hop.cli_passphrase_undo_refusal(manifest["new"]["version"], manifest["old"]["version"])
        for phase, label, boundary in (("old", "undo-pre-records", older),
                                       (hop.CLI_UNSIGNED_ROLLBACK, "undo-unsigned-rollback", hop.CLI_UNSIGNED_REFUSAL)):
            home.publish(phase)
            was = hop.cli_rollback_release_snapshot(folder)
            result = home.command(label, ["update", "--rollback-to", home.head(phase), "--yes"])
            need(result["exit"] != 0 and boundary in said(label), f"{label}: {said(label)[-800:]}")
            need(hop.cli_rollback_release_snapshot(folder) == was, f"{label} changed the installed release")
            status = hop.cli_private_json(buyer.data / "update-controller/status.json")
            need(hop.cli_observe_initial_home(processes, manifest, folder, home.current(), status, "new") == ready,
                 f"{label} changed the running Home")
        return {"from": manifest[hop.CLI_SYSTEM_PHASE]["version"], "to": manifest["new"]["version"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for name in ("bin", "later", "media-tools", "work"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--targets")
    parser.add_argument("--browser-without-decoder", action="store_true")
    journey = Journey(parser.parse_args())
    try:
        journey.main()
    except BaseException as error:
        journey.result["status"] = "failed"
        journey.result["failure"] = f"{type(error).__name__}: {error}"
        journey.hop.write(journey.work / "buyer-update.json", journey.result)
        raise
    finally:
        shutil.rmtree(journey.temp, ignore_errors=True)
    print(journey.work / "buyer-update.json")


if __name__ == "__main__":
    main()
