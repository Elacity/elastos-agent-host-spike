"""Path 12: security audit records (SEC-AUD).

A real Home writes its signed audit record, and `elastos security verify-audit` checks it. The test
tampers with the saved files the way a person with access to the disk could, and every change must be
refused. Then it rotates the permission key and shows that an earlier permission no longer works.
"""
import copy
import http.cookiejar
import json
import os
import re
import types
import urllib.error
import urllib.request

import grants
import v3home
from large_screen import Page
from v3home import LIMIT, ROOT, Case, NoResult, NotConnected, Reply, said

v3home.PAGES = tuple(dict.fromkeys((*v3home.PAGES, "inbox", "wallet", "wallet-walletconnect")))

REVIEW = ROOT / "docs/security-audit/SEC-AUD-record.sig.json"
REVIEWER = ""  # the public key of the person who signs the review; set it together with the signed file
AREAS = ("admission", "confinement", "embedded-loader", "enclave-wipe", "paid-proof", "sign-in-and-updates")
WORDS = ("Internet", "network", "Carrier", "DID")
INSIDE = ("chain", "checkpoint", "activation", "anchor", "sequence", "Runtime identity")  # words of the program's own parts
CONTENT = {"resource": "elastos://content/status", "action": "read", "reason": "acceptance test"}


def check(home):
    code, out, err = home.command("security", "verify-audit")
    return code == 0, said(out) if code == 0 else said(err or out), out


def accepted(home, when):
    good, why, out = check(home)
    assert good, f"{when}, the Home's own record is refused: {why}"
    shown = out.split("Signing key:")[0]
    assert not [word for word in WORDS if word in shown], f"the answer is not in plain words: {shown}"
    first, last = out.split("Records:")[1].split("\n")[0].split(" to ")
    return int(first), int(last)


def refused(home, want, what):
    good, why, _ = check(home)
    assert not good, f"{what} is accepted"
    assert want in why, f"{what} is refused with the wrong words: {why}"
    assert not [word for word in WORDS if word in why], f"the refusal is not in plain words: {why}"


def start_refused(home, what, names):
    """Home itself, not only the command, refuses to start on this record. It ends in order, changes nothing in the record,
    leaves nothing running. Returns what is wrong with its words when the owner does not read at the terminal, in plain
    ones, which fault it is, that nothing was changed, and what to do now."""
    folder = home.data / "ElastOS/System/Auth"
    before = {name: (folder / name).read_bytes() for name in ("auth-state.json", "audit-chain-required.json")}
    logs = (home.folder / "home.log", home.data / "update-controller/runtime.log")
    lengths = [log.stat().st_size if log.is_file() else 0 for log in logs]
    try:
        home.start()
    except AssertionError as ended:
        assert "Home stopped while starting" in str(ended), ended
    else:
        home.stop()
        raise AssertionError(f"Home starts with {what}")
    code = home.process.returncode
    told = "\n".join(log.read_bytes()[length:].decode(errors="replace")
                     for log, length in zip(logs, lengths) if log.is_file())
    left = home.children()
    home.stop()
    assert code > 0 and "panicked at" not in told, f"with {what} Home did not end in order ({code}): {said(told)}"
    assert not left, f"programs of a Home that did not start with {what}: {left}"
    after = {name: (folder / name).read_bytes() for name in before}
    assert after == before, f"a start that refused {what} changed the record"
    with logs[0].open("rb") as terminal:  # not Home's own log, which nobody looks for
        terminal.seek(lengths[0])
        shown = said(terminal.read().decode(errors="replace"))
    needed = ("audit record", names, "Home changed nothing in the record", "elastos security verify-audit", "backup")
    plain = all(words in shown for words in needed) and not [word for word in (*WORDS, *INSIDE) if word in shown]
    return "" if plain else f"{what}: {shown}"


