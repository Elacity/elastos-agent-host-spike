"""Run with built elastos, object-provider and optionally the built bundle-cid
(default sibling of elastos). Use a fresh signed Home and a separate raw pipe.
The gateway needs the default passphrase-unlock feature and Unix confinement.
"""
import base64
import hashlib
from http.client import HTTPConnection
from io import BytesIO
import json
import os
from pathlib import Path
import runpy
import shutil
import signal
from subprocess import DEVNULL, PIPE, Popen
import sys
import tempfile
import time
from urllib.parse import parse_qs, urlsplit


SCRIPTS = Path(__file__).resolve().parent
JOURNEY = runpy.run_path(str(SCRIPTS / "ci-installed-journeys.py"))
FIXTURE = runpy.run_path(str(SCRIPTS / "holder-canary-fixture.py"))


def environment(home):
    return dict(HOME=str(home), XDG_DATA_HOME=str(home), PATH=os.defpath,
                ELASTOS_QUIET_RUNTIME_NOTICES="1", PYTHONDONTWRITEBYTECODE="1")


def run(args, home, payload="", timeout=30):
    with tempfile.TemporaryFile() as output, Popen(
        args, cwd=home, env=environment(home), text=isinstance(payload, str),
        start_new_session=True, stdin=PIPE, stdout=output, stderr=DEVNULL,
    ) as child:
        try:
            child.communicate(payload, timeout=timeout)
        except BaseException:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGKILL)
            raise
        assert child.returncode == 0, f"{Path(args[0]).name} failed"
        output.seek(0)
        raw = bounded_reply(output)
        return raw.decode() if isinstance(payload, str) else raw


def direct_pipe(runtime, helper, home):
    profile = run([runtime, "identity", "show"], home)
    did = next(s.split()[1] for s in profile.splitlines() if s.startswith("DID:"))
    data = home / "objects"
    root = "localhost://Users/stored-root"
    (data / "Users/stored-root").mkdir(parents=True)
    (data / "Users/stored-root/note.txt").write_bytes(b"hello")
    auth = data / "ElastOS/System/Auth"
    auth.parent.mkdir(parents=True)
    auth.write_bytes(b"unavailable")
    principal = "person:local:ada"
    init = dict(op="init", config=dict(base_path=str(data), extra=dict(runtime_did=did)))
    read = dict(op="read", principal_id=principal, uri=root + "/note.txt")

    def admitted(mode):
        authority = dict(schema="elastos.object-authority/v1", version=1,
                         principal_id=principal, root=root, access=dict(mode=mode))
        return dict(read, _runtime_object_authority=authority)

    capsule = dict(schema="elastos.library.protected-content-capsule/v1",
                   mintId="mint:1", contentId="film:1", contentType="video/mp4")
    path = data / "Users/stored-root/film.ddrm"
    path.write_text(json.dumps(capsule))
    protected = admitted("protected")
    key = os.urandom(32)
    protected["_runtime_object_key"] = list(key)
    access = protected["_runtime_object_authority"]["access"]
    access["data_key_id"] = "pdek:" + hashlib.sha256(key).hexdigest()[:32]
    stat = dict(protected, op="stat", uri=root + "/film.ddrm")
    requests = [init, read, admitted("metadata"), admitted("stored_unprotected"),
                dict(admitted("stored_unprotected"), uri="localhost://ElastOS/System/Auth"),
                dict(admitted("stored_unprotected"), _runtime_object_key=[0] * 33),
                dict(admitted("stored_unprotected"), op="publish_progress"), stat,
                dict(stat, op="read"), dict(op="shutdown")]
    replies = run([helper], home, "".join(json.dumps(q) + "\n" for q in requests))
    (ready, bare, meta, allowed, outside, oversized, progress,
     item, reopened, stopped) = map(json.loads, replies.splitlines())
    assert ready["status"] == stopped["status"] == "ok"
    assert allowed["status"] == "ok" and allowed["data"]["data"] == "aGVsbG8=", allowed
    assert bare["message"] == "object request requires a runtime authority envelope", bare
    assert meta["message"] == "metadata authority cannot access object content", meta
    assert outside["message"] == "library object URI is outside the active principal root", outside
    assert oversized["message"] == "protected object content is not available", oversized
    assert progress["message"] == "library content operation requires Runtime content coordinator"
    assert item["data"]["object"]["metadata"]["protected_content"]["mint_id"] == "mint:1"
    assert json.loads(path.read_bytes())["data_key_id"] == access["data_key_id"]
    assert reopened["status"] == "ok"
    assert json.loads(base64.b64decode(reopened["data"]["data"], validate=True)) == capsule
    assert auth.read_bytes() == b"unavailable"
    print("Object provider migrated and reopened a protected capsule and deferred progress to Runtime.")
    print("Object provider read the admitted file and refused bare, metadata and System reads.")


