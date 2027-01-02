#!/usr/bin/env python3
"""Run the preparation worker with real packaging/receipts and fake native builds."""

import json
import copy
import base64
import hashlib
import io
import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch


git_env_spec = importlib.util.spec_from_file_location("fixture_git_env", Path(__file__).with_name("fixture-git-env.py"))
fixture_git = importlib.util.module_from_spec(git_env_spec)
git_env_spec.loader.exec_module(fixture_git)
SOURCE = Path(__file__).resolve().parent.parent
glibc_spec = importlib.util.spec_from_file_location("glibc_programs", Path(__file__).with_name("verify-glibc-runtime-test.py"))
glibc_programs = importlib.util.module_from_spec(glibc_spec)
glibc_spec.loader.exec_module(glibc_programs)
# A synthetic platform-scoped helper exercises omission and lock admission.
LINUX_ONLY = {"linux-fixture-helper"}
APPS = [
    "home-cli", "home-desk", "home", "system",
    "wallet-walletconnect", "wallet", "browser", "documents", "helper", "library", "marketplace",
    "archive-manager", "file-viewer", "inbox", "people", "gba-emulator",
    "gba-nonogram", "chat-room", "assistant", "agent-host", "creator", "custody", "elacity-player",
    "elacity-reader", "media-viewer",
]
MOCK_CARGO = r'''#!/usr/bin/env python3
import gzip, json, os, pathlib, struct, sys
args = sys.argv[1:]
with open(os.environ["MOCK_LOG"], "a") as log:
    log.write(json.dumps({"cwd": str(pathlib.Path.cwd()), "args": args,
                          "target_dir": os.environ.get("CARGO_TARGET_DIR"),
                          "direct_line": os.environ.get("ELASTOS_DIRECT_LINE_LIBRARY"),
                          "worker": os.environ.get("ELASTOS_PREVIEW_WORKER"),
                          "carrier_relay": {key: os.environ.get(key) for key in
                              ("ELASTOS_RELEASE_RELAY_URL", "ELASTOS_RELEASE_RELAY_SPKI_SHA256")}}) + "\n")
if args == ["--version"]:
    print("cargo fixture 1.91")
elif args[0] == "locate-project":
    print(pathlib.Path(args[args.index("--manifest-path") + 1]).resolve())
elif args[0] == "metadata":
    print(json.dumps({"target_directory": os.environ["MOCK_TARGET"]}))
else:
    assert args[0] == "build" and "--locked" in args, args
    if os.environ.get("FAIL_BUILD"):
        sys.exit(19)
    name = args[args.index("--bin") + 1] if "--bin" in args else pathlib.Path.cwd().name
    cargo_target_dir = pathlib.Path(os.environ["CARGO_TARGET_DIR"])
    target = args[args.index("--target") + 1] if "--target" in args else ""
    output = cargo_target_dir / (f"{target}/release/{name}" if target else f"release/{name}")
    output.parent.mkdir(parents=True, exist_ok=True)
    if args[-1] == "elastos-direct-line":
        end = "so" if "linux" in target else "dylib"
        output.with_name("libelastos_direct_line." + end).write_bytes(b"elastos.direct-line/v1/ of this source")
        sys.exit()
    header = bytearray(64)
    if target.endswith("linux-gnu"):
        header = bytearray.fromhex(os.environ["MOCK_GLIBC_PROGRAM"])
    elif target.endswith("linux-musl"):
        header[:7] = b"\x7fELF\x02\x01\x01"
        struct.pack_into("<HH", header, 16, 2, 62 if target.startswith("x86_64") else 183)
    else:
        header[:4] = b"\xcf\xfa\xed\xfe"
        struct.pack_into("<I", header, 4, 0x100000C)
        struct.pack_into("<I", header, 12, 2)
    if name == "elastos-component-worker":
        header += b"preview worker\x00" + target.encode()
    if name == "elastos" and os.environ.get("ELASTOS_PREVIEW_WORKER"):
        worker = pathlib.Path(os.environ["ELASTOS_PREVIEW_WORKER"])
        assert worker == output.with_name("elastos-component-worker") and worker.stat().st_size > 0
        if not os.environ.get("MOCK_NO_WORKER"):
            header += gzip.compress(worker.read_bytes(), mtime=0) * int(os.environ.get("MOCK_WORKERS", "1"))
            header += worker.read_bytes() * int(os.environ.get("MOCK_UNPACKED", "0"))
    if name == "elastos" and os.environ.get("ELASTOS_DIRECT_LINE_LIBRARY") and not os.environ.get("MOCK_NO_MODULE"):
        header += pathlib.Path(os.environ["ELASTOS_DIRECT_LINE_LIBRARY"]).read_bytes()
    output.write_bytes(bytes(header) + os.environ["ELASTOS_RELEASE_VERSION"].encode())
    if name == "elastos" and os.environ.get("MOCK_RUNTIME_SIZE"):
        os.truncate(output, int(os.environ["MOCK_RUNTIME_SIZE"]))
    output.chmod(0o755)
    if name == "elastos" and os.environ.get("MOCK_CID_IMAGE"):
        # The fake native producer emits a runnable CLI until fetch completes,
        # then leaves the same native header used by ordinary worker fixtures.
        cli = """#!/usr/bin/env python3
import json,os,pathlib,shutil,sys
args=sys.argv[1:]
with open(os.environ['MOCK_CID_LOG'],'a') as log:
 log.write(json.dumps({'args':args,'home':os.environ['HOME'],'data':os.environ['XDG_DATA_HOME'],'runtime':sys.argv[0]})+'\\n')
if args[:2]==['source','add']:
 root=pathlib.Path(os.environ['XDG_DATA_HOME'])/'elastos'; root.mkdir(parents=True)
 (root/'sources.json').write_text('isolated source fixture')
elif args[:2]==['source','fetch-file']:
 assert args[args.index('--source')+1]=='browser-image'
 assert (pathlib.Path(os.environ['XDG_DATA_HOME'])/'elastos/sources.json').is_file()
 destination=pathlib.Path(args[args.index('--output')+1]); shutil.copyfile(os.environ['MOCK_CID_IMAGE'],destination)
 if os.environ.get('FAIL_CID_FETCH'): sys.exit(19)
 pathlib.Path(sys.argv[0]).write_bytes(bytes.fromhex('NATIVE_BYTES'))
else: raise AssertionError(args)
""".replace('NATIVE_BYTES', (bytes(header)+os.environ['ELASTOS_RELEASE_VERSION'].encode()).hex())
        output.write_text(cli); output.chmod(0o755)
'''
# A loaded rustup can still be writing after grep has seen the first target.
MOCK_RUSTUP_SLOW = r'''#!/usr/bin/env python3
import sys, time
if sys.argv[1:] != ["target", "list", "--installed"]:
    raise SystemExit("unexpected rustup arguments: %r" % (sys.argv[1:],))
print("aarch64-apple-darwin", flush=True)
time.sleep(0.2)
for index in range(2000):
    print(f"synthetic-target-{index:04d}")
'''
MOCK_MEDIA_BUILD = r'''#!/usr/bin/env python3
import argparse, hashlib, json, os, pathlib, struct

SOURCES = {
    "ffmpeg-fixture.tar.xz": ("https://fixture.invalid/ffmpeg-fixture.tar.xz",
                              "0dd765da57f0dedab89eb7feefea3c51e65dac1fd40cbbdd15104f29c4d8ea42"),
    "x264-fixture.tar.bz2": ("https://fixture.invalid/x264-fixture.tar.bz2",
                            "c967c49130639e4fe5b560d3a38ea12855db6b7c41050d8ae21445c4d5afb031"),
}

def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True, type=pathlib.Path)
    output = parser.parse_args().output
    host = (os.environ.get("MOCK_OS", "Darwin"), os.environ.get("MOCK_ARCH", "arm64"))
    platform = {("Darwin", "arm64"): "darwin-arm64", ("Linux", "x86_64"): "linux-amd64",
                ("Linux", "aarch64"): "linux-arm64"}[host]
    with open(os.environ["MOCK_MEDIA_LOG"], "a") as log:
        log.write(json.dumps({"output": str(output), "platform": platform}) + "\n")
    if os.environ.get("FAIL_MEDIA_BUILD"):
        raise SystemExit("fixture media build failure")
    for name in ("bin", "sources", "licenses"):
        (output / name).mkdir(parents=True, exist_ok=True)
    header = bytearray(64)
    if host[0] == "Linux":
        header[:7] = b"\x7fELF\x02\x01\x01"
        struct.pack_into("<HH", header, 16, 2, 62 if host[1] == "x86_64" else 183)
    else:
        header[:4] = b"\xcf\xfa\xed\xfe"
        struct.pack_into("<I", header, 4, 0x100000C)
        struct.pack_into("<I", header, 12, 2)
    for name in ("ffmpeg", "ffprobe"):
        binary = output / "bin" / name
        binary.write_bytes(bytes(header) + name.encode())
        binary.chmod(0o755)
    for name in SOURCES:
        (output / "sources" / name).write_bytes(f"synthetic {name.split('-')[0]} source archive\n".encode())
    recipe = pathlib.Path(__file__)
    wrapper = recipe.with_name("build-media-tools.sh")
    for source in (recipe, wrapper):
        (output / "sources" / source.name).write_bytes(source.read_bytes())
    (output / "BUILD.md").write_text("Synthetic media build for the actual-worker packaging fixture.\n")
    for name in ("FFmpeg-COPYING.GPLv2", "x264-COPYING"):
        (output / "licenses" / name).write_text("Synthetic license fixture.\n")
    info = {"schema": "elastos.media-tools-build/v1", "platform": platform,
            "sources": {name: {"url": url, "sha256": digest} for name, (url, digest) in SOURCES.items()},
            "recipe_sha256": sha(recipe), "wrapper_sha256": sha(wrapper), "compiler": "fixture compiler"}
    if host[0] == "Linux":
        license = output / "licenses/musl-COPYRIGHT"
        license.write_text("Synthetic musl license fixture.\n")
        info["musl"] = {"version": "fixture", "license_sha256": sha(license)}
    info["files"] = {str(p.relative_to(output)): {"sha256": sha(p), "size": p.stat().st_size}
                     for p in output.rglob("*") if p.is_file() and p.name != "build-info.json"}
    (output / "build-info.json").write_text(json.dumps(info))

if __name__ == "__main__":
    main()
'''


