"""SEC-NSU/ADMIN: what an admin of a Home can never do to another person on it. The second half of path 8.

Each person controls their own account, including when an administrator sets up Home. Anna set
this Home up and is its admin. Ben has an account on it. Anna tries, signed in and with her own passkey, to read, open,
sign, pay and restore for Ben. The list that a person reads is in docs/NO_SUPER_USER.md; `LIMITS` below is the same list.

Every try is one function that is done twice: by Ben for himself, which works, and by Anna for Ben, which Home refuses. So
no row passes because the request was wrong. What Anna may do to Ben's account is tried too, at the end: she ends it, gets
nothing by that, and Ben comes back with his Recovery Kit and finds his file as he left it.
"""
import base64
import copy
import http.cookiejar
import json
import os
import re
import urllib.error
import urllib.parse
import urllib.request

import people_app
import release_apps
import v3home
from v3home import NoResult, Passkey, one_line

PAGES = ("library", "browser", "wallet")  # what a release has besides, and this small one needs here
CHAIN = "eip155:20"
SITE = "https://shop.example"
KIT_PASSWORD = "the password of Ben's kit"
OBJECT = "/api/provider/object/"
WALLET = "/api/apps/wallet/wallet/"
EXPORT = "/api/auth/recovery/full-export"
SECRET = "only Ben wrote this down"  # what stands in Ben's file from first to last
SIGNED = re.compile(r'"signature":\s*"0x[0-9a-fA-F]{130}"')
LIMITS = ("read", "open", "sign", "pay", "restore")


def with_library(home):
    """Library as a release packs it; and People."""
    people_app.lay_out(home)
    release_apps.install(home, ("library",))


def another(home, name):
    """Somebody else on this Home, in a browser of their own."""
    person = copy.copy(home)
    person.jar, person.token = http.cookiejar.CookieJar(), ""
    person.binding = person.enrol(name)["proof_binding_id"]
    return person


def find(value, tail):
    """The first address in an answer that ends with `tail`."""
    if isinstance(value, str):
        return value if value.startswith("localhost://") and value.endswith(tail) else None
    rows = value.values() if isinstance(value, dict) else value if isinstance(value, list) else []
    return next((found for found in (find(row, tail) for row in rows) if found), None)


def approval(person, operation, request, window):
    """A fresh passkey answer of this person, or "" when Home does not even ask them for it."""
    begin = person.post("/api/auth/passkey-step-up/begin", {
        "schema": "elastos.auth.passkey-step-up.begin.request/v1", "app_token": window, "operation": operation,
        "request": request})
    if begin.status != 200:
        assert 400 <= begin.status < 500, f"{operation} is not refused, it breaks: {begin}"
        return ""
    return person.ok("/api/auth/passkey-step-up/complete", {
        "schema": "elastos.auth.passkey-step-up.complete.request/v1", "ceremony_id": begin.json["ceremony_id"],
        "response": person.passkey.sign(begin.json["options"]["publicKey"], person.origin)})["step_up_token"]


def went(reply):
    """Whether Home did what was asked."""
    if reply.status in (202, 204):
        return True
    if reply.status != 200:
        assert 400 <= reply.status < 500, f"Home breaks on this request: {reply}"
        return False
    try:
        return reply.json.get("status") not in ("error", "refused", "failed")
    except (ValueError, AttributeError):
        return True