def stage_home(home, runtime, helper, bundle):
    # This Home owns the disposable publisher, owner passkey and installation.
    # The enclosing TemporaryDirectory retires all three after gateway shutdown.
    JOURNEY["require_disk_space"](home, sum(p.stat().st_size for p in (runtime, helper, bundle))
                                  + 64 * 1024**2)
    base = home / "Library/Application Support" if sys.platform == "darwin" else home
    data = base / "elastos"
    (data / "bin").mkdir(parents=True)
    for name, source in (("elastos", runtime), ("object-provider", helper)):
        installed = data / "bin" / name
        shutil.copyfile(source, installed)
        installed.chmod(0o700)
        assert FIXTURE["sha"](installed) == FIXTURE["sha"](source)
    platform = FIXTURE["component_platform"]()
    external = {}
    for name in ("object-provider", "library"):
        source = SCRIPTS.parent / "capsules" / name
        folder = data / "capsules" / name
        folder.mkdir(parents=True)
        shutil.copyfile(source / "capsule.json", folder / "capsule.json")
        manifest = json.loads((folder / "capsule.json").read_bytes())
        info = {}
        entry = dict(version=manifest["version"], install_path=f"capsules/{name}",
                     platforms={platform: info})
        if name == "library":
            shutil.copytree(source / "browser", folder / "browser")
        else:
            shutil.copytree(source / "icons", folder / "icons")
            entry["install_path"] = "bin/object-provider"
            installed = data / entry["install_path"]
            entry["provider_runtime"] = dict(role="provider", substrate="native",
                                             runtime_abi="elastos.provider-stdio/v1",
                                             execution="native-provider", provides=manifest["provides"])
            info.update(checksum="sha256:" + FIXTURE["sha"](installed), size=installed.stat().st_size,
                        install_path=entry["install_path"], strategy="local-copy")
        external[name] = entry
    catalogue = dict(schema="elastos.components/v1", external=external, capsules={},
                     profiles={"home": {"components": list(external)}})
    (data / "components.json").write_text(json.dumps(catalogue))
    staged = home / "bundle-cid"
    shutil.copyfile(bundle, staged)
    staged.chmod(0o500)
    # The fixture bounds each signing or bundle command at 60s. Bound the
    # complete signing group at 180s and always supply the prebuilt helper.
    run([sys.executable, "-B", SCRIPTS / "holder-canary-fixture.py", "sign-install",
         home, data, data / "bin/elastos", "--bundle-cid-bin", staged], home, timeout=180)
    return data