class PrepareWorkerTest(unittest.TestCase):
    def test_runtime_build_and_receipt_own_only_explicit_release_pair(self):
        for name, pair in (("direct", {}), ("paired", {
                "RELEASE_CARRIER_RELAY_URL": "https://meeting.fixture:4433/"})):
            environment = {**self.env, "ELASTOS_RELEASE_RELAY_URL": "https://unapproved.fixture/",
                           "ELASTOS_RELEASE_RELAY_SPKI_SHA256": "cd" * 32, **pair}
            for key in ("RELEASE_CARRIER_RELAY_URL", "RELEASE_CARRIER_RELAY_CERT_SHA256"):
                if key not in pair:
                    environment.pop(key, None)
            output, result = self.prepare(name, env=environment)
            self.assertEqual(result.returncode, 0, result.stderr)
            expected = ({"origin": pair["RELEASE_CARRIER_RELAY_URL"], "spki_sha256": ["ab" * 32]}
                        if pair else None)
            self.assertEqual(json.loads((output / "platform-input.json").read_text())["carrier_relay"], expected)
            builds = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()
                      if json.loads(line)["args"][0] == "build"]
            self.assertTrue(any("elastos-server" in build["args"] and "--bin" in build["args"]
                                and "elastos" in build["args"] for build in builds), "Runtime build must be observed")
            for build in builds:
                self.assertEqual(build["carrier_relay"], {
                    "ELASTOS_RELEASE_RELAY_URL": pair.get("RELEASE_CARRIER_RELAY_URL"),
                    "ELASTOS_RELEASE_RELAY_SPKI_SHA256": None})
            (self.root / "cargo.log").write_text("")

    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix="release-worker-fixture-")
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name).resolve()
        self.repo = self.root / "source"
        scripts = self.repo / "scripts"
        scripts.mkdir(parents=True)
        (self.repo / "carrier-relay-spki-sha256.txt").write_text("ab" * 32 + "\n")
        for name in (
            "publish-release.sh", "prepare-release-platform.sh", "release-platform-input.py",
            "components-release-integrity-check.py", "release-platforms.json", "release-signer.py", "check-versioning.sh", "build-media-tools.sh",
            "release-upstream-assets.py", "release-upstream-input.py", "browser-host-release.py",
            "verify-linux-engine.py", "stage-walletconnect-release.mjs",
            "browser-vm-image-inputs.py", "browser-image-cid-input.py", "build-release-components.sh",
            "build-glibc-runtime.sh", "verify-glibc-runtime.py", "verify-linux-arm64-package.py",
            "app-size.py",
        ):
            (scripts / name).write_bytes((SOURCE / "scripts" / name).read_bytes())
            (scripts / name).chmod(0o755)
        publisher_path = scripts / "publish-release.sh"
        publisher_path.write_text(publisher_path.read_text().replace(
            "SUPPORT_BINARY_ASSETS=(\n", "SUPPORT_BINARY_ASSETS=(\n    linux-fixture-helper\n", 1))
        spec = importlib.util.spec_from_file_location("guest_inputs", scripts / "browser-vm-image-inputs.py")
        self.guest_inputs = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.guest_inputs)
        for name in self.guest_inputs.REQUIRED_FILES:
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes((SOURCE / name).read_bytes())
        for name in ("elastos/crates/elastos-common/src/lib.rs", "elastos/perf-budgets.json"):
            common = self.repo / name
            common.parent.mkdir(parents=True, exist_ok=True)
            common.write_bytes((SOURCE / name).read_bytes())
        # The synthetic builder keeps source pins real to exercise archive admission.
        (scripts / "media-tools-build.py").write_text(MOCK_MEDIA_BUILD)
        # Fake binaries cannot establish static linking; only this audit is stubbed.
        (scripts / "audit-linux-runtime-portability.sh").write_text(
            '#!/bin/sh\necho "$*" >> "$MOCK_AUDIT_LOG"\n[ -z "${FAIL_AUDIT:-}" ]\n')
        (scripts / "audit-linux-runtime-portability.sh").chmod(0o755)
        publisher = (scripts / "publish-release.sh").read_text()
        self.native = list(dict.fromkeys(re.search(
            r"SUPPORT_BINARY_ASSETS=\((.*?)\n\)", publisher, re.S).group(1).split()))
        external = {}
        for name in self.native:
            directory = "elastos/crates" if name in ("elastos-component-worker", "elastos-home-icon") else "capsules"
            capsule = self.repo / directory / name
            capsule.mkdir(parents=True)
            (capsule / "Cargo.toml").write_text(f'[package]\nname="{name}"\nversion="0.1.0"\n')
            if name not in LINUX_ONLY:
                (capsule / "Cargo.lock").write_text("version = 4\n")
            platforms = {"linux-amd64": {"strategy": "source-build"},
                         "linux-arm64": {"strategy": "source-build"}}
            if name not in LINUX_ONLY:
                platforms["darwin-arm64"] = {"strategy": "source-build"}
            external[name] = {"install_path": f"bin/{name}", "platforms": platforms}
            if name == "media-provider":
                external[name]["provider_runtime"] = {}
                external[name]["capsule_metadata"] = {
                    "install_path": f"capsules/{name}", "platforms": {"*": self.stale_descriptor("metadata")}}
                (capsule / "capsule.json").write_text(json.dumps(
                    {"name": name, "role": "provider", "type": "native-provider",
                     "execution": "native-provider", "runtime_abi": "elastos.provider-stdio/v1",
                     "entrypoint": name, "icon": "icons"}))
                (capsule / "icons").mkdir()
                for size in (32, 64, 128, 256):
                    (capsule / "icons" / f"icon-{size}.png").write_bytes(b"fixture icon")
        for name in APPS:
            capsule = self.repo / "capsules" / name
            if name in ("wallet", "people"):
                capsule = self.repo / "capsules/_next" / name
            elif name == "chat-room":
                capsule = capsule / "app"
            elif name in ("browser", "inbox", "library", "marketplace", "assistant", "wallet-walletconnect"):
                capsule = capsule / "sealed"
            (capsule / "browser").mkdir(parents=True)
            (capsule / "browser/index.html").write_text(f"tracked-{name}")
            (capsule / "capsule.json").write_text(json.dumps({
                "name": name, "type": "wasm", "runtime_abi": "elastos.runtime-projection/v1",
                "execution": "web-projection",
                "entrypoint": "browser/index.html"}))
            external[name] = {"install_path": f"capsules/{name}",
                              "platforms": {"*": self.stale_descriptor(name)}}
            if name == "home-cli":
                (capsule / "Cargo.toml").write_text('[package]\nname="home-cli"\nversion="0.1.0"\n')
                (capsule / "Cargo.lock").write_text("version = 4\n")
                external[name]["platforms"] = {
                    platform: self.stale_descriptor(f"{name}-{platform}")
                    for platform in ("linux-amd64", "linux-arm64", "darwin-arm64")
                }
        external["media-tools"] = {
            "install_path": "tools/media-tools",
            "platforms": {platform: {**self.stale_descriptor(f"media-tools-{platform}"),
                                      "extract_path": "media-tools"}
                          for platform in ("linux-amd64", "linux-arm64", "darwin-arm64")}}
        self.arm64_engine = self.root / "llama-b10516-bin-ubuntu22.04-arm64-cpu.tar.gz"
        header = bytearray(64)
        header[:7] = b"\x7fELF\x02\x01\x01"
        header[16:20] = (2).to_bytes(2, "little") + (183).to_bytes(2, "little")
        with tarfile.open(self.arm64_engine, "w:gz") as archive:
            for name in ("llama-server", "libllama.so"):
                member = tarfile.TarInfo(f"llama-b10516/{name}")
                member.mode = 0o755
                member.size = len(header)
                archive.addfile(member, io.BytesIO(header))
        external["llama-server"] = {"version": "b10516", "platforms": {"linux-arm64": {
            "release_path": self.arm64_engine.name,
            "checksum": "sha256:" + hashlib.sha256(self.arm64_engine.read_bytes()).hexdigest(),
            "size": self.arm64_engine.stat().st_size,
            "extract_path": "llama-b10516",
            "install_path": "libexec/llama.cpp/b10516/linux-arm64",
            "binary_path": "llama-server"}}}
        # Run the real upstream packaging helper with only tiny local pinned inputs.
        license_path = scripts / "fixture-license.txt"
        license_path.write_bytes(b"Synthetic upstream fixture licence\n")
        recipe = {"schema": "elastos.release-upstream-input/v1", "component": "llama-server",
                  "platform": "linux-arm64", "version": "0.0.10516", "format": "tar.gz",
                  "root": "llama-b10516", "entrypoint": "llama-server", "extract_path": "llama-b10516",
                  "install_path": "libexec/llama.cpp/b10516/linux-arm64", "binary_path": "llama-server",
                  "max_unpacked_bytes": 4096,
                  "source": {"path": "@llama-arm64-bundle", "checksum": "sha256:" + hashlib.sha256(self.arm64_engine.read_bytes()).hexdigest(),
                             "max_bytes": self.arm64_engine.stat().st_size},
                  "license": {"spdx_id": "MIT", "files": [{"name": "LICENSE", "source": {
                      "path": "scripts/fixture-license.txt", "checksum": "sha256:" + hashlib.sha256(license_path.read_bytes()).hexdigest(),
                      "max_bytes": license_path.stat().st_size}}]}}
        (scripts / "release-upstream-recipes.json").write_text(json.dumps({
            "schema": "elastos.release-upstream-recipes/v1", "recipes": [recipe]}))
        external["llama-server"]["platforms"]["linux-arm64"].update(
            strategy="source-build", cid="bafy-stale-fixture", url="https://example.invalid/stale-fixture")
        self.amd64_engine = self.root / "llama-b10516-bin-ubuntu22.04-amd64-cpu.tar.gz"
        header[18:20] = (62).to_bytes(2, "little")
        specification = importlib.util.spec_from_file_location("engine", SOURCE / "scripts/verify-linux-engine.py")
        engine = importlib.util.module_from_spec(specification)
        specification.loader.exec_module(engine)
        with tarfile.open(self.amd64_engine, "w:gz") as archive:
            for name in ("llama-server", "libllama.so", *(f"libggml-cpu-{kind}.so" for kind in sorted(engine.PROCESSORS["amd64"]))):
                member = tarfile.TarInfo(f"llama-b10516/{name}")
                member.mode = 0o755
                member.size = len(header)
                archive.addfile(member, io.BytesIO(header))
        amd64_recipe = json.loads(json.dumps(recipe))
        amd64_recipe.update(platform="linux-amd64", install_path="libexec/llama.cpp/b10516/linux-amd64")
        amd64_recipe["source"] = {
            "path": "@llama-amd64-bundle",
            "checksum": "sha256:" + hashlib.sha256(self.amd64_engine.read_bytes()).hexdigest(),
            "max_bytes": self.amd64_engine.stat().st_size}
        inventory_path = scripts / "release-upstream-recipes.json"
        inventory = json.loads(inventory_path.read_text())
        inventory["recipes"].append(amd64_recipe)
        inventory_path.write_text(json.dumps(inventory))
        external["llama-server"]["platforms"]["linux-amd64"] = {
            **external["llama-server"]["platforms"]["linux-arm64"],
            "release_path": self.amd64_engine.name,
            "checksum": amd64_recipe["source"]["checksum"], "size": self.amd64_engine.stat().st_size,
            "install_path": amd64_recipe["install_path"]}
        host_template = json.loads((SOURCE / "components.json").read_text())
        host_profile = host_template["profiles"]["browser-host"]
        for name in host_profile["components"]:
            external[name] = host_template["external"][name]
        # Native upstream bundles join the same real packaging path, with inert
        # platform headers and local licence pins instead of upstream downloads.
        inventory_path = scripts / "release-upstream-recipes.json"
        inventory = json.loads(inventory_path.read_text())
        for name in ("node", "turnserver", "python3", "debugfs", "crosvm", "vhost-device-vsock"):
            for platform, info in external[name]["platforms"].items():
                binary = scripts / (name + "-" + platform + ".fixture")
                native_header = bytearray(64)
                if platform.startswith("linux-"):
                    native_header[:7] = b"\x7fELF\x02\x01\x01"
                    native_header[16:20] = (2).to_bytes(2, "little") + (183 if platform == "linux-arm64" else 62).to_bytes(2, "little")
                else:
                    native_header[:4] = b"\xcf\xfa\xed\xfe"
                    native_header[4:8] = (0x100000C).to_bytes(4, "little")
                    native_header[12:16] = (2).to_bytes(4, "little")
                binary.write_bytes(native_header)
                native_recipe = copy.deepcopy(recipe)
                native_recipe.update(component=name, platform=platform, version=external[name]["version"],
                                     format="raw", root=info["extract_path"], entrypoint=info["binary_path"],
                                     extract_path=info["extract_path"], install_path=info["install_path"],
                                     binary_path=info["binary_path"], source={"path": str(binary.relative_to(self.repo)),
                                     "checksum": "sha256:" + hashlib.sha256(native_header).hexdigest(), "max_bytes": 64})
                inventory["recipes"].append(native_recipe)
        inventory_path.write_text(json.dumps(inventory))
        for source in {info["source"] for name in host_profile["components"]
                       for info in external[name]["platforms"].values() if "source" in info}:
            (self.repo / source).write_bytes((SOURCE / source).read_bytes())
        sign = scripts / "dev/sign-elastos-vz/sign.sh"
        sign.parent.mkdir(parents=True)
        sign.write_text('#!/bin/sh\necho "$*" >> "$MOCK_SIGN_LOG"\n[ -z "${FAIL_SIGN:-}" ]\n')
        sign.chmod(0o755)
        pins = {}
        for pin, name in (("model_catalog", "model-catalog.json"),
                          ("collaboration_network", "collaboration-network-release-v1.json")):
            data = json.dumps({"fixture": pin}).encode()
            (self.repo / name).write_bytes(data)
            pins[pin] = {"head_cid": "b" + base64.b32encode(
                b"\x01\x55\x12\x20" + hashlib.sha256(data).digest()).decode().lower().rstrip("=")}
        (self.repo / "components.json").write_text(json.dumps({
            "schema": "elastos.components/v1", "external": external, **pins,
            "profiles": {"home": {"components": ["home", "elastos-component-worker", "media-tools", "media-provider",
                                                 "media-viewer", "gba-emulator", "gba-nonogram"]},
                         "browser-host": host_profile}}))
        (self.repo / "elastos").mkdir(exist_ok=True)
        (self.repo / "elastos/Cargo.toml").write_text("[workspace]\n")
        (self.repo / "elastos/Cargo.lock").write_text("version = 4\n")
        (self.repo / ".gitignore").write_text("__pycache__/\nsecret.txt\n")
        mock = self.root / "mock"
        mock.mkdir()
        (mock / "cargo").write_text(MOCK_CARGO)
        (mock / "rustup").write_text(
            '#!/bin/sh\nprintf "aarch64-apple-darwin\\nx86_64-unknown-linux-musl\\naarch64-unknown-linux-musl\\n'
            'x86_64-unknown-linux-gnu\\naarch64-unknown-linux-gnu\\n"\n')
        (mock / "getconf").write_text('#!/bin/sh\n[ "$*" = GNU_LIBC_VERSION ] && echo "${MOCK_GLIBC:-glibc 2.35}"\n')
        (mock / "rustc").write_text(
            '#!/bin/sh\n'
            'if [ "$1" = "-vV" ]; then\n'
            '  printf "release: fixture\\nhost: aarch64-apple-darwin\\n"\n'
            '  exit 0\n'
            'fi\n'
            'printf "rustc fixture 1.91\\n"\n')
        (mock / "uname").write_text(
            '#!/bin/sh\nif [ "$1" = -s ]; then echo "${MOCK_OS:-Darwin}"; '
            'else echo "${MOCK_ARCH:-arm64}"; fi\n')
        (mock / "readelf").write_text(
            '#!/bin/sh\ncase "$1" in\n'
            '-h) echo "Class: ELF64"; if [ "$MOCK_ARCH" = x86_64 ]; then echo "Machine: Advanced Micro Devices X86-64"; '
            'else echo "Machine: AArch64"; fi ;;\n'
            '-d) echo \'(RUNPATH) [$ORIGIN]\'; echo "(NEEDED) [libc.so.6]" ;;\n'
            '--version-info) echo "GLIBC_2.35" ;;\nesac\n')
        (mock / "ldd").write_text('#!/bin/sh\necho "libc.so.6 => resolved"\n')
        for path in mock.iterdir():
            path.chmod(0o755)
        self.env = {**fixture_git.fixture_git_env(self.root), "PATH": str(mock) + os.pathsep + os.environ["PATH"],
                    "CARGO_TARGET_DIR": str(self.root / "native-cache"), "CARGO_BUILD_JOBS": "4",
                    "MOCK_TARGET": str(self.root / "resolved-cache"),
                    "MOCK_LOG": str(self.root / "cargo.log"),
                    "MOCK_SIGN_LOG": str(self.root / "sign.log"),
                    "MOCK_MEDIA_LOG": str(self.root / "media.log"),
                    "MOCK_AUDIT_LOG": str(self.root / "audit.log"),
                    "ELASTOS_LLAMA_ARM64_BUNDLE": str(self.arm64_engine),
                    "ELASTOS_LLAMA_AMD64_BUNDLE": str(self.amd64_engine)}
        self.env.pop("ELASTOS_WALLETCONNECT_PROJECT_ID", None)
        project = self.root / "walletconnect-project"
        project.write_text("fixture-project-id")
        self.env["ELASTOS_WALLETCONNECT_PROJECT_FILE"] = str(project)
        wc_vendor = self.repo / "capsules/wallet-walletconnect/vendor"
        wc_vendor.mkdir(parents=True, exist_ok=True)
        wc_sdk = b"export const fixture = true;"
        (wc_vendor / "reown-appkit.js").write_bytes(wc_sdk)
        (wc_vendor / "adapter.json").write_text(json.dumps({
            "sdk_package": "@walletconnect/ethereum-provider", "sdk_version": "2.23.9",
            "sdk_sha256": hashlib.sha256(wc_sdk).hexdigest(),
        }))
        # The stand-in of the general fixture is a page, which carries its adapter itself.
        shutil.copytree(wc_vendor, wc_vendor.parent / "sealed/vendor")
        self.commit("fixture", init=True)
        (self.repo / "capsules/home/browser/secret.txt").write_text("ignored private input")

    def test_browser_host_files_are_signed_inputs_on_each_native_platform(self):
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        self.commit("qualified Linux locks")
        for host, arch, setup in [("Darwin", "arm64", "darwin-arm64"),
                                  ("Linux", "aarch64", "linux-arm64"),
                                  ("Linux", "x86_64", "linux-amd64")]:
            with self.subTest(platform=setup):
                output, result = self.prepare(name="host-" + setup,
                    env={**self.env, "MOCK_OS": host, "MOCK_ARCH": arch})
                self.assertEqual(result.returncode, 0, result.stderr)
                manifest = json.loads((output / "components.json").read_text())
                home = manifest["profiles"]["home"]["components"]
                self.assertNotIn("gba-ucity", home)
                media_bytes = 0
                for name in ("media-viewer", "gba-emulator", "gba-nonogram"):
                    self.assertEqual(home.count(name), 1)
                    row = manifest["external"][name]["platforms"]["*"]
                    archive = (output / "artifacts" / row["release_path"]).read_bytes()
                    self.assertGreater(len(archive), 0)
                    media_bytes += len(archive)
                    self.assertEqual(row["size"], len(archive))
                    self.assertEqual(row["checksum"], "sha256:" + hashlib.sha256(archive).hexdigest())
                self.assertIn(f"Home downloads {media_bytes} bytes", result.stdout)
                for name in manifest["profiles"]["browser-host"]["components"]:
                    component = manifest["external"][name]
                    info = component["platforms"].get(setup)
                    if info is None:
                        continue
                    self.assertNotIn(name, manifest["profiles"]["home"]["components"])
                    artifact = output / "artifacts" / info["release_path"]
                    self.assertEqual(info["checksum"], "sha256:" + hashlib.sha256(artifact.read_bytes()).hexdigest())
                    self.assertNotIn("strategy", info)
                if host == "Darwin":
                    self.assertIn("browser-vz-engine-supervisor-darwin-arm64", (self.root / "sign.log").read_text())
                if setup == "linux-arm64":
                    self.assertIn("browser-vz-engine-supervisor", manifest["external"])
                    supervisor = manifest["external"]["browser-vz-engine-supervisor"]["platforms"][setup]
                    self.assertGreater(supervisor["size"], 0)
                    calls = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()]
                    self.assertTrue(any("browser-vz-engine-supervisor" in call["args"] and
                                        "aarch64-unknown-linux-musl" in call["args"] for call in calls))
                    self.assertNotIn("browser-vz-engine-supervisor-linux-arm64", (self.root / "sign.log").read_text())

    def test_browser_vz_signing_failure_preserves_absent_output(self):
        output, result = self.prepare(env={**self.env, "FAIL_SIGN": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(output.exists())

    @staticmethod
    def stale_descriptor(name):
        return {"cid": "old-cid", "url": "https://old.invalid/" + name,
                "release_path": "old-" + name + ".tar.gz", "checksum": "sha256:" + "0" * 64, "size": 0}

    def command(self, *args, env=None):
        return subprocess.run(args, cwd=self.repo, text=True, capture_output=True, env=env or self.env)

    def commit(self, message, init=False):
        commands = []
        if init:
            commands.extend([("git", "init", "-b", "fixture"), ("git", "config", "user.name", "Fixture"),
                             ("git", "config", "user.email", "fixture@invalid"),
                             ("git", "config", "commit.gpgsign", "false"),
                             ("git", "config", "gc.auto", "0"),
                             ("git", "config", "maintenance.auto", "false"),
                             ("git", "config", "gc.autoDetach", "false")])
        commands.extend([("git", "add", "."), ("git", "commit", "-m", message)])
        for command in commands:
            result = self.command(*command, env=fixture_git.fixture_git_env(self.root))
            self.assertEqual(result.returncode, 0, result.stderr)

    def prepare(self, name="prepared", env=None, version="0.7.1", reuse_support=None):
        output = self.root / name
        reuse = ["--reuse-support", str(reuse_support)] if reuse_support is not None else []
        result = self.command("/bin/bash", "scripts/prepare-release-platform.sh",
                              "--version", version, "--output", str(output), *reuse, env=env)
        self.assertEqual(list(self.root.glob(".release-platform.*")), [], "temporary sibling leaked")
        return output, result

    def test_prepare_ignores_the_callers_git_dir(self):
        """The product script reads the fixture checkout, not an exported GIT_DIR."""
        with tempfile.TemporaryDirectory() as scratch:
            victim, pointed = fixture_git.victim_repo(scratch)
            os.utime(victim / "tracked.txt", (1, 1))  # so a leaked status would rewrite its index
            before = fixture_git.repo_state(victim)
            with patch.dict(os.environ, pointed):
                self.setUp()  # a second fixture, with the hostile variables in the process environment
            config = fixture_git.shared_config(self.repo)
            output, result = self.prepare()
            self.assertEqual(fixture_git.repo_state(victim), before, "a prepare git command wrote to GIT_DIR's repo")
            self.assertEqual(fixture_git.shared_config(self.repo), config, "the fixture's shared git config changed")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((output / "platform-input.json").is_file())

    def test_browser_image_is_required_before_build_and_reuse_retains_it(self):
        template_path = self.repo / "components.json"
        template = json.loads(template_path.read_bytes())
        template["external"]["browser-vm-image"] = {"install_path": "browser-vm/image-set", "platforms": {
            "darwin-arm64": {"strategy": "browser-vm-image", "release_path": "browser-vm-image-darwin-arm64.tar.gz",
                             "extract_path": "browser-vm-image", "install_path": "browser-vm/image-set"}}}
        template_path.write_text(json.dumps(template))
        self.commit("image template fixture")
        output, result = self.prepare("missing-image")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--browser-vm-image PATH", result.stderr)
        self.assertFalse((self.root / "cargo.log").exists())
        self.assertFalse(output.exists())
        files = {"rootfs.ext4": b"rootfs", "vmlinux": b"browser kernel", "initrd": b"initrd"}
        record = lambda data: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
        receipt = {"schema": "elastos.browser.vm-rootfs-build/v1", "ok": True, "target_platform": "linux-arm64",
                   "inputs_sha256": self.guest_inputs.identity()["sha256"],
                   "recipe_options": self.guest_inputs.identity()["options"],
                   **record(files["rootfs.ext4"]), "kernel": record(files["vmlinux"]), "initrd": record(files["initrd"]),
                   "preflight": {"ok": True, "audio_default_ready": True}}
        files["browser-vm-rootfs-manifest.json"] = json.dumps(receipt).encode()
        image = self.root / "operator-image.tar.gz"
        with tarfile.open(image, "w:gz") as archive:
            for name, payload in files.items():
                member = tarfile.TarInfo("browser-vm-image/" + name)
                member.size = len(payload)
                archive.addfile(member, io.BytesIO(payload))
        output = self.root / "with-image"
        result = self.command("/bin/bash", "scripts/prepare-release-platform.sh", "--version", "0.7.1",
                              "--output", str(output), "--browser-vm-image", str(image),
                              "--browser-vm-image-sha256", hashlib.sha256(image.read_bytes()).hexdigest())
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        descriptor = json.loads((output / "components.json").read_bytes())["external"]["browser-vm-image"]["platforms"]["darwin-arm64"]
        self.assertEqual(descriptor["strategy"], "browser-vm-image")
        self.assertEqual((output / "artifacts" / descriptor["release_path"]).read_bytes(), image.read_bytes())
        self.runtime_version_change()
        self.clear_build_logs()
        reused, result = self.prepare("image-reused", version="0.7.2", reuse_support=output)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((reused / "artifacts" / descriptor["release_path"]).read_bytes(), image.read_bytes())

    def test_cid_image_uses_built_runtime_and_failure_cleans_owned_stage(self):
        template_path = self.repo / "components.json"
        template = json.loads(template_path.read_bytes())
        template["external"]["browser-vm-image"] = {"install_path": "browser-vm/image-set", "platforms": {
            "darwin-arm64": {"strategy": "browser-vm-image", "release_path": "browser-vm-image-arm64.tar.gz",
                             "extract_path": "browser-vm-image", "install_path": "browser-vm/image-set"}}}
        template_path.write_text(json.dumps(template))
        self.commit("CID image fixture")
        files = {"rootfs.ext4": b"rootfs", "vmlinux": b"browser kernel", "initrd": b"initrd"}
        record = lambda data: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
        identity = self.guest_inputs.identity()
        files["browser-vm-rootfs-manifest.json"] = json.dumps({
            "schema": "elastos.browser.vm-rootfs-build/v1", "ok": True, "target_platform": "linux-arm64",
            "inputs_sha256": identity["sha256"], "recipe_options": identity["options"],
            **record(files["rootfs.ext4"]), "kernel": record(files["vmlinux"]), "initrd": record(files["initrd"]),
            "preflight": {"ok": True, "audio_default_ready": True}}).encode()
        image = self.root / "cid-image.tar.gz"
        with tarfile.open(image, "w:gz") as archive:
            for name, payload in files.items():
                member = tarfile.TarInfo("browser-vm-image/" + name); member.size = len(payload)
                archive.addfile(member, io.BytesIO(payload))
        cid, checksum, size = "bafkreiaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", hashlib.sha256(image.read_bytes()).hexdigest(), str(image.stat().st_size)
        env = {**self.env, "MOCK_CID_IMAGE": str(image), "MOCK_CID_LOG": str(self.root / 'cid.log'),
               "BROWSER_IMAGE_PUBLISHER_DID": "did:key:fixture", "BROWSER_IMAGE_PUBLISHER_NODE_ID": "ab" * 32}
        for failed in [False, True]:
            output = self.root / ('cid-failed' if failed else 'cid-ready')
            active_env = {**env, **({"FAIL_CID_FETCH": "1"} if failed else {})}
            result = self.command("/bin/bash", "scripts/prepare-release-platform.sh", "--version", "0.7.1",
                                  "--output", str(output), "--browser-vm-image-cid", cid,
                                  "--browser-vm-image-sha256", checksum, "--browser-vm-image-size", size, env=active_env)
            self.assertEqual(result.returncode != 0, failed, result.stdout + result.stderr)
            self.assertEqual(output.exists(), not failed)
            self.assertEqual(list(self.root.glob('.release-platform.*')), [])
            if not failed:
                self.assertEqual((output / 'artifacts/browser-vm-image-arm64.tar.gz').read_bytes(), image.read_bytes())
        calls = [json.loads(line) for line in (self.root / 'cid.log').read_text().splitlines()]
        for call in calls:
            self.assertIn('.release-platform.', call['home'])
            self.assertEqual(call['data'], call['home'] + '/data')
            self.assertTrue(call['runtime'].startswith(self.env['CARGO_TARGET_DIR']))
            if call['args'][:2] == ['source', 'fetch-file']:
                for flag, value in [('--cid', cid), ('--sha256', checksum), ('--size', size)]:
                    self.assertEqual(call['args'][call['args'].index(flag) + 1], value)

    def qualified_support_input(self, name="m1", env=None):
        catalog = b'{"payload":{"schema":"elastos.model.catalog/v1","entries":[]}}\n'
        (self.repo / "model-catalog.json").write_bytes(catalog)
        template_path = self.repo / "components.json"
        template = json.loads(template_path.read_text())
        template["model_catalog"] = {
            "head_cid": "b" + base64.b32encode(b"\x01\x55\x12\x20" + hashlib.sha256(catalog).digest()).decode().lower().rstrip("="),
            "publisher_dids": ["did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z"],
        }
        template_path.write_text(json.dumps(template))
        self.commit("public catalogue fixture")
        output, result = self.prepare(name, env=env)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return output

    def clear_build_logs(self):
        for name in ("cargo.log", "media.log", "audit.log"):
            (self.root / name).unlink(missing_ok=True)

    def runtime_version_change(self):
        (self.repo / "elastos/runtime-fixture.txt").write_text("M2 Runtime source and embedded version")
        self.commit("M2 Runtime fixture")

    def test_reuse_support_changes_only_runtime_and_preserves_original_receipt(self):
        m1 = self.qualified_support_input()
        receipt_bytes = (m1 / "platform-input.json").read_bytes()
        original = json.loads(receipt_bytes)
        self.runtime_version_change()
        self.clear_build_logs()
        relative_input = os.path.relpath(m1, self.repo)
        m2, result = self.prepare("m2", version="0.7.2", reuse_support=relative_input)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        current = json.loads((m2 / "platform-input.json").read_text())
        self.assertEqual(current["version"], "0.7.2")
        self.assertNotEqual(current["source"]["commit"], original["source"]["commit"])
        self.assertEqual(current["source"]["commit"], self.command("git", "rev-parse", "HEAD").stdout.strip())
        self.assertEqual((m2 / "support-input.json").read_bytes(), receipt_bytes)
        self.assertEqual(current["support_origin"], {
            "receipt_path": "support-input.json", "sha256": hashlib.sha256(receipt_bytes).hexdigest()})
        self.assertEqual(current["files"]["support-input.json"]["sha256"], hashlib.sha256(receipt_bytes).hexdigest())
        self.assertEqual(current["files"]["support-input.json"]["size"], len(receipt_bytes))
        runtime = "artifacts/elastos-aarch64-darwin"
        self.assertNotEqual((m1 / runtime).read_bytes(), (m2 / runtime).read_bytes())
        self.assertTrue((m2 / runtime).read_bytes().endswith(b"0.7.2"))
        for name, record in original["files"].items():
            if name == runtime:
                continue
            self.assertEqual((m2 / name).read_bytes(), (m1 / name).read_bytes(), name)
            self.assertEqual(current["files"][name], record, name)
        self.assertEqual(current["omitted_platform_components"], original["omitted_platform_components"])
        self.assertEqual(current["build_command"][-2:], ["--reuse-support", "<input>"])
        calls = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()]
        builds = [entry for entry in calls if entry["args"][0] == "build"]
        # The Mac's Runtime brings Direct line, so that module is built anew with it, just before.
        self.assertEqual([build["args"][3:] for build in builds],
                         [["-p", "elastos-direct-line"],
                          ["-p", "elastos-component-worker", "--bin", "elastos-component-worker"],
                          ["-p", "elastos-server", "--bin", "elastos"]])
        self.assertFalse((self.root / "media.log").exists())
        verified = self.command("python3", "scripts/release-platform-input.py", "verify", str(m2))
        self.assertEqual(verified.returncode, 0, verified.stderr)

    def test_reuse_support_refuses_before_cargo_and_cleans_owned_stage(self):
        m1 = self.qualified_support_input()
        original_template = (self.repo / "components.json").read_bytes()
        self.runtime_version_change()
        for concern in ("template", "platform", "artifact", "same-version"):
            with self.subTest(concern=concern):
                candidate = self.root / ("m1-" + concern)
                shutil.copytree(m1, candidate)
                version = "0.7.2"
                if concern == "template":
                    changed = json.loads(original_template)
                    changed["profiles"]["home"]["components"].append("another-component")
                    (self.repo / "components.json").write_text(json.dumps(changed))
                    self.commit("incompatible support template fixture")
                elif concern == "platform":
                    path = candidate / "platform-input.json"
                    receipt = json.loads(path.read_text())
                    receipt["platform"] = "x86_64-linux"
                    path.write_text(json.dumps(receipt))
                elif concern == "artifact":
                    (candidate / "artifacts/home.tar.gz").write_bytes(b"tampered public support")
                else:
                    version = "0.7.1"
                self.clear_build_logs()
                output, result = self.prepare("refused-" + concern, version=version, reuse_support=candidate)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertFalse(output.exists())
                self.assertFalse((self.root / "cargo.log").exists(), result.stdout + result.stderr)
                self.assertFalse((self.root / "media.log").exists())
                self.assertFalse((self.root / "audit.log").exists())
                if concern == "template":
                    (self.repo / "components.json").write_bytes(original_template)
                    self.commit("restore exact support template fixture")

    def test_arm64_reuse_skips_external_bundle_and_support_lock_prerequisites(self):
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        self.commit("reviewed Linux fixture locks")
        env = {**self.env, "MOCK_OS": "Linux", "MOCK_ARCH": "aarch64"}
        m1 = self.qualified_support_input(env=env)
        for name in ["home-cli", *self.native]:
            (self.repo / "capsules" / name / "Cargo.lock").unlink(missing_ok=True)
        self.runtime_version_change()
        self.clear_build_logs()
        env = {key: value for key, value in env.items() if key != "ELASTOS_LLAMA_ARM64_BUNDLE"}
        m2, result = self.prepare("arm-m2", env=env, version="0.7.2", reuse_support=m1)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for name in ("components.json", "components-template.json", "artifacts/model-catalog.json",
                     "artifacts/llama-server-linux-arm64.tar.gz"):
            self.assertEqual((m2 / name).read_bytes(), (m1 / name).read_bytes(), name)
        calls = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()]
        builds = [entry for entry in calls if entry["args"][0] == "build"]
        self.assertEqual([job["args"][-1] for job in builds], ["elastos-component-worker", "elastos"])
        self.assertTrue(builds[1]["worker"].endswith("/aarch64-unknown-linux-musl/release/elastos-component-worker"))
        locations = [entry["args"][-1] for entry in calls if entry["args"][0] == "locate-project"]
        self.assertEqual(locations, ["elastos/Cargo.toml"])
        self.assertFalse((self.root / "media.log").exists())
        self.assertIn("--platform aarch64-linux", (self.root / "audit.log").read_text())

    def test_reuse_support_build_failure_preserves_m1_and_cleans_owned_stage(self):
        m1 = self.qualified_support_input()
        original = {str(path.relative_to(m1)): path.read_bytes() for path in m1.rglob("*") if path.is_file()}
        self.runtime_version_change()
        output, result = self.prepare("failed-m2", version="0.7.2", reuse_support=m1,
                                      env={**self.env, "FAIL_BUILD": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(output.exists())
        self.assertEqual({str(path.relative_to(m1)): path.read_bytes() for path in m1.rglob("*") if path.is_file()}, original)

    def test_reuse_support_keeps_current_runtime_lock_prerequisite(self):
        m1 = self.qualified_support_input()
        (self.repo / "elastos/Cargo.lock").unlink()
        self.runtime_version_change()
        self.clear_build_logs()
        output, result = self.prepare("runtime-lock-refused", version="0.7.2", reuse_support=m1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("elastos/Cargo.lock (elastos)", result.stderr)
        self.assertFalse(output.exists())
        calls = [json.loads(line)["args"][0] for line in (self.root / "cargo.log").read_text().splitlines()]
        self.assertNotIn("build", calls)
        self.assertFalse((self.root / "media.log").exists())

    def assert_media_archive(self, output, platform, setup_platform):
        manifest = json.loads((output / "components.json").read_text())
        descriptor = manifest["external"]["media-tools"]["platforms"][setup_platform]
        self.assertEqual(descriptor["install_path"], "tools/media-tools")
        self.assertEqual(descriptor["extract_path"], "media-tools")
        self.assertEqual(descriptor["release_path"], f"media-tools-{setup_platform}.tar.gz")
        archive_path = output / "artifacts" / descriptor["release_path"]
        with tarfile.open(archive_path) as archive:
            info = json.load(archive.extractfile("media-tools/build-info.json"))
            self.assertEqual(info["platform"], setup_platform)
            for name in ("ffmpeg", "ffprobe"):
                member = archive.getmember(f"media-tools/bin/{name}")
                self.assertTrue(member.isfile())
                self.assertEqual(member.mode & 0o111, 0o111)
            for name in ("media-tools-build.py", "build-media-tools.sh"):
                self.assertEqual(archive.extractfile(f"media-tools/sources/{name}").read(),
                                 (self.repo / "scripts" / name).read_bytes())
        result = self.command("python3", "-c",
                              "import runpy, sys; helper = runpy.run_path('scripts/release-platform-input.py'); "
                              "helper['check_archive'](helper['Path'](sys.argv[1]), 'media-tools', "
                              "media_platform=sys.argv[2])", str(archive_path), platform)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_arm64_rejects_unpinned_engine_before_build(self):
        wrong = self.root / "wrong-llama.tar.gz"
        wrong.write_bytes(b"different archive")
        env = {**self.env, "MOCK_OS": "Linux", "MOCK_ARCH": "aarch64",
               "ELASTOS_LLAMA_ARM64_BUNDLE": str(wrong)}
        output, result = self.prepare(env=env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum differs", result.stderr)
        self.assertFalse(output.exists())
        self.assertFalse((self.root / "cargo.log").exists())
        content = bytearray(self.arm64_engine.read_bytes())
        content[-1] ^= 1
        wrong.write_bytes(content)
        output, result = self.prepare("prepared-checksum", env=env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum differs", result.stderr)
        self.assertFalse(output.exists())
        self.assertFalse((self.root / "cargo.log").exists())

    def test_installed_target_check_reads_delayed_output(self):
        (self.root / "mock/rustup").write_text(
            '#!/bin/sh\n'
            'printf "aarch64-apple-darwin\\n"\n'
            'sleep 0.2\n'
            'printf "x86_64-unknown-linux-musl\\naarch64-unknown-linux-musl\\n"\n')
        output, result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((output / "platform-input.json").is_file())

    def test_success_uses_real_packaging_and_receipt(self):
        output, result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        receipt = json.loads((output / "platform-input.json").read_text())
        self.assertEqual(receipt["platform"], "aarch64-darwin")
        self.assertEqual(set(receipt["omitted_platform_components"]), LINUX_ONLY)
        manifest = json.loads((output / "components.json").read_text())
        self.assertEqual(manifest["capsules"], {})
        self.assertNotIn("shell", manifest["external"])
        self.assertFalse((output / "artifacts/shell-darwin-arm64").exists())
        worker = manifest["external"]["elastos-component-worker"]
        self.assertNotIn("capsule_metadata", worker)
        self.assertEqual(worker["platforms"]["darwin-arm64"]["install_path"], "bin/elastos-component-worker")
        self.assertFalse((output / "artifacts/shell-capsule-metadata.tar.gz").exists())
        for info in (manifest["external"]["home"]["platforms"]["*"],
                     worker["platforms"]["darwin-arm64"],
                     manifest["external"]["media-provider"]["capsule_metadata"]["platforms"]["*"]):
            self.assertNotIn("cid", info)
            self.assertNotIn("url", info)
        with tarfile.open(output / "artifacts/home.tar.gz") as archive:
            self.assertFalse(any("secret" in name for name in archive.getnames()))
            self.assertEqual(archive.extractfile("home/browser/index.html").read(), b"tracked-home")
        self.assertFalse((output / "artifacts/home-cli.tar.gz").exists())
        with tarfile.open(output / "artifacts/home-cli-darwin-arm64.tar.gz") as archive:
            renderer = archive.getmember("home-cli/bin/home-cli")
            self.assertTrue(renderer.isfile())
            self.assertEqual(renderer.mode & 0o111, 0o111)
            self.assertEqual(archive.extractfile(renderer).read()[:4], b"\xcf\xfa\xed\xfe")
        self.assert_media_archive(output, "aarch64-darwin", "darwin-arm64")
        self.assertEqual(json.loads((self.root / "media.log").read_text()), {
            "output": str(Path(self.env["CARGO_TARGET_DIR"]) / "media-tools/darwin-arm64"),
            "platform": "darwin-arm64"})
        result = self.command("python3", "scripts/release-platform-input.py", "verify", str(output))
        self.assertEqual(result.returncode, 0, result.stderr)
        commands = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()]
        builds = [entry for entry in commands if entry["args"][0] == "build"]
        self.assertEqual([build["args"][-1] for build in builds[:3]],
                         ["elastos-direct-line", "elastos-component-worker", "elastos"])
        self.assertTrue(builds[2]["worker"].endswith("/release/elastos-component-worker"))
        self.assertEqual(len(builds), 5 + len(self.native) - len(LINUX_ONLY))
        for build in builds:
            self.assertIn("--locked", build["args"])
            self.assertNotIn("--target", build["args"])
            self.assertEqual(build["target_dir"], self.env["CARGO_TARGET_DIR"])
        before = (output / "platform-input.json").read_bytes()
        _, refused = self.prepare()
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("Output already exists", refused.stderr)
        self.assertEqual((output / "platform-input.json").read_bytes(), before)

    def test_walletconnect_operator_config_and_bundle_enter_the_verified_release(self):
        project = self.root / "operator-project"
        project.write_text("fixture-project-id")
        project.chmod(0o600)
        output, result = self.prepare(env={**self.env, "ELASTOS_WALLETCONNECT_PROJECT_FILE": str(project)})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        with tarfile.open(output / "artifacts/wallet-walletconnect.tar.gz") as archive:
            self.assertEqual(archive.extractfile("wallet-walletconnect/browser/index.html").read(),
                             b"tracked-wallet-walletconnect")
            sdk = archive.extractfile("wallet-walletconnect/vendor/reown-appkit.js").read()
            config = json.loads(archive.extractfile("wallet-walletconnect/vendor/connector.json").read())
            self.assertEqual(archive.getmember("wallet-walletconnect/vendor/connector.json").mode & 0o777, 0o600)
        self.assertEqual(config["project_id"], "fixture-project-id")
        self.assertEqual(config["sdk_sha256"], hashlib.sha256(sdk).hexdigest())
        result = self.command("python3", "scripts/release-platform-input.py", "verify", str(output))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_sealed_walletconnect_adds_the_project_to_the_one_shared_build(self):
        app = self.repo / "capsules/wallet-walletconnect"
        sealed = app / "sealed"
        # The earlier page stays in the tree beside it, and the release leaves it there.
        sealed.rename(self.root / "stand-in")
        shutil.move(self.root / "stand-in/browser", app / "browser")
        shutil.move(self.root / "stand-in/capsule.json", app / "capsule.json")
        sealed.mkdir()
        source = SOURCE / "capsules/wallet-walletconnect/sealed"
        shutil.copyfile(source / "capsule.json", sealed / "capsule.json")
        shutil.copytree(source / "icons", sealed / "icons")
        compiler = self.repo / "scripts/build-component-capsule.sh"
        compiler.write_text('#!/bin/sh\nprintf "%s" "$MOCK_ARCH" > "$1/wallet-walletconnect.component.wasm"\n')
        compiler.chmod(0o755)
        with (self.repo / ".gitignore").open("a") as excluded:
            excluded.write("*.component.wasm\n")
        self.commit("sealed connector fixture")
        apps = self.root / "compiled"
        build = {**self.env, "MOCK_ARCH": "x86_64"}
        del build["ELASTOS_WALLETCONNECT_PROJECT_FILE"]
        result = self.command("/bin/bash", "scripts/build-release-components.sh", "0.7.1", str(apps), env=build)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        output = self.root / "prepared"
        result = self.command("/bin/bash", "scripts/prepare-release-platform.sh", "--version", "0.7.1",
                              "--output", str(output), "--components", str(apps), env={**self.env, "MOCK_ARCH": "arm64"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        with tarfile.open(output / "artifacts/wallet-walletconnect.tar.gz") as archive:
            self.assertEqual(archive.extractfile("wallet-walletconnect/wallet-walletconnect.component.wasm").read(),
                             b"x86_64")
            self.assertFalse(any(p.startswith("wallet-walletconnect/browser/") or p.endswith(".js")
                                 for p in archive.getnames()))
            config = archive.getmember("wallet-walletconnect/vendor/connector.json")
            self.assertEqual(config.mode & 0o777, 0o600)
            saved = json.loads(archive.extractfile(config).read())
            self.assertEqual(saved["project_id"], "fixture-project-id")
            sdk = (app / "vendor/reown-appkit.js").read_bytes()
            self.assertEqual(saved["sdk_sha256"], hashlib.sha256(sdk).hexdigest())

    def without_walletconnect_number(self, root):
        """The same input as packed without the project number, with matching hashes everywhere."""
        path = root / "artifacts/wallet-walletconnect.tar.gz"
        kept = io.BytesIO()
        with tarfile.open(path) as old, tarfile.open(fileobj=kept, mode="w:gz") as new:
            for member in old.getmembers():
                if not member.name.endswith("/connector.json"):
                    new.addfile(member, old.extractfile(member) if member.isfile() else None)
        path.write_bytes(kept.getvalue())
        record = {"sha256": hashlib.sha256(kept.getvalue()).hexdigest(), "size": len(kept.getvalue())}
        components = json.loads((root / "components.json").read_text())
        components["external"]["wallet-walletconnect"]["platforms"]["*"].update(
            checksum="sha256:" + record["sha256"], size=record["size"])
        (root / "components.json").write_text(json.dumps(components))
        receipt = json.loads((root / "platform-input.json").read_text())
        receipt["files"]["artifacts/wallet-walletconnect.tar.gz"].update(record)
        data = (root / "components.json").read_bytes()
        receipt["files"]["components.json"].update(sha256=hashlib.sha256(data).hexdigest(), size=len(data))
        (root / "platform-input.json").write_text(json.dumps(receipt))
        verified = self.command("python3", "scripts/release-platform-input.py", "verify", str(root))
        self.assertEqual(verified.returncode, 0, verified.stderr)

    def test_a_release_without_a_walletconnect_number_stops_before_it_builds(self):
        project = self.root / "refused-project"
        for case, number in (("unset", None), ("absent", None), ("empty", ""), ("short", "wc-7x"),
                             ("two words", "refused number-of-people")):
            with self.subTest(case=case):
                env = {**self.env, "ELASTOS_WALLETCONNECT_PROJECT_FILE": str(project)}
                if case == "unset":
                    del env["ELASTOS_WALLETCONNECT_PROJECT_FILE"]
                if number is not None:
                    project.write_text(number)
                output, result = self.prepare(env=env)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stderr, "The WalletConnect project number is missing or not valid: "
                    "set ELASTOS_WALLETCONNECT_PROJECT_FILE to the file that holds it, "
                    "or people lose WalletConnect with this release.\n")
                if number:
                    self.assertNotIn(number, result.stdout + result.stderr)
                self.assertFalse((self.root / "cargo.log").exists())
                self.assertFalse(output.exists())

    def test_an_update_does_not_reuse_support_without_a_walletconnect_number(self):
        m1 = self.qualified_support_input()
        self.without_walletconnect_number(m1)
        self.runtime_version_change()
        self.clear_build_logs()
        output, result = self.prepare("m2", version="0.7.2", reuse_support=m1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the WalletConnect project number in this release is missing or not valid", result.stderr)
        self.assertFalse((self.root / "cargo.log").exists())
        self.assertFalse(output.exists())

    def test_unsigned_preparation_refuses_inputs_without_a_walletconnect_number(self):
        output, result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        helper = self.root / "bundle-cid"
        helper.write_text("#!/bin/sh\nexit 1\n")
        # The provider answers with its own refusal: an input that passes gets that far, and no further.
        provider = self.root / "ipfs-provider"
        provider.write_text('#!/bin/sh\ncat >/dev/null\necho \'{"status":"error","code":"fixture","message":"provider reached"}\'\n')
        for path in (helper, provider):
            path.chmod(0o755)
        env = {**self.env, "ELASTOS_BUNDLE_CID_BIN": str(helper), "ELASTOS_DATA_DIR": str(self.root / "data")}
        refusal = "the WalletConnect project number in this release is missing or not valid"
        def publish():
            unsigned = self.root / "unsigned"
            result = self.command("/bin/bash", "scripts/publish-release.sh", "--version", "0.7.1", "--channel", "canary",
                                  "--prepare-only", str(unsigned), "--publisher-did", "did:key:fixture",
                                  "--ipfs-provider-bin", str(provider), "--preview-platform", "aarch64-darwin",
                                  "--platform-input", f"aarch64-darwin={output}", env=env)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(unsigned.exists())
            self.assertNotIn("fixture-project-id", result.stdout + result.stderr)
            return result.stderr
        passed = publish()
        self.assertIn("provider reached", passed)
        self.assertNotIn(refusal, passed)
        self.without_walletconnect_number(output)
        stopped = publish()
        self.assertIn(refusal, stopped)
        self.assertNotIn("provider reached", stopped)

    def test_a_build_from_source_says_that_it_got_no_walletconnect_number(self):
        said = "No WalletConnect project number was given (ELASTOS_WALLETCONNECT_PROJECT_FILE is not set): a Home that has none will not offer WalletConnect"
        pack = 'source scripts/publish-release.sh; TMPDIR="$1"; build_packaged_capsule_archive fixture wallet-walletconnect'
        source = (SOURCE / "scripts/setup-source-home.sh").read_text()
        step = "if " + source.split("\ninstall_app_capsules\nif ", 1)[1].split("\nfi\n", 1)[0] + "\nfi\n"
        home = self.root / "source-home/capsules/wallet-walletconnect"
        shutil.copytree(self.repo / "capsules/wallet-walletconnect/sealed", home)
        # This Home already has a number of its own, which Home reads first, so WalletConnect stays.
        own = self.root / "source-home/ElastOS/SystemServices/WalletConnect/config.json"
        own.parent.mkdir(parents=True)
        own.write_text('{"project_id": "own-project-id"}')
        without = {key: value for key, value in self.env.items() if key != "ELASTOS_WALLETCONNECT_PROJECT_FILE"}
        for name, script, argument in (("archive", pack, self.root),
                                       ("source home", 'ROOT="$PWD" DATA_DIR="$1"\n' + step, self.root / "source-home")):
            for env, times in ((without, 1), (self.env, 0)):
                with self.subTest(name=name, times=times):
                    result = self.command("/bin/bash", "-euc", script, "fixture", str(argument), env=env)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual((result.stdout + result.stderr).count(said), times)
                    self.assertNotIn("WalletConnect will not be there", result.stdout + result.stderr)
                    self.assertNotIn("fixture-project-id", result.stdout + result.stderr)
                    if name == "archive":
                        self.assertEqual(result.stdout.splitlines(),
                                         [str(self.root / "support-assets-fixture/wallet-walletconnect.tar.gz")])

    def test_a_release_without_the_catalogue_or_the_community_network_stops_before_it_builds(self):
        whole = json.loads((self.repo / "components.json").read_text())
        for pin in ("model_catalog", "collaboration_network"):
            with self.subTest(pin=pin):
                (self.repo / "components.json").write_text(json.dumps({k: v for k, v in whole.items() if k != pin}))
                self.commit("without " + pin)
                output, result = self.prepare()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("must pin the model catalogue and the Community network", result.stderr)
                self.assertFalse((self.root / "cargo.log").exists())
                self.assertFalse(output.exists())

    def test_a_release_without_a_meeting_point_says_so(self):
        said = "This release has no meeting point (RELEASE_CARRIER_RELAY_URL is empty)"
        for name, address, times in (("direct", "", 1), ("met", "https://meeting.fixture:4433/", 0)):
            with self.subTest(name=name):
                _, result = self.prepare(name, env={**self.env, "RELEASE_CARRIER_RELAY_URL": address})
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stderr.count(said), times)

    def test_packaging_refuses_a_projection_with_microvm_type(self):
        path = self.repo / "capsules/home-cli/capsule.json"
        manifest = json.loads(path.read_text())
        manifest["type"] = "microvm"
        path.write_text(json.dumps(manifest))
        self.commit("contradictory projection fixture")
        output, result = self.prepare()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Unsupported packaged app capsule type for home-cli: microvm", result.stderr)
        self.assertFalse(output.exists())

    def test_source_home_refuses_a_projection_with_microvm_type(self):
        path = self.repo / "capsules/home-cli/capsule.json"
        manifest = json.loads(path.read_text())
        manifest["type"] = "microvm"
        path.write_text(json.dumps(manifest))
        source = (SOURCE / "scripts/setup-source-home.sh").read_text()
        function = "capsule_runtime_abi() {" + source.split("capsule_runtime_abi() {", 1)[1].split("\n}\n", 1)[0] + "\n}\n"
        result = self.command("/bin/bash", "-euc", function + '\ncapsule_runtime_abi "$1"\n', "fixture", str(path))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("projection execution requires type=wasm (legacy) or web-projection", result.stderr)

    def test_build_failure_removes_stage_and_preserves_missing_output(self):
        output, result = self.prepare(env={**self.env, "FAIL_BUILD": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(output.exists())

    def test_symlink_parent_prepares_verified_input_at_canonical_path(self):
        parent = self.root / "canonical-output"
        parent.mkdir()
        alias = self.root / "output-alias"
        alias.symlink_to(parent, target_is_directory=True)
        output, result = self.prepare("output-alias/prepared")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        canonical = parent / "prepared"
        self.assertEqual(output.resolve(), canonical)
        verified = self.command("python3", "scripts/release-platform-input.py", "verify", str(canonical))
        self.assertEqual(verified.returncode, 0, verified.stdout + verified.stderr)
        self.assertEqual(list(parent.glob(".release-platform.*")), [])

    def test_symlink_parent_preserves_final_entry_and_checks_before_staging(self):
        parent = self.root / "canonical-output"
        parent.mkdir()
        (self.root / "output-alias").symlink_to(parent, target_is_directory=True)
        existing = parent / "existing"
        existing.mkdir()
        (existing / "owned.txt").write_text("preserve")
        (parent / "dangling").symlink_to(parent / "absent-target")
        for name in ("existing", "dangling"):
            with self.subTest(name=name):
                _, result = self.prepare("output-alias/" + name)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Output already exists", result.stderr)
                self.assertFalse((self.root / "cargo.log").exists())
                self.assertEqual(list(parent.glob(".release-platform.*")), [])
        self.assertEqual((existing / "owned.txt").read_text(), "preserve")
        self.assertTrue((parent / "dangling").is_symlink())
        (self.repo / "components.json").write_text("dirty")
        _, result = self.prepare("output-alias/new-parent/prepared")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Source checkout must be clean", result.stderr)
        self.assertFalse((parent / "new-parent").exists())
        self.assertFalse((self.root / "cargo.log").exists())

    def test_media_build_failure_removes_stage_and_preserves_missing_output(self):
        output, result = self.prepare(env={**self.env, "FAIL_MEDIA_BUILD": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("fixture media build failure", result.stderr)
        self.assertFalse(output.exists())

    def test_source_home_installs_renderer_after_copying_capsule_tree(self):
        source = (SOURCE / "scripts/setup-source-home.sh").read_text()
        names = ("cargo_target_root_for_manifest", "cargo_built_binary_path", "capsule_entrypoint",
                 "capsule_runtime_abi", "is_runtime_projection_capsule", "is_content_data_capsule",
                 "app_source_dir", "copy_capsule_tree", "install_app_capsules")
        functions = "\n".join(name + "() {" + source.split(name + "() {", 1)[1]
                              .split("\n}\n", 1)[0] + "\n}\n" for name in names)
        built = self.root / "built/release/home-cli"
        built.parent.mkdir(parents=True)
        built.write_bytes(b"rebuilt renderer")
        built.chmod(0o755)
        stale = self.repo / "capsules/home-cli/bin/home-cli"
        stale.parent.mkdir()
        stale.write_bytes(b"stale ignored source renderer")
        data = self.root / "source-home-data"
        env = {**self.env, "ROOT": str(self.repo), "DATA_DIR": str(data),
               "CARGO_TARGET_DIR": str(self.root / "built")}
        result = self.command("/bin/bash", "-euc", functions +
                              "\nAPP_CAPSULES=(home-cli)\ninstall_app_capsules\n", env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        installed = data / "capsules/home-cli/bin/home-cli"
        self.assertEqual(installed.read_bytes(), built.read_bytes())
        self.assertEqual(installed.stat().st_mode & 0o111, 0o111)
        self.assertFalse((data / "bin/home-cli").exists())

    def test_development_archives_carry_the_built_renderer(self):
        supplied = os.environ.get("ELASTOS_TEST_HOME_CLI_RENDERER")
        renderer = Path(supplied) if supplied else self.root / "renderer"
        if not supplied:
            renderer.write_bytes(b"renderer fixture")
            renderer.chmod(0o755)
        for script in ("home-frontdoor-smoke.sh", "local-carrier-setup-smoke.sh"):
            with self.subTest(script=script):
                source = (SOURCE / "scripts" / script).read_text()
                function = "def write_capsule_archive" + source.split("def write_capsule_archive", 1)[1].split(
                    '\nwrite_capsule_archive(', 1)[0]
                artifacts = self.root / script
                artifacts.mkdir()
                descriptor = {"release_path": "home-cli-darwin-arm64.tar.gz"}
                scope = {"json": json, "os": os, "pathlib": __import__("pathlib"),
                         "tarfile": tarfile, "hashlib": hashlib, "artifacts_dir": artifacts,
                         "platform_info": lambda name: descriptor}
                exec(compile(function, script, "exec"), scope)
                with patch.dict(os.environ, {"HOME_CLI_RENDERER": str(renderer)}):
                    scope["write_capsule_archive"]("home-cli", self.repo / "capsules/home-cli")
                archive = artifacts / descriptor["release_path"]
                self.assertEqual(descriptor["checksum"], "sha256:" + hashlib.sha256(archive.read_bytes()).hexdigest())
                installed = artifacts / "data/capsules"
                installed.mkdir(parents=True)
                result = self.command("tar", "xzf", str(archive), "-C", str(installed))
                self.assertEqual(result.returncode, 0, result.stderr)
                native = installed / "home-cli/bin/home-cli"
                self.assertEqual(native.read_bytes(), renderer.read_bytes())
                self.assertEqual(native.stat().st_mode & 0o111, 0o111)
                with patch.dict(os.environ, {"HOME_CLI_RENDERER": str(self.root / "missing-renderer")}):
                    with self.assertRaisesRegex(SystemExit, "missing built Home CLI renderer"):
                        scope["write_capsule_archive"]("home-cli", self.repo / "capsules/home-cli")

    def test_source_frontdoor_proves_start_without_shell(self):
        source = (SOURCE / "scripts/home-frontdoor-smoke.sh").read_text()
        opt_in = source.index('printf \'dev_mode = true\\n\' > "$SOURCE_RUNTIME_DATA_DIR/config.toml"')
        # The source Home serves its installed, signed Runtime, not the debug build.
        start = source.index('"$SOURCE_RUNTIME_DATA_DIR/bin/elastos" serve --addr')
        check = source.index("grep -Fq 'Spawned shell capsule' \"$SOURCE_RUNTIME_LOG\"")
        self.assertNotIn("elastos/target/release/shell", source)
        self.assertLess(opt_in, start)
        self.assertGreater(check, start)
        self.assertIn('source Home still uses the retired helper', source)

    def test_development_manifests_bind_the_managed_media_archive(self):
        archive = self.root / "media-tools.tar.gz"
        archive.write_bytes(b"already-validated native media archive")
        for script in ("home-frontdoor-smoke.sh", "local-carrier-setup-smoke.sh"):
            with self.subTest(script=script):
                source = (SOURCE / "scripts" / script).read_text()
                block = 'media_info = platform_info("media-tools")' + source.split(
                    'media_info = platform_info("media-tools")', 1)[1].split(
                    "\ndef write_capsule_archive", 1)[0].split(
                    '\ncache = pathlib.Path', 1)[0].split(
                    '\nif platform == "linux-arm64":', 1)[0]
                artifacts = self.root / script
                artifacts.mkdir()
                descriptor = {"release_path": "media-tools-darwin-arm64.tar.gz"}
                scope = {"os": os, "shutil": shutil, "hashlib": hashlib,
                         "artifacts_dir": artifacts, "platform_info": lambda name: descriptor}
                with patch.dict(os.environ, {"MEDIA_TOOLS_ARCHIVE": str(archive)}):
                    exec(compile(block, script, "exec"), scope)
                staged = artifacts / descriptor["release_path"]
                self.assertEqual(staged.read_bytes(), archive.read_bytes())
                self.assertEqual(descriptor["checksum"], "sha256:" + hashlib.sha256(archive.read_bytes()).hexdigest())
                self.assertEqual(descriptor["size"], archive.stat().st_size)
                with patch.dict(os.environ, {"MEDIA_TOOLS_ARCHIVE": str(self.root / "missing-archive")}):
                    with self.assertRaises(FileNotFoundError):
                        exec(compile(block, script, "exec"), scope)

    def test_arm64_carrier_fixture_stages_the_pinned_engine_archive(self):
        script = "local-carrier-setup-smoke.sh"
        source = (SOURCE / "scripts" / script).read_text()
        marker = 'if platform in ("linux-arm64", "linux-amd64"):'
        block = marker + source.split(marker, 1)[1].split("\ndef write_capsule_archive", 1)[0]
        recipes_path = self.repo / "scripts/release-upstream-recipes.json"
        recipes = json.loads(recipes_path.read_bytes())
        for recipe in recipes['recipes']:
            for item in recipe['license']['files']:
                item['source']['path'] = str(self.repo / item['source']['path'])
        recipes_path.write_text(json.dumps(recipes))
        spec = importlib.util.spec_from_file_location('carrier_fixture_upstream',
                                                    self.repo / "scripts/release-upstream-input.py")
        upstream = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(upstream)
        for platform, engine, env_key in (
            ("linux-arm64", self.arm64_engine, "ELASTOS_LLAMA_ARM64_BUNDLE"),
            ("linux-amd64", self.amd64_engine, "ELASTOS_LLAMA_AMD64_BUNDLE"),
        ):
            with self.subTest(platform=platform):
                artifacts = self.root / ("carrier-artifacts-" + platform)
                artifacts.mkdir()
                manifest = json.loads((self.repo / "components.json").read_text())
                descriptor = manifest["external"]["llama-server"]["platforms"][platform]
                scope = {"platform": platform, "artifacts_dir": artifacts,
                         "platform_info": lambda name: descriptor, "os": os, "pathlib": __import__("pathlib"),
                         "shutil": shutil, "hashlib": hashlib, "json": json, "tempfile": tempfile,
                         "root": self.repo, "cache": self.root / ("upstream-cache-" + platform), "upstream": upstream,
                         "manifest": manifest}
                with patch.dict(os.environ, {env_key: str(engine)}):
                    exec(compile(block, script, "exec"), scope)
                staged = artifacts / descriptor["release_path"]
                self.assertEqual(descriptor['release_path'], 'llama-server-' + platform + '.tar.gz')
                self.assertEqual(descriptor['checksum'], 'sha256:' + hashlib.sha256(staged.read_bytes()).hexdigest())
                self.assertNotEqual(staged.read_bytes(), engine.read_bytes())
                with tarfile.open(staged) as capsule, tarfile.open(engine) as original:
                    for name in ('llama-server', 'libllama.so'):
                        path = 'llama-b10516/' + name
                        self.assertEqual(capsule.extractfile(path).read(), original.extractfile(path).read())
                    self.assertEqual(capsule.extractfile('llama-b10516/LICENSE').read(),
                                     (self.repo / 'scripts/fixture-license.txt').read_bytes())
                    metadata = json.load(capsule.extractfile('llama-b10516/capsule.json'))
                    self.assertEqual((metadata['role'], metadata['type']), ('content', 'data'))
                    self.assertIsNotNone(capsule.getmember('llama-b10516/PROVENANCE.json'))
                metadata = manifest['external']['llama-server']['capsule_metadata']['platforms'][platform]
                self.assertEqual(metadata['checksum'], descriptor['checksum'])
                self.assertEqual(metadata['size'], staged.stat().st_size)
                self.assertNotIn('strategy', descriptor)
                wrong = self.root / ("wrong-engine-" + platform + ".tar.gz")
                data = bytearray(engine.read_bytes())
                data[-1] ^= 1
                wrong.write_bytes(data)
                # A fresh cache exercises admission of the supplied bytes.
                scope['cache'] = self.root / ('wrong-upstream-cache-' + platform)
                with patch.dict(os.environ, {env_key: str(wrong)}):
                    with self.assertRaisesRegex(ValueError, "upstream input checksum mismatch"):
                        exec(compile(block, script, "exec"), scope)

    def test_linux_preparation_refuses_missing_engine_archive_before_recording(self):
        source = (SOURCE / "scripts/prepare-release-platform.sh").read_text()
        marker = 'if [[ "$SETUP_PLATFORM" == linux-*'
        block = marker + source.rsplit(marker, 1)[1].split(
            '\npython3 scripts/release-platform-input.py record', 1)[0]
        for platform in ("linux-arm64", "linux-amd64"):
            for mode in ("fresh", "reuse"):
                with self.subTest(platform=platform, mode=mode):
                    staging = self.root / (platform + '-' + mode)
                    (staging / 'artifacts').mkdir(parents=True)
                    env = {**self.env, 'SETUP_PLATFORM': platform, 'STAGING': str(staging),
                           'REUSE_SUPPORT': '' if mode == 'fresh' else str(self.root / 'retained-support')}
                    result = self.command('/bin/bash', '-e', '-c',
                                          'die() { echo "$*" >&2; exit 1; }\n' + block, env=env)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('Prepared Linux engine archive is missing', result.stderr)

    def test_linux_preparation_refuses_an_engine_without_the_library_of_one_processor(self):
        source = (SOURCE / "scripts/prepare-release-platform.sh").read_text()
        marker = 'if [[ "$SETUP_PLATFORM" == linux-*'
        block = marker + source.rsplit(marker, 1)[1].split('\npython3 scripts/release-platform-input.py record', 1)[0]
        artifacts = self.root / "processors/artifacts"
        artifacts.mkdir(parents=True)
        env = {**self.env, "MOCK_OS": "Linux", "MOCK_ARCH": "x86_64", "SETUP_PLATFORM": "linux-amd64", "STAGING": str(artifacts.parent)}
        for missing in (None, "haswell"):
            with tarfile.open(self.amd64_engine) as whole, \
                 tarfile.open(artifacts / "llama-server-linux-amd64.tar.gz", "w:gz") as archive:
                for member in whole:
                    if member.name != f"llama-b10516/libggml-cpu-{missing}.so":
                        archive.addfile(member, whole.extractfile(member))
            result = self.command("/bin/bash", "-e", "-c", block, env=env)
            self.assertEqual(result.returncode == 0, missing is None, result.stderr)
        self.assertIn("differ from the list: haswell", result.stderr)

    def test_demo_rejects_old_input_and_overlays_selected_platform(self):
        source = (SOURCE / "scripts/home-demo-local.sh").read_text()
        body = source.split('    "$SETUP_PLATFORM" <<\'PY\'\n', 1)[1].split("\nPY\n", 1)[0]
        installed = self.root / "installed-components.json"
        output = self.root / "demo-components.json"
        native_info = {"release_path": "home-cli-linux-amd64.tar.gz", "extract_path": "home-cli"}
        installed.write_text(json.dumps({"external": {
            "home-cli": {"platforms": {"*": {"release_path": "home-cli.tar.gz"}}},
            "elastos-component-worker": {"platforms": {"*": {"checksum": "sha256:published-worker"}}},
        }}))
        command = ["python3", "-", str(self.repo / "components.json"), str(installed), str(output), "linux-amd64"]
        result = subprocess.run(command, input=body, text=True, capture_output=True, env=self.env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Published Home CLI input is incompatible", result.stderr)
        self.assertFalse(output.exists())
        data = json.loads(installed.read_text())
        data["external"]["home-cli"]["platforms"] = {"linux-amd64": native_info}
        installed.write_text(json.dumps(data))
        result = subprocess.run(command, input=body, text=True, capture_output=True, env=self.env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing managed media tools", result.stderr)
        data["external"]["media-tools"] = {"platforms": {"linux-amd64": {
            "release_path": "media-tools-linux-amd64.tar.gz", "extract_path": "media-tools"}}}
        installed.write_text(json.dumps(data))
        result = subprocess.run(command, input=body, text=True, capture_output=True, env=self.env)
        self.assertEqual(result.returncode, 0, result.stderr)
        prepared = json.loads(output.read_text())
        self.assertEqual(prepared["external"]["elastos-component-worker"]["platforms"]["linux-amd64"],
                         {"checksum": "sha256:published-worker"})
        self.assertEqual(prepared["external"]["home-cli"]["platforms"]["linux-amd64"], native_info)

    def test_linux_missing_locks_stops_before_build(self):
        output, result = self.prepare(env={**self.env, "MOCK_OS": "Linux", "MOCK_ARCH": "x86_64"})
        self.assertNotEqual(result.returncode, 0)
        for name in LINUX_ONLY:
            self.assertIn(f"capsules/{name}/Cargo.lock ({name})", result.stderr)
        self.assertFalse(output.exists())
        calls = [json.loads(line)["args"][0] for line in (self.root / "cargo.log").read_text().splitlines()]
        self.assertNotIn("build", calls)

    def linux_env(self, platform, **extra):
        # A build has one toolchain; the fake one names itself the same way every time.
        return {**self.env, "MOCK_OS": "Linux", "MOCK_ARCH": platform.partition("-")[0],
                "MOCK_GLIBC_PROGRAM": glibc_programs.glibc_program(platform).hex(), **extra}

    def build_glibc(self, platform, name="glibc", version="0.7.1", **extra):
        output = self.root / name
        result = self.command("/bin/bash", "scripts/build-glibc-runtime.sh", "--version", version,
                              "--output", str(output), env=self.linux_env(platform, **extra))
        self.assertEqual(list(self.root.glob(".glibc-runtime.*")), [], "temporary sibling leaked")
        return output, result

    def prepare_linux(self, name, platform, *options, version="0.7.1", **extra):
        output = self.root / name
        result = self.command("/bin/bash", "scripts/prepare-release-platform.sh", "--version", version,
                              "--output", str(output), *options, env=self.linux_env(platform, **extra))
        self.assertEqual(list(self.root.glob(".release-platform.*")), [], "temporary sibling leaked")
        return output, result

    def test_a_linux_release_input_has_both_runtimes_and_a_new_version_its_own(self):
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        self.commit("reviewed fixture locks")
        for platform, target in (("x86_64-linux", "x86_64-unknown-linux-gnu"), ("aarch64-linux", "aarch64-unknown-linux-gnu")):
            with self.subTest(platform=platform):
                name = f"artifacts/elastos-{platform}-glibc"
                self.clear_build_logs()
                built, result = self.build_glibc(platform, "glibc-N-" + platform)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                module, worker, build = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()
                                 if json.loads(line)["args"][0] == "build"]
                self.assertEqual(module["args"], ["build", "--locked", "--release", "--target", target,
                                                  "-p", "elastos-direct-line"])
                self.assertEqual(worker["args"], ["build", "--locked", "--release", "--target", target,
                                                  "-p", "elastos-component-worker", "--bin", "elastos-component-worker"])
                self.assertTrue(build["worker"].endswith(f"/{target}/release/elastos-component-worker"))
                self.assertEqual(build["args"], ["build", "--locked", "--release", "--target", target,
                                                 "-p", "elastos-server", "--bin", "elastos"])
                self.assertTrue(build["direct_line"].endswith(f"/{target}/release/libelastos_direct_line.so"))
                self.assertIn(b"elastos.direct-line/v1/", (built / Path(name).name).read_bytes())
                output, result = self.prepare_linux("both-" + platform, platform, "--glibc-runtime", str(built))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertNotIn("No --glibc-runtime", result.stdout + result.stderr)
                self.assertEqual((output / name).read_bytes(), (built / Path(name).name).read_bytes())
                # The static Runtime cannot load the module, so it does not carry it.
                self.assertNotIn(b"elastos.direct-line/v1/", (output / f"artifacts/elastos-{platform}").read_bytes())
                receipt = json.loads((output / "platform-input.json").read_text())
                self.assertEqual(receipt["files"][name]["sha256"], hashlib.sha256((output / name).read_bytes()).hexdigest())
                self.assertEqual(receipt["build_command"][-2:], ["--glibc-runtime", "<input>"])
                # The next version is built from the same source with the support of this one.
                newer, result = self.build_glibc(platform, "glibc-N1-" + platform, version="0.7.2")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                after, result = self.prepare_linux("next-" + platform, platform, "--glibc-runtime", str(newer),
                                                   "--reuse-support", str(output), version="0.7.2")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertTrue((after / name).read_bytes().endswith(b"0.7.2"))
                self.assertTrue((output / name).read_bytes().endswith(b"0.7.1"))
                # Without a second Runtime the input is the one of before, and the operator is told.
                alone, result = self.prepare_linux("alone-" + platform, platform, "--reuse-support", str(output), version="0.7.2")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("No --glibc-runtime", result.stdout + result.stderr)
                self.assertFalse((alone / name).exists())

    def test_runtime_without_its_preview_worker_is_refused(self):
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        self.commit("reviewed fixture locks")
        for output, result in (
                self.prepare("mac", env={**self.env, "MOCK_NO_WORKER": "1"}),
                self.prepare_linux("musl", "x86_64-linux", MOCK_NO_WORKER="1"),
                self.build_glibc("x86_64-linux", MOCK_NO_WORKER="1")):
            with self.subTest(platform=output.name):
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("does not bring the preview worker", result.stderr)
                self.assertFalse(output.exists())

    def test_a_runtime_that_the_updaters_of_people_refuse_is_no_release(self):
        """2.0.2 fetches no file over its limit. Whoever has it could never update to such a release."""
        common = (Path(__file__).parents[1] / "elastos/crates/elastos-common/src/lib.rs").read_text()
        self.assertIn("pub const MAX_WHOLE_CONTENT_BYTES: usize = 200 * 1024 * 1024;", common)
        limit = 200 * 1024 * 1024
        output, result = self.prepare("just-fits", env={**self.env, "MOCK_RUNTIME_SIZE": str(limit)})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((output / "artifacts/elastos-aarch64-darwin").stat().st_size, limit)
        output, result = self.prepare("too-large", env={**self.env, "MOCK_RUNTIME_SIZE": str(limit + 1)})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no Home could update to it", result.stderr)
        self.assertFalse(output.exists())
        output, result = self.build_glibc("x86_64-linux", "glibc-too-large", MOCK_RUNTIME_SIZE=str(limit + 1))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no Home could update to it", result.stderr)
        self.assertFalse(output.exists())

    def test_a_runtime_brings_the_preview_worker_once(self):
        # It lies there packed: unpacked it takes 13 MB of the 200 MiB that the updaters of 2.0.2 fetch.
        for name, mock, said in (("worker-twice", {"MOCK_WORKERS": "2"}, "brings the preview worker twice"),
                                 ("worker-unpacked-too", {"MOCK_UNPACKED": "1"}, "brings the preview worker twice"),
                                 ("worker-unpacked", {"MOCK_WORKERS": "0", "MOCK_UNPACKED": "1"}, "does not bring")):
            with self.subTest(name):
                output, result = self.prepare(name, env={**self.env, **mock})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(said, result.stderr)
                self.assertFalse(output.exists())

    def test_a_runtime_that_can_load_modules_brings_direct_line_or_is_refused(self):
        output, result = self.prepare("mac-with-it")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(b"elastos.direct-line/v1/", (output / "artifacts/elastos-aarch64-darwin").read_bytes())
        output, result = self.prepare("mac-without-it", env={**self.env, "MOCK_NO_MODULE": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not bring the Direct line module", result.stderr)
        self.assertFalse(output.exists())
        output, result = self.build_glibc("x86_64-linux", "glibc-without-it", MOCK_NO_MODULE="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not bring the Direct line module", result.stderr)
        self.assertFalse(output.exists())

    def test_a_second_runtime_of_another_release_is_refused_before_a_build(self):
        platform = "x86_64-linux"
        built, result = self.build_glibc(platform)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.clear_build_logs()
        def refused(name, reason, *options, **extra):
            output, result = self.prepare_linux(name, platform, *options, **extra)
            self.assertNotEqual(result.returncode, 0, name)
            self.assertIn(reason, result.stderr)
            self.assertFalse(output.exists())
            calls = (self.root / "cargo.log").read_text() if (self.root / "cargo.log").exists() else ""
            self.assertNotIn('"build"', calls)
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        refused("dirty", "Source checkout must be clean", "--glibc-runtime", str(built))
        self.commit("a later commit")
        refused("other-source", "differs from this release input: source", "--glibc-runtime", str(built))
        built, result = self.build_glibc(platform, "again")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.clear_build_logs()
        refused("other-version", "differs from this release input: version", "--glibc-runtime", str(built), version="0.7.2")
        refused("other-relay", "differs from this release input: carrier_relay", "--glibc-runtime", str(built),
                RELEASE_CARRIER_RELAY_URL="https://meeting.fixture:4433/")
        refused("missing", "the second Runtime needs exactly", "--glibc-runtime", str(self.root / "absent"))
        output, result = self.prepare_linux("mac", platform, "--glibc-runtime", str(built), MOCK_OS="Darwin", MOCK_ARCH="arm64")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Only Linux has a second Runtime", result.stderr)

    def test_the_second_runtime_is_built_only_on_its_own_baseline_from_clean_source(self):
        for name, reason, extra in (
                ("newer", "on a system with glibc 2.35 (this one has glibc 2.39)", {"MOCK_GLIBC": "glibc 2.39"}),
                ("older", "on a system with glibc 2.35 (this one has glibc 2.31)", {"MOCK_GLIBC": "glibc 2.31"}),
                ("mac", "is built on Linux", {"MOCK_OS": "Darwin", "MOCK_ARCH": "arm64"})):
            with self.subTest(name=name):
                output, result = self.build_glibc("x86_64-linux", name, **extra)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)
                self.assertFalse(output.exists())
                self.assertFalse((self.root / "cargo.log").exists())
        for name, reason, extra in (
                ("static", "elastos-x86_64-linux-glibc", {"MOCK_GLIBC_PROGRAM": "7f454c46020101" + "00" * 57}),
                ("too new", "requires GLIBC_2.38", {"MOCK_GLIBC_PROGRAM": glibc_programs.glibc_program(versions=("GLIBC_2.38",)).hex()}),
                ("no compiler", "", {"FAIL_BUILD": "1"})):
            with self.subTest(name=name):
                output, result = self.build_glibc("x86_64-linux", name, **extra)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)
                self.assertFalse(output.exists())
        output, result = self.build_glibc("x86_64-linux", "relay", RELEASE_CARRIER_RELAY_URL="https://meeting.fixture:4433/")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(json.loads((output / "glibc-runtime.json").read_text())["carrier_relay"],
                         {"origin": "https://meeting.fixture:4433/", "spki_sha256": ["ab" * 32]})
        (self.repo / "components.json").write_text("dirty")
        output, result = self.build_glibc("x86_64-linux", "dirty")
        self.assertIn("Source checkout must be clean", result.stderr)
        self.assertFalse(output.exists())

    def test_dirty_source_and_existing_symlink_refuse_before_build(self):
        (self.repo / "components.json").write_text("dirty")
        output, result = self.prepare()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Source checkout must be clean", result.stderr)
        self.assertFalse(output.exists())
        self.assertFalse((self.root / "cargo.log").exists())
        output.symlink_to(self.root / "absent-target")
        _, result = self.prepare()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Output already exists", result.stderr)
        self.assertTrue(output.is_symlink())

    def install_rustup_stand_in(self, body):
        path = self.root / "mock/rustup"
        path.write_text(body)
        path.chmod(0o755)

    def test_installed_target_survives_rustup_writing_after_the_match(self):
        self.install_rustup_stand_in(MOCK_RUSTUP_SLOW)
        output, result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((output / "platform-input.json").is_file())

    def test_unreadable_installed_target_list_names_the_reason(self):
        self.install_rustup_stand_in('#!/bin/sh\nexit 17\n')
        output, result = self.prepare()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Could not list installed Rust targets", result.stderr)
        self.assertFalse(output.exists())
        calls = [json.loads(line)["args"][0] for line in (self.root / "cargo.log").read_text().splitlines()]
        self.assertNotIn("build", calls)

    def test_a_release_packs_every_app_that_it_lists(self):
        """An app that components.json lists for every system and no script packs would stop `prepare` after all builds."""
        listed = json.loads((SOURCE / "components.json").read_text())["external"]
        universal = {name for name, row in listed.items() if "*" in row.get("platforms", {})}
        publisher = (SOURCE / "scripts/publish-release.sh").read_text()
        packed = re.search(r"^UNIVERSAL_APPS=\((.*?)\n\)", publisher, re.S | re.M).group(1).split()
        self.assertEqual(sorted(packed), sorted(universal))
        self.assertEqual(sorted(name for name in APPS if name != "home-cli"), sorted(packed))
        self.assertLess({"documents", "helper"}, universal)

    def test_a_compiled_app_is_built_once_for_all_systems(self):
        """Compilers of two systems make other bytes of one source; a release has one file of each app."""
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        app = self.repo / "capsules/documents"
        (app / "capsule.json").write_text(json.dumps({
            "name": "documents", "type": "wasm", "runtime_abi": "elastos.component/v1", "execution": "component",
            "entrypoint": "documents.component.wasm"}))
        compiler = self.repo / "scripts/build-component-capsule.sh"
        compiler.write_text('#!/bin/sh\nprintf "%s-%s" "$MOCK_OS" "$MOCK_ARCH" > "$1/documents.component.wasm"\n')
        compiler.chmod(0o755)
        with (self.repo / ".gitignore").open("a") as ignored:
            ignored.write("*.component.wasm\n")
        self.commit("a compiled app")

        output, result = self.prepare("alone")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Fresh support requires --components, made once for all systems by scripts/build-release-components.sh", result.stderr)
        self.assertTrue(result.stderr.rstrip().endswith("the release would be refused: documents"), result.stderr)
        self.assertFalse((self.root / "cargo.log").exists())
        self.assertFalse(output.exists())

        linux = {**self.env, "MOCK_OS": "Linux", "MOCK_ARCH": "x86_64"}
        apps = self.root / "compiled"
        result = self.command("/bin/bash", "scripts/build-release-components.sh", "0.7.1", str(apps), env=linux)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(sorted(path.name for path in apps.iterdir()), ["documents.capsule.tar.gz", "release-components.json"])

        def with_apps(name, version="0.7.1", env=None, *more):
            output = self.root / name
            return output, self.command("/bin/bash", "scripts/prepare-release-platform.sh", "--version", version,
                                        "--output", str(output), "--components", str(apps), *more, env=env)

        inputs = []
        for platform, host_os, host_arch in (("aarch64-darwin", "Darwin", "arm64"), ("x86_64-linux", "Linux", "x86_64"),
                                             ("aarch64-linux", "Linux", "aarch64")):
            output, result = with_apps(platform, env={**self.env, "MOCK_OS": host_os, "MOCK_ARCH": host_arch})
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual((output / "artifacts/documents.tar.gz").read_bytes(), (apps / "documents.capsule.tar.gz").read_bytes())
            with tarfile.open(output / "artifacts/documents.tar.gz") as archive:
                self.assertEqual(archive.extractfile("documents/documents.component.wasm").read(), b"Linux-x86_64")
            inputs.extend(["--input", f"{platform}={output}"])
        result = self.command("python3", "scripts/release-platform-input.py", "validate-inputs", *inputs)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        self.clear_build_logs()
        for case, version, more, words in (
                ("another version", "0.7.2", (), "are of another source, version or set of apps, or were changed"),
                ("reused support", "0.7.2", ("--reuse-support", str(self.root / "aarch64-darwin")), "--reuse-support keeps its apps")):
            with self.subTest(case=case):
                output, result = with_apps("refused", version, None, *more)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(words, result.stderr)
                self.assertFalse(output.exists())
        with (apps / "documents.capsule.tar.gz").open("ab") as changed:
            changed.write(b"more")
        output, result = with_apps("refused")
        self.assertIn("or were changed", result.stderr)
        (apps / "documents.capsule.tar.gz").unlink()
        output, result = with_apps("refused")
        self.assertIn("are incomplete", result.stderr)
        self.assertFalse(output.exists())
        self.assertFalse((self.root / "cargo.log").exists())

    def test_three_platform_inputs_admit_with_resolved_cache_and_linux_audit(self):
        for name in LINUX_ONLY:
            (self.repo / "capsules" / name / "Cargo.lock").write_text("version = 4\n")
        self.commit("reviewed fixture locks")
        inputs = []
        for platform, setup_platform, host_os, host_arch in (
            ("aarch64-darwin", "darwin-arm64", "Darwin", "arm64"),
            ("x86_64-linux", "linux-amd64", "Linux", "x86_64"),
            ("aarch64-linux", "linux-arm64", "Linux", "aarch64"),
        ):
            env = {**self.env, "MOCK_OS": host_os, "MOCK_ARCH": host_arch}
            del env["CARGO_TARGET_DIR"]
            output, result = self.prepare(platform, env=env)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue((output / f"artifacts/elastos-{platform}").is_file())
            components = json.loads((output / "components.json").read_bytes())
            for worker in ("elastos-component-worker", "elastos-home-icon"):
                artifact = output / "artifacts" / f"{worker}-{setup_platform}"
                self.assertTrue(artifact.is_file(), artifact)
                info = components["external"][worker]["platforms"][setup_platform]
                self.assertEqual(info["install_path"], f"bin/{worker}")
                self.assertEqual(info["release_path"], artifact.name)
                self.assertEqual(info["checksum"], "sha256:" + hashlib.sha256(artifact.read_bytes()).hexdigest())
            self.assert_media_archive(output, platform, setup_platform)
            if platform == "aarch64-linux":
                prepared = json.loads((output / "components.json").read_bytes())
                descriptor = prepared["external"]["llama-server"]["platforms"]["linux-arm64"]
                self.assertFalse(any(field in descriptor for field in ("strategy", "url", "cid")))
                with tarfile.open(self.arm64_engine) as original, tarfile.open(output / "artifacts" / descriptor["release_path"]) as capsule:
                    for name in ("llama-server", "libllama.so"):
                        relative = "llama-b10516/" + name
                        self.assertEqual(capsule.extractfile(relative).read(), original.extractfile(relative).read())
                        self.assertEqual(capsule.getmember(relative).mode, original.getmember(relative).mode)
                self.assertTrue((output / "upstream-recipes.json").is_file())
                self.assertTrue((output / "upstream-input.json").is_file())
            inputs.extend(["--input", f"{platform}={output}"])
        media_calls = [json.loads(line) for line in (self.root / "media.log").read_text().splitlines()]
        self.assertEqual(media_calls, [
            {"output": str(Path(self.env["MOCK_TARGET"]) / "media-tools" / platform), "platform": platform}
            for platform in ("darwin-arm64", "linux-amd64", "linux-arm64")])
        result = self.command("python3", "scripts/release-platform-input.py", "validate-inputs", *inputs)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("--platform x86_64-linux", (self.root / "audit.log").read_text())
        self.assertIn("--platform aarch64-linux", (self.root / "audit.log").read_text())
        calls = [json.loads(line) for line in (self.root / "cargo.log").read_text().splitlines()]
        self.assertTrue(any(entry["args"][0] == "metadata" for entry in calls))
        for call in calls:
            if call["args"][0] == "build":
                self.assertEqual(call["target_dir"], self.env["MOCK_TARGET"])
        failed, result = self.prepare("audit-refused", env={**env, "FAIL_AUDIT": "1"})
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(failed.exists())


if __name__ == "__main__":
    unittest.main()