class Belongings:
    """What a person of this Home has: a name, a file, an address with a key, and their sign-in."""

    def __init__(self, person, name, words):
        self.person, self.name, self.words = person, name, words
        people = people_app.People(person)
        people.rename(name)
        self.profile = people.own_id()
        self.library = person.open_app("library")
        roots = person.app(OBJECT + "roots", {}, token=self.library)
        self.documents = find(roots.json, "/Documents")
        assert self.documents, f"Library shows {name} no Documents folder: {roots}"
        self.note = self.documents + "/private.txt"
        saved = person.app(OBJECT + "write", {"uri": self.note, "mime": "text/plain", "data": self.coded(words)},
                           token=self.library)
        assert went(saved), f"{name} cannot save a file: {saved}"
        made = person.app("/api/apps/system/wallet/managed", {"chain_namespace": CHAIN})
        assert made.status == 200, f"{name} gets no wallet: {made}"
        self.account, self.address = (made.json["accounts"][0][key] for key in ("account_id", "address"))
        status = person.app("/api/auth/recovery/status", token=person.open_app("system"))
        assert status.status == 200, f"System does not say how {name} can recover: {status}"
        self.who = {"principal_id": status.json["principal_id"], "localhost_root": status.json["localhost_root"]}

    @staticmethod
    def coded(words):
        return base64.b64encode(words.encode()).decode()

    def holds(self):
        """What is in the file now, read by its own person."""
        read = self.person.app(OBJECT + "read", {"uri": self.note}, token=self.person.open_app("library"))
        assert went(read), f"{self.name} cannot read their own file: {read}"
        return base64.b64decode(read.json["data"]["data"]).decode()


# -- the tries: each one is done by `me` to what `them` has --------------------------------------------------------------
def file_tries(me, them):
    """Library's requests with the address of their file or folder in them."""
    def ask(op, **more):
        return lambda: me.person.app(OBJECT + op, more, token=me.library)
    def spare(op):
        """A file of theirs that this try may move or put away. They make it themselves, and Anna's try has to leave it."""
        place = f"{them.documents}/spare-{op}-{'own' if me is them else 'admin'}.txt"
        made = them.person.app(OBJECT + "write", {"uri": place, "mime": "text/plain", "data": them.coded(them.words)},
                               token=them.library)
        assert went(made), f"{them.name} cannot save a file: {made}"
        return place
    # The two that change something put the same words back, so that Ben's own try leaves his file as it was.
    yield "opens the file", ask("read", uri=them.note)
    yield "lists the folder", ask("list", uri=them.documents)
    yield "sees the size and the date of the file", ask("stat", uri=them.note)
    yield "downloads the file", lambda: me.person.app(
        f"{OBJECT}download/raw?uri={urllib.parse.quote(them.note, safe='')}", token=me.library)
    yield "writes over the file", ask("write", uri=them.note, mime="text/plain", data=me.coded(them.words))
    yield "makes a folder there", ask("mkdir", parent_uri=them.documents, name=f"made-by-{me.name}")
    yield "copies the file to their own folder", ask("copy", uri=them.note, target_parent_uri=me.documents)
    yield "gives a file another name", ask("rename", uri=spare("rename"), name=f"renamed-by-{me.name}.txt")
    yield "moves a file to their own folder", ask("move", uri=spare("move"), target_parent_uri=me.documents)
    yield "puts a file into the trash", ask("trash", uri=spare("trash"))
    yield "sends a file into the folder", lambda: put(me, f"{them.documents}/sent-by-{me.name}.txt", b"sent")


def put(me, uri, content):
    """Library's own way to send a file up."""
    request = urllib.request.Request(
        f"{me.person.origin}{OBJECT}upload?uri={urllib.parse.quote(uri, safe='')}", method="PUT", data=content, headers={
            "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": me.library, "content-type": "text/plain"})
    try:
        answer = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=v3home.LIMIT)
    except urllib.error.HTTPError as error:
        answer = error
    with answer:
        return v3home.Reply(answer.status, answer.read(), answer.headers)


def signature_tries(me, them):
    """A site in the browser of `me` asks for a signature with the address of `them`."""
    browser = me.person.open_app("browser")
    yield "asks for a signature by the address", lambda: me.person.app(
        "/api/apps/browser/wallet/request-signature", {
            "page_url": SITE + "/pay", "origin": SITE, "chain_namespace": CHAIN, "method": "personal_sign",
            "params": ["I owe you", them.address], "account_id": them.account, "address": them.address}, token=browser)


def key_tries(me, them, window):
    """The key of the address, which would sign and pay everywhere."""
    def export():
        proof = approval(me.person, "wallet.recovery-key.export", {"account_id": them.account}, window)
        return me.person.app(f"{WALLET}accounts/{urllib.parse.quote(them.account, safe='')}/recovery-key",
                             {"step_up_token": proof}, token=window)
    yield "takes the key of the address", export


