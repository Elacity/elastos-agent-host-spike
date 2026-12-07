#!/usr/bin/env python3
"""Build Documents with both entry points across distinct source locations.

Run under the repository's heavy-build lease after building the Runtime CLI.
Each Cargo child inherits explicit offline mode. An optional evidence directory
retains components and command receipts; source copies and build outputs expire
with this test.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PREVIOUS_DOCUMENTS_SHA256 = "24e37cb4796bd59af6d5fe69c87def4a298a17716b558babe86a748bef53ee4b"
PREVIOUS_DOCUMENTS_BYTES = 129744
ACCEPTED_DOCUMENTS_APPROVAL = "CTO ruling 8 Dec 2026"
# Accepted staged identity: one workspace root makes local Cargo SourceIds
# checkout-relative. The former package-root build hashed external path deps.
ACCEPTED_DOCUMENTS_SHA256 = "c65d302eac4a954510fe5e7000c8b162ce7f8d582a0cfdc2a3e09426a81ee80c"
ACCEPTED_DOCUMENTS_BYTES = 131098
ACCEPTED_DOCUMENTS_REASON = (
    "Documents now uses elastos build-capsule with a byte-identical local WIT copy "
    "instead of the old shell builder, changing the staged Cargo workspace identity."
)
BASELINE_RUSTC = "rustc 1.95.0 (59807616e 2026-04-14)"
BASELINE_HOST = "host: aarch64-apple-darwin"
BASELINE_HOSTS = (BASELINE_HOST, "host: x86_64-unknown-linux-gnu", "host: aarch64-unknown-linux-gnu")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path, default=ROOT / "elastos/target/debug/elastos")
    parser.add_argument("--evidence", type=Path)
    parser.add_argument("--expected-sha256", help="Reviewed Documents identity for another compiler/host")
    parser.add_argument("--expected-bytes", type=int, help="Reviewed Documents byte length for another compiler/host")
    args = parser.parse_args()
    if (args.expected_sha256 is None) != (args.expected_bytes is None):
        parser.error("supply both --expected-sha256 and --expected-bytes")
    if args.expected_bytes is not None and args.expected_bytes <= 0:
        parser.error("--expected-bytes must be positive")
    compiler_env = {key: value for key, value in os.environ.items()
                    if not key.startswith("CARGO_PROFILE_") and key not in
                    ("RUSTUP_TOOLCHAIN", "RUSTC", "CARGO_BUILD_RUSTC")}
    compiler_env.update(RUSTUP_AUTO_INSTALL="0", RUSTUP_TOOLCHAIN="1.95.0")
    compiler = subprocess.check_output(["rustc", "--version", "--verbose"], text=True,
                                       env=compiler_env, cwd=ROOT)
    expected = args.expected_sha256
    expected_bytes = args.expected_bytes
    if expected is None:
        assert compiler.splitlines()[0] == BASELINE_RUSTC and any(host in compiler.splitlines() for host in BASELINE_HOSTS), (
            "this compiler needs reviewed --expected-sha256 and --expected-bytes baselines")
        expected = ACCEPTED_DOCUMENTS_SHA256
        expected_bytes = ACCEPTED_DOCUMENTS_BYTES
    if len(expected) != 64 or any(ch not in "0123456789abcdef" for ch in expected):
        parser.error("--expected-sha256 must be a lowercase SHA-256 digest")
    assert len(PREVIOUS_DOCUMENTS_SHA256) == 64 and PREVIOUS_DOCUMENTS_BYTES > 0
    assert len(ACCEPTED_DOCUMENTS_SHA256) == 64 and ACCEPTED_DOCUMENTS_BYTES > 0
    assert ACCEPTED_DOCUMENTS_APPROVAL.strip(), "Documents approval is required"
    assert ACCEPTED_DOCUMENTS_REASON.strip(), "Documents acceptance reason is required"
    runtime = args.runtime.resolve(strict=True)
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT,
                                    env={key: value for key, value in os.environ.items()
                                         if not key.startswith("GIT_")}).decode().split("\0")
    env = dict(os.environ, CARGO_NET_OFFLINE="true", RUNTIME=str(runtime), CARGO_INCREMENTAL="0")
    for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "COMPONENT_CAPSULE_OUT_DIR",
                "RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS",
                "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTUP_TOOLCHAIN", "RUSTC", "CARGO_BUILD_RUSTC"):
        env.pop(key, None)
    env = {key: value for key, value in env.items() if not key.startswith("CARGO_PROFILE_")}
    hashes = {}
    with tempfile.TemporaryDirectory(prefix=".component-parity-", dir=ROOT) as home_tmp, \
            tempfile.TemporaryDirectory(prefix="component-parity-") as outside_tmp:
        home = Path(home_tmp) / "control"
        outside = Path(outside_tmp) / "checkout"
        for checkout in (home, outside):
            for name in filter(None, files):
                source = ROOT / name
                destination = checkout / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, destination, follow_symlinks=False)
        alias = outside
        # macOS exposes /private/tmp through /tmp. On other hosts, create a
        # separate alias to exercise raw versus canonical caller paths.
        if str(outside).startswith("/private/tmp/"):
            alias = Path(str(outside).replace("/private/tmp/", "/tmp/", 1))
        else:
            alias = Path(outside_tmp) / "alias"
            alias.symlink_to(outside, target_is_directory=True)
        assert alias != outside.resolve() and alias.resolve() == outside.resolve()
        cases = [("cli-home", ROOT, False), ("cli-control", home, False),
                 ("cli-tmp-alias", alias, False), ("cli-tmp-canonical", outside.resolve(), False),
                 ("shell-home", ROOT, True), ("shell-tmp", outside, True)]
        receipts = []
        for name, checkout, shell in cases:
            capsule = checkout / "capsules/documents"
            component = capsule / "documents.component.wasm"
            previous = component.read_bytes() if component.exists() else None
            command = (["bash", str(checkout / "scripts/build-component-capsule.sh")]
                       if shell else [str(runtime), "build-capsule"]) + [str(capsule)]
            try:
                component.unlink(missing_ok=True)
                result = subprocess.run(command, cwd=checkout, env=env, capture_output=True, check=False)
                if args.evidence:
                    args.evidence.mkdir(parents=True, exist_ok=True)
                    (args.evidence / f"{name}.log").write_bytes(result.stdout + result.stderr)
                assert result.returncode == 0, (name, result.stderr.decode(errors="replace"))
                data = component.read_bytes()
                for path in (checkout, checkout.resolve()):
                    assert str(path).encode() not in data, f"{name} leaked {path}"
                hashes[name] = hashlib.sha256(data).hexdigest()
                assert hashes[name] == expected, ("unexpected Documents identity", name, hashes[name], expected)
                assert len(data) == expected_bytes, ("unexpected Documents size", name, len(data), expected_bytes)
                receipts.append({"name": name, "command": command, "sha256": hashes[name],
                                 "expected_sha256": expected, "expected_bytes": expected_bytes,
                                 "acceptance_reason": ACCEPTED_DOCUMENTS_REASON,
                                 "previous_sha256": PREVIOUS_DOCUMENTS_SHA256,
                                 "previous_bytes": PREVIOUS_DOCUMENTS_BYTES,
                                 "accepted_sha256": ACCEPTED_DOCUMENTS_SHA256,
                                 "accepted_bytes": ACCEPTED_DOCUMENTS_BYTES,
                                 "approval": ACCEPTED_DOCUMENTS_APPROVAL,
                                 "rustc": compiler, "bytes": len(data)})
                if args.evidence:
                    (args.evidence / f"documents-{name}.component.wasm").write_bytes(data)
            finally:
                if previous is None:
                    component.unlink(missing_ok=True)
                else:
                    component.write_bytes(previous)
        assert len(hashes) == len(cases) == 6, hashes
        assert len(set(hashes.values())) == 1, hashes
        if args.evidence:
            (args.evidence / "parity.json").write_text(json.dumps(receipts, indent=2) + "\n")
        print(json.dumps(hashes, indent=2))


if __name__ == "__main__":
    main()
