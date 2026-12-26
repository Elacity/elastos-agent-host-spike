#!/usr/bin/env python3
"""Give the custody-host simulation the signed release a real install has.

A real custody host installs ElastOS from a publisher's signed release (the
stamped installer, then `elastos setup` from that trusted source), so its data
root holds the publisher's signed release head and release envelope plus a
`sources.json` that pins the publisher. Installed component starts, custody
provisioning included, verify that signed release before they run anything.

This harness builds its binaries from source instead, so it plays the
publisher itself: at image build time it makes a throwaway Ed25519 publisher
key, signs one release binding the exact `elastos` binary and
`components.json` this image ships, pins that publisher as the default
trusted source, and deletes the key. No private key reaches the image. It is
the "create your own trusted source" step the Runtime asks a source build for,
and it changes nothing in the Runtime's checks.

Usage (from the Dockerfile builder stage, after binaries are stripped and
components.json is stamped):

    sign-harness-release.py --data-root DIR --platform x86_64-linux --version 2.0.1

Needs python3 and the openssl CLI (Ed25519 with -rawin, OpenSSL >= 3.0).
"""

import argparse
import base64
import hashlib
import importlib.util
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
SOURCE_NAME = "custody-harness"
CHANNEL = "stable"
OPENSSL_FALLBACKS = ("/opt/homebrew/opt/openssl@3/bin/openssl",
                     "/usr/local/opt/openssl@3/bin/openssl")


def resolve_openssl():
    candidates = dict.fromkeys([shutil.which("openssl"), *OPENSSL_FALLBACKS])
    for path in candidates:
        if not path or not (os.path.isfile(path) and os.access(path, os.X_OK)):
            continue
        try:
            result = subprocess.run([path, "version"], capture_output=True, text=True,
                                    stdin=subprocess.DEVNULL, timeout=10, check=False)
        except (OSError, subprocess.SubprocessError):
            continue
        match = re.match(r"OpenSSL ([0-9]+)\.[0-9]+\.", result.stdout)
        if result.returncode == 0 and match and int(match.group(1)) >= 3:
            return path
    raise SystemExit("FAIL: OpenSSL >= 3.0 is required (checked openssl on PATH, "
                     "/opt/homebrew/opt/openssl@3/bin/openssl, "
                     "/usr/local/opt/openssl@3/bin/openssl)")


def canonical(value):
    # The Runtime verifies serde_json::to_string(payload): sorted keys, no spaces.
    return json.dumps(value, sort_keys=True, separators=(",", ":"),
                      ensure_ascii=False, allow_nan=False).encode("utf-8")


def raw_cid(data):
    """CIDv1, raw codec, sha2-256, base32 lower: what admit_descriptor accepts."""
    multihash = b"\x12\x20" + hashlib.sha256(data).digest()
    encoded = base64.b32encode(b"\x01\x55" + multihash).decode("ascii")
    return "b" + encoded.lower().rstrip("=")


def descriptor(data):
    return {"cid": raw_cid(data), "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}


def did_key(public_key):
    number, encoded = int.from_bytes(b"\xed\x01" + public_key, "big"), ""
    while number:
        number, digit = divmod(number, 58)
        encoded = BASE58[digit] + encoded
    return "did:key:z" + encoded


class Publisher:
    def __init__(self, workdir):
        self.openssl = resolve_openssl()
        self.key = workdir / "publisher.pem"
        self.workdir = workdir
        subprocess.run([self.openssl, "genpkey", "-algorithm", "ed25519", "-out", str(self.key)],
                       check=True, capture_output=True, stdin=subprocess.DEVNULL, timeout=20)
        der = subprocess.run([self.openssl, "pkey", "-in", str(self.key), "-pubout", "-outform", "DER"],
                             check=True, capture_output=True, stdin=subprocess.DEVNULL, timeout=20).stdout
        # SubjectPublicKeyInfo for Ed25519 ends with the 32-byte raw key.
        if len(der) != 44 or der[:12] != bytes.fromhex("302a300506032b6570032100"):
            raise SystemExit(f"FAIL: unexpected Ed25519 public key encoding ({len(der)} bytes)")
        self.did = did_key(der[-32:])

    def envelope_object(self, payload, domain):
        # crypto::domain_separated_sign: Ed25519 over SHA-256(domain || 0 || payload).
        message = self.workdir / "message.bin"
        message.write_bytes(hashlib.sha256(domain.encode("utf-8") + b"\0" + canonical(payload)).digest())
        signature = subprocess.run(
            [self.openssl, "pkeyutl", "-sign", "-rawin", "-inkey", str(self.key), "-in", str(message)],
            check=True, capture_output=True, stdin=subprocess.DEVNULL, timeout=20).stdout
        if len(signature) != 64:
            raise SystemExit("FAIL: openssl did not return a 64-byte Ed25519 signature")
        return {"payload": payload, "signature": signature.hex(), "signer_did": self.did}

    def envelope(self, payload, domain):
        return canonical(self.envelope_object(payload, domain)) + b"\n"


def write_private(path, data):
    fd, tmp = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as handle:
            os.fchmod(handle.fileno(), 0o600)
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp, path)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


