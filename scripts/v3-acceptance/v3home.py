"""An installed v3 Home for one acceptance test: install, start, sign in as the owner, stop.

The test only does what a user or a developer can do: it runs the installed `elastos` command and
sends the HTTP requests that Home's own pages send. The passkey is a real P-256 key held by openssl.
Standard library only; macOS ships Python 3.9.
"""
import base64
import contextlib
import ctypes
import hashlib
import http.cookiejar
import importlib.util
import json
import os
import platform
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(os.environ.get("V3_TREE") or Path(__file__).resolve().parents[2])  # the tree under test
STATES = ("PASS", "FAIL", "NOT CONNECTED")
START_LIMIT = 300  # macOS checks every new program file at its first start
PAGES = ("home", "home-gui", "system", "inbox")


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def edit_manifest(folder, **changes):
    """Change capsule.json of a project or a built app. None removes a key."""
    path = folder / "capsule.json"
    path.chmod(0o644)
    manifest = dict(json.loads(path.read_text()), **changes)
    path.write_text(json.dumps({key: value for key, value in manifest.items() if value is not None}, indent=2) + "\n")


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def one_line(text, limit=240):
    text = " ".join(re.sub(r"\x1b\[[0-9;]*m", "", str(text)).split())
    return text if len(text) <= limit else text[:limit - 1] + "…"


def script(name):
    """Another script of this repository, as a module."""
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class NotConnected(Exception):
    """The feature is not in the installed program, or cannot be tested there yet."""


class Case:
    """Collects one result for each check of a path and prints the lines the runner reads."""

    def __init__(self, *checks):
        self.open, self.homes = list(checks), []

    def say(self, check, state, reason):
        if check in self.open:
            self.open.remove(check)
            print(f"RESULT\t{check}\t{state}\t{one_line(reason)}", flush=True)

    @contextlib.contextmanager
    def check(self, check):
        """One check. Reaching the end without saying PASS is a FAIL: silence never passes."""
        try:
            yield lambda reason: self.say(check, "PASS", reason)
            self.say(check, "FAIL", "the test ended without proving anything")
        except NotConnected as why:
            self.say(check, "NOT CONNECTED", why)
        except Exception as error:  # noqa: BLE001 - every failure must become a table row
            self.say(check, "FAIL", f"{type(error).__name__}: {error}" if not isinstance(error, AssertionError)
                     else error)

    def __enter__(self):
        return self

    def __exit__(self, kind, error, _trace):
        for home in self.homes:
            home.stop()
        for check in list(self.open):
            self.say(check, "FAIL", f"the test stopped before this check: {kind.__name__}: {error}" if kind
                     else "the test said nothing about this check")
        return kind is None or issubclass(kind, Exception)

    def home(self, name="home"):
        home = Home(Path(os.environ["V3_WORK"]) / name)
        self.homes.append(home)
        return home


def said(text):
    """What a command told the user: its Error line when it has one, without the log lines."""
    lines = [re.sub(r"\x1b\[[0-9;]*m", "", line).strip() for line in str(text).splitlines()]
    lines = [line for line in lines if line and not re.match(r"\d{4}-\d\d-\d\dT\S+ ", line)]
    errors = [n for n, line in enumerate(lines) if re.match(r"(?i)error", line)]
    return one_line(" ".join(lines[errors[-1]:] if errors else lines[-2:]))


class Reply:
    def __init__(self, status, body, headers):
        self.status, self.body, self.headers = status, body, headers

    @property
    def text(self):
        return self.body.decode("utf-8", "replace")

    @property
    def json(self):
        return json.loads(self.body)

    def __str__(self):
        return f"{self.status} {one_line(self.text, 160)}"


