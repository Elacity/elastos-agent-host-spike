"""Direct pipe test with built elastos and object-provider, in that order.

Runtime creates the isolated DID. This test supplies the wire requests.
wrapped_home_uses_the_fenced_object_provider covers wrapping and confinement.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import signal
from subprocess import PIPE, Popen, TimeoutExpired
import sys
import tempfile


def run(args, home, payload=""):
    with Popen(args, env=dict(HOME=home, XDG_DATA_HOME=home), text=True,
               start_new_session=True, stdin=PIPE, stdout=PIPE) as child:
        try:
            out, _ = child.communicate(payload, timeout=30)
        except TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            raise
        assert child.returncode == 0, args
        return out


with tempfile.TemporaryDirectory() as folder:
    home = Path(folder)
    runtime, helper = sys.argv[1:]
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