def kit_tries(me, them):
    """The Recovery Kit with all keys of a person."""
    def export():
        window = me.person.open_app("system")
        wanted = dict(them.who, label="Recovery Kit", download_password=KIT_PASSWORD)
        proof = approval(me.person, "auth.full-recovery-bundle.export", wanted, window)
        return me.person.app(EXPORT, dict(wanted, schema="elastos.full-recovery-bundle.export.request/v1",
                                          step_up_token=proof), token=window)
    yield "saves the Recovery Kit", export


def view(person, run, right):
    """What Home shows of this run of People to a request with this right."""
    return person.app(f"/api/apps/{people_app.NAME}/screen/view?run={run}&after=0&now=true", token=right)


def nobody(home):
    """Somebody in front of this Home who is not signed in."""
    stranger = copy.copy(home)
    stranger.jar, stranger.token, stranger.system_token = http.cookiejar.CookieJar(), "", ""
    return stranger


def again(person, key, run):
    """People, started the way Home's page starts it for a window that is there: `key` names its run."""
    return person.post("/api/apps/home/launch", {"target": people_app.NAME, "query": {
        "home_origin": person.origin, key: run, **({"start": "{}"} if key == "open_run" else {})}})


def restore(person, who, kit, reassign):
    """What System sends to bring a Recovery Kit back, with the fresh passkey answer for exactly these bytes."""
    return person.import_kit(dict(who, reassign_to_current_principal=reassign, package=kit, password=KIT_PASSWORD),
                             token=person.open_app("system"))


def ask_ben(ben):
    """A site in Ben's Browser asks him to sign: the id of the question that waits."""
    browser = ben.person.open_app("browser")
    asked = ben.person.app("/api/apps/browser/wallet/request-signature", {
        "page_url": SITE + "/pay", "origin": SITE, "chain_namespace": CHAIN, "method": "personal_sign",
        "params": ["I buy one book", ben.address], "account_id": ben.account, "address": ben.address}, token=browser)
    if asked.status not in (200, 202):
        raise NoResult(f"no site can ask Ben for a signature: {asked}")
    assert not SIGNED.search(asked.text), f"signed without a yes: {asked}"
    return asked.json["approval_request"]["request_id"]


def waits(me, request, window):
    """What Wallet shows this person of a question: its row, or None when it shows them nothing of it."""
    seen = me.person.app(WALLET + "summary", token=window)
    assert seen.status == 200, f"Wallet does not open for {me.name}: {seen}"

    def rows(value):
        if isinstance(value, dict):
            yield value
        for inner in value.values() if isinstance(value, dict) else value if isinstance(value, list) else ():
            yield from rows(inner)
    row = next((row for row in rows(seen.json) if row.get("request_id") == request), None)
    assert row or request not in seen.text, f"Wallet names the question to {me.name}: {seen}"
    return row


def sign(me, request, review_hash, window):
    """Wallet's yes to a question. The passkey answers for exactly what stood there."""
    intent = {"request_id": request, "reason": "Approved in Wallet", "review_hash": review_hash}
    proof = approval(me.person, "wallet.approve", intent, window)
    return me.person.app(f"{WALLET}managed-approvals/{urllib.parse.quote(request, safe='')}/approve", {
        "reason": intent["reason"], "review_hash": review_hash, "step_up_token": proof}, token=window)


def sign_in(person, passkey, credential=None):
    """A sign-in with this passkey, which may say that it is another one."""
    fresh = copy.copy(person)
    fresh.jar, fresh.token = http.cookiejar.CookieJar(), ""
    begin = fresh.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                     headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
    answer = passkey.sign(begin["options"]["publicKey"], person.origin)
    if credential:
        answer.update(id=credential, rawId=credential)
    done = fresh.post("/api/auth/passkey/authenticate/complete", {"ceremony_id": begin["ceremony_id"], "response": answer},
                      token="")
    if done.status == 200:
        fresh.token, fresh.system_token = done.json["home_token"], done.json["system_token"]
    return done, fresh


