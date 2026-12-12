"""Shape an isolated test release with the production signer.

The Rust test owns the Ed25519 key. For each signature this process writes the
32-byte digest to stdout and reads the 64-byte signature from stdin. No
external crypto tool is used.
"""
import importlib.util
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
if len(sys.argv) != 4:
    raise SystemExit("usage: release-closure-signer.py <signer> <data> <public-key-hex>")
spec = importlib.util.spec_from_file_location("release_signer", sys.argv[1])
signer = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = signer
spec.loader.exec_module(signer)
data = Path(sys.argv[2])
public = bytes.fromhex(sys.argv[3])
release = json.loads((data / "release-input.json").read_bytes())["payload"]
components = json.loads((data / "components.json").read_bytes())
did = signer.public_did(public)


def sign(domain, payload):
    digest = signer.signature_digest(domain, signer.json_bytes(payload))
    sys.stdout.buffer.write(digest)
    sys.stdout.buffer.flush()
    signature = sys.stdin.buffer.read(64)
    if len(signature) != 64:
        raise SystemExit("fixture signer closed before the signature")
    return signature


records = signer.capsule_record_payloads(components, did, release["version"])
envelope = signer.signed_release_bytes(release, records, did, sign)
(data / "signed-fixture-release.json").write_bytes(envelope)
head = {
    "schema": "elastos.release.head/v1",
    "version": release["version"],
    "channel": release["channel"],
    "latest_release_cid": signer.unixfs_metadata_cid(envelope),
    "release_sha256": signer.sha256(envelope),
}
(data / "signed-fixture-head.json").write_bytes(
    signer.envelope_bytes("elastos.release.head.v1", head, did, sign)
)
