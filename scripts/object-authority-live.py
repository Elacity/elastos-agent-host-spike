"""Run with the built elastos and object-provider executables, in that order."""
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

    requests = [init, read, admitted("metadata"), admitted("stored_unprotected"),
                dict(admitted("stored_unprotected"), uri="localhost://ElastOS/System/Auth"),
                dict(admitted("stored_unprotected"), _runtime_object_key=[0] * 33),
                dict(op="shutdown")]
    replies = run([helper], home, "".join(json.dumps(q) + "\n" for q in requests))
    ready, bare, meta, allowed, outside, oversized, stopped = map(json.loads, replies.splitlines())
    assert ready["status"] == stopped["status"] == "ok"
    assert allowed["status"] == "ok" and allowed["data"]["data"] == "aGVsbG8=", allowed
    assert bare["message"] == "object request requires a runtime authority envelope", bare
    assert meta["message"] == "metadata authority cannot access object content", meta
    assert outside["message"] == "library object URI is outside the active principal root", outside
    assert oversized["message"] == "protected object content is not available", oversized
    assert auth.read_bytes() == b"unavailable"
    print("Object provider read the admitted file and refused bare, metadata and System reads.")