class Home:
    def __init__(self, folder):
        self.folder = folder
        self.data = folder / ("Library/Application Support/elastos" if sys.platform == "darwin"
                              else ".local/share/elastos")
        self.elastos = self.data / "bin/elastos"
        self.process = self.port = self.passkey = None
        self.token = self.system_token = ""
        self.jar = http.cookiejar.CookieJar()
        self.missing, self.approved, self.trusted = [], [], set()

    # -- install ----------------------------------------------------------------------------------
    @property
    def env(self):
        real = os.environ.get("V3_REAL_HOME", os.environ["HOME"])
        env = {key: os.environ[key] for key in ("PATH", "TMPDIR", "LANG", "USER", "LOGNAME") if key in os.environ}
        env.update(HOME=str(self.folder), ELASTOS_QUIET_RUNTIME_NOTICES="1",
                   CARGO_HOME=os.environ.get("CARGO_HOME", f"{real}/.cargo"),
                   RUSTUP_HOME=os.environ.get("RUSTUP_HOME", f"{real}/.rustup"),
                   RUSTUP_AUTO_INSTALL="0", CARGO_NET_OFFLINE=os.environ.get("CARGO_NET_OFFLINE", "false"))
        toolchain = re.search(r'channel\s*=\s*"([^"]+)"', (ROOT / "rust-toolchain.toml").read_text())
        if toolchain:
            env["RUSTUP_TOOLCHAIN"] = toolchain.group(1)
        if sys.platform != "darwin":
            env["XDG_DATA_HOME"] = str(self.data.parent)
        return env

    def install(self, edit=None):
        """Put the release files in a clean Home, with a manifest and a release a publisher signed.

        `edit(home)` may change the data folder after the copy and before the release is signed."""
        source = Path(os.environ["V3_BIN"])
        self.data.mkdir(parents=True)
        os.chmod(self.folder, 0o700)
        os.chmod(self.data, 0o700)
        (self.data / "bin").mkdir()
        manifest = self.lay_out(source)
        config = 'carrier_bind_addr = "127.0.0.1:0"\n'
        (self.data / "config.toml").write_text(config)
        for label in ("home", "identity", "chat"):  # Home's own managed Runtimes: a free port too
            child = self.data / "managed-runtimes" / label / "home" / self.data.relative_to(self.folder)
            child.mkdir(parents=True)
            (child / "config.toml").write_text(config)
        (self.data / "components.json").write_text(json.dumps(manifest, sort_keys=True) + "\n")
        if edit:
            edit(self)
        self.sign_release()
        return self

    @staticmethod
    def platform_key():
        return {"Linux-x86_64": "linux-amd64", "Linux-aarch64": "linux-arm64",
                "Darwin-arm64": "darwin-arm64"}[f"{platform.system()}-{platform.machine()}"]

    def lay_out(self, source):
        """The files components.json says a Home gets, from built binaries. What it leaves out of
        the manifest is not installed here either."""
        shipped = json.loads((ROOT / "components.json").read_text())
        key, kept = self.platform_key(), {}
        shutil.copy2(source / "elastos", self.elastos)
        for name, entry in shipped["external"].items():
            place = entry.get("install_path", "")
            if place != f"bin/{name}" or key not in entry.get("platforms", {}):
                continue
            if not (source / name).is_file():
                if entry.get("provider_runtime"):
                    self.missing.append(name)
                continue
            shutil.copy2(source / name, self.data / place)
            os.chmod(self.data / place, 0o755)
            entry["platforms"] = {key: dict(entry["platforms"][key], checksum="sha256:" + sha(source / name),
                                            size=(source / name).stat().st_size)}
            kept[name] = entry
            for card in (ROOT / "capsules" / name / "capsule.json", ROOT / "elastos/capsules" / name / "capsule.json"):
                if card.is_file() and entry.get("provider_runtime"):
                    (self.data / "capsules" / name).mkdir(parents=True)
                    shutil.copy2(card, self.data / "capsules" / name / "capsule.json")
        for name in PAGES:
            shutil.copytree(ROOT / "capsules" / name, self.data / "capsules" / name,
                            ignore=shutil.ignore_patterns("*.test.mjs", "node_modules", "target"))
            kept[name] = shipped["external"][name]
        return dict(shipped, external=kept, capsules={}, profiles={})

    def sign_release(self):
        """Sign these files as one release, with a publisher key made for this Home and then deleted."""
        helper = script("release-fixture-records").stage_bundle_helper(
            Path(os.environ["V3_BIN"]) / "bundle-cid", parent=self.folder)
        script("holder-canary-fixture").sign_install(
            self.folder, self.data, self.elastos, lambda _home: self.env, freeze_installed=True, bundle_cid_bin=helper)

    # -- commands ---------------------------------------------------------------------------------
    def command(self, *args, stdin=b"", timeout=120, cwd=None):
        """Run the installed `elastos`: (exit code, output, errors)."""
        done = subprocess.run([str(self.elastos), *map(str, args)], input=stdin, capture_output=True,
                              env=self.env, cwd=cwd or self.folder, timeout=timeout)
        return done.returncode, done.stdout.decode(errors="replace"), done.stderr.decode(errors="replace")

    def run(self, *args, **options):
        code, out, err = self.command(*args, **options)
        assert code == 0, f"`elastos {' '.join(map(str, args[:3]))}` failed: {said(err or out)}"
        return out

    def has_command(self, *words):
        """Whether the installed program knows this command at all."""
        _, out, _ = self.command(*words, "--help")
        return f"Usage: elastos {' '.join(words)}" in out

    # -- the running Home -------------------------------------------------------------------------
    @property
    def origin(self):
        return f"http://localhost:{self.port}"

    def start(self, *arguments, env=None):
        """Start Home and wait until it answers. Default: `elastos gateway`."""
        with contextlib.closing(socket.socket()) as probe:
            probe.bind(("127.0.0.1", 0))
            self.port = probe.getsockname()[1]
        self.log = self.folder / "home.log"
        arguments = arguments or ("gateway", "--addr", f"127.0.0.1:{self.port}")
        with self.log.open("ab") as log:
            self.process = subprocess.Popen([str(self.elastos), *map(str, arguments)], stdout=log, stderr=log,
                                            env=dict(self.env, **(env or {})), cwd=self.folder,
                                            start_new_session=True)
        deadline = time.monotonic() + START_LIMIT
        while time.monotonic() < deadline:
            assert self.process.poll() is None, f"Home stopped while starting: {self.last_log()}"
            with contextlib.suppress(OSError):
                if self.get("/healthz").status == 200:
                    return self
            time.sleep(0.2)
        raise AssertionError(f"Home did not answer in {START_LIMIT} s: {self.last_log()}")

    def last_log(self):
        lines = [line for line in self.log.read_text(errors="replace").splitlines() if line.strip()]
        return one_line(" / ".join(lines[-3:]))

    def children(self):
        """Every process this Home started: [(pid, command)]."""
        rows = {}
        for line in subprocess.check_output(["ps", "-axwwo", "pid=,ppid=,command="], text=True).splitlines():
            pid, parent, command = line.split(None, 2)
            rows[int(pid)] = (int(parent), command)
        found = [self.process.pid] if self.process else []
        for pid in found:
            found += [child for child, (parent, _) in rows.items() if parent == pid]
        mine = str(self.data)
        return [(pid, rows[pid][1]) for pid in rows if pid in found[1:] or
                (mine in rows[pid][1] and pid not in found[:1] and pid != os.getpid())]

    def helpers(self):
        """The native helpers that are running: {name: pid}. Home starts a checked copy of each."""
        names = {sha(path): path.name for path in (self.data / "bin").iterdir() if path.is_file()}
        found = {}
        for pid, command in self.children():
            program = re.match(r"(.*?/provider-copies/[^/]+/\S+|\S+)", command).group(1)
            if Path(program).is_file():
                name = names.get(sha(program), "")
                if name not in ("", "elastos", "shell"):
                    found[name] = pid
        return found

    def stop(self):
        if not self.process:
            return
        left = [pid for pid, _ in self.children()]
        for action, wait in ((signal.SIGTERM, 15), (signal.SIGKILL, 5)):
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.killpg(self.process.pid, action)
            with contextlib.suppress(subprocess.TimeoutExpired):
                self.process.wait(wait)
                break
        still = {pid for pid, _ in self.children()}
        for pid in still & set(left):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        self.process = None

    # -- HTTP as Home's page sends it -------------------------------------------------------------
    def send(self, path, body=None, token=None, page="/home/", headers=None):
        sent = {"Origin": self.origin, "Referer": self.origin + page, "Sec-Fetch-Site": "same-origin"}
        if token is None:
            token = self.token
        if token:
            sent["x-elastos-home-token"] = token
        if body is not None:
            sent["Content-Type"] = "application/json"
        sent.update(headers or {})
        sent = {name: value for name, value in sent.items() if value is not None}
        request = urllib.request.Request(self.origin + path, headers=sent,
                                         data=None if body is None else json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                             urllib.request.HTTPCookieProcessor(self.jar))
        try:
            answer = opener.open(request, timeout=60)
        except urllib.error.HTTPError as error:
            answer = error
        with answer:
            return Reply(answer.status, answer.read(), answer.headers)

    def get(self, path, **options):
        return self.send(path, **options)

    def post(self, path, body=None, **options):
        return self.send(path, {} if body is None else body, **options)

    def app(self, path, body=None, token=None, headers=None):
        """A request from an app's own page. Home shows apps in a sealed frame, which has no origin."""
        sealed = {"Origin": "null", "Referer": None, "Sec-Fetch-Site": "cross-site"}
        return self.send(path, body, token=token or self.system_token, headers=dict(sealed, **(headers or {})))

    def ok(self, path, body=None, **options):
        reply = self.send(path, body, **options)
        assert reply.status == 200, f"{path} answered {reply}"
        return reply.json

    # -- the owner and the passkey ----------------------------------------------------------------
    def enrol(self, name="Owner"):
        """Create this person's passkey and sign in. The first person on a Home is its owner."""
        self.passkey = Passkey(self.folder / f"passkey-{b64(os.urandom(6))}.pem")
        intent = {"purpose": "create", "public_name": name}
        begin = self.ok("/api/auth/passkey/register/begin", {"intent": intent})
        done = self.ok("/api/auth/passkey/register/complete", {
            "ceremony_id": begin["ceremony_id"], "intent": intent,
            "response": self.passkey.create(begin["options"]["publicKey"], self.origin)})
        self.token, self.system_token, self.principal = done["home_token"], done["system_token"], done["principal_id"]
        return done

    def step_up(self, operation, request, app_token=None):
        """The fresh passkey approval Home asks for before an important change."""
        begin = self.ok("/api/auth/passkey-step-up/begin", {
            "schema": "elastos.auth.passkey-step-up.begin.request/v1", "app_token": app_token or self.token,
            "operation": operation, "request": request})
        return self.ok("/api/auth/passkey-step-up/complete", {
            "schema": "elastos.auth.passkey-step-up.complete.request/v1", "ceremony_id": begin["ceremony_id"],
            "response": self.passkey.sign(begin["options"]["publicKey"], self.origin)})["step_up_token"]

    def approved_command(self, *args, stdin=b"", timeout=90):
        """Run a command that waits for the owner's passkey in Home, and give that approval."""
        process = subprocess.Popen([str(self.elastos), *map(str, args)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=self.env, cwd=self.folder)
        process.stdin.write(stdin)
        process.stdin.close()
        process.stdin = None
        deadline = time.monotonic() + timeout / 2
        while process.poll() is None and time.monotonic() < deadline:
            waiting = self.ok("/api/home/cli-mint/waiting", {
                "schema": "elastos.home.cli-mint.waiting/v1"})["requests"]
            if waiting:
                begin = self.ok("/api/home/cli-mint/begin", {
                    "schema": "elastos.home.cli-mint.begin/v1", "request_id": waiting[0]["request_id"]})
                self.ok("/api/home/cli-mint/approve", {
                    "schema": "elastos.home.cli-mint.approve/v1", "request_id": waiting[0]["request_id"],
                    "response": self.passkey.sign(begin["options"]["publicKey"], self.origin)})
                break
            time.sleep(0.2)
        try:
            out, err = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            process.kill()
            out, err = process.communicate()
        return process.returncode, out.decode(errors="replace"), err.decode(errors="replace")

    # -- apps -------------------------------------------------------------------------------------
    def new_app(self, name="notes-demo"):
        """`elastos capsule init` and `capsule build`: (project folder, bundle folder)."""
        self.run("capsule", "init", name)
        project = self.folder / name
        self.build_app(project)
        return project, project / "dist/bundle"

    def build_app(self, project, *options):
        return self.run("capsule", "build", project, *options, timeout=900)

    def sign(self, bundle):
        out = bundle.parent / "bundle.sig.json"
        with contextlib.suppress(FileNotFoundError):
            out.unlink()
        return json.loads(self.run("sign-bundle", bundle, "--out", out).splitlines()[-1]), out

    def trust_publisher(self, signed, name="notes-demo"):
        """The owner approves the publisher in Home with the passkey."""
        secret = b64(os.urandom(32))
        base = "/api/home/publisher-trust/"
        asked = self.ok(base + "request", {"requester_secret": secret, "did": signed["signer_did"], "app_name": name})
        waiting = {row["request_id"]: row for row in self.ok(base + "waiting", {})["requests"]}[asked["request_id"]]
        token = self.step_up("home.publisher-trust.approve", {
            "request_id": waiting["request_id"], "did": waiting["did"], "fingerprint": waiting["fingerprint"]})
        self.ok(base + "approve", {"request_id": waiting["request_id"], "step_up_token": token})
        self.trusted.add(signed["signer_did"])

    def stage(self, bundle, signature):
        """`elastos stage-bundle`: (accepted, cid or the refusal)."""
        code, out, err = self.command("stage-bundle", bundle, "--signature", signature)
        if code:
            return False, said(err or out)
        found = re.search(r"\b(baf[a-z2-7]{50,})\b", out)
        return True, found.group(1) if found else one_line(out)

    def install_app(self, bundle, name="notes-demo"):
        """Sign, approve the publisher, install: (accepted, cid or the refusal)."""
        out = bundle.parent / "bundle.sig.json"
        with contextlib.suppress(FileNotFoundError):
            out.unlink()
        code, said_out, err = self.command("sign-bundle", bundle, "--out", out)
        if code:
            return False, said(err or said_out)
        signed = json.loads(said_out)
        if signed["signer_did"] not in self.trusted:
            self.trust_publisher(signed, name)
        return self.stage(bundle, out)

    def launch(self, cid):
        return self.post("/api/apps/home/launch/resident", {"cid": cid})

    def frame(self, app, want=None, seconds=20):
        """The app's current screen, once `want` is in it."""
        deadline, seen = time.monotonic() + seconds, ""
        while time.monotonic() < deadline:
            reply = self.get(f"/api/apps/home/frame?app={app}")
            seen = str(reply)
            if reply.status == 200 and reply.json.get("nodes") and (want is None or want in reply.text):
                return reply.json
            time.sleep(0.2)
        raise AssertionError(f"the app never showed {want or 'a screen'}: {seen}")


    def settle(self, app, words, seconds=60):
        """Wait until the app's screen holds one of the words, approving what it asks the owner for."""
        deadline, seen, inbox = time.monotonic() + seconds, "", self.open_app("inbox")
        while time.monotonic() < deadline:
            asked = re.findall(r'"(capability-approve-request:[^"]+)"', self.app("/api/apps/inbox/summary", token=inbox).text)
            for action in asked[:1]:
                self.approved.append(str(self.app("/api/apps/inbox/actions", {"action_id": action}, token=inbox)))
            nodes = self.ok(f"/api/apps/home/frame?app={app}")["nodes"]
            seen = " ".join(span["text"] for node in nodes for span in node.get("spans", ()))
            if any(word in seen for word in words):
                return one_line(seen)
            time.sleep(0.3)
        raise AssertionError(f"the app never finished: {one_line(seen)}")

    def open_app(self, name):
        """Open one of Home's own apps the way its icon does: the app's launch token."""
        opened = self.ok("/api/apps/home/launch", {"target": name})
        return re.search(r"home_token=([^&]+)", opened["route"]).group(1)

    def press(self, app, action, revision):
        reply = self.post("/api/apps/home/frame/press", {"app": app, "action": action, "revision": revision})
        assert reply.status == 200, f"pressing {action} answered {reply}"
        return reply

    def allow_guests(self):
        """The owner lets visitors make an account here."""
        reply = self.app("/api/apps/system/access/guest-registration", {"enabled": True})
        assert reply.status == 200, f"the owner cannot let visitors in: {reply}"


class Passkey:
    """A software passkey: one P-256 key, user present and verified."""

    def __init__(self, path):
        self.path, self.id, self.count = path, os.urandom(32), 0
        subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(path)],
                       check=True, capture_output=True)
        os.chmod(path, 0o600)
        der = subprocess.run(["openssl", "ec", "-in", str(path), "-pubout", "-outform", "DER"],
                             check=True, capture_output=True).stdout
        self.x, self.y = der[-64:-32], der[-32:]

    @staticmethod
    def client(kind, challenge, origin):
        return json.dumps({"type": kind, "challenge": challenge, "origin": origin, "crossOrigin": False}).encode()

    def create(self, options, origin):
        client = self.client("webauthn.create", options["challenge"], origin)
        key = b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20" + self.x + b"\x22\x58\x20" + self.y
        data = (hashlib.sha256(options["rp"]["id"].encode()).digest() + b"\x45" + bytes(4) + bytes(16)
                + len(self.id).to_bytes(2, "big") + self.id + key)
        attestation = (b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x59" + len(data).to_bytes(2, "big") + data)
        return {"id": b64(self.id), "rawId": b64(self.id), "type": "public-key",
                "response": {"clientDataJson": b64(client), "attestationObject": b64(attestation)}}

    def sign(self, options, origin):
        self.count += 1
        client = self.client("webauthn.get", options["challenge"], origin)
        data = hashlib.sha256(options["rpId"].encode()).digest() + b"\x05" + self.count.to_bytes(4, "big")
        signature = subprocess.run(["openssl", "dgst", "-sha256", "-sign", str(self.path)], check=True,
                                   input=data + hashlib.sha256(client).digest(), capture_output=True).stdout
        return {"id": b64(self.id), "rawId": b64(self.id), "type": "public-key",
                "response": {"clientDataJson": b64(client), "authenticatorData": b64(data),
                             "signature": b64(signature), "userHandle": None}}


def confined(pid):
    """Whether the operating system confines this process: True, False, or None when it has gone."""
    if sys.platform == "darwin":
        library = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        library.sandbox_check.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
        answer = library.sandbox_check(pid, None, 0)
        return None if answer < 0 else answer == 1
    try:
        status = Path(f"/proc/{pid}/status").read_text()
    except OSError:
        return None
    return bool(re.search(r"^Seccomp:\s*2$", status, re.M)) and bool(re.search(r"^NoNewPrivs:\s*1$", status, re.M))