def private_dirs(root, relative):
    path = root
    for part in relative.parts:
        path = path / part
        path.mkdir(mode=0o700, exist_ok=True)
        os.chmod(path, 0o700)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--data-root", required=True, type=Path)
    parser.add_argument("--platform", required=True,
                        help="the Runtime's release platform key, e.g. x86_64-linux or aarch64-linux")
    parser.add_argument("--version", required=True, help="the Runtime's semver version")
    parser.add_argument("--bundle-cid-bin", type=Path, help="built bundle CID helper")
    args = parser.parse_args()
    platforms = {"x86_64-linux": "linux-amd64", "aarch64-linux": "linux-arm64",
                 "x86_64-darwin": "darwin-amd64", "aarch64-darwin": "darwin-arm64"}
    if args.platform not in platforms:
        parser.error(f"unsupported release platform: {args.platform}")

    data_root = args.data_root.resolve()
    runtime = data_root / "bin" / "elastos"
    spec = importlib.util.spec_from_file_location(
        "harness_fixture_records", Path(__file__).resolve().parents[2] / "scripts/release-fixture-records.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)

    with ExitStack() as cleanup:
        helper = (fixture.stage_bundle_helper(args.bundle_cid_bin, cleanup=cleanup.callback)
                  if args.bundle_cid_bin else fixture.bundle_helper(cleanup=cleanup.callback))
        manifest = fixture.installed(data_root, platforms[args.platform], helper, write_manifest=False)
        installed = {path.name: path for path in (data_root / "bin").iterdir() if path.name != "elastos"}
        # A custody host has programs and no apps. An app for agents leaves this release whole, never only its mark: a row
        # without the mark would say that no agent may run as it.
        apps = {name for name, component in manifest["external"].items()
                if name not in installed and isinstance(component, dict) and "agent_app" in component}
        for name in apps:
            del manifest["external"][name]
        for profile in (manifest.get("profiles") or {}).values():
            profile["components"] = [name for name in profile["components"] if name not in apps]
        for name, component in manifest["external"].items():
            if not isinstance(component, dict):
                continue
            if name not in installed and isinstance(component.get("platforms"), dict):
                component["platforms"] = {}
            metadata = component.get("capsule_metadata")
            if isinstance(metadata, dict) and isinstance(metadata.get("platforms"), dict):
                metadata["platforms"] = {}
        signer = fixture.signer()
        for name, path in installed.items():
            component = manifest["external"].get(name, {})
            row = component.get("platforms", {}).get(platforms[args.platform], {})
            if not path.is_file() or row.get("extract_path") or not (
                    row.get("release_path") and row.get("cid") and row.get("bundle_cid")):
                raise ValueError(f"installed provider lacks a signed release row: {name}")
            if row["bundle_cid"] == row["cid"]:
                # Only the helper's explicit walk-budget result permits raw identity.
                walked = signer.walk_installed_folder(
                    helper, path.read_bytes(), row, f"bin/{name}", name, component, component, False)
                if walked is not signer.PAST_WALK_BUDGET:
                    raise ValueError(f"bundle CID helper failed for installed provider: {name}")
        workdir = cleanup.enter_context(tempfile.TemporaryDirectory(prefix="custody-harness-publisher-"))
        publisher = Publisher(Path(workdir))
        record_fields = fixture.release_fields(manifest, args.version, publisher.envelope_object)
        capsule_records = record_fields["capsule_records_v2"]
        recorded = {record["payload"]["name"] for record in capsule_records}
        if not capsule_records or recorded != installed.keys() or len(capsule_records) != len(installed):
            raise ValueError("installed providers require signed capsule records")
        components = (json.dumps(manifest, sort_keys=True) + "\n").encode("utf-8")
        release = publisher.envelope({
            "schema": "elastos.release/v1", "version": args.version, "channel": CHANNEL,
            **record_fields,
            "platforms": {args.platform: {"binary": descriptor(runtime.read_bytes()),
                                          "components": descriptor(components)}},
        }, "elastos.release.v1")
        head = publisher.envelope({
            "schema": "elastos.release.head/v1", "version": args.version, "channel": CHANNEL,
            "latest_release_cid": raw_cid(release),
            "release_sha256": hashlib.sha256(release).hexdigest(),
        }, "elastos.release.head.v1")
        did = publisher.did
    # The private key is gone with the temporary directory.

    # publisher_release_head_path / publisher_release_manifest_path
    publisher_root = private_dirs(data_root, Path("ElastOS/SystemServices/Publisher"))
    write_private(data_root / "components.json", components)
    write_private(publisher_root / "release.json", release)
    write_private(publisher_root / "release-head.json", head)
    write_private(data_root / "sources.json", json.dumps({
        "schema": "elastos.trusted-sources/v1",
        "default_source": SOURCE_NAME,
        "sources": [{
            "name": SOURCE_NAME, "publisher_dids": [did], "channel": CHANNEL,
            "install_path": str(runtime), "installed_version": args.version,
            "head_cid": raw_cid(head),
        }],
    }, indent=2).encode("utf-8") + b"\n")
    print(f"signed custody-harness release {args.version} for {args.platform} by {did}")


if __name__ == "__main__":
    main()
