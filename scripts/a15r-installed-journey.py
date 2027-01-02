#!/usr/bin/env python3
"""Stage one disposable signed Home.

One 32-byte key signs the Agent Host capsule and the release envelope, then
the key is unlinked. holder-canary-fixture.py deletes its key before a caller
could sign the capsule, so this script does not call it.
"""

import argparse
import base64
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from urllib.parse import urlsplit
from pathlib import Path


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def raw_cid(digest):
    return "b" + base64.b32encode(b"\x01\x55\x12\x20" + digest).decode().lower().rstrip("=")


def descriptor(path):
    digest = bytes.fromhex(sha256(path))
    return {"cid": raw_cid(digest), "sha256": digest.hex(), "size": path.stat().st_size}


def release_platform():
    names = {
        ("Linux", "x86_64"): "x86_64-linux",
        ("Linux", "aarch64"): "aarch64-linux",
        ("Linux", "arm64"): "aarch64-linux",
        ("Darwin", "x86_64"): "x86_64-darwin",
        ("Darwin", "arm64"): "aarch64-darwin",
    }
    return names[(platform.system(), platform.machine())]


def component_platform():
    return {
        "x86_64-linux": "linux-amd64",
        "aarch64-linux": "linux-arm64",
        "x86_64-darwin": "darwin-amd64",
        "aarch64-darwin": "darwin-arm64",
    }[release_platform()]


def canonical(payload):
    return json.dumps(
        payload, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False
    ).encode()


def run(cmd, env, cwd, data=None):
    reply = subprocess.run(
        cmd, input=data, capture_output=True, env=env, cwd=cwd, timeout=60
    )
    if reply.returncode != 0:
        raise SystemExit(reply.stderr.decode(errors="replace").strip() or "elastos command failed")
    return reply.stdout


def parse_json(stdout):
    for line in reversed(stdout.decode().splitlines()):
        text = line.strip()
        if text.startswith("{"):
            return json.loads(text)
    raise SystemExit("elastos returned no JSON")


def sign_payload(runtime, key, payload, domain, env, home):
    signature = parse_json(run(
        [str(runtime), "sign-payload", "--domain", domain, "--key", str(key)],
        env, home, canonical(payload),
    ))
    return {
        "payload": payload,
        "signature": signature["signature"],
        "signer_did": signature["signer_did"],
    }


def chmod(path, mode):
    path.chmod(mode)


def home_env(home):
    # The Home process gets this allowlist. Inherited ELASTOS_* is not copied.
    env = {}
    for key in ("PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "USER", "LOGNAME"):
        value = os.environ.get(key)
        if value:
            env[key] = value
    env["HOME"] = str(home)
    env["ELASTOS_QUIET_RUNTIME_NOTICES"] = "1"
    return env


def write_bytes(path, payload, mode):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload)
    chmod(path, mode)