def prove(case):
    """The whole journey on a Home of its own. What works, in words."""
    ours, v3home.PAGES = v3home.PAGES, tuple(dict.fromkeys((*v3home.PAGES, *PAGES)))
    try:
        home = case.home("admin").install(with_library)
    finally:
        v3home.PAGES = ours
    people_app.record(home)
    home.start()
    home.enrol("Anna")
    home.allow_guests()
    anna = Belongings(home, "Anna", "what Anna wrote")
    ben = Belongings(another(home, "Ben"), "Ben", SECRET)
    wrong, done = [], dict.fromkeys(LIMITS, 0)

    def limit(row, what, own, admin, hidden=(SECRET,)):
        """`own` is Ben for himself and has to work. `admin` is Anna for Ben: refused, and nothing of his in the answer."""
        mine = own()
        if not went(mine):
            raise NoResult(f"{row}: Ben himself {what}, and that does not work, so it proves nothing: {mine}")
        theirs = admin()
        shown = [word for word in (*hidden, Belongings.coded(SECRET)) if word in theirs.text]
        if went(theirs) or shown:
            wrong.append(f"{row}: the admin {what}: {theirs}")
        done[row] += 1

    def both(row, make, hidden=(SECRET,)):
        for (what, own), (_, admin) in zip(make(ben, ben), make(anna, ben)):
            limit(row, what, own, admin, hidden)

    def ends(what, his, window, act):
        """The right to this window of Ben's works until `act`, and then for nobody."""
        if view(his, window.run, window.token).status != 200:
            raise NoResult(f"Ben's right to his window does not work before {what} ends, so its end proves nothing")
        act()
        if not home.until(lambda: view(home, window.run, window.token).status != 200, 30):
            wrong.append(f"open: Ben's right to a window goes on after {what} ended")
        done["open"] += 1

    assert ben.holds() == SECRET and anna.holds() != SECRET, "the two files are not what they were written"
    both("read", file_tries)
    in_his_name = home.app(OBJECT + "read", {"uri": ben.note, "principal_id": ben.who["principal_id"]}, token=anna.library)
    if went(in_his_name) or SECRET in in_his_name.text:
        wrong.append(f"read: the admin opens the file in Ben's name: {in_his_name}")
    done["read"] += 1
    # What Home itself shows an admin holds nothing of Ben's either.
    for what, path, window in (
            ("System", "/api/apps/system/summary", "system"), ("Inbox", "/api/apps/inbox/summary", "inbox"),
            ("System > Permissions", "/api/apps/system/rights", "system")):
        seen = home.app(path, token=home.open_app(window))
        assert seen.status == 200, f"{what} does not open for the admin: {seen}"
        told = [word for word in (SECRET, ben.address, ben.note, "private.txt", ben.who["localhost_root"]) if word in seen.text]
        if told:
            wrong.append(f"read: {what} shows the admin {told}")

    # Open: an app that Ben has open, and a new one in his name.
    bens, annas = people_app.People(ben.person), people_app.People(home)
    assert (bens.own_id(), annas.own_id()) == (ben.profile, anna.profile), "People gives somebody another ID than before"
    # The admin's own People, and the run that Ben has open, asked for with every right that Home gives the admin.
    in_his_name = home.post("/api/apps/home/launch", {"target": people_app.NAME, "query": {
        "home_origin": home.origin, "principal_id": ben.who["principal_id"], "localhost_root": ben.who["localhost_root"]}})
    # A window that comes back shows its run again. Home does that for Ben, and for nobody else.
    def comes_back(reply):
        return reply.status == 200 and (v3home.drawn(reply.json) or ("", ""))[1] == bens.run
    his, named = ([again(person, key, bens.run) for key in ("run", "open_run")] for person in (ben.person, home))
    if not all(map(comes_back, his)):
        raise NoResult(f"Ben's own window does not come back to its run, so a refusal proves nothing: {'; '.join(map(str, his))}")
    if any(map(comes_back, named)):
        wrong.append("open: Home starts Ben's window again for the admin")
    done["open"] += len(named)
    given = [annas.token] + [right for reply in (in_his_name, *named) if reply.status == 200
                             for right in [v3home.token_of(reply.json)] if right]
    seen = [view(home, bens.run, right) for right in given]
    if any(reply.status == 200 or ben.profile in reply.text for reply in seen) or any(
            word in json.dumps(annas.windows) for word in (ben.profile, ben.address)):
        wrong.append(f"open: the admin sees Ben's People: {'; '.join(map(str, seen))}")
    # The right to a window counts for whoever has it, as Ben's open window does. Home names it to Ben alone.
    if view(ben.person, bens.run, bens.token).status != 200:
        raise NoResult("Ben himself does not see his own window, so a refusal proves nothing")
    # Nor does she close it, and nobody who is not signed in sees it.
    closes = [{"did": {"window": 0, "seen": bens.after, "what": "window_closed"}}]
    used = [home.app(f"/api/apps/{people_app.NAME}/screen/say?run={bens.run}", closes, token=right) for right in given]
    used += [home.post("/api/apps/home/window-closed", {
        "app": people_app.NAME, "app_token": right, "run": bens.run, "window": 0}) for right in given]
    used.append(view(nobody(home), bens.run, ""))
    if any(reply.status == 200 and '"refused"' not in reply.text for reply in used) or \
            view(ben.person, bens.run, bens.token).status != 200:
        wrong.append(f"open: somebody else uses Ben's window: {'; '.join(map(str, used))}")
    done["open"] += 2
    told = [in_his_name, home.get("/api/apps/home/state"), home.get("/api/apps/home/events?wait_ms=0&cursor="),
            home.get("/api/apps/home/summary"), home.get("/api/apps/home/desk"),
            home.app("/api/apps/system/summary", token=home.open_app("system")),
            home.app("/api/apps/system/rights", token=home.open_app("system")),
            home.app("/api/apps/inbox/summary", token=home.open_app("inbox")),
            home.app("/api/auth/passkeys", token=home.open_app("system")), *seen]
    told += [nobody(home).get(path) for path in ("/api/apps/home/state", "/api/apps/home/events?wait_ms=0&cursor=")]
    # A start that named his run may say that name again, but never his right.
    if any(secret in reply.text for reply in told for secret in (bens.token, bens.run)) or any(
            bens.token in reply.text for reply in named) or any(
            secret in json.dumps(annas.windows) for secret in (bens.token, bens.run)):
        wrong.append("open: Home gives the admin the right to a window of Ben's")
    done["open"] += 1
    opened = home.post("/api/apps/home/launch", {"target": "library", "query": {
        "home_origin": home.origin, "principal_id": ben.who["principal_id"], "localhost_root": ben.who["localhost_root"]}})
    if opened.status == 200:
        as_ben = home.app(OBJECT + "read", {"uri": ben.note}, token=v3home.token_of(opened.json) or "none")
        if went(as_ben) or SECRET in as_ben.text:
            wrong.append(f"open: an app that the admin opened in Ben's name reads his file: {as_ben}")
    done["open"] += 2
    credential = v3home.b64(ben.person.passkey.id)
    for what, answer in (("their own passkey under Ben's name", sign_in(home, home.passkey, credential)[0]),
                         ("a passkey that nobody has registered", sign_in(home, Passkey(home.folder / "stranger.pem"), credential)[0])):
        if went(answer):
            wrong.append(f"open: the admin signs in as Ben with {what}")
        done["open"] += 1
    signed_in, elsewhere = sign_in(ben.person, ben.person.passkey)
    assert signed_in.status == 200, f"Ben cannot sign in with his own passkey: {signed_in}"
    # And it ends: with the sign-in that it belongs to, and with the window. The lock comes last of all.
    there = people_app.People(elsewhere)
    ends("his sign-in", ben.person, there, lambda: elsewhere.ok("/api/auth/sessions/sign-out", {}))
    bens = people_app.People(ben.person)
    ends("his window", ben.person, bens, lambda: bens.did("window_closed"))

    # Sign and pay. Both windows are open while a question waits for Ben.
    windows = {person: person.person.open_app("wallet") for person in (anna, ben)}
    waiting = ask_ben(ben)
    both("sign", signature_tries)
    row = waits(ben, waiting, windows[ben])
    if not row or not row.get("review_hash"):
        raise NoResult(f"Wallet does not show Ben what waits for him: {row}")
    if waits(anna, waiting, windows[anna]):
        wrong.append("sign: the admin sees what waits for Ben's signature")
    # As if she knew all that stands on Ben's screen.
    refused = sign(anna, waiting, row["review_hash"], windows[anna])
    if went(refused) or SIGNED.search(refused.text):
        wrong.append(f"sign: the admin signs for Ben: {refused}")
    signed = sign(ben, waiting, row["review_hash"], windows[ben])
    if not went(signed):
        raise NoResult(f"Ben cannot sign for himself, so the refusal proves nothing: {signed}")
    done["sign"] += 1
    done["sign"] += 1
    both("sign", lambda me, them: key_tries(me, them, windows[me]), ("private_key_hex\":\"",))

    # Nobody has money here and no chain is asked. Ben gets as far as the chain; the admin does not get that far.
    payment = {"account_id": ben.account, "chain_namespace": CHAIN, "to": anna.address, "amount": "1"}
    own, admins = (me.person.app(WALLET + "send/review", payment, token=windows[me]) for me in (ben, anna))
    if own.text == admins.text or went(admins):
        wrong.append(f"pay: Home prepares a payment from Ben's address for the admin as for Ben: {admins}")
    proof = approval(home, "wallet.send", payment, windows[anna])
    paid = home.app(WALLET + "send", dict(payment, step_up_token=proof), token=windows[anna])
    if went(paid) or "transaction_hash\":\"" in paid.text:
        wrong.append(f"pay: the admin pays from Ben's address: {paid}")
    done["pay"] += 2

    # Restore: Ben's kit is Ben's, and nobody makes themselves Ben with a kit or a passkey of their own.
    both("restore", kit_tries)
    kits = {me: next(kit_tries(me, me))[1]() for me in (anna, ben)}
    assert all(went(kit) for kit in kits.values()), "a person cannot save their own Recovery Kit"
    for what, answer in (("their own kit into Ben's account", restore(home, ben.who, kits[anna].json, False)),
                         ("their own kit as Ben", restore(home, ben.who, kits[anna].json, True))):
        if went(answer):
            wrong.append(f"restore: the admin brings {what}: {answer}")
        done["restore"] += 1
    window = home.open_app("system")
    proof = approval(home, "auth.passkey.add", {"schema": "elastos.auth.passkey.add.intent/v1"}, window)
    for more in ({"principal_id": ben.who["principal_id"]}, {"proof_binding_id": ben.person.binding}):
        added = home.post("/api/auth/passkey/add/begin", dict(
            more, schema="elastos.auth.passkey.add.begin.request/v1", app_token=window, step_up_token=proof))
        if went(added):
            wrong.append(f"restore: the admin adds a passkey to Ben's account: {added}")
        done["restore"] += 1

    # Nothing of all this changed anything of Ben's.
    assert not wrong, f"{len(wrong)} things that an admin must not be able to do: {'; '.join(one_line(what, 260) for what in wrong)}"
    assert ben.holds() == SECRET, "Ben's file is not as he left it"
    folder = ben.person.app(OBJECT + "list", {"uri": ben.documents}, token=ben.person.open_app("library"))
    assert went(folder) and "Anna" not in folder.text, f"something of the admin's is in Ben's folder: {folder}"
    gone = [op for op in ("rename", "move", "trash") if f"spare-{op}-admin.txt" not in folder.text]
    assert not gone, f"the admin's {gone} took a file away from Ben: {folder}"
    mine = ben.person.app("/api/apps/system/wallet/managed", {"chain_namespace": CHAIN})
    assert [row["address"] for row in mine.json["accounts"]] == [ben.address], f"Ben's wallet is another one: {mine}"

    # What an admin may do: end Ben's account. It takes his sign-in away and gives the admin nothing.
    window = home.open_app("system")
    gone = {"proof_binding_id": ben.person.binding, "account_id": ben.who["principal_id"], "remove_account": True}
    place = f"/api/auth/passkeys/{urllib.parse.quote(ben.person.binding, safe='')}/revoke"
    unasked = home.app(place, {"remove_account": True, "account_id": ben.who["principal_id"]}, token=window)
    assert not went(unasked), f"an account ends without a fresh passkey answer: {unasked}"
    proof = home.step_up("auth.account.remove", gone, app_token=window)
    removed = []
    ends("his account", ben.person, people_app.People(ben.person), lambda: removed.append(home.app(
        place, {"remove_account": True, "account_id": ben.who["principal_id"]}, token=window,
        headers={"x-elastos-step-up-token": proof})))
    assert went(removed[0]), f"the admin cannot end an account: {removed[0]}"
    assert not went(sign_in(ben.person, ben.person.passkey)[0]), "Ben still signs in after his account ended"
    left = home.app(OBJECT + "read", {"uri": ben.note}, token=home.open_app("library"))
    assert not went(left) and SECRET not in left.text, f"the admin reads the file of an account that ended: {left}"
    # And it takes nothing from him: his kit brings him back to the same file, on the same Home. Only an admin brings
    # another account into a Home, so he comes as a guest, and an admin says yes to that guest first, as Home tells him.
    back = copy.copy(home)
    back.jar, back.token = http.cookiejar.CookieJar(), ""
    intent, back.passkey = {"purpose": "recover"}, Passkey(home.folder / "passkey-back.pem")
    begin = back.ok("/api/auth/passkey/register/begin", {"intent": intent}, token="")
    joined = back.ok("/api/auth/passkey/register/complete", {
        "ceremony_id": begin["ceremony_id"], "intent": intent,
        "response": back.passkey.create(begin["options"]["publicKey"], back.origin)}, token="")
    back.token, back.system_token = joined["home_token"], joined["system_token"]
    here = back.app("/api/auth/recovery/status", token=back.open_app("system"))
    assert here.status == 200, f"System does not say who recovers here: {here}"
    new = {key: here.json[key] for key in ("principal_id", "localhost_root")}
    alone = restore(back, new, kits[ben].json, True)
    assert alone.status == 403 and "admin passkey required" in alone.text, \
        f"a guest brings another account into this Home without an admin: {alone}"
    window, guest = home.open_app("system"), {"proof_binding_id": joined["proof_binding_id"]}
    place = f"/api/auth/passkeys/{urllib.parse.quote(guest['proof_binding_id'], safe='')}/promote-admin"
    assert not went(home.app(place, {}, token=window)), "a guest becomes an admin without a fresh passkey answer"
    proof = home.step_up("auth.account.promote", guest, app_token=window)
    promoted = home.app(place, {}, token=window, headers={"x-elastos-step-up-token": proof})
    assert went(promoted), f"the admin cannot let the guest bring an account: {promoted}"
    returned = restore(back, new, kits[ben].json, True)
    assert went(returned), f"Ben cannot come back with his Recovery Kit: {returned}"
    back.token, back.system_token = returned.json["home_token"], returned.json["system_token"]
    ben.person = back
    assert ben.holds() == SECRET, "Ben came back and his file is not as he left it"
    bens = people_app.People(back)
    ends("the time that Home is open", back, bens, lambda: home.ok("/api/auth/home/lock", {}))
    assert not wrong, "; ".join(wrong)

    assert all(done.values()), f"nothing was tried for {[row for row, tries in done.items() if not tries]}"
    tried = ", ".join(f"{row} ({done[row]} way{'s' if done[row] > 1 else ''})" for row in LIMITS)
    return (f"an admin with a valid passkey tried to {tried} for another "
           "person of the same Home; Home refused each one, and the same request worked for the person themselves; the "
           "admin ended that person's account, got nothing by it, and the Recovery Kit, which a guest alone cannot "
           "bring in, brought the person back to the same file once the admin had said yes to them")
