"""Path 8: lock, unlock and setup keys (SEC-NSU)."""
import base64
import http.client
import json
import os
import pty
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

from v3home import LIMIT, ROOT, Case, NoResult, Passkey, one_line, said

PHRASE = b"a long home passphrase\n"
KEY_FILES = ("recovery-archive.key", "wallet-key.hex")
NOTE = b"only for the owner"  # what the private file holds from first to last
STREAM_LIMIT = 60  # seconds, by the clock: a stream that goes on sending signs of life does not move it
PRESSES = ("/api/apps/home/press", "/api/apps/home/frame/press")  # Home's page uses the first


def with_library(home):
    """Add People and Library to the release before it is signed: a Profile and a private file need them."""
    shipped = json.loads((ROOT / "components.json").read_text())["external"]
    installed = json.loads((home.data / "components.json").read_text())
    for name in ("people", "library"):
        folder = home.data / "capsules" / name
        shutil.copytree(ROOT / "capsules" / name, folder,
                        ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
        # This release signs its providers as programs, not as app folders.
        card = json.loads((folder / "capsule.json").read_text())
        card.pop("requires", None)
        (folder / "capsule.json").write_text(json.dumps(card))
        installed["external"][name] = shipped[name]
    (home.data / "components.json").write_text(json.dumps(installed, sort_keys=True) + "\n")


def with_terminal(home):
    """A release with the web terminal, on a Home whose owner allows it. The test's own program runs in it."""
    folder = home.data / "capsules/home-cli"
    shutil.copytree(ROOT / "capsules/home-cli", folder,
                    ignore=shutil.ignore_patterns("*.test.mjs", "src", "tests", "target", "Cargo.*"))
    (folder / "bin").mkdir()
    (folder / "bin/home-cli").write_text("#!/bin/sh\nexit 1\n")  # nothing here draws the terminal's own screen
    (folder / "bin/home-cli").chmod(0o755)
    installed = json.loads((home.data / "components.json").read_text())
    installed["external"]["home-cli"] = json.loads((ROOT / "components.json").read_text())["external"]["home-cli"]
    (home.data / "components.json").write_text(json.dumps(installed, sort_keys=True) + "\n")
    config = home.data / "config.toml"
    config.write_text("developer_mode = true\n" + config.read_text())


def with_old_keys(home):
    """Give this Home its two keys without a passphrase, as an update finds them."""
    for name, key in zip(KEY_FILES, (os.urandom(32), (os.urandom(32).hex() + "\n").encode())):
        folder = home.data / ("ElastOS/System/Auth" if name.endswith(".key") else "ElastOS/SystemServices/Wallet")
        for part in (home.data / "ElastOS", folder.parent, folder):
            part.mkdir(exist_ok=True)
            part.chmod(0o700)
        (folder / name).write_bytes(key)
        (folder / name).chmod(0o600)


def complete_release(home):
    """The normal start repairs this release from its own records, so it may not name a part that it does not carry:
    the shared test release has ipfs-provider without its kubo, and a model catalogue to fetch."""
    installed = json.loads((home.data / "components.json").read_text())
    installed.pop("model_catalog", None)
    installed["external"].pop("ipfs-provider", None)
    (home.data / "components.json").write_text(json.dumps(installed, sort_keys=True) + "\n")
    (home.data / "bin/ipfs-provider").unlink(missing_ok=True)
    shutil.rmtree(home.data / "capsules/ipfs-provider", ignore_errors=True)


def port_answers(port):
    for family, address in ((socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")):
        try:
            with socket.socket(family) as probe:
                if probe.connect_ex((address, port)) == 0:
                    return True
        except OSError:  # this machine has no IPv6
            pass
    return False


def start_as_a_person(home):
    """`elastos home --browser`, the start that a person uses: Home then runs from a private copy of its program."""
    home.port = 8090  # fixed for this start
    # The port is one for a whole machine, and a Studio also gets the ports of its Linux machine.
    if not home.until(lambda: not port_answers(home.port)):
        raise NoResult("another program kept Home's port 8090 on this machine")
    home.log, home.running = home.folder / "home.log", home.installed()
    with home.log.open("ab") as log:
        home.process = subprocess.Popen([str(home.elastos), "home", "--browser", "--no-open"], stdout=log, stderr=log,
                                        env=home.env, cwd=home.folder, start_new_session=True)
    with (Path(os.environ["V3_WORK"]) / "sessions").open("a") as sessions:  # what the runner must stop
        sessions.write(f"{home.process.pid}\n")

    # Only this start writes to this log, and it says "Home:" once its own Home answers.
    ready = lambda: "Home: http://localhost:8090/home/" in home.log.read_text(errors="replace")
    if home.until(lambda: ready() or home.process.poll() is not None) and ready():
        return
    if port_answers(home.port):
        raise NoResult(f"another program took Home's port 8090 on this machine: {home.last_log()}")
    assert home.process.poll() is None, f"Home stopped while starting: {home.last_log()}"
    raise NoResult(f"Home did not get ready: {home.last_log()}")


def approved_command(home, *args, stdin=b"", timeout=LIMIT):
    """Run a command that waits for the owner's passkey in Home, and give that approval."""
    home.approval_sent = None  # an earlier command's approval says nothing about this one
    process = subprocess.Popen([str(home.elastos), *map(str, args)], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=home.env, cwd=home.folder)
    process.stdin.write(stdin)
    process.stdin.close()
    process.stdin = None
    deadline = time.monotonic() + timeout
    while process.poll() is None and time.monotonic() < deadline:
        waiting = home.ok("/api/home/cli-mint/waiting", {
            "schema": "elastos.home.cli-mint.waiting/v1"})["requests"]
        if waiting:
            begin = home.ok("/api/home/cli-mint/begin", {
                "schema": "elastos.home.cli-mint.begin/v1", "request_id": waiting[0]["request_id"]})
            answer = home.passkey.sign(begin["options"]["publicKey"], home.origin)
            home.approval_sent = time.monotonic()  # nothing the command does can happen before this
            home.ok("/api/home/cli-mint/approve", {
                "schema": "elastos.home.cli-mint.approve/v1", "request_id": waiting[0]["request_id"],
                "response": answer})
            break
        time.sleep(0.2)
    try:
        out, err = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        raise
    return process.returncode, out.decode(errors="replace"), err.decode(errors="replace")


def note_in(reply):
    """The text of the private file in this answer, or None when it holds no file."""
    return base64.b64decode(reply.json["data"]["data"]) if reply.status == 200 else None


class Stream:
    """An answer that Home keeps open, read by a thread of its own."""

    def __init__(self, home, path, token, sealed=False):
        page = {"Origin": "null", "Sec-Fetch-Site": "cross-site"} if sealed else {
            "Origin": home.origin, "Referer": home.origin + "/home/", "Sec-Fetch-Site": "same-origin"}
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                             urllib.request.HTTPCookieProcessor(home.jar))
        self.read(opener.open(urllib.request.Request(
            home.origin + path, headers=dict(page, **{"x-elastos-home-token": token})), timeout=LIMIT))

    def read(self, answer):
        self.answer, self.broke = answer, ""
        self.began, self.ended = threading.Event(), threading.Event()
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        try:
            while self.answer.read1(4096):
                self.began.set()
        except (OSError, http.client.HTTPException) as error:  # reset, cut in the middle, or out of time
            self.broke = type(error).__name__
        self.ended_at = time.monotonic()
        self.ended.set()

    def open(self):
        return self.began.wait(STREAM_LIMIT) and not self.ended.is_set()

    def after_the_lock(self, home):
        """What is wrong with its end: empty only for a clean end after the owner approved this lock."""
        if not self.ended.wait(STREAM_LIMIT):
            return f"it was still open {STREAM_LIMIT} s after the lock"
        if self.broke:
            return f"it broke off: {self.broke}"
        if home.approval_sent is None or self.ended_at < home.approval_sent:
            return "it ended before the owner approved the lock"
        return ""


def stream_rule():
    """The rule above, tried on made-up answers: each way to end that says nothing about a lock is refused."""
    class Answer:
        def __init__(self, *steps):
            self.steps = list(steps)

        def read1(self, _size):
            step = self.steps.pop(0) if self.steps else b""
            if callable(step):
                step = step()
            if isinstance(step, Exception):
                raise step
            return step

    class Owner:
        approval_sent = None

    def end(last, approve=True):
        go, owner, stream = threading.Event(), Owner(), Stream.__new__(Stream)
        stream.read(Answer(b"data", lambda: go.wait(10) and last))
        assert stream.open(), "a made-up stream did not open"
        if approve:
            owner.approval_sent = time.monotonic()
        go.set()
        return stream.after_the_lock(owner)

    return {"a clean end after the approval counts": end(b"") == "",
            "a reset connection does not count": end(ConnectionResetError()) != "",
            "an answer cut in the middle does not count": end(http.client.IncompleteRead(b"")) != "",
            "running out of time does not count": end(TimeoutError()) != "",
            "an end without this lock's approval does not count": end(b"", approve=False) != ""}


def recovery_code(home):
    """The one-use code that the owner of this computer asks for in a terminal, after losing every passkey."""
    screen, terminal = pty.openpty()
    process = subprocess.Popen([str(home.elastos), "identity", "arm-owner-recovery", "--origin", home.origin,
                                "--rp-id", "localhost"], stdin=subprocess.DEVNULL, stdout=terminal,
                               stderr=subprocess.PIPE, env=home.env, cwd=home.folder)
    os.close(terminal)
    shown = b""
    try:
        while part := os.read(screen, 4096):
            shown += part
    except OSError:  # Linux ends a closed terminal this way
        pass
    os.close(screen)
    _, error = process.communicate(timeout=LIMIT)
    codes = re.findall(r"^[0-9a-f]{64}\s*$", shown.decode(errors="replace"), re.M)
    assert process.returncode == 0 and codes, f"no recovery code: {said(error.decode(errors='replace'))}"
    return codes[0].strip()


def of_path_6():
    """The agent, the app and the helpers of the test of path 6, without its journey."""
    text = Path(__file__).with_name("path-06-agents.py").read_text().split("\nwith Case(")[0]
    names = {"__name__": "path_6"}
    exec(compile(text, "path-06-agents.py", "exec"), names)
    return names


def on_the_page(home):
    """The same in a real browser, with clicks and typed text on Home's own page: what the owner does there."""
    if not os.environ.get("ELASTOS_PLAYWRIGHT_MODULE"):
        raise NoResult("no browser here: ELASTOS_PLAYWRIGHT_MODULE is not set, so nobody used Home's own page")
    real = os.environ.get("V3_REAL_HOME", os.path.expanduser("~"))
    node = shutil.which("node") or os.path.join(real, ".local/bin/node")
    if not os.path.isfile(node):
        raise NoResult("no node here, so nobody used Home's own page")
    done = subprocess.run([node, str(ROOT / "scripts/home-keys-installed-browser.mjs"), home.origin,
                           PHRASE.decode().strip()], capture_output=True, text=True, timeout=LIMIT,
                          env=dict(os.environ, HOME=real))
    print(done.stderr, file=sys.stderr)  # for the private log: what the page showed and which answers it got
    told = " ".join(line.strip() for line in (done.stderr or done.stdout).splitlines()[:8])
    return (done.returncode == 0 and done.stdout.startswith("sets the passphrase"),
            told.replace("AssertionError [ERR_ASSERTION]: ", "").replace("Expected values to be strictly equal: ", ""))


with Case("SEC-NSU") as case:
    with case.check("SEC-NSU") as proven:
        good, bad, unsure = [], [], []

        def expect(name, truth, why=""):
            (good if truth else bad).append(name if truth else f"{name}{': ' + one_line(why, 90) if why else ''}")

        def key_files(home):
            """The key files on disk that need no passphrase: a direct look, no journey."""
            found = [path for path in home.data.rglob("*") if path.name in KEY_FILES and path.is_file()]
            return sorted(f"{path.name} ({len(path.read_bytes())} bytes)" for path in found)

        def find(value, tail):
            """The first address of this person in an answer that ends with `tail`."""
            if isinstance(value, str):
                return value if value.startswith("localhost://") and value.endswith(tail) else None
            rows = value.values() if isinstance(value, dict) else value if isinstance(value, list) else []
            return next((found for found in (find(row, tail) for row in rows) if found), None)

        def wallet(home):
            """The built-in account, asked for the way System does."""
            return home.app("/api/apps/system/wallet/managed", {"chain_namespace": "eip155:20"})

        def address(reply):
            return reply.json["accounts"][0]["address"]

        def private_file(home):
            """Save one private note in Library: a function that reads it, with Library opened again if asked."""
            profile = home.app("/api/apps/people/profile", {"display_name": "Owner"}, token=home.open_app("people"))
            assert profile.status == 200, f"the Profile was not saved: {profile}"
            token = home.open_app("library")
            folder = find(home.app("/api/provider/object/roots", {}, token=token).json, "/Documents")
            assert folder, "Library shows no Documents folder"
            note = {"uri": folder + "/private.txt"}
            text = base64.b64encode(NOTE).decode()
            saved = home.app("/api/provider/object/write", dict(note, data=text, mime="text/plain"), token=token)
            assert saved.status == 200 and saved.json.get("status") != "error", f"the note was not saved: {saved}"
            home.root = folder.removesuffix("/Documents")
            return lambda again=False: home.app("/api/provider/object/read", note,
                                                token=home.open_app("library") if again else token)

        def updated(home):
            """A Home that already has its two keys, as an update finds it."""
            with_old_keys(home)
            home.start()
            home.enrol(passphrase=False)
            home.ok("/api/apps/home/runtime/ensure", {})
            status = home.get("/api/auth/home/lock-status").json
            expect("an updated Home works before a passphrase", not status["locked"], str(status))
            read, account = private_file(home), address(wallet(home))
            expect("its file opens before a passphrase", note_in(read()) == NOTE)
            code, _, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
            expect("Home asks about the Recovery Kit first", code != 0 and "Recovery Kit" in err, said(err))
            expect("nothing changed until the answer", len(key_files(home)) == 2, str(key_files(home)))
            code, _, err = approved_command(home, "security", "wrap-keys", "--without-recovery-kit", stdin=PHRASE)
            expect("an updated Home sets its passphrase", code == 0, said(err))
            expect("no plain key file left in an updated Home", not key_files(home), str(key_files(home)))
            expect("the file of an updated Home refused while locked", read().status == 423)
            code, _, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("an updated Home unlocks", code == 0, said(err))
            again = wallet(home)
            expect("an updated Home keeps its account", again.status == 200 and address(again) == account, str(again))
            expect("an updated Home keeps its file", note_in(read(again=True)) == NOTE)
            recovered(home, read, account)

        def unfinished(home):
            """An update that Home has not accepted yet: no key moves, in the Home a person really runs."""
            with_old_keys(home)
            start_as_a_person(home)
            home.enrol(passphrase=False)
            records = home.data / "ElastOS/System/Auth/auth-state.json"
            if home.principal not in records.read_text():
                raise NoResult("another Home answered on port 8090 of this machine")
            home.ok("/api/apps/home/runtime/ensure", {})
            journal = home.data / "bin/.elastos.update-journal.json"
            journal.write_text("{}")
            journal.chmod(0o600)
            before = {path: path.read_bytes() for path in home.data.rglob("*") if path.name in KEY_FILES}
            code, _, err = approved_command(home, "security", "wrap-keys", "--without-recovery-kit", stdin=PHRASE)
            expect("no passphrase while an update is unfinished", code != 0 and "finishing an update" in err, said(err))
            expect("both old key files stay as they were", len(before) == 2 and all(
                path.is_file() and path.read_bytes() == key for path, key in before.items()), str(key_files(home)))
            journal.unlink()
            code, _, err = approved_command(home, "security", "wrap-keys", "--without-recovery-kit", stdin=PHRASE)
            expect("the passphrase after the update", code == 0 and not key_files(home), said(err))
            code, _, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("this Home unlocks", code == 0, said(err))
            home.stop()
            # The wrapped key file is lost, and an old key from a backup lies in its place.
            wrapped, old = home.data / "ElastOS/System/Auth/recovery-archive.key.enc", next(
                path for path in before if path.name == KEY_FILES[0])
            kept = wrapped.rename(home.folder / "kept.enc")
            old.write_bytes(before[old])
            old.chmod(0o600)
            try:
                home.start()
                refused = ""
            except AssertionError as error:
                refused = str(error)
            expect("Home does not start without its wrapped key", f"{wrapped.name} is missing" in refused, refused or "it started")
            home.stop()
            expect("no key was made in its place", not wrapped.exists() and old.read_bytes() == before[old])
            old.unlink()
            kept.rename(wrapped)
            home.start()
            expect("Home starts locked with the file back", home.get("/api/auth/home/lock-status").json["locked"])

        def terminal(home):
            """A terminal that is open in a page ends with the lock: its program and its stream."""
            home.start(env={"ELASTOS_HOME_CLI_TERMINAL_PROGRAM": "/bin/sh",
                            "ELASTOS_HOME_CLI_TERMINAL_ARGS_JSON": json.dumps(["-c", "echo ready; exec sleep 98765"])})
            home.enrol(passphrase=False)
            home.ok("/api/apps/home/runtime/ensure", {})
            code, _, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
            assert code == 0, f"no passphrase was set: {said(err)}"
            code, _, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            assert code == 0, f"Home did not unlock: {said(err)}"
            shell = home.ok("/api/apps/home/launch", {"target": "home-cli", "query": {"shell_mode": "root"}})
            token = re.search(r"home_token=([^&]+)", shell["route"]).group(1)
            sessions = "/api/apps/home-cli/terminal/sessions"
            opened = home.app(sessions, {"cols": 80, "rows": 24}, token=token)
            assert opened.status == 200, f"no terminal opened: {opened}"
            stream = Stream(home, opened.json["stream"]["events_url"], token, sealed=True)
            running = lambda: any("sleep 98765" in command for _, command in home.children())
            expect("an open terminal runs and streams", stream.open() and home.until(running, 30))
            code, _, err = approved_command(home, "security", "lock")
            assert code == 0, f"Home did not lock: {said(err)}"
            why = stream.after_the_lock(home)
            expect("the lock ends the terminal's stream", not why, why)
            expect("the lock ends the terminal's program", home.until(lambda: not running(), 30))
            again = home.app(sessions, {"cols": 80, "rows": 24}, token=token)
            expect("no new terminal while locked", again.status == 423, f"it answered {again.status}")

        def nobody_and_agents(home):
            """What does not go through Home's page: an app that a program beside Home started for nobody, an agent,
            and that program's own questions. After the lock none of them runs or gets an answer."""
            six = of_path_6()
            agents, folder = six["AGENTS"], home.data / "capsules" / six["SHARED"]
            six["install"](home).start()
            home.enrol(passphrase=False)
            home.ok("/api/apps/home/runtime/ensure", {})
            for command, more in (("wrap-keys", ("--without-recovery-kit",)), ("unlock", ())):
                code, _, err = approved_command(home, "security", command, *more, stdin=PHRASE)
                assert code == 0, f"`security {command}` did not work: {said(err)}"
            home.ok("/api/apps/home/runtime/ensure", {})
            system = home.open_app("system")
            proof = home.step_up("agents.enable", {"enabled": True}, app_token=system)
            answer = home.app(f"{agents}/enable", {"step_up_token": proof}, token=system)
            assert answer.status == 200, f"agents do not go on: {answer}"
            made = home.app(f"{agents}/create", {"display_name": "Scout", "agent_host": "agent-probe",
                                                 "request_id": "path-8"})
            assert made.status == 200, f"no agent was made: {made}"
            agent = made.json["agent_id"]
            answer = home.app(f"{agents}/activate", {"agent_id": agent, "active": True})
            assert answer.status == 200, f"the agent does not go on: {answer}"
            running = lambda: sum("elastos-component-worker" in command for _, command in home.children())
            started = six["start_agent"](home, agent)
            assert started.status == 200, f"the agent does not start: {started}"
            plans = home.data / "inspect-actions"
            six["approve_until"](home, lambda: next(iter(plans.glob("*.json")), None), "the agent's plan")
            expect("an agent runs before the lock", running() == 1, f"{running()} workers")
            shell, client = six["attached"](home), six["attached"](home, "client")
            start = lambda: shell("/api/capsules", "POST", {"path": str(folder)})
            status, answer = start()
            expect("a program beside Home starts an app for nobody", status == 200 and home.until(lambda: running() == 2),
                   f"{status} {answer}")
            wish = {"resource": "localhost://MyWebSite/path-8.txt", "action": "read", "reason": "path 8"}
            asked = client("/api/capability/request", "POST", wish)[1]["request_id"]
            six["runtime"](home, "/api/capability/grant", "POST", {"request_id": asked, "duration": "session"})
            held = client(f"/api/capability/request/{asked}")[1]["token"]
            questions = {
                "a new right": lambda: client("/api/capability/request", "POST", wish),
                "a right it was given": lambda: client(f"/api/capability/request/{asked}"),
                "a file": lambda: client("/api/localhost/MyWebSite/path-8.txt", X_Capability_Token=held),
                "content that was open": lambda: shell("/api/launch/none/content/a.md"),
                "an app made ready": lambda: shell("/api/capsules/prepare", "POST", {"paths": [str(folder)]})}
            for what, question in questions.items():
                expect(f"{what}: asked beside an open Home", question()[0] != 423)
            code, _, err = approved_command(home, "security", "lock")
            assert code == 0, f"Home did not lock: {said(err)}"
            expect("the lock ends the agent and the app of nobody", home.until(lambda: not running(), 60),
                   f"{running()} workers")
            for what, question in questions.items():
                expect(f"{what}: refused beside a locked Home", question()[0] == 423, f"it answered {question()}")
            status, answer = start()
            expect("no app starts for nobody while locked", status >= 400 and not running(), f"{status} {answer}")
            again = home.app(f"{agents}/launch", {"agent_id": agent})
            expect("no agent starts while locked", again.status == 423, f"it answered {again.status}")

        def recovered(home, read, account):
            """The owner lost every passkey: a saved Recovery Kit, a new passkey, then the same passphrase."""
            wanted = {"principal_id": home.principal, "localhost_root": home.root, "label": "Owner",
                      "download_password": None}
            system = home.open_app("system")
            approval = home.step_up("auth.full-recovery-bundle.export", wanted, app_token=system)
            kit = home.app("/api/auth/recovery/full-export", dict(
                wanted, schema="elastos.full-recovery-bundle.export.request/v1", step_up_token=approval), token=system)
            assert kit.status == 200, f"no Recovery Kit: it answered {kit.status}"
            expect("the file is right before the recovery", note_in(read(again=True)) == NOTE)
            code, _, err = approved_command(home, "security", "lock")
            assert code == 0, f"Home did not lock: {said(err)}"
            lost = home.passkey
            home.jar.clear()
            home.token = home.system_token = ""
            once = {"x-elastos-owner-recovery": recovery_code(home)}
            begin = home.ok("/api/auth/owner-recovery/begin", {}, headers=once)
            home.passkey = Passkey(home.folder / "passkey-replacement.pem")
            done = home.send("/api/auth/owner-recovery/complete", {
                "ceremony_id": begin["ceremony_id"], "bundle": kit.json,
                "response": home.passkey.create(begin["options"]["publicKey"], home.origin)}, headers=once)
            expect("a lost owner registers a new passkey on a locked Home", done.status == 200, f"it answered {done.status}")
            home.token, home.system_token = done.json["home_token"], done.json["system_token"]
            expect("recovery alone does not unlock Home", home.get("/api/apps/home/state").status == 423)
            code, _, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("the new passkey and the passphrase unlock Home", code == 0, said(err))
            restored = home.app("/api/auth/recovery/full-import", {
                "schema": "elastos.full-recovery-bundle.import.request/v1", "principal_id": done.json["principal_id"],
                "localhost_root": home.root, "bundle": kit.json, "reassign_to_current_principal": True})
            expect("the Recovery Kit restores the rest", restored.status == 200, f"it answered {restored.status}")
            # The import ends the first session of the new passkey, so Home's page goes on with the one it returns.
            home.token = restored.json.get("home_token") or home.token
            session = home.ok("/api/auth/sessions/refresh", {})
            home.token, home.system_token = session["home_token"], session["system_token"]
            note, again = read(again=True), wallet(home)
            expect("a recovered owner has the same file", note_in(note) == NOTE)
            expect("a recovered owner has the same account", again.status == 200 and address(again) == account)
            begin = home.ok("/api/auth/passkey/authenticate/begin", {})
            old = home.post("/api/auth/passkey/authenticate/complete", {
                "ceremony_id": begin["ceremony_id"], "response": lost.sign(begin["options"]["publicKey"], home.origin)})
            expect("the lost passkey signs in no more", old.status in (400, 401, 403, 404), f"it answered {old.status}")

        def journey(home):
            # Setting the passphrase leaves Home locked, so the owner unlocks it before the first app.
            state = home.get("/api/apps/home/state")
            expect("Home locked after wrapping", state.status == 423,
                   f"Home state answers {state.status}")
            code, out, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("the first unlock", code == 0 and not json.loads(out.splitlines()[-1])["locked"], said(err))
            read = private_file(home)
            expect("a private file opens", note_in(read()) == NOTE)
            expect("Wallet opens", wallet(home).status == 200)
            _, bundle = home.new_app()
            accepted, cid = home.install_app(bundle)
            assert accepted, f"the test app was refused: {cid}"
            # An app that ends by itself, so `elastos run` can show that it ran.
            short = home.folder / "asks-nothing/bundle"
            shutil.copytree(ROOT / "elastos/tests/fixtures/components/asks-nothing/bundle", short)
            accepted, short = home.install_app(short, "asks-nothing")
            assert accepted, f"the short test app was refused: {short}"
            app = home.launch(cid).json["id"]
            # The request Home's own page sends for a press, and the screen that a person then sees.
            screen = home.frame(app, "Presses: 0")
            pressed = home.post("/api/apps/home/press",
                                {"app": app, "action": "increment", "revision": screen["revision"]})
            screen = home.frame(app, "Presses: 1") if pressed.status == 204 else screen
            expect("a press changes the app's screen", pressed.status == 204, f"it answered {pressed.status}")
            # What a person has open: Home's page and Library both follow live updates.
            live = {"Home's page": Stream(home, "/api/apps/home/events/stream", home.token),
                    "Library": Stream(home, "/api/provider/object/events/stream", home.open_app("library"), sealed=True)}
            for name, stream in live.items():
                expect(f"live updates of {name} are open", stream.open())
            code, out, err = approved_command(home, "security", "lock")
            for name, stream in live.items():
                why = stream.after_the_lock(home)
                expect(f"the lock ends live updates of {name}", not why, why)
            expect("lock", code == 0 and json.loads(out.splitlines()[-1])["locked"], said(err))
            state = home.get("/api/apps/home/state")
            expect("protected data refused while locked", state.status == 423,
                   f"Home state answers {state.status}")
            for what, reply in (("Wallet", wallet(home)), ("a private file", read())):
                expect(f"{what} refused while locked", reply.status == 423, f"it answered {reply.status}")
            press = {"app": app, "action": "increment", "revision": screen["revision"]}
            for route in PRESSES:
                refused = home.post(route, press)
                expect(f"a press refused while locked ({route})", refused.status == 423, f"it answered {refused.status}")
            code, _, err = home.command("run", "--bundle", short)
            expect("elastos run refused while locked", code != 0 and "Home is locked" in err, said(err))
            code, out, err = approved_command(home, "security", "unlock", stdin=b"the wrong passphrase\n")
            expect("a wrong passphrase refused", code != 0)
            code, out, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("unlock", code == 0 and not json.loads(out.splitlines()[-1])["locked"], said(err))
            # Home answers again, so a refusal now means that the lock stopped this app.
            state = home.get("/api/apps/home/state")
            expect("Home state after the unlock", state.status == 200, f"Home state answers {state.status}")
            expect("a private file opens again", note_in(read(again=True)) == NOTE)
            expect("Wallet opens again", wallet(home).status == 200)
            for route in PRESSES:
                old = home.post(route, press)
                stopped = old.status == 409 and any(words in old.text for words in ("is not running", "has stopped"))
                expect(f"a running app stopped by the lock ({route})", stopped, f"it answered {old}")
            code, _, err = home.command("run", "--bundle", short)
            expect("elastos run runs an app after the unlock", code == 0, said(err))
            again = home.launch(cid)
            expect("the app starts again after the unlock", again.status == 200, f"it answered {again.status}")
            home.stop()
            code, _, err = home.command("run", "--bundle", short)
            expect("elastos run refused without a running Home", code != 0 and "has a passphrase" in err, said(err))
            home.start()
            state = home.get("/api/apps/home/state")
            expect("Home locked after a restart", state.status == 423, f"Home state answers {state.status}")
            keys = key_files(home)
            expect("no plain key file after the restart", not keys, ", ".join(keys))

        def setup_key(home):
            """The key that lets the first person take a new Home works once, and the page's cookie for it goes away."""
            home.start()
            home.passkey = Passkey(home.folder / "passkey-owner.pem")
            intent = {"purpose": "create", "public_name": "Owner"}
            begin = home.ok("/api/auth/passkey/register/begin", {"intent": intent})
            complete = {"ceremony_id": begin["ceremony_id"], "intent": intent,
                        "response": home.passkey.create(begin["options"]["publicKey"], home.origin)}
            claims = lambda: [cookie.name for cookie in home.jar if "owner-claim" in cookie.name and cookie.value]
            held = [(cookie.name, cookie.value) for cookie in home.jar if "owner-claim" in cookie.name and cookie.value]
            expect("a new Home gives its first page a setup key", bool(held), "no owner-claim cookie")
            done = home.ok("/api/auth/passkey/register/complete", complete)
            home.token, home.system_token, home.principal = done["home_token"], done["system_token"], done["principal_id"]
            expect("the page's setup key is gone after the owner's setup", not claims(), str(claims()))
            # Somebody kept the setup key from before: neither the same answer nor a new passkey gets in with it.
            kept = {"Cookie": "; ".join(f"{name}={value}" for name, value in held)}
            again = home.send("/api/auth/passkey/register/complete", complete, token="", headers=kept)
            expect("the setup key does not work twice", again.status >= 400, f"it answered {again.status}")
            mine, home.jar = home.jar, type(home.jar)()
            second = Passkey(home.folder / "passkey-second.pem")
            begin = home.send("/api/auth/passkey/register/begin", {"intent": intent}, token="", headers=kept)
            entered = begin.status == 200 and home.send("/api/auth/passkey/register/complete", {
                "ceremony_id": begin.json["ceremony_id"], "intent": intent,
                "response": second.create(begin.json["options"]["publicKey"], home.origin)}, token="", headers=kept)
            home.jar = mine
            expect("nobody else becomes a person here with the old setup key", not entered or entered.status >= 400,
                   f"it answered {entered and entered.status}")
            home.stop()

        for rule, holds in stream_rule().items():
            expect(rule, holds)
        home = case.home().install(with_library).start()
        home.enrol(passphrase=False)
        home.ok("/api/apps/home/runtime/ensure", {})
        before = key_files(home)
        code, out, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
        expect("wrap the keys with a passphrase", code == 0, said(err))
        plain = key_files(home)
        expect("no plain key file left after wrapping", not plain, f"{', '.join(plain)}; before: {', '.join(before)}")
        try:  # what was seen on disk counts whatever happens in the journey
            journey(home)
            updated(case.home("updated").install(with_library))
            terminal(case.home("terminal").install(with_terminal))
            unfinished(case.home("unfinished").install(complete_release))
            nobody_and_agents(case.home("beside"))
            setup_key(case.home("setup").install())
            page = case.home("page").install().start()
            used, words = on_the_page(page)
            expect("the owner sets, locks and unlocks on Home's own page, and signing out locks Home", used, words)
        except Exception as error:  # noqa: BLE001
            last = case.homes[-1]
            log = last.log.read_text(errors="replace").splitlines()[-6:] if getattr(last, "log", None) else []
            unsure.append(f"after '{good[-1]}': {type(error).__name__}: {one_line(error, 160)}; "
                          f"the log of Home '{last.folder.name}' ends: {one_line(' / '.join(log), 420)}")
        assert not bad, f"does not: {'; '.join(bad)}. " + (f"No answer: {unsure[0]}. " if unsure else "") + \
            f"Works: {'; '.join(good) or 'nothing'}"
        if unsure:
            raise NoResult(f"no answer: {unsure[0]}. Works so far: {'; '.join(good)}")
        proven("; ".join(good))
