"""Path 8: lock, unlock and setup keys (SEC-NSU)."""
import base64
import hashlib
import http.client
import http.cookiejar
import json
import os
import pty
import re
import select
import shutil
import socket
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

import admin_limits
import people_app
import release_apps
import system_app
import terminal_view
import v3home
from app_workers import agents as workers_of_agents, lasting, workers
from on_disk import Disk, below, holds, made_of, windows
from v3home import LIMIT, ROOT, Case, NoResult, Outside, Passkey, one_line, said, script

PHRASE = b"a long home passphrase\n"
NEXT = b"another passphrase for it\n"
KEY_FILES = ("recovery-archive.key", "wallet-key.hex")
WRAPPED = ("recovery-archive.key.enc", "wallet-key.enc")
NOTE = b"only for the owner"  # what the private file holds from first to last
STREAM_LIMIT = 60  # seconds, by the clock: a stream that goes on sending signs of life does not move it
PRESSES = ("/api/apps/home/press", "/api/apps/home/frame/press")  # Home's page uses the first


def with_library(home):
    """Add People and Library to the release before it is signed: a Profile and a private file need them."""
    people_app.lay_out(home)
    release_apps.install(home, ("library",))  # Library as a release packs it


def library_home(home):
    home.install(with_library)
    people_app.record(home)
    return home


def with_old_keys(home):
    """Give this Home its two keys without a passphrase, as an update finds them. Returns the two keys themselves."""
    keys = os.urandom(32), os.urandom(32)
    for name, key in zip(KEY_FILES, (keys[0], (keys[1].hex() + "\n").encode())):
        folder = home.data / ("ElastOS/System/Auth" if name.endswith(".key") else "ElastOS/SystemServices/Wallet")
        for part in (home.data / "ElastOS", folder.parent, folder):
            part.mkdir(exist_ok=True)
            part.chmod(0o700)
        (folder / name).write_bytes(key)
        (folder / name).chmod(0o600)
    return keys


def fingerprints(home):
    """{wrapped key file: SHA-256 of the key in it}: Home writes that beside each key that it wraps."""
    return {str(path.relative_to(home.data)): json.loads(path.read_text())["key_fingerprint"]
            for path in below(home.data) if path.name in WRAPPED}


def engine_inputs():
    """The engine and the small model that path 14 uses, or None on a machine without them."""
    found = [Path(os.environ.get(variable) or Path(os.environ["V3_SAFE"]) / "inputs" / name) for variable, name in (
        ("V3_ENGINE_ARCHIVE", "llama-server.tar.gz"), ("V3_ENGINE_MODEL", "model.gguf"))]
    return found if all(path.is_file() for path in found) else None


def with_model(home):
    """A release with Assistant and one local model, as path 14 has it."""
    # Home refuses its AI helper when a socket in this test's temporary folder has more than 103 bytes in its name. Home's
    # answer to a prompt does not say so: a lab with long folder names lost this check that way.
    # Without TMPDIR, as on many a Linux, Home takes /tmp.
    socket = os.fsencode(os.environ.get("TMPDIR") or "/tmp") + b"/em-123456/63.sock"
    if len(socket) > 103:
        raise NoResult(f"this test lies in a folder that is {len(socket) - 103} bytes too long for the sockets of Home's AI helper")
    entry, _ = script("installed-engine-box").add_engine(home.data, *engine_inputs())
    # One thread and no graphics processor, so that an answer still grows when the lock comes.
    config = home.data / "providers/model-provider/config.json"
    slow = json.loads(config.read_text())
    slow["offers"][0]["adapter"]["settings"].update(threads=1, batch_threads=1, gpu_layers=0)
    config.write_text(json.dumps(slow, sort_keys=True, separators=(",", ":")))
    installed = json.loads((home.data / "components.json").read_text())
    installed["external"]["llama-server"] = entry
    (home.data / "components.json").write_text(json.dumps(installed, sort_keys=True) + "\n")
    release_apps.install(home, ("assistant",))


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
    if v3home.PERSON:  # every Home of this run is started so, and the result says it
        home.start()
        return
    home.port = 8090  # fixed for this start
    # The port is one for a whole machine, and a Mac also gets the ports of its Linux virtual machine.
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
            "schema": "elastos.home.cli-mint.waiting/v1", "shows_changes": True})["requests"]
        if waiting:
            begin = home.ok("/api/home/cli-mint/begin", {
                "schema": "elastos.home.cli-mint.begin/v1", "request_id": waiting[0]["request_id"],
                "shown": waiting[0].get("summary")})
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