def b64(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


class Owner:
    """One local software passkey, following the gateway's CLI mint tests."""

    def __init__(self, home, port):
        self.home = home
        self.port = port
        self.origin = f"http://localhost:{port}"
        self.key = home / "fixture.pem"
        self.user_id = os.urandom(20)
        self.rp_hash = hashlib.sha256(b"localhost").digest()
        self.headers = {"Origin": self.origin, "Referer": self.origin + "/home/",
                        "Sec-Fetch-Site": "same-origin"}
        run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout",
             "-out", self.key], home)
        der = run(["openssl", "ec", "-in", self.key, "-pubout", "-outform", "DER"], home, b"")
        point = der[-65:]
        assert point[0] == 4
        # ES256 COSE key and fmt:none attestation, as in owner_attestation_for_test.
        cose = bytes.fromhex("a5010203262001215820") + point[1:33] + b"\x22\x58\x20" + point[33:]
        auth = self.rp_hash + b"\x45" + bytes(20) + len(self.user_id).to_bytes(2, "big") + self.user_id + cose
        attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58" + bytes([len(auth)]) + auth
        intent = dict(purpose="create", public_name="Library Tester")
        path = "/api/auth/passkey/register/"
        begin = self.post(path + "begin", dict(intent=intent))
        client = self.client_data(begin, "create")
        response = self.credential(client, attestationObject=b64(attestation))
        signed = self.post(path + "complete", dict(intent=intent, ceremony_id=begin["ceremony_id"],
                                                   response=response))
        self.headers.pop("Cookie")
        self.headers["x-elastos-home-token"] = signed["home_token"]
        self.principal = signed["principal_id"]

    def post(self, path, body, library_token=None):
        headers = self.headers.copy() if library_token is None else {
            "Origin": "null", "x-elastos-home-token": library_token}
        headers.update({"Host": f"localhost:{self.port}", "Content-Type": "application/json"})
        connection = HTTPConnection("127.0.0.1", self.port, timeout=15)
        try:
            connection.request("POST", path, json.dumps(body), headers)
            response = connection.getresponse()
            assert response.status == 200, f"{path} returned HTTP {response.status}"
            if path == "/api/auth/passkey/register/begin":
                self.headers["Cookie"] = response.getheader("Set-Cookie").split(";", 1)[0]
            return json.loads(bounded_reply(response))
        finally:
            connection.close()

    def client_data(self, begin, action):
        return json.dumps(dict(type="webauthn." + action, origin=self.origin, crossOrigin=False,
                               challenge=begin["options"]["publicKey"]["challenge"])).encode()

    def credential(self, client, **fields):
        return dict(id=b64(self.user_id), rawId=b64(self.user_id), type="public-key",
                    response=dict(clientDataJson=b64(client), **fields))

    def mint(self, action, **body):
        return self.post("/api/home/cli-mint/" + action,
                         dict(schema=f"elastos.home.cli-mint.{action}/v1", **body))

    def wrap(self, binary, phrase):
        # A single pending request must match the running terminal. The CLI's
        # gateway calls take at most 30s each. Allow 60s for the final result.
        with tempfile.TemporaryFile() as notice, tempfile.TemporaryFile() as output, Popen(
            [binary, "security", "wrap-keys"], env=environment(self.home), cwd=self.home,
            start_new_session=True, stdin=PIPE, stdout=output, stderr=notice,
        ) as cli:
            try:
                def prompt():
                    return os.pread(notice.fileno(), 4096, 0)

                wait_for(lambda: b" in Home\n" in prompt(), cli, "CLI approval")
                pending, = self.mint("waiting")["requests"]
                request_id = pending["request_id"]
                code = (request_id[:4] + "-" + request_id[4:8]).upper()
                assert f"Approve terminal request {code} in Home".encode() in prompt()
                client = self.client_data(self.mint("begin", request_id=request_id), "get")
                auth = self.rp_hash + b"\x05\0\0\0\x01"
                signature = run(["openssl", "dgst", "-sha256", "-sign", self.key],
                                self.home, auth + hashlib.sha256(client).digest())
                response = self.credential(client, authenticatorData=b64(auth),
                                           signature=b64(signature), userHandle=None)
                approved = self.mint("approve", request_id=request_id, response=response)
                assert approved["status"] == "approved"
                cli.communicate((phrase + "\n").encode(), timeout=60)
                assert cli.returncode == 0, "security wrap-keys failed"
                output.seek(0)
                return json.loads(bounded_reply(output))
            finally:
                if cli.poll() is None:
                    os.killpg(cli.pid, signal.SIGKILL)


def bounded_reply(response):
    raw = response.read(1024 * 1024 + 1)
    if len(raw) > 1024 * 1024:
        raise ValueError("Fixture reply exceeds 1 MiB")
    return raw


def wait_for(ready, child, label, sleep=time.sleep):
    # Twelve observations over 31.3s, well inside the CLI request's 120s lifetime.
    for attempt in range(12):
        if attempt:
            sleep(min(0.1 * 2**(attempt - 1), 5))
        if child.poll() is not None:
            raise RuntimeError(f"{label} process exited before it was ready")
        if ready():
            return
    raise RuntimeError(f"{label} still unavailable after 12 checks")