def stage(args):
    model_url = args.model_url or os.environ.get("ELASTOS_A4R_MODEL_URL")
    if args.model_provider:
        url = urlsplit(model_url or "")
        if (url.scheme != "http" or url.hostname != "127.0.0.1" or not url.port
                or url.path != "/v1/chat/completions" or url.username or url.password
                or url.query or url.fragment):
            raise SystemExit("--model-provider requires a loopback ELASTOS_A4R_MODEL_URL ending /v1/chat/completions")
    elif model_url:
        raise SystemExit("model URL requires --model-provider")
    home = args.home.resolve()
    data = args.data.resolve()
    built = args.runtime.resolve()
    provider = args.provider.resolve()
    did = args.did.resolve()
    worker_bin = args.worker.resolve()
    wasm_src = args.wasm.resolve()
    manifest_src = args.manifest.resolve()
    home.mkdir(parents=True, exist_ok=True)
    data.mkdir(parents=True, exist_ok=True)
    os.umask(0o022)
    # The principal-root parent must have no group or other bits. 0755 is
    # refused when the owner creates the first passkey.
    chmod(data, 0o700)

    runtime = data / "bin" / "elastos"
    runtime.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built, runtime)
    chmod(runtime, 0o755)
    def install_bin(src, name):
        dest = data / "bin" / name
        shutil.copy2(src, dest)
        chmod(dest, 0o755)
        return dest

    provider_dest = install_bin(provider, "localhost-provider")
    did_dest = install_bin(did, "did-provider")
    worker_dest = install_bin(worker_bin, "elastos-component-worker")

    model_dest = install_bin(args.model_provider.resolve(), "model-provider") if args.model_provider else None
    if model_dest:
        origin = f"http://127.0.0.1:{url.port}"
        model_root = data / "providers" / "model-provider"
        model_root.mkdir(parents=True, exist_ok=True)
        chmod(data / "providers", 0o700)
        chmod(model_root, 0o700)
        config = {"offers": [{
            "id": "model:hosted-f574ed93bde0d6ba918744f8261a6d28", "title": "Fixture text model", "operation": "text.generate",
            "input_modalities": ["text/plain"], "output_modalities": ["text/plain"], "enabled": True,
            "policy": {"concurrency_limit": 1, "input_bytes_limit": 32768,
                       "inline_output_bytes_limit": 65536, "event_bytes_limit": 32768,
                       "runtime_ms_limit": 120000, "retention_secs": 3600,
                       "cancel_settlement_timeout_ms": 15000},
            "adapter": {"kind": "open_ai_compatible_text", "api_url": model_url,
                        "model": "deepseek-v4.1-flash", "hosted": {
                            "backend_provider_label": "Fixture provider", "selection_mode": "pinned",
                            "privacy_policy_ref": "operator://fixture", "terms_ref": "operator://fixture",
                            "upstream_routing_fallback_assertion": "operator_asserted_disabled"}}
        }]}
        fixtures = {"openrouter_models_url": origin + "/v1/models",
                    "venice_models_url": origin + "/v1/models",
                    "venice_rate_limits_url": origin + "/rate_limits",
                    "openrouter_chat_url": model_url}
        for name, value in (("config.json", config), ("validate-fixtures.json", fixtures)):
            write_bytes(model_root / name, canonical(value), 0o600)

    capsule = data / "capsules" / "agent-host"
    capsule.mkdir(parents=True, exist_ok=True)
    if model_dest:
        # This isolated booking fixture narrows the signed ceiling to one create.
        manifest = json.loads(manifest_src.read_text())
        manifest.setdefault("resources", {})["model_tokens"] = 50176
        write_bytes(capsule / "capsule.json", canonical(manifest), 0o644)
    else:
        shutil.copy2(manifest_src, capsule / "capsule.json")
    shutil.copy2(wasm_src, capsule / "agent-host.component.wasm")
    chmod(capsule / "capsule.json", 0o644)
    chmod(capsule / "agent-host.component.wasm", 0o644)

    key = data / ".a15r-publisher.key"
    key.unlink(missing_ok=True)
    env = home_env(home)
    try:
        fd = os.open(key, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as output:
            output.write(os.urandom(32).hex())
        run([str(runtime), "sign", str(capsule), "--key", str(key)], env, home)
        cid = parse_json(run([str(runtime), "stage-bundle", str(capsule)], env, home))["cid"]
        wasm_hash = sha256(capsule / "agent-host.component.wasm")
        (capsule / ".elastos-cid").write_text(cid + "\n")
        (capsule / ".elastos-artifact-sha256").write_text(wasm_hash + "\n")
        chmod(capsule / ".elastos-cid", 0o644)
        chmod(capsule / ".elastos-artifact-sha256", 0o644)

        platform_key = component_platform()
        wasm_size = (capsule / "agent-host.component.wasm").stat().st_size
        provider_hash = sha256(provider_dest)
        did_hash = sha256(did_dest)
        worker_hash = sha256(worker_dest)

        def file_component(name, digest, size, description, provides=None):
            entry = {
                "version": "0.1.0",
                "install_path": f"bin/{name}",
                "description": description,
                "platforms": {
                    platform_key: {
                        "install_path": f"bin/{name}",
                        "checksum": "sha256:" + digest,
                        "size": size,
                    }
                },
            }
            if provides:
                entry["provider_runtime"] = {
                    "role": "provider",
                    "substrate": "native",
                    "runtime_abi": "elastos.provider-stdio/v1",
                    "execution": "native-provider",
                    "provides": provides,
                }
            return entry

        def ui_component(name):
            # No checksum and no capsule-registry CID: the files are present,
            # so Home can serve them, and launch does not try to fetch a release.
            relative = f"capsules/{name}"
            return {
                "version": "0.1.0",
                "install_path": relative,
                "description": "Home page capsule copied for this disposable Home",
                "platforms": {platform_key: {"install_path": relative}},
            }

        components = {
            "schema": "elastos.components/v1",
            "external": {
                "localhost-provider": file_component(
                    "localhost-provider", provider_hash, provider_dest.stat().st_size,
                    "Localhost provider for this disposable Home", "localhost://*",
                ),
                "did-provider": file_component(
                    "did-provider", did_hash, did_dest.stat().st_size,
                    "DID provider required by the managed Home runtime", "elastos://did/*",
                ),
                "elastos-component-worker": file_component(
                    "elastos-component-worker", worker_hash, worker_dest.stat().st_size,
                    "Component worker for the installed apps",
                ),
                "agent-host": {
                    "version": "0.1.0",
                    "install_path": "capsules/agent-host",
                    "description": "Signed Agent Host guest",
                    "platforms": {
                        platform_key: {
                            "install_path": "capsules/agent-host",
                            "extract_path": "capsules/agent-host",
                            "checksum": "sha256:" + wasm_hash,
                            "size": wasm_size,
                        }
                    },
                },
                "home": ui_component("home"),
                "system": ui_component("system"),
                "inbox": ui_component("inbox"),
            },
            "capsules": {
                "agent-host": {
                    "cid": cid,
                    "sha256": wasm_hash,
                    "size": wasm_size,
                    "platforms": [platform_key],
                }
            },
            "profiles": {},
        }
        if model_dest:
            components["external"]["assistant"] = ui_component("assistant")
            components["external"]["model-provider"] = file_component(
                "model-provider", sha256(model_dest), model_dest.stat().st_size,
                "Model provider for the isolated A4-R Home", "elastos://model/*")
        components_path = data / "components.json"
        components_path.write_text(json.dumps(components, sort_keys=True) + "\n")
        chmod(components_path, 0o644)

        version = run([str(runtime), "--version"], env, home).decode().strip().removeprefix("elastos ")
        if re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", version) is None:
            raise SystemExit("runtime version is not a release version")
        channel = "stable"
        release_body = canonical(sign_payload(runtime, key, {
            "schema": "elastos.release/v1",
            "version": version,
            "channel": channel,
            "platforms": {
                release_platform(): {
                    "binary": descriptor(runtime),
                    "components": descriptor(components_path),
                }
            },
        }, "elastos.release.v1", env, home))
        head_body = canonical(sign_payload(runtime, key, {
            "schema": "elastos.release.head/v1",
            "version": version,
            "channel": channel,
            "latest_release_cid": raw_cid(hashlib.sha256(release_body).digest()),
            "release_sha256": hashlib.sha256(release_body).hexdigest(),
        }, "elastos.release.head.v1", env, home))
        publisher = data / "ElastOS" / "SystemServices" / "Publisher"
        write_bytes(publisher / "release.json", release_body, 0o644)
        write_bytes(publisher / "release-head.json", head_body, 0o644)
        for directory in (data / "ElastOS", data / "ElastOS" / "SystemServices", publisher):
            chmod(directory, 0o700)
        signer_did = json.loads(head_body)["signer_did"]
        if re.fullmatch(r"did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}", signer_did) is None:
            raise SystemExit("signer is not a canonical Ed25519 did:key")
        head_cid = raw_cid(hashlib.sha256(head_body).digest())
        sources = {
            "schema": "elastos.trusted-sources/v1",
            "default_source": "a15r-s9b",
            "sources": [{
                "name": "a15r-s9b",
                "publisher_dids": [signer_did],
                "channel": channel,
                "installed_version": version,
                "install_path": str(runtime),
                "head_cid": head_cid,
            }],
        }
        sources_path = data / "sources.json"
        sources_path.write_text(json.dumps(sources))
        chmod(sources_path, 0o644)
        install = {
            "runtime_path": str(runtime),
            "runtime_sha256": sha256(runtime),
            "provider_sha256": provider_hash,
            "did_sha256": did_hash,
            "worker_sha256": worker_hash,
            "wasm_sha256": wasm_hash,
            "capsule_dir": str(capsule),
            "bundle_cid": cid,
            "components_sha256": sha256(components_path),
            "release_sha256": hashlib.sha256(release_body).hexdigest(),
            "release_head_sha256": hashlib.sha256(head_body).hexdigest(),
            "sources_sha256": sha256(sources_path),
            "signer_did": signer_did,
            "version": version,
            "release_platform": release_platform(),
            "component_platform": platform_key,
            "key_deleted": False,
        }
    finally:
        key.unlink(missing_ok=True)
    if model_dest:
        install["agent_manifest_sha256"] = sha256(capsule / "capsule.json")
        install["model_provider_sha256"] = sha256(model_dest)
        install["model_url"] = model_url
    install["key_deleted"] = not key.exists()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(install, sort_keys=True) + "\n")
    chmod(args.out, 0o644)
    if key.exists():
        raise SystemExit("disposable signing key was not deleted")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, required=True)
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--provider", type=Path, required=True)
    parser.add_argument("--model-provider", type=Path)
    parser.add_argument("--model-url")
    parser.add_argument("--did", type=Path, required=True)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--wasm", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    stage(parser.parse_args())


if __name__ == "__main__":
    main()