def refused_starts(home, older):
    """Four records that only a person with access to the disk can make: Home starts with none of them, and with its own
    files put back it starts again."""
    state = home.data / "ElastOS/System/Auth/auth-state.json"
    mark = state.with_name("audit-chain-required.json")
    saved, saved_mark, unclear = state.read_bytes(), mark.read_bytes(), []

    def with_files(what, names, record=saved, end=saved_mark):
        state.write_bytes(record)
        mark.write_bytes(end)
        try:
            unclear.append(start_refused(home, what, names))
        finally:
            state.write_bytes(saved)
            mark.write_bytes(saved_mark)

    changed = json.loads(saved)
    changed["audit"][-1]["reason"] = "nothing happened"
    with_files("a changed record", "was changed", record=json.dumps(changed).encode())
    with_files("an older copy of the record", "An older copy was put back", record=older)
    end = json.loads(saved_mark)
    end["signature"] = ("0" if end["signature"][0] != "0" else "1") + end["signature"][1:]
    with_files("a changed end mark", "end mark of the audit record was changed", end=json.dumps(end).encode())
    with_files("half an end mark", "end mark of the audit record was changed", end=saved_mark[:len(saved_mark) // 2])
    home.start()
    home.stop()
    # Asked last, so that a refusal in poor words does not hide a start that is not refused at all.
    unclear = [one for one in unclear if one]
    assert not unclear, f"Home refuses to start, but not in plain words: {'; '.join(unclear)}"


def tampering(home):
    """Change the saved record in every way that matters, one at a time, and put it back."""
    state = home.data / "ElastOS/System/Auth/auth-state.json"
    mark = state.with_name("audit-chain-required.json")
    saved, saved_mark = state.read_bytes(), mark.read_bytes()
    count = len(json.loads(saved)["audit"])
    assert count >= 3, f"a sign-in and an approval left only {count} records"

    def with_change(want, what, change):
        content = json.loads(saved)
        change(content["audit"], content["audit_chain"])
        state.write_text(json.dumps(content))
        refused(home, want, what)
        state.write_bytes(saved)

    def reorder(*lists):
        for rows in lists:
            rows[0], rows[1] = rows[1], rows[0]

    def cut(place, *lists):
        for rows in lists:
            del rows[place]

    with_change("was changed", "a record with other words in it",
                lambda events, _: events[1].update(reason="nothing happened"))
    with_change("missing or out of order", "a record with one line cut out", lambda *lists: cut(1, *lists))
    with_change("newest records are missing", "a record without its last line", lambda *lists: cut(-1, *lists))
    with_change("missing or out of order", "a record in another order", lambda *lists: reorder(*lists))
    state.write_bytes(saved[:len(saved) // 2])
    refused(home, "cannot be read", "half a record")
    state.write_bytes(saved)
    mark.unlink()
    refused(home, "end mark of the audit record is missing", "a record without its end mark")
    mark.write_bytes(saved_mark)
    return saved


class Runtime:
    """The Runtime that runs Home's apps. `elastos gateway` starts it as a second process with its own
    data folder; a program asks for a permission there and uses it there."""

    def __init__(self, home):
        self.home = home
        home.start()
        home.ok("/api/apps/home/runtime/ensure", {})
        coords = home.data / "home-runtime-coords.json"

        def ready():
            assert home.process.poll() is None, f"Home stopped: {home.last_log()}"
            try:
                facts = json.loads(coords.read_text())
                self.url, self.secret = facts["api_url"], facts["attach_secret"]
                mine = facts["pid"] in [pid for pid, _ in home.children()]
                return mine and self.send("/api/health").status == 200
            except (OSError, ValueError, KeyError):
                return False
        if not home.until(ready):
            raise NoResult(f"the Runtime for apps did not answer in {LIMIT} s: {home.last_log()}")

    def send(self, path, body=None, token=None, permission=None):
        sent = {"Content-Type": "application/json"}
        if token:
            sent["Authorization"] = f"Bearer {token}"
        if permission:
            sent["X-Capability-Token"] = permission
        request = urllib.request.Request(self.url + path, headers=sent,
                                         data=None if body is None else json.dumps(body).encode())
        try:
            answer = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=LIMIT)
        except urllib.error.HTTPError as error:
            answer = error
        with answer:
            return Reply(answer.status, answer.read(), answer.headers)

    def session(self, scope):
        reply = self.send("/api/auth/attach", {"secret": self.secret, "scope": scope})
        assert reply.status == 200, f"a program cannot attach: {reply}"
        return reply.json["token"]

    def grant(self, program):
        """The program asks, the owner's shell allows it: the permission."""
        asked = self.send("/api/capability/request", CONTENT, program)
        assert asked.status == 200 and asked.json["status"] == "pending", f"a program cannot ask: {asked}"
        given = self.send("/api/capability/grant", {"request_id": asked.json["request_id"]}, self.session("shell"))
        assert given.status == 200 and given.json["token"], f"the shell cannot allow it: {given}"
        return given.json["token"]

    def use(self, program, permission):
        return self.send("/api/provider/content/status", {}, program, permission)

    def works(self, program, permission, when):
        """The operation itself must succeed: a failed one also answers 200, with an error inside."""
        used = self.use(program, permission)
        assert used.status == 200 and used.json.get("status") == "ok", f"{when} does not work: {used}"


NEWEST = 512  # so many entries of everybody the record keeps


def owners_records_stay(case):
    """A Home of its own, whose owner approved something. Another person of this Home signs in and refreshes their session
    until the record is full of them. No entry of theirs takes one of the owner's away, and the check would notice. Only
    that the owner's own sign-in was extended is not kept, on purpose: it says nothing new and would push out the rest."""
    home = case.home("full-record").install().start()
    home.enrol()
    home.allow_guests()
    home.step_up("home.publisher-trust.approve", {"request_id": "none", "did": "none", "fingerprint": "none"})
    state = home.data / "ElastOS/System/Auth/auth-state.json"
    mine = [event for event in json.loads(state.read_text())["audit"]
            if event["principal_id"] == home.principal and event["event_type"] != "auth.session.refreshed"]
    assert len(mine) >= 2, f"a sign-in and an approval left only {len(mine)} entries of the owner"
    guest = copy.copy(home)
    guest.jar, guest.token = http.cookiejar.CookieJar(), ""
    guest.enrol("Guest")
    for _ in range(NEWEST + 8):
        guest.token = guest.ok("/api/auth/sessions/refresh", {})["home_token"]
    everything = state.read_text()
    kept = [event["principal_id"] for event in json.loads(everything)["audit"]]
    if home.principal in kept or kept.count(guest.principal) < NEWEST // 2:
        raise NoResult(f"the other person did not fill the record: {kept.count(guest.principal)} of {len(kept)} entries")
    gone = [event["event_type"] for event in mine if event["event_id"] not in everything]
    assert not gone, f"another person of this Home pushed the owner's entries out of the record: {gone}"
    good, why, out = check(home)
    assert good, f"the record is refused after another person filled it: {why}"
    told = re.search(r"Owner's own: +(\d+) from before", out)
    assert told and int(told[1]) >= len(mine), f"the check does not say that it holds the owner's own entries: {said(out)}"
    # Without the owner's own list, or with another one than Home saved, the record is not whole, and the check says so.
    home.stop()
    whole, noted = state.read_bytes(), "Home noted that the list was missing"
    content = json.loads(whole)
    lists = [name for name, value in content.items() if name != "audit" and mine[0]["event_id"] in json.dumps(value)]
    assert len(lists) == 1, f"the owner's entries are in {len(lists)} other places"

    def without(content):
        del content[lists[0]]

    def shorter(content):
        for part in ("events", "links"):
            del content[lists[0]][part][0]

    def other_words(content):
        content[lists[0]]["events"][0]["reason"] = "nothing happened"

    for change, what in ((shorter, "a record without one of the owner's own entries"),
                         (other_words, "a record with other words in an entry of the owner"),
                         (without, "a record without the owner's own entries")):
        changed = json.loads(whole)
        change(changed)
        state.write_text(json.dumps(changed))
        refused(home, "owner's list is missing or older", what)
    # An older version of Home leaves the list out too, so the owner is not locked out. Home writes down what it found.
    home.start()
    LastingPermission(home).sign_in()
    good, why, out = check(home)
    assert good and noted in out, f"Home did not write down that the owner's list was missing: {why}"
    home.stop()


NO_ID = "this is not an id that an app was given"


CONNECTOR = "wallet-walletconnect"
SAID = json.loads((ROOT / f"words/en/{CONNECTOR}.json").read_text())
STARTING, OFF, READY = (SAID[f"{CONNECTOR}.screen_{name}"] for name in ("starting", "off", "none"))


def with_connector(home):
    """The release's WalletConnect, with the settings that a release brings. The project's name is this test's own:
    nothing connects."""
    folder = home.data / "capsules" / CONNECTOR
    card = json.loads((folder / "capsule.json").read_text())
    assert card["execution"] == "component" and not (folder / "browser").exists(), "WalletConnect is no sealed app"
    pinned = json.loads((ROOT / f"capsules/{CONNECTOR}/vendor/adapter.json").read_text())
    kept = json.loads((folder / "vendor/connector.json").read_text())
    assert kept == {"schema": "elastos.walletconnect.connector/v1", "project_id": "acceptance-test",
                    **{key: pinned[key] for key in ("sdk_package", "sdk_version", "sdk_sha256")}}, \
        "the release brings other settings for WalletConnect"


class LastingPermission:
    """The owner's yes in Inbox that WalletConnect may be used on this Home. Home keeps the grant itself, signed with its
    permission key, over every restart, and checks it again at each use. The use here opens the screen of the connector,
    which asks Home for its state: that needs exactly this permission and connects to nothing."""
    PAGE = f"/api/apps/{CONNECTOR}"

    def __init__(self, home):
        self.home, self.runs = home, set()

    def sign_in(self):
        """After a restart the owner signs in again; the test's Home has the same passkey."""
        begin = self.home.ok("/api/auth/passkey/authenticate/begin", {}, token="")
        done = self.home.ok("/api/auth/passkey/authenticate/complete", {
            "ceremony_id": begin["ceremony_id"],
            "response": self.home.passkey.sign(begin["options"]["publicKey"], self.home.origin)}, token="")
        self.home.token, self.home.system_token = done["home_token"], done["system_token"]
        self.runs.clear()
        if self.home.opener:  # the next start opens the keys with the session that is good now
            self.home.opener = self.home.token, self.home.jar

    def answer(self, verb, operation):
        inbox = self.home.open_app("inbox")
        asked = self.home.app(f"{self.PAGE}/internet", token=inbox)
        assert asked.status == 200 and asked.json.get("request"), f"Inbox has nothing to answer: {asked}"
        proof = self.home.step_up(operation, asked.json["request"], app_token=inbox)
        done = self.home.app("/api/apps/inbox/actions", {
            "action_id": f"walletconnect-internet-{verb}:{asked.json['request']['id']}", "step_up_token": proof}, token=inbox)
        assert done.status == 200, f"the owner cannot answer in Inbox: {done}"

    def give(self):
        """Wallet's connector asks, and the owner says yes in Inbox with the passkey."""
        asked = self.home.app(f"{self.PAGE}/internet", {"action": "request"}, token=self.home.open_app("system"))
        assert asked.status == 200 and asked.json["status"] == "requested", f"the connector cannot ask: {asked}"
        self.answer("allow", "walletconnect.internet.grant")

    def take_back(self):
        self.answer("turn-off", "walletconnect.internet.revoke")

    def works(self):
        """Whether Home allows it now. Anything else than its yes or its own no is neither."""
        opened = self.home.ok("/api/apps/home/launch", {"target": CONNECTOR, "query": {"home_origin": self.home.origin}})
        assert opened.get("launch_status") in (None, "", "launched"), f"WalletConnect does not open: {opened}"
        page = Page(types.SimpleNamespace(home=self.home), CONNECTOR, opened)
        assert page.run not in self.runs, "WalletConnect shows a screen from before"
        self.runs.add(page.run)

        def state():
            page.look()
            kind, says = page.body("state")
            return says["text"] if kind == "status" else None
        # The first look of a page begins it, so it comes before the window is shown.
        if not self.home.until(lambda: state() is not None):
            raise NoResult(f"WalletConnect's screen never opened: {page.last_words()}")
        page.does({"window_shown": "wide"})
        if not self.home.until(lambda: state() not in (None, STARTING)):
            raise NoResult(f"WalletConnect's screen never said its state: {page.last_words()}")
        shown = state()
        assert shown in (OFF, READY), f"WalletConnect's screen says something else: {shown}"
        page.does("window_closed")
        assert self.home.until(lambda: page.ask("view", after=page.revision, now="true").status == 410, 60), \
            "WalletConnect goes on after its window was closed"
        return shown == READY


def lasting_permission(home):
    """The owner's lasting yes survives a restart. Only the key rotation ends it, and the owner can give it again."""
    kept = LastingPermission(home)
    home.start()
    kept.sign_in()
    assert not kept.works(), "WalletConnect may be used before the owner's yes"
    kept.give()
    assert kept.works(), "the owner's yes does not work"
    home.stop()
    home.start()
    kept.sign_in()
    assert kept.works(), "a plain restart ended the owner's lasting yes"
    home.stop()
    # Another permission key in place of Home's own, and nothing else changed. The revocation numbers stay, so only the
    # key can be the reason why Home refuses the kept yes. With its own key back, Home takes it again.
    key, numbers = home.data / "signing_key", {path: path.read_bytes() for path in home.data.rglob("capability_store/epoch")}
    own = key.read_bytes()
    key.write_bytes(os.urandom(len(own)))
    try:
        home.start()
        kept.sign_in()
        assert not kept.works(), "a permission signed with another key works"
        home.stop()
    finally:
        key.write_bytes(own)
    assert {path: path.read_bytes() for path in home.data.rglob("capability_store/epoch")} == numbers, \
        "a revocation number changed, so the refusal may have had another reason"
    home.start()
    kept.sign_in()
    assert kept.works(), "the owner's yes does not work with Home's own key back in place"
    # That is two reasons at once: the signature, and who the permission says has issued it. So each of them alone, in the
    # permission that Home keeps, with Home's own key and everything else as it was.
    place = home.data / "ElastOS/SystemServices/WalletConnect/internet.json"
    saved = place.read_bytes()
    record = json.loads(saved)
    for fault, permission in grants.with_one_fault(record["capability"], own).items():
        place.write_text(json.dumps(dict(record, capability=permission)))
        try:
            assert not kept.works(), f"a permission works that is {fault}"
        finally:
            place.write_bytes(saved)
        assert kept.works(), f"the owner's yes does not work after a permission was refused that is {fault}"
    home.stop()
    yield kept
    home.start()
    kept.sign_in()
    assert not kept.works(), "the owner's yes from before the rotation still works"
    kept.take_back()
    kept.give()
    assert kept.works(), "the owner cannot give the permission again after the rotation"
    home.stop()


def rotation(home):
    """A permission given before a key rotation is refused after the restart, because of the rotation. An app's own
    permission ends with every restart, so what shows the rotation is a yes of the owner that Home keeps."""
    kept = lasting_permission(home)
    next(kept)
    runtime = Runtime(home)
    program = runtime.session("client")
    permission = runtime.grant(program)
    runtime.works(program, permission, "a fresh permission")
    # The revocation number alone: the key, the session and the permission stay the same.
    store = home.data.glob("managed-runtimes/home/**/capability_store/epoch")
    number = max([int(path.read_text()) for path in store], default=0)
    ended = runtime.send("/api/capability/revoke-all", {"reason": "acceptance test"}, runtime.session("shell"))
    assert ended.status == 200 and ended.json["new_epoch"] == number + 1, f"the shell cannot end all permissions: {ended}"
    old = runtime.use(program, permission)
    assert old.status == 403 and "token has been revoked" in old.text, \
        f"a permission with an older revocation number is not refused for it: {old}"
    permission = runtime.grant(program)
    runtime.works(program, permission, "a permission with the new revocation number")
    # The same Runtime can still open this id, so here the grant itself is judged: it is another program's.
    taken = runtime.use(runtime.session("client"), permission)
    assert taken.status == 403 and "wrong capsule" in taken.text, \
        f"a permission of another program is not refused as somebody else's: {taken}"
    runtime.works(program, permission, "a permission that another program tried")
    home.stop()
    # An app holds a sealed id and not the grant, so what it kept opens nothing after any restart. A new permission works,
    # so the key itself is unharmed.
    runtime = Runtime(home)
    program = runtime.session("client")
    plain = runtime.use(program, permission)
    assert plain.status == 403 and NO_ID in plain.text, \
        f"an app's permission from before a restart is not refused as unknown: {plain}"
    runtime.works(program, runtime.grant(program), "a new permission after a plain restart")
    home.stop()
    keys = {path: path.read_bytes() for path in home.data.rglob("signing_key")}
    assert len(keys) >= 2, f"Home and the Runtime for apps should each have a key: {len(keys)}"

    def epochs():
        found = {}
        for key in keys:
            epoch = key.parent / "capability_store/epoch"
            found[key] = int(epoch.read_text()) if epoch.exists() else 0
        return found
    before = epochs()
    _, last = accepted(home, "before the rotation")
    out = home.run("emergency", "rotate", "--reason", "acceptance test")
    assert "Added to this Home's audit record" in out, f"the rotation is not in the audit record: {said(out)}"
    assert all(path.read_bytes() != key for path, key in keys.items()), "a key was not rotated"
    assert epochs() == {key: number + 1 for key, number in before.items()}, \
        "a revocation number on disk did not go up by one"
    assert accepted(home, "after the rotation")[1] == last + 2, \
        "the rotation did not add its start and its outcome to the record"
    runtime = Runtime(home)
    program = runtime.session("client")
    old = runtime.use(program, permission)
    assert old.status == 403 and NO_ID in old.text, \
        f"an app's permission from before the rotation is not refused as unknown: {old}"
    runtime.works(program, runtime.grant(program), "a new permission after the rotation")
    home.stop()
    next(kept, None)  # the owner's lasting yes, which a plain restart kept


def unsaved_key(home):
    """Home does not run when it cannot save a new permission key, or cannot read the saved one."""
    key = home.data / "signing_key"
    saved = key.read_bytes()

    def refuses(want):
        code, out, err = home.command("gateway", "--addr", "127.0.0.1:0")
        why = said(err or out)
        assert code != 0 and want in why, f"Home runs without a saved key: {why}"
    key.write_bytes(saved[:16])
    refuses("permission key could not be read")
    key.unlink()
    home.data.chmod(0o500)  # every other file is there already, so only the new key cannot be saved
    try:
        refuses("permission key could not be saved")
        assert not key.exists(), "a refused start left a key behind"
    finally:
        home.data.chmod(0o700)
    key.write_bytes(saved)
    key.chmod(0o600)


def reviewed(home):
    """The signed review: one person's key, every area judged by two families, and what it does not cover."""
    code, out, err = home.command("security", "verify-audit", REVIEW, "--repo", ROOT, "--custodian", REVIEWER)
    assert code == 0, f"the signed review does not verify: {said(err or out)}"
    text = out if isinstance(out, str) else out.decode()
    judges, area = {}, None
    for line in text.splitlines():
        if line.startswith("    ") and area:
            if " judged it " in line:
                judges[area].add(line.split()[0])
        elif line.startswith("  ") and line.endswith(" files"):
            area = line.split(":")[0].strip()
            judges[area] = set()
    assert set(judges) == set(AREAS), f"the review names other areas: {sorted(judges)}"
    few = [area for area in AREAS if len(judges[area]) < 2]
    assert not few, f"fewer than two families judged {few}"
    assert "Not covered: messages between Homes." in text, "the review does not say what it leaves out"
    scope = json.loads((ROOT / "docs/security-audit/SCOPE.json").read_text())
    left_out = [f"  {reason}: {len(files)}" for reason, files in sorted(scope["outside"].items())]
    shown = text.split("Trusted files in no area, by reason:\n")[1].splitlines()[:len(left_out)]
    assert shown == left_out, f"the review does not name the trusted files it leaves out: {shown}"


def changed_review(home):
    """One changed byte anywhere in the signed review is refused."""
    signed = REVIEW.read_bytes()
    copy = home.folder / "changed-review.json"
    for place in range(0, len(signed), max(1, len(signed) // 12)):
        copy.write_bytes(signed[:place] + bytes([signed[place] ^ 1]) + signed[place + 1:])
        code, _, _ = home.command("security", "verify-audit", copy, "--repo", ROOT, "--custodian", REVIEWER)
        assert code != 0, f"the signed review with another byte at {place} is accepted"


with Case("SEC-AUD") as case:
    with case.check("SEC-AUD") as proven:
        home = case.home().install()
        with_connector(home)
        if not home.has_command("security", "verify-audit"):
            raise NotConnected("the installed program has no `elastos security verify-audit`, so nobody can check the "
                               "signed audit record")
        refused(home, "no audit record yet", "a Home that nobody has set up")
        home.start()
        home.enrol()
        home.allow_guests()
        _, first_end = accepted(home, "while Home runs")
        home.step_up("home.publisher-trust.approve", {"request_id": "none", "did": "none", "fingerprint": "none"})
        _, second_end = accepted(home, "after an approval")
        assert second_end > first_end, "the owner's approval is not in the record"
        home.stop()
        older = tampering(home)
        _, end = accepted(home, "with every file put back")
        # A start takes a missing end mark for an interrupted first save, so the owner is not locked out.
        (home.data / "ElastOS/System/Auth/audit-chain-required.json").unlink()
        refused(home, "end mark of the audit record is missing", "a record without its end mark")
        home.start().stop()
        assert accepted(home, "after a start without the end mark")[1] >= end, "the start lost a record"
        rotation(home)
        unsaved_key(home)
        assert accepted(home, "after all restarts")[1] > end, "the later events are not in the record"
        refused_starts(home, older)
        (home.data / "ElastOS/System/Auth/auth-state.json").write_bytes(older)
        refused(home, "An older copy was put back", "an older copy of the record")
        junk = home.folder / "review.json"
        junk.write_text("{}")
        code, out, err = home.command("security", "verify-audit", junk, "--repo", ROOT, "--custodian", "nobody")
        assert code != 0, "a review record that nobody signed is accepted"
        assert "Invalid signed envelope" in said(err), f"the unsigned review is refused for another reason: {said(err)}"
        owners_records_stay(case)
        if REVIEW.is_file():
            assert REVIEWER, "the signed review is there, but this test does not say whose key signed it: set REVIEWER"
            reviewed(home)
            changed_review(home)
            proven("a real Home's signed audit record and the signed review verify; every change is refused; "
                   "another person who fills the record pushes out nothing of the owner's")
        else:  # a signed review is not a condition of v3, so the result says that there is none
            proven("a real Home's signed audit record verifies and every change is refused; "
                   "another person who fills the record pushes out nothing of the owner's; "
                   "the source was reviewed internally, not signed")