def code_in_a_terminal(home, command, origin, name):
    """The one-use code that this command shows to the person at the computer, and only in a terminal."""
    screen, terminal = pty.openpty()
    process = subprocess.Popen([str(home.elastos), "identity", command, "--origin", origin,
                                "--rp-id", name], stdin=subprocess.DEVNULL, stdout=terminal,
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
    assert process.returncode == 0 and codes, f"`{command}` shows no code: {said(error.decode(errors='replace'))}"
    return codes[0].strip()


def typed_in_a_terminal(home, *args, types=()):
    """Run a command in a terminal and type a passphrase for each question it asks: (exit code, output, what it showed)."""
    screen, terminal = pty.openpty()
    process = subprocess.Popen([str(home.elastos), *map(str, args)], stdin=terminal, stdout=subprocess.PIPE,
                               stderr=terminal, env=home.env, cwd=home.folder, start_new_session=True)
    os.close(terminal)
    shown, left, end = b"", list(types), time.monotonic() + LIMIT
    while time.monotonic() < end:
        if select.select([screen], [], [], 0.2)[0]:
            try:
                part = os.read(screen, 4096)
            except OSError:  # Linux ends a closed terminal this way
                part = b""
            if not part:
                break
            shown += part
            if left and shown.rstrip().endswith((b"Home passphrase:", b"Passphrase of the other Home:")):
                os.write(screen, left.pop(0))
                shown += b"\n"
        elif process.poll() is not None:
            break
    if process.poll() is None and time.monotonic() >= end:
        process.kill()
    out, _ = process.communicate(timeout=LIMIT)
    os.close(screen)
    return process.returncode, out.decode(errors="replace"), shown.decode(errors="replace")


def of_path_6():
    """The agent, the app and the helpers of the test of path 6, without its journey."""
    text = Path(__file__).with_name("path-06-agents.py").read_text().split("\nwith Case(")[0]
    names = {"__name__": "path_6"}
    exec(compile(text, "path-06-agents.py", "exec"), names)
    return names


def on_the_page(home):
    """The same in a real browser, with clicks and typed text on Home's own page: what the owner does there."""
    real, node = os.environ.get("V3_REAL_HOME", os.path.expanduser("~")), v3home.browser_node()
    if not node:
        raise Outside("tool", "no node or no browser library here, so nobody used Home's own page")
    done = subprocess.run([node, str(ROOT / "scripts/home-keys-installed-browser.mjs"), home.origin,
                           PHRASE.decode().strip()], capture_output=True, text=True, timeout=LIMIT,
                          env=dict(os.environ, HOME=real))
    print(done.stderr, file=sys.stderr)  # for the private log: what the page showed and which answers it got
    if "BROWSER DID NOT START" in done.stderr:
        raise Outside("tool", f"the browser for tests did not start: {one_line(done.stderr)}")
    told = " ".join(line.strip() for line in (done.stderr or done.stdout).splitlines()[:8])
    return (done.returncode == 0 and done.stdout.startswith("sets the passphrase"),
            told.replace("AssertionError [ERR_ASSERTION]: ", "").replace("Expected values to be strictly equal: ", ""))


with Case("SEC-NSU") as case:
    with case.check("SEC-NSU") as proven:
        good, bad, unsure = [], [], []
        # Home's temporary files belong to what is searched, so they get a folder of this test.
        temporary = Path(os.environ["V3_WORK"]) / "tmp"
        temporary.mkdir(mode=0o700)
        os.environ["TMPDIR"] = str(temporary)

        def expect(name, truth, why=""):
            (good if truth else bad).append(name if truth else f"{name}{': ' + one_line(why, 400) if why else ''}")

        def key_files(home):
            """The key files on disk that need no passphrase: a direct look, no journey."""
            found = [path for path in below(home.data) if path.name in KEY_FILES and path.is_file()]
            return sorted(f"{path.name} ({len(path.read_bytes())} bytes)" for path in found)

        def nothing_readable(home, disk, when, keys=None):
            """No copy of Home's two keys, nor the passphrase, under any name and in any form. The keys of a new Home
            are never shown, so there every 32 bytes that were written are compared with the fingerprints."""
            marks = fingerprints(home)
            expect(f"both keys of Home are wrapped {when}", sorted(Path(name).name for name in marks) == sorted(WRAPPED),
                   str(sorted(marks)))
            if keys:
                expect(f"the wrapped files name the keys by their fingerprints {when}", set(marks.values()) == {
                    hashlib.sha256(key).hexdigest() for key in keys}, str(sorted(marks)))
            found = disk.find("keys", holds(*keys) if keys else windows(made_of(marks.values())))
            expect(f"no copy of a key under any name or in another form {when}", not found, str(found))
            found = disk.find("passphrase", holds(PHRASE.strip(), NEXT.strip()))
            expect(f"the passphrase is in no file {when}", not found, str(found))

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
            people_app.People(home).rename("Owner")
            token = home.open_app("library")
            folder = find(home.app("/api/provider/object/roots", {}, token=token).json, "/Documents")
            assert folder, "Library shows no Documents folder"
            note = {"uri": folder + "/private.txt"}
            text = base64.b64encode(NOTE).decode()
            saved = home.app("/api/provider/object/write", dict(note, data=text, mime="text/plain"), token=token)
            assert saved.status == 200 and saved.json.get("status") != "error", f"the note was not saved: {saved}"
            home.root = folder.removesuffix("/Documents")

            def read(again=False):
                nonlocal token  # the page that was opened last is the open one from then on
                if again:
                    token = home.open_app("library")
                return home.app("/api/provider/object/read", note, token=token)

            return read

        def unfinished_upload(home, uri):
            """Library sends the first part of a large file and no other. Returns where Home keeps it."""
            library = home.open_app("library")
            started = home.app("/api/provider/object/upload/start",
                               {"uri": uri, "mime": "text/plain", "size_bytes": 1 << 20}, token=library)
            assert started.status == 200, f"no upload could start: {started}"
            upload = started.json["data"]["upload_id"]
            request = urllib.request.Request(
                f"{home.origin}/api/provider/object/upload/{upload}/chunk", method="PUT", data=NOTE, headers={
                    "Origin": "null", "Sec-Fetch-Site": "cross-site", "x-elastos-home-token": library,
                    "content-type": "application/octet-stream", "x-elastos-upload-offset": "0"})
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60) as reply:
                assert reply.status == 200, f"Home did not take the first part: {reply.status}"
            return home.data / "Runtime/ObjectUploadSessions" / upload / "payload.bin"

        def other_secrets(home):
            """What else the lock covers, as 2.0.2 and 3.0 left it: a key for online AI, a maker's key and the disk of
            Browser with a sign-in to a website. Returns the three, and the maker's ID as Home tells it."""
            ai, maker = b"sk-or-v1-" + os.urandom(16).hex().encode(), os.urandom(32)
            cookie = b"session=" + os.urandom(24).hex().encode()
            beside = "browser-profiles" if sys.platform == "linux" else "."
            for name, content in (("providers/model-provider/secrets/model_hosted-" + "ab" * 16, ai),
                                  ("publisher/signing.key", maker.hex().encode()),
                                  (f"{beside}/Users/a-person/BrowserProfiles/default/profile.ext4",
                                   (bytes(1024) + cookie).ljust(1 << 20, b"\0"))):
                path = home.data / name
                for folder in reversed([part for part in path.parents if home.data in part.parents]):
                    folder.mkdir(exist_ok=True)
                    folder.chmod(0o700)
                path.write_bytes(content)
                path.chmod(0o600)
            return (ai, maker, cookie), home.run("keys", "publisher")

        def covered(home, disk, secrets, maker):
            """After an unlock none of them is readable, and the maker's commands go on while Home is open."""
            left = lambda: disk.find("other secrets", holds(*secrets))
            home.until(lambda: not left())
            expect("no sign-in to a website, no key for AI and no maker's key is readable", not left(), str(left()))
            told = home.get("/api/auth/home/lock-status").json
            expect("Home says that its lock covers everything", "not_covered" not in told, str(told))
            expect("the maker's key is the same", home.run("keys", "publisher").splitlines()[1:3] == maker.splitlines()[1:3])

        def sign_in(home):
            """The person who signed out comes back with their passkey."""
            home.jar, home.token = http.cookiejar.CookieJar(), ""
            begin = home.ok("/api/auth/passkey/authenticate/begin", {}, token="",
                            headers={"x-elastos-passkey-secret": os.urandom(32).hex()})
            done = home.ok("/api/auth/passkey/authenticate/complete", {
                "ceremony_id": begin["ceremony_id"],
                "response": home.passkey.sign(begin["options"]["publicKey"], home.origin)}, token="")
            home.token, home.system_token = done["home_token"], done["system_token"]

        def locked_too_early(home):
            """Lock Screen while Home still puts a disk of Browser under the lock: Home says so and goes on."""
            cookie, size = b"session=" + os.urandom(24).hex().encode(), 2 << 30
            place = home.data / ("browser-profiles" if sys.platform == "linux" else ".") / "Users/another-person"
            large = place / "BrowserProfiles/default/profile.ext4"
            leave = lambda: home.ok("/api/auth/sessions/sign-out", {"lock": True})
            leave()
            sign_in(home)
            large.parent.mkdir(mode=0o700, parents=True)
            with large.open("xb") as file:
                os.fchmod(file.fileno(), 0o600)
                file.truncate(size)
                file.seek(size - 4096)
                file.write(cookie)

            def end():
                with large.open("rb") as file:
                    file.seek(-4096, os.SEEK_END)
                    return cookie in file.read()

            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=PHRASE), lambda answer: answer[2])
            assert code == 0, f"Home did not unlock: {said(err)}"
            told = leave().get("lock_unfinished") or ""
            if not end():
                raise NoResult("the disk of 2 GB was under the lock before the test could lock Home")
            expect("a lock that comes too early says what can still be read", "your sign-ins to websites" in told, told)
            status = lambda: home.get("/api/auth/home/lock-status").json
            home.until(lambda: "lock_unfinished" not in status())
            expect("the locked Home puts the sign-ins to websites under the lock", not end() and status()["locked"], str(status()))
            shutil.rmtree(place)
            sign_in(home)
            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=PHRASE), lambda answer: answer[2])
            assert code == 0, f"Home did not unlock: {said(err)}"

        def by_itself(home, disk, secrets):
            """The owner of a server lets Home open after a restart, and takes it back."""
            def choose(phrase, yes):
                return patient(lambda: home.post("/api/auth/home/open-by-itself", {
                    "passphrase": phrase.decode().strip(), "step_up_token": yes}), lambda answer: answer.text)

            def restart():
                home.stop()
                home.start()
                now = home.get("/api/auth/home/lock-status").json
                sign_in(home)  # `elastos gateway` has another port now, and a sign-in belongs to its address
                return now

            yes = home.step_up("home.opens-by-itself.on", {})
            for what, reply, status in (("without the passkey", choose(PHRASE, ""), 428),
                                        ("with a wrong passphrase", choose(b"not the passphrase", yes), 401)):
                expect(f"no Home opens by itself {what}", reply.status == status, str(reply))
            expect("a restart needs the passphrase before the choice", restart()["locked"])
            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=PHRASE), lambda answer: answer[2])
            assert code == 0, f"Home did not unlock: {said(err)}"
            reply = choose(PHRASE, home.step_up("home.opens-by-itself.on", {}))
            expect("the owner lets Home open by itself", reply.status == 200 and reply.json["opens_by_itself"], str(reply))
            now = restart()
            expect("Home opens by itself after a restart", not now["locked"], str(now))
            half = home.data.with_name(home.data.name + "-opens-by-itself") / "key"
            expect("its key lies beside Home's folder, for the owner alone", half.stat().st_mode & 0o777 == 0o600)
            found = disk.find("other secrets", holds(*secrets))
            expect("nothing is readable for it", not found, str(found))
            code, _, err = home.command("keys", "publisher")
            expect("the maker's commands work in it", code == 0, said(err))
            for lock, what in ((False, "Sign Out leaves it open"), (True, "Lock Screen locks it")):
                home.ok("/api/auth/sessions/sign-out", {"lock": lock})
                now = home.get("/api/auth/home/lock-status").json
                expect(what, now["locked"] is lock, str(now))
                sign_in(home)
            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=PHRASE), lambda answer: answer[2])
            assert code == 0, f"Home did not unlock: {said(err)}"
            reply = home.post("/api/auth/home/stay-locked", {})
            expect("the owner takes it back", reply.status == 200 and not half.exists(), str(reply))
            now = restart()
            expect("Home waits for the passphrase again", now["locked"], str(now))
            code, _, err = home.command("keys", "publisher")
            expect("a locked Home gives the maker's key to no command", code != 0 and "Unlock Home" in err, said(err))
            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=PHRASE), lambda answer: answer[2])
            assert code == 0, f"Home did not unlock: {said(err)}"

        def makers_copy(home, maker):
            """A maker at the terminal while Home is stopped, and with a copy of the folder on another Home."""
            identity = maker.splitlines()[1:3]
            home.stop()
            code, out, shown = typed_in_a_terminal(home, "keys", "publisher", types=[b"not the passphrase\n"])
            expect("a wrong passphrase opens no maker's key", code != 0 and not out, said(shown))
            code, out, shown = typed_in_a_terminal(home, "keys", "publisher", types=[PHRASE])
            expect("the passphrase opens the maker's key while Home is stopped",
                   code == 0 and out.splitlines()[1:3] == identity, said(shown))
            expect("no passphrase stands on the terminal", PHRASE.decode().strip() not in shown)
            other = library_home(case.home("another"))
            other.start()
            other.enrol()
            copy = other.data / "publisher"
            shutil.copytree(home.data / "publisher", copy)
            sealed = (copy / "signing.key").read_bytes()
            code, _, err = other.command("keys", "publisher")
            expect("a copy from another Home is refused without its passphrase, and stays",
                   code != 0 and (copy / "signing.key").read_bytes() == sealed, said(err))
            code, out, shown = typed_in_a_terminal(other, "keys", "publisher", types=[PHRASE])
            expect("a copy of the maker's folder opens on another Home with the passphrase of its day",
                   code == 0 and out.splitlines()[1:3] == identity, said(shown))
            expect("it asks once: the key is under the lock of that Home now",
                   other.run("keys", "publisher").splitlines()[1:3] == identity)
            other.stop()
            home.start()
            sign_in(home)
            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=PHRASE), lambda answer: answer[2])
            assert code == 0, f"Home did not unlock: {said(err)}"

        def updated(home):
            """A Home that already has its two keys, as an update finds it."""
            disk = Disk(home.folder, temporary)
            disk.older()
            keys = with_old_keys(home)
            home.start()
            home.enrol(passphrase=False)
            home.ok("/api/apps/home/runtime/ensure", {})
            found = disk.find("keys", holds(*keys))
            expect("before the passphrase only the two old files hold the keys", sorted(
                Path(name).name for name in found) == sorted(KEY_FILES), str(found))
            status = home.get("/api/auth/home/lock-status").json
            expect("an updated Home works before a passphrase", not status["locked"], str(status))
            read, account = private_file(home), address(wallet(home))
            expect("its file opens before a passphrase", note_in(read()) == NOTE)
            code, _, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
            expect("Home asks about the Recovery Kit first", code != 0 and "Recovery Kit" in err, said(err))
            expect("nothing changed until the answer", len(key_files(home)) == 2, str(key_files(home)))
            secrets, maker = other_secrets(home)
            staged = home.data / "Runtime/ObjectUploadSessions"
            waiting = unfinished_upload(home, home.root + "/Documents/half-sent.txt")
            expect("no part of an upload is readable on the disk", waiting.is_file() and not any(
                NOTE in path.read_bytes() or b"half-sent" in path.read_bytes()
                for path in staged.rglob("*") if path.is_file()))
            code, _, err = approved_command(home, "security", "wrap-keys", "--without-recovery-kit", stdin=PHRASE)
            expect("an updated Home sets its passphrase", code == 0, said(err))
            expect("an unfinished upload ends with the lock", not any(staged.iterdir()), str(list(staged.iterdir())))
            expect("no plain key file left in an updated Home", not key_files(home), str(key_files(home)))
            nothing_readable(home, disk, "after an updated Home set its passphrase", keys)
            expect("the file of an updated Home refused while locked", read().status == 423)
            code, _, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("an updated Home unlocks", code == 0, said(err))
            again = wallet(home)
            expect("an updated Home keeps its account", again.status == 200 and address(again) == account, str(again))
            expect("an updated Home keeps its file", note_in(read(again=True)) == NOTE)
            covered(home, disk, secrets, maker)
            locked_too_early(home)
            by_itself(home, disk, secrets)
            makers_copy(home, maker)
            read(again=True)
            recovered(home, read, account)
            nothing_readable(home, disk, "after the owner recovered", keys)

        def unfinished(home):
            """An update that Home has not accepted yet: no key moves, in the Home a person really runs."""
            disk = Disk(home.folder, temporary)
            disk.older()
            keys = with_old_keys(home)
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
            nothing_readable(home, disk, "after a passphrase that an update held up", keys)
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
            """The Terminal view that is open in a page ends with the lock: its program and its screen."""
            terminal_view.record(home)
            home.start()
            home.enrol(passphrase=False)
            home.ok("/api/apps/home/runtime/ensure", {})
            code, _, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
            assert code == 0, f"no passphrase was set: {said(err)}"
            code, _, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            assert code == 0, f"Home did not unlock: {said(err)}"
            view = {"target": "home-cli", "query": {"shell_mode": "root"}}
            others = set(lasting(home))
            opened = home.ok("/api/apps/home/launch", view)
            screen = "/api/apps/home/frame?app=" + opened["capsule_id"]
            program = set(lasting(home)) - others
            running = lambda: program & set(workers(home))
            shown = home.frame(opened["capsule_id"], "Hello, Owner")
            expect("an open terminal runs and shows its screen", len(program) == 1 and running() and shown["nodes"])
            code, _, err = approved_command(home, "security", "lock")
            assert code == 0, f"Home did not lock: {said(err)}"
            after = home.get(screen)
            expect("the lock ends the terminal's screen", after.status != 200 or not after.json["nodes"], str(after))
            expect("the lock ends the terminal's program", home.until(lambda: not running(), 30))
            again = home.post("/api/apps/home/launch", view)
            expect("no new terminal while locked", again.status == 423, f"it answered {again.status}")

        def answering(home):
            """Assistant is writing an answer when the owner locks Home from its page. The answer ends with the lock,
            before Home says that it is locked, and Assistant's page reads why."""
            box = script("installed-engine-box")
            home.start()
            home.enrol()
            page = home.open_app("assistant")
            model = lambda operation, body: home.app(f"/api/provider/model/{operation}", body, token=page)
            request = lambda: f"model-v1:{int(time.time() * 1000)}:{os.urandom(8).hex()}"
            prompt = {"schema": "elastos.model.input.text/v1", "prompt": box.LONG_PROMPT, "max_output_tokens": 1024}
            create = lambda: model("runs_create", {"offer_id": box.OFFER, "operation": "text.generate",
                                                   "request_id": request(), "input": prompt})
            why = "none"
            for _ in range(8):  # a small model may end its answer before the lock comes; then the next one is watched
                asked = create()
                assert asked.status == 200 and asked.json["status"] == "ok", f"the prompt was refused: {asked}"
                run = asked.json["data"]["run_id"]
                state = lambda: box.answers(home.data).get(run, (True, 0))
                deadline = time.monotonic() + LIMIT
                while state() == (True, 0) and time.monotonic() < deadline:
                    time.sleep(0.01)
                before = state()
                if before == (True, 0):
                    raise NoResult(f"no answer began within {LIMIT} s")
                if not before[0]:
                    why = "it ended before the lock"
                    continue
                locked = home.post("/api/auth/home/lock")
                after = state()
                refused = create()
                time.sleep(3)
                later = state()
                closed = patient(lambda: opened(home), str)  # the rounds before may have used the tries of this minute
                assert not closed, closed
                told = model("runs_get", {"run_id": run, "request_id": request()})
                view = told.json["data"] if told.status == 200 else {}
                if view.get("status") != "completed":
                    break
                why = "it was complete before the lock reached it"
            else:
                raise NoResult(f"no answer was still growing when the lock came: {why}")
            expect("a lock while Assistant writes an answer", locked.status == 200 and locked.json["locked"], str(locked))
            expect("the answer has ended when Home says that it is locked", not after[0], f"{before}, then {after}")
            expect("the answer does not grow after the lock", later == after, f"{after}, then {later}")
            expect("no new answer while locked", refused.status == 423, f"it answered {refused.status}")
            expect("Assistant reads why the answer ended", view.get("status") == "cancelled" and
                   view["terminal"]["error"]["message"] == "This answer ended because Home was locked.", str(told))
            page = home.open_app("assistant")
            expect("Assistant gets answers again after the unlock", create().status == 200)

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
            running = lambda: len(workers(home))
            started = six["start_agent"](home, agent)
            assert started.status == 200, f"the agent does not start: {started}"
            plans = home.data / "inspect-actions"
            six["approve_until"](home, lambda: next(iter(plans.glob("*.json")), None), "the agent's plan")
            before = lasting(home)  # the agent's, and that of Inbox, where the owner answered it
            expect("an agent runs before the lock", len(workers_of_agents(home)) == 1, f"{len(before)} workers")
            shell, client = six["attached"](home), six["attached"](home, "client")
            start = lambda: shell("/api/capsules", "POST", {"path": str(folder)})
            status, answer = start()
            expect("a program beside Home starts an app for nobody",
                   status == 200 and len(lasting(home).keys() - before.keys()) == 1, f"{status} {answer}")
            secret = json.loads((home.data / "home-runtime-coords.json").read_text())["attach_secret"]
            status, answer = client("/api/auth/attach", "POST", {
                "secret": secret, "scope": "shell", "principal": home.principal})
            expect("a program beside Home cannot make itself the owner", status == 403, f"{status} {answer}")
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

        def opened(home):
            """What Home says when the passphrase does not open it now, or nothing."""
            try:
                return home.open_keys()
            except AssertionError as error:
                return error

        def patient(ask, told):
            """Home takes four tries with a passphrase in a minute, and says how long to wait."""
            for _ in range(3):
                answer = ask()
                wait = re.search(r"Too many Home unlock attempts\. Try again in (\d+) seconds", told(answer))
                if not wait:
                    break
                time.sleep(int(wait[1]) + 1)
            return answer

        def another_passphrase(home, read, account):
            """The owner changes the passphrase while Home is open. Nothing closes, and only the new one opens Home."""
            def change(old, new, yes):
                return patient(lambda: home.post("/api/auth/home/change-passphrase", {
                    "passphrase": old.decode().strip(), "new_passphrase": new.decode().strip(), "step_up_token": yes}),
                    lambda answer: answer.text)

            def files():
                return {path.name: path.read_bytes() for path in below(home.data) if path.suffix == ".enc"
                        and path.name.startswith(("recovery-archive.key", "wallet-key"))}

            kept, live = files(), Stream(home, "/api/apps/home/events/stream", home.token)
            expect("live updates are open before the change", live.open())
            yes = home.step_up("home.passphrase.change", {})
            for what, reply, status in (("without the passkey", change(PHRASE, NEXT, ""), 428),
                                        ("with a wrong passphrase", change(b"not the passphrase", NEXT, yes), 401)):
                expect(f"no other passphrase {what}", reply.status == status and files() == kept, str(reply))
            reply = change(PHRASE, NEXT, yes)
            expect("the owner changes the passphrase", reply.status == 200 and not reply.json.get("note")
                   and reply.json["locked"] is False, str(reply))
            now = files()
            expect("both key files are new and nothing lies beside them", set(now) == set(WRAPPED) and not any(
                now[name] == kept[name] for name in WRAPPED), str(sorted(now)))
            state = home.get("/api/apps/home/state")
            expect("Home stays open", state.status == 200 and not live.ended.wait(3), f"Home state answers {state.status}")
            expect("the open page still reads its file", note_in(read()) == NOTE)
            again = wallet(home)
            expect("the open page still has its account", again.status == 200 and address(again) == account)
            code, _, err = approved_command(home, "security", "lock")
            assert code == 0, f"Home did not lock: {said(err)}"
            for what, phrase, opens in (("the old passphrase opens Home no more", PHRASE, False),
                                        ("the new passphrase opens Home", NEXT, True)):
                code, _, err = patient(lambda phrase=phrase: approved_command(
                    home, "security", "unlock", stdin=phrase), lambda answer: answer[2])
                expect(what, (code == 0) == opens and "Too many" not in err, said(err))
            again = wallet(home)
            expect("the account is the same after the change", again.status == 200 and address(again) == account)
            expect("the file is the same after the change", note_in(read(again=True)) == NOTE)

        def recovered(home, read, account):
            """The owner lost every passkey: a Recovery Kit, saved before the passphrase changed, a new passkey, then the
            passphrase that Home has now."""
            wanted = {"principal_id": home.principal, "localhost_root": home.root, "label": "Owner",
                      "download_password": None}
            system = home.open_app("system")
            approval = home.step_up("auth.full-recovery-bundle.export", wanted, app_token=system)
            kit = home.app("/api/auth/recovery/full-export", dict(
                wanted, schema="elastos.full-recovery-bundle.export.request/v1", step_up_token=approval), token=system)
            assert kit.status == 200, f"no Recovery Kit: it answered {kit.status}"
            expect("the file is right before the recovery", note_in(read(again=True)) == NOTE)
            another_passphrase(home, read, account)
            code, _, err = approved_command(home, "security", "lock")
            assert code == 0, f"Home did not lock: {said(err)}"
            lost = home.passkey
            home.jar.clear()
            home.token = home.system_token = ""
            once = {"x-elastos-owner-recovery": code_in_a_terminal(
                home, "arm-owner-recovery", home.origin, "localhost")}
            begin = home.ok("/api/auth/owner-recovery/begin", {}, headers=once)
            home.passkey = Passkey(home.folder / "passkey-replacement.pem")
            done = home.send("/api/auth/owner-recovery/complete", {
                "ceremony_id": begin["ceremony_id"], "bundle": kit.json,
                "response": home.passkey.create(begin["options"]["publicKey"], home.origin)}, headers=once)
            expect("a lost owner registers a new passkey on a locked Home", done.status == 200, f"it answered {done.status}")
            home.token, home.system_token = done.json["home_token"], done.json["system_token"]
            expect("recovery alone does not unlock Home", home.get("/api/apps/home/state").status == 423)
            code, _, err = patient(lambda: approved_command(home, "security", "unlock", stdin=NEXT),
                                   lambda answer: answer[2])
            expect("the new passkey and the passphrase unlock Home", code == 0, said(err))
            restored = home.import_kit({
                "principal_id": done.json["principal_id"], "localhost_root": home.root,
                "bundle": kit.json, "reassign_to_current_principal": True})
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

        def journey(home, disk):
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
            nothing_readable(home, disk, "after a new Home was used, locked and started again")

        def after_the_others(name):
            """The next Home. The ones before are done, and a person's start has one port for a whole machine."""
            for earlier in case.homes:
                earlier.stop()
            return case.home(name)

        def setup_key(home, address=None):
            """The key that lets the first person take a new Home works once. It goes away in the page and on the disk, and
            nobody makes another. Home gives it to the first page on this computer. For a Home with a public address its
            operator makes it in a terminal, and types it into the page."""
            kind = "the operator's setup key" if address else "the setup key"
            disk = Disk(home.folder, temporary)
            disk.older()
            another = "identity", "arm-owner", "--origin", "https://home.example", "--rp-id", "home.example"
            code, _, err = home.command(*another)
            expect(f"{kind}: a new Home would make one in a terminal", code != 0 and "operator terminal" in err, said(err))
            if address:
                home.run("config", "set", "gateway_allowed_hosts", '["home.example"]')
            home.start()
            page = address or home.origin
            home.passkey = Passkey(home.folder / "passkey-owner.pem")
            intent = {"purpose": "create", "public_name": "Owner"}

            def ask(step, body, held):
                """What the page at this address sends, over the connection that a web server in front of Home has."""
                own = {"Host": "home.example", "Origin": page, "Referer": page + "/home/"} if address else {}
                reply = home.send(f"/api/auth/passkey/register/{step}", body, token="", headers={**own, **held})
                assert "admitted host" not in reply.text, f"Home did not look at the setup key at all: {reply}"
                return reply

            if address:
                key = code_in_a_terminal(home, "arm-owner", address, "home.example")
                kept = {"x-elastos-owner-enrollment": key}
                for what, wrong in (("no key", {}), ("a wrong key", {"x-elastos-owner-enrollment": os.urandom(32).hex()})):
                    refused = ask("begin", {"intent": intent}, wrong)
                    expect(f"{kind}: nobody begins with {what}", refused.status >= 400 and
                           refused.text == "owner enrollment unavailable", f"it answered {refused}")
                begin = ask("begin", {"intent": intent}, kept)
            else:
                begin = ask("begin", {"intent": intent}, {})
                held = [cookie for cookie in home.jar if "owner-claim" in cookie.name and cookie.value]
                assert len(held) == 1, f"a new Home gives its first page {len(held)} setup keys"
                key, kept = held[0].value, {"Cookie": f"{held[0].name}={held[0].value}"}
            assert begin.status == 200, f"nobody can take this new Home: {begin}"
            complete = {"ceremony_id": begin.json["ceremony_id"], "intent": intent,
                        "response": home.passkey.create(begin.json["options"]["publicKey"], page)}
            # Home keeps the SHA-256 of a setup key for as long as it is good, and never the key itself.
            mark, forms = holds(hashlib.sha256(key.encode()).digest()), holds(key.encode(), bytes.fromhex(key))
            expect(f"{kind}: the disk holds its mark while it is good", disk.find("mark before", mark))
            found = disk.find("setup key", forms)
            expect(f"{kind}: it is in no file", not found, str(found))
            done = ask("complete", complete, kept if address else {})
            assert done.status == 200, f"the first person did not become the owner: {done}"
            left = [cookie.name for cookie in home.jar if "owner-claim" in cookie.name and cookie.value]
            expect(f"{kind}: the page has lost it after the owner's setup", not left, str(left))
            found = disk.find("mark after", mark) + disk.find("setup key", forms)
            expect(f"{kind}: nothing of it is on the disk after the owner's setup", not found, str(found))
            code, _, err = home.command(*another)
            expect(f"{kind}: no second one on a Home with an owner", code != 0 and "already has an owner" in err, said(err))
            # Somebody kept it from before: neither the same answer nor a new passkey gets in with it.
            again = ask("complete", complete, kept)
            expect(f"{kind}: it does not work twice", again.status >= 400, f"it answered {again.status}")
            home.jar = type(home.jar)()
            second = Passkey(home.folder / "passkey-second.pem")
            begin = ask("begin", {"intent": intent}, kept)
            entered = begin.status == 200 and ask("complete", {
                "ceremony_id": begin.json["ceremony_id"], "intent": intent,
                "response": second.create(begin.json["options"]["publicKey"], page)}, kept)
            expect(f"{kind}: nobody else becomes a person here with it", not entered or entered.status >= 400,
                   f"it answered {entered and entered.status}")
            home.stop()

        for rule, right in stream_rule().items():
            expect(rule, right)
        home = library_home(case.home())
        disk = Disk(home.folder, temporary)
        disk.older()
        home.start()
        home.enrol(passphrase=False)
        home.ok("/api/apps/home/runtime/ensure", {})
        before = key_files(home)
        code, out, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
        expect("wrap the keys with a passphrase", code == 0, said(err))
        plain = key_files(home)
        expect("no plain key file left after wrapping", not plain, f"{', '.join(plain)}; before: {', '.join(before)}")
        try:  # what was seen on disk counts whatever happens in the journey
            nothing_readable(home, disk, "after a new Home set its passphrase")
            journey(home, disk)
            updated(library_home(after_the_others("updated")))
            terminal(after_the_others("terminal").install(terminal_view.lay_out))
            if engine_inputs():
                answering(after_the_others("answering").install(with_model))
            unfinished(after_the_others("unfinished").install(complete_release))
            nobody_and_agents(after_the_others("beside"))
            setup_key(after_the_others("setup").install())
            setup_key(after_the_others("operated").install(), "https://home.example")
            # System as a release carries it: without its program Home could only show its own page in its place.
            page = after_the_others("page").install(system_app.lay_out)
            system_app.record(page)
            disk = Disk(page.folder, temporary)
            disk.older()
            page.start()
            used, words = on_the_page(page)
            expect("the owner sets, locks, unlocks and changes the passphrase on Home's own page, and signing out locks "
                   "Home", used, words)
            nothing_readable(page, disk, "after all this on Home's own page")
        except Exception as error:  # noqa: BLE001
            last = case.homes[-1]
            words = last.last_log()
            unsure.append(f"after '{good[-1]}': {type(error).__name__}: {one_line(error, 160)}; "
                          f"the log of Home '{last.folder.name}' ends: {one_line(words, 420)}")
        assert not bad, f"does not: {'; '.join(bad)}. " + (f"No answer: {unsure[0]}. " if unsure else "") + \
            f"Works: {'; '.join(good) or 'nothing'}"
        if unsure:
            raise NoResult(f"no answer: {unsure[0]}. Works so far: {'; '.join(good)}")
        if not engine_inputs():  # said last, so that it hides nothing that went wrong
            raise Outside("tool", "the AI engine or its small model is not on this machine, so nobody saw the lock end an "
                                  "answer; set V3_ENGINE_ARCHIVE and V3_ENGINE_MODEL")
        proven("; ".join(good))

    with case.check("SEC-NSU/ADMIN") as proven:  # its second half, see HALVES in run.py
        case.stop_earlier()  # how these ended is told by the first half
        proven(admin_limits.prove(case))
