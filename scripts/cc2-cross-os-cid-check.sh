#!/usr/bin/env bash
# Python's standard library handles JSON, hashing and file metadata on both hosts.
set -eu
exec python3 -I - "$0" "$@" <<'PY'
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile


def require(condition, message):
    if not condition:
        raise SystemExit(f"CC-2: {message}")


def validate(record):
    # CIDv1 dag-pb sha2-256 (01 70 12 20), including zero base32 padding bits.
    for field, pattern in (("bundle_cid", r"bafybei[a-h][a-z2-7]{50}[aeimquy4]"),
                           ("component_sha256", r"[0-9a-f]{64}"),
                           ("source_tree_sha256", r"[0-9a-f]{64}"),
                           ("builder_image", r"[^@\s]+@sha256:[0-9a-f]{64}")):
        value = record.get(field)
        require(isinstance(value, str) and re.fullmatch(pattern, value), f"invalid {field}: {value!r}")


def equal(first, second, *fields):
    for key in fields:
        require(first[key] == second[key], f"{key} differs: {first[key]} != {second[key]}")


def compare(paths):
    first, second = [json.loads(path.read_bytes()) for path in paths]
    hosts = {(r["host_os"], r["host_arch"]) for r in (first, second)}
    require(hosts == {("darwin", "arm64"), ("linux", "x86_64")},
            f"expected darwin/arm64 and linux/x86_64, got {hosts}")
    for receipt in (first, second):
        validate(receipt)
    equal(first, second, "source_tree_sha256", "builder_image", "bundle_cid", "component_sha256")
    print("CC-2: matching bundle", first["bundle_cid"])


def source_hash(root):
    # NUL delimits relative names. Each content digest has fixed length.
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink(), f"source symlink at {path}")
        if path.is_file():
            digest.update(path.relative_to(root).as_posix().encode() + b"\0")
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    return digest.hexdigest()


def build(args, temp):
    pin = Path(sys.argv[1]).resolve().parents[1] / "tools/capsule-builder/builder-pin.json"
    builder = json.loads(pin.read_bytes())
    require(builder["builder_image_status"] == "built", "builder-pin.json: builder image not built")
    image = builder["builder_image"]
    first = temp / "a"
    second = temp / "deeper" / "longer capsule path"

    def ignore(directory, names):
        return {".DS_Store", "target", "dist", ".git"} if Path(directory) == args.scaffold else {".DS_Store"}

    shutil.copytree(args.scaffold, first, symlinks=True, ignore=ignore)
    source = source_hash(first)
    shutil.copytree(first, second)
    (second / ".DS_Store").write_bytes(b"metadata")
    for path in second.rglob("*"):
        if path.is_file():
            info = path.stat()
            path.chmod(info.st_mode ^ 0o100)
            os.utime(path, (info.st_atime, info.st_mtime + 3600))

    def run(*command):
        return json.loads(subprocess.check_output([args.elastos, *command]))

    def compile_bundle(directory, name):
        out = temp / name
        result = run("capsule", "build", "--hermetic", directory, "--out", out,
                     "--builder-image", image, "--json")
        receipt = dict(host_os=platform.system().lower(), host_arch=platform.machine(),
                       source_tree_sha256=source, builder_image=image,
                       bundle_cid=result["bundle_cid"], component_sha256=result["component_sha256"])
        validate(receipt)
        manifest = json.loads((out / "capsule.json").read_bytes())
        entry = manifest["entrypoint"]
        expected = {"capsule.json", entry}
        if manifest.get("icon"):
            expected.update(f"{manifest['icon']}/icon-{size}.png" for size in (32, 64, 128, 256))
        files = {p.relative_to(out).as_posix() for p in out.rglob("*") if p.is_file()}
        require(files == expected, f"unexpected bundle contents: {files ^ expected}")
        digest = hashlib.sha256((out / entry).read_bytes()).hexdigest()
        require(digest == receipt["component_sha256"], "component_sha256 differs from bundle bytes")
        staged = run("stage-bundle", out)["cid"]
        require(staged == receipt["bundle_cid"], f"stage-bundle: {staged} != {receipt['bundle_cid']}")
        return receipt

    baseline = compile_bundle(first, "baseline")
    varied = compile_bundle(second, "metadata")
    equal(baseline, varied, "bundle_cid", "component_sha256")

    # Change exactly one displayed byte, keeping the same path and lockfile.
    lib = first / "src/lib.rs"
    original = lib.read_bytes()
    greeting = b'"Hello from Bus v2"'
    require(original.count(greeting) == 1, "expected the Bus v2 scaffold greeting in src/lib.rs")
    lib.write_bytes(original.replace(greeting, b'"Jello from Bus v2"'))
    changed = compile_bundle(first, "mutation")
    require(changed["bundle_cid"] != baseline["bundle_cid"], "one-byte mutation kept the same bundle_cid")
    args.out_receipt.write_text(json.dumps(baseline, indent=2) + "\n")


parser = argparse.ArgumentParser(prog=sys.argv[1])
commands = parser.add_subparsers(required=True, dest="command")
build_parser = commands.add_parser("build")
build_parser.add_argument("--elastos", required=True)
for option in ("--scaffold", "--out-receipt"):
    build_parser.add_argument(option, type=Path, required=True)
commands.add_parser("compare").add_argument("receipts", type=Path, nargs=2)
args = parser.parse_args(sys.argv[2:])
try:
    if args.command == "compare":
        compare(args.receipts)
    else:
        with tempfile.TemporaryDirectory(prefix="cc2-") as scratch:
            build(args, Path(scratch))
except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
    sys.exit(f"CC-2: {error}")
PY
