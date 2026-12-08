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
import re
import stat
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
# Identity history, probe evidence, host coverage and reproduction command.
PREVIOUS_DOCUMENTS_RECORD = "docs/DOCUMENTS_COMPONENT_IDENTITY.md"
ACCEPTED_DOCUMENTS_RECORD = PREVIOUS_DOCUMENTS_RECORD
PREVIOUS_DOCUMENTS_SHA256 = "24e37cb4796bd59af6d5fe69c87def4a298a17716b558babe86a748bef53ee4b"
PREVIOUS_DOCUMENTS_BYTES = 129744
ACCEPTED_DOCUMENTS_APPROVAL = ("AP5 slice 7 on refreshed slice 6: per-host identities, each measured twice by the CTO "
                               "on 8 Dec 2026; slice 7 identity is the pinned 1.95.0 output")
ACCEPTED_DOCUMENTS_SHA256 = "49d3d6dbbbdd99d44d3588af1fdad15fff3f362fa3986a56de9dd7b5baaa6c70"
ACCEPTED_DOCUMENTS_BYTES = 130059
ACCEPTED_DOCUMENTS_REASON = (
    "Slice 7 adds a typed entry record to elastos-bus-v2.wit and updates only "
    "exhaustive WIT matches in capsules/documents; Documents does not present an entry. Measured "
    "under the staged build with the pinned 1.95.0 toolchain. Workspace staging "
    "keeps local Cargo source identities checkout-relative and binds the staged WIT. "
    "Host independence remains a universal-release gate; complete per-host measurements "
    "are required before each host can pass."
)
BASELINE_RUSTC = "rustc 1.95.0 (59807616e 2026-04-14)"
BASELINE_HOST = "host: aarch64-apple-darwin"
# Only complete measurements belong here (see ACCEPTED_DOCUMENTS_RECORD);
# unknown hosts fail before any build.
ACCEPTED_DOCUMENTS_BY_HOST = {
    "aarch64-apple-darwin": (ACCEPTED_DOCUMENTS_SHA256, ACCEPTED_DOCUMENTS_BYTES),
    "x86_64-unknown-linux-gnu": ("033a9ac6a8c398f7ebc2c288163c6bf087dfb2e2645e128ee5377d05a777993d", 130070),
    "aarch64-unknown-linux-gnu": ("fd6b30dd6b46699848198482b0bd84a93aeda84d9b187cef954c34c82bc272e4", 130059),
}


def accepted_documents_identity(compiler, host):
    if host not in ACCEPTED_DOCUMENTS_BY_HOST:
        raise SystemExit(f"unmeasured build host {host!r}; record digest and bytes in {ACCEPTED_DOCUMENTS_RECORD}")
    if compiler != BASELINE_RUSTC:
        raise SystemExit("this compiler needs reviewed --expected-sha256 and --expected-bytes baselines")
    return ACCEPTED_DOCUMENTS_BY_HOST[host]


def read_pinned_toolchain(root):
    path = root / "rust-toolchain.toml"
    try:
        if not stat.S_ISREG(path.lstat().st_mode):
            raise SystemExit("toolchain must be a regular file")
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as source:
            if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
                raise SystemExit("toolchain must be a regular file")
            data = source.read(65537)
        if len(data) > 65536:
            raise SystemExit("toolchain exceeds 64 KiB")
        text = data.decode()
    except (OSError, UnicodeDecodeError):
        raise SystemExit("cannot read valid toolchain file")
    try:
        import tomllib
    except ImportError:
        # Python 3.9: accept only the pin schema's simple literal forms.
        fields = {}
        table = False
        literal = r"""(?:"[^"\\]*"|'[^']*')"""
        for line in text.splitlines():
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            if line == "[toolchain]" and not table:
                table = True
                continue
            match = re.fullmatch(r"([a-z-]+)\s*=\s*(.+?)(?:\s+#.*)?", line)
            if not table or not match or match[1] in fields:
                raise SystemExit("invalid toolchain file")
            key, value = match.groups()
            if not (re.fullmatch(literal, value) or re.fullmatch(r"\[\s*(?:" + literal + r"(?:\s*,\s*" + literal + r")*\s*,?)?\s*\]", value)):
                raise SystemExit("invalid toolchain value")
            fields[key] = value
        if "path" in fields or not re.fullmatch(literal, fields.get("channel", "")):
            raise SystemExit("invalid toolchain channel or path override")
        channel = fields["channel"][1:-1]
    else:
        try:
            fields = tomllib.loads(text).get("toolchain")
        except tomllib.TOMLDecodeError:
            raise SystemExit("invalid toolchain file")
        if not isinstance(fields, dict) or not isinstance(fields.get("channel"), str):
            raise SystemExit("invalid toolchain file")
        if "path" in fields:
            raise SystemExit("toolchain path is unsupported")
        channel = fields["channel"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9_-]+)?", channel):
        raise SystemExit("toolchain channel must pin an exact release")
    return channel


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path, default=ROOT / "elastos/target/debug/elastos")
    parser.add_argument("--evidence", type=Path)
    parser.add_argument("--expected-sha256", help="Reviewed Documents identity for another compiler build on a measured host")
    parser.add_argument("--expected-bytes", type=int, help="Reviewed Documents byte length for another compiler build on a measured host")
    args = parser.parse_args()
    if (args.expected_sha256 is None) != (args.expected_bytes is None):
        parser.error("supply both --expected-sha256 and --expected-bytes")
    if args.expected_bytes is not None and args.expected_bytes <= 0:
        parser.error("--expected-bytes must be positive")
    pinned = read_pinned_toolchain(ROOT)
    compiler_command = os.environ.get("RUSTC") or os.environ.get("CARGO_BUILD_RUSTC") or "rustc"
    try:
        compiler = subprocess.check_output([compiler_command, "--version", "--verbose"],
            text=True, stderr=subprocess.PIPE,
            env=dict(os.environ, RUSTUP_AUTO_INSTALL="0"), cwd=ROOT)
    except (OSError, subprocess.CalledProcessError, UnicodeDecodeError) as error:
        detail = getattr(error, "stderr", "") or str(error)
        raise SystemExit(f"toolchain refusal: pinned rustc {pinned}; active compiler probe failed: {detail}")
    release = next((line.removeprefix("release: ") for line in compiler.splitlines()
                    if line.startswith("release: ")), "unknown")
    host = next((line.removeprefix("host: ") for line in compiler.splitlines()
                 if line.startswith("host: ")), "unknown")
    if pinned not in (release, f"{release}-{host}"):
        raise SystemExit(f"toolchain refusal: pinned rustc {pinned}, active release {release} ({host})")
    # A command-line baseline can select another compiler on a measured host,
    # but cannot authorize a host absent from the acceptance record.
    if host not in ACCEPTED_DOCUMENTS_BY_HOST:
        accepted_documents_identity(compiler.splitlines()[0], host)
    expected = args.expected_sha256
    expected_bytes = args.expected_bytes
    if expected is None:
        expected, expected_bytes = accepted_documents_identity(compiler.splitlines()[0], host)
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
                                 "accepted_sha256": ACCEPTED_DOCUMENTS_BY_HOST[host][0],
                                 "accepted_bytes": ACCEPTED_DOCUMENTS_BY_HOST[host][1],
                                 "approval": ACCEPTED_DOCUMENTS_APPROVAL,
                                 "acceptance_record": ACCEPTED_DOCUMENTS_RECORD, "build_host": host,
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