def fixture_limits():
    size = 1024 * 1024
    assert len(bounded_reply(BytesIO(bytes(size)))) == size
    try:
        bounded_reply(BytesIO(bytes(size + 1)))
    except ValueError as error:
        assert str(error) == "Fixture reply exceeds 1 MiB"
    else:
        raise AssertionError("Oversized fixture reply accepted")

    class Pending:
        def poll(self):
            return None

    for count in (12, 13):
        attempts = iter(range(1, count + 1))
        try:
            wait_for(lambda: next(attempts) == count, Pending(), "Fixture", lambda _: None)
        except RuntimeError as error:
            assert count == 13 and str(error) == "Fixture still unavailable after 12 checks"
            assert next(attempts) == 13
        else:
            assert count == 12


def gateway_protected_library_round_trip(home, data):
    binary = data / "bin/elastos"
    coords = data / "gateway-runtime-coords.json"
    with Popen([binary, "gateway", "--addr", "127.0.0.1:0"], cwd=home, env=environment(home),
               stdin=DEVNULL, stdout=DEVNULL, stderr=DEVNULL, start_new_session=True) as child:
        try:
            wait_for(coords.is_file, child, "Gateway")
            identity = json.loads(JOURNEY["bounded_text"](coords))
            assert identity["pid"] == child.pid
            url = urlsplit(identity["home_url"])
            assert url.hostname == "127.0.0.1" and url.port
            owner = Owner(home, url.port)
            launch = owner.post("/api/apps/home/launch", {"target": "library"})
            token, = parse_qs(urlsplit(launch["route"]).fragment)["home_token"]

            def library(op, **body):
                return owner.post("/api/provider/object/" + op, body, token)

            roots = library("roots")
            if roots.get("message") == "object request requires a runtime authority envelope":
                raise AssertionError("Gateway sent Library roots without Runtime authority")
            assert roots["status"] == "ok", "Gateway could not list Library roots"
            # Provider init refuses an unfenced launch if it can open this key.
            assert (data / "identity/device.key").is_file()
            root, = [r["uri"] for r in roots["data"]["roots"] if r["id"] == "home"]
            assert root.startswith("localhost://Users/")
            uri = root + "/Notes 1.txt"
            path = data / uri.removeprefix("localhost://")
            plain = data / "ElastOS/System/Auth/recovery-archive.key"
            phrase = b64(os.urandom(24))
            with plain.open("rb") as original:
                status = owner.wrap(binary, phrase)
                assert status == dict(locked=True, kek_backend="passphrase-argon2id",
                                      legacy_plaintext_keys_present=False)
                assert not plain.exists() and plain.with_suffix(".key.enc").is_file()
                assert original.read(33) == bytes(32)
            content = base64.b64encode("Library: 🌱".encode()).decode()
            refused = library("write", uri=uri, data=content)
            assert refused == dict(status="error", code="object_authority_refused", message="home_locked")
            assert not path.exists()
            unlocked = owner.post("/api/auth/home/unlock", dict(passphrase=phrase))
            assert unlocked["locked"] is False
            assert library("write", uri=uri, data=content)["status"] == "ok"
            sealed = json.loads(JOURNEY["bounded_text"](path))
            assert sealed["schema"] == "elastos.principal-root.object/v1"
            assert sealed["principal_id"] == owner.principal and sealed["object_uri"] == uri
            assert sealed["data_key_id"].startswith("pdek:") and sealed["ciphertext"]
            read = library("read", uri=uri)
            assert read["status"] == "ok" and read["data"]["data"] == content
            assert owner.post("/api/auth/home/lock", {})["locked"] is True
            assert library("read", uri=uri) == refused
            assert not plain.exists()
        finally:
            try:
                cleanup = JOURNEY["cleanup_runtime"](child, data)
                assert cleanup["status"] == "passed", "Gateway children remain"
            finally:
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGKILL)
    print("PASS gateway_protected_library_round_trip")


def terminate(signum, _frame):
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run the live proof with assertions enabled")
    fixture_limits()
    signal.signal(signal.SIGTERM, terminate)
    os.umask(0o077)
    runtime, helper, *extra = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
    bundle, = extra or [runtime.with_name("bundle-cid")]
    with tempfile.TemporaryDirectory() as folder:
        direct_pipe(runtime, helper, Path(folder).resolve())
    with tempfile.TemporaryDirectory(prefix=".object-proof-", dir=Path.home()) as folder:
        home = Path(folder).resolve()
        gateway_protected_library_round_trip(home, stage_home(home, runtime, helper, bundle))
