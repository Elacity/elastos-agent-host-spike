#!/usr/bin/env bash
# CC-2: the same locked source gives the same bundle CID on macOS and on Linux.
# CI builds the Linux half live. The macOS half is tools/capsule-builder/macos-receipt.json,
# a receipt made on a Mac Studio with this script. It is not a live CI build.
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


PIN = Path(sys.argv[1]).resolve().parents[1] / "tools/capsule-builder/builder-pin.json"
MADE_ON_MAC = "Made on a Mac Studio with elastos capsule build --hermetic. Not a live CI build."
INPUTS = ("starter_source_sha256", "cargo_lock_sha256", "builder_pin_sha256", "wasm_std_tree_sha256",
          "elastos_version", "builder_image")
REMAKE = """To make it again, on an Apple Silicon Mac with Docker or Podman and this commit's elastos:
  elastos init cc2-app --type bus2
  cargo fetch --locked --manifest-path cc2-app/Cargo.toml
  scripts/cc2-cross-os-cid-check.sh build --elastos ELASTOS --scaffold cc2-app --out-receipt tools/capsule-builder/macos-receipt.json
Then commit the new receipt."""


def validate(record):
    # CIDv1 dag-pb sha2-256 (01 70 12 20), including zero base32 padding bits.
    sha256 = r"[0-9a-f]{64}"
    for field, pattern in (("bundle_cid", r"bafybei[a-h][a-z2-7]{50}[aeimquy4]"),
                           ("component_sha256", sha256),
                           ("starter_source_sha256", sha256), ("cargo_lock_sha256", sha256),
                           ("builder_pin_sha256", sha256), ("wasm_std_tree_sha256", sha256),
                           ("elastos_version", r"elastos \S+"),
                           ("builder_image", r"[^@\s]+@sha256:[0-9a-f]{64}")):
        value = record.get(field)
        require(isinstance(value, str) and re.fullmatch(pattern, value), f"invalid {field}: {value!r}")


def equal(first, second, *fields):
    for key in fields:
        require(first[key] == second[key], f"{key} differs: {first[key]} != {second[key]}")


def refuse_stale(inputs, receipt):
    changed = [f"{key}: receipt {receipt.get(key)}, now {inputs[key]}"
               for key in INPUTS if receipt.get(key) != inputs[key]]
    require(not changed, "the macOS receipt is stale because its inputs changed.\n  "
            + "\n  ".join(changed) + "\n" + REMAKE)


def compare(first, second):
    receipts = {(r["host_os"], r["host_arch"]): r for r in (first, second)}
    require(set(receipts) == {("darwin", "arm64"), ("linux", "x86_64")},
            f"expected darwin/arm64 and linux/x86_64, got {set(receipts)}")
    for receipt in (first, second):
        validate(receipt)
    mac, linux = receipts["darwin", "arm64"], receipts["linux", "x86_64"]
    refuse_stale(linux, mac)
    # Two old receipts that agree with each other prove nothing about this checkout.
    current = hashlib.sha256(PIN.read_bytes()).hexdigest()
    require(linux["builder_pin_sha256"] == current,
            f"builder_pin_sha256 differs from this checkout: {linux['builder_pin_sha256']} != {current}")
    for name, receipt in (("macOS arm64 (receipt from a Mac Studio, not a live build)", mac),
                          ("Linux x86_64", linux)):
        print(f"CC-2: {name}\n  bundle    {receipt['bundle_cid']}\n  component {receipt['component_sha256']}")
    equal(mac, linux, "bundle_cid", "component_sha256")
    print("CC-2: the bundle and component fingerprints match")


def source_hash(root):
    # NUL delimits relative names. Each content digest has fixed length.
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink(), f"source symlink at {path}")
        # The lockfile is its own input, so a stale receipt names the one that changed.
        if path.is_file() and path != root / "Cargo.lock":
            digest.update(path.relative_to(root).as_posix().encode() + b"\0")
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    return digest.hexdigest()


def refusals(args, temp, source, builder):
    """Run the real command on bad input. Each case must name its cause and write no bundle."""
    def refuse(name, cause, directory=source, options=(), **env):
        out = temp / f"refused-{name}"
        command = [args.elastos, "capsule", "build", "--hermetic", directory, "--out", out, "--json", *options]
        result = subprocess.run(command, env={**os.environ, **env}, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)
        require(result.returncode != 0, f"{name}: the build was not refused")
        require(cause in result.stderr, f"{name}: expected {cause!r}, got {result.stderr!r}")
        require(not out.exists(), f"{name}: the refused build wrote {out}")

    unlocked = shutil.copytree(source, temp / "unlocked")
    (unlocked / "Cargo.lock").unlink()
    refuse("no-lockfile", "require a regular Cargo.lock file", unlocked)

    linked = shutil.copytree(source, temp / "linked")
    (linked / "src/extra.rs").symlink_to(linked / "src/lib.rs")
    refuse("symlink", "source symlink at src/extra.rs", linked)

    refuse("unpinned-image", "expected a builder image REF@sha256:",
           options=("--builder-image", builder["builder_image"].split("@")[0] + ":latest"))

    empty = temp / "no-engine"
    empty.mkdir()
    refuse("no-engine", "require docker or podman on PATH", PATH=str(empty))

    # Copy the locked crates into a private Cargo home and change one byte of one archive.
    cache = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo") / "registry/cache"
    home = temp / "tampered-home"
    locked = re.findall(r'(?m)^name = "(.+)"\nversion = "(.+)"\nsource = ".+"\nchecksum = "(.+)"$',
                        (source / "Cargo.lock").read_text())
    require(locked, "Cargo.lock names no registry crate")
    copied = []
    for name, version, checksum in locked:
        name = f"{name}-{version}.crate"
        # Another registry's folder may hold a different file of the same name.
        archive = next((path for path in sorted(cache.glob(f"*/{name}"))
                        if hashlib.sha256(path.read_bytes()).hexdigest() == checksum), None)
        require(archive is not None, f"{name} is not in {cache}")
        target = home / "registry/cache" / archive.parent.name / name
        target.parent.mkdir(parents=True, exist_ok=True)
        copied.append(Path(shutil.copy(archive, target)))
    data = bytearray(copied[-1].read_bytes())
    data[len(data) // 2] ^= 1
    copied[-1].write_bytes(data)
    refuse("tampered-crate", f"{copied[-1].name} checksum does not match Cargo.lock", CARGO_HOME=str(home))

    # The same for the wasm32 library, which comes from the local Rust install.
    empty_rustup = temp / "empty-rustup"
    (empty_rustup / "toolchains").mkdir(parents=True)
    refuse("no-library", "rustup target add wasm32-unknown-unknown", RUSTUP_HOME=str(empty_rustup))
    library = "lib/rustlib/wasm32-unknown-unknown"
    rustup = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    installed = sorted(rustup.glob(f"toolchains/{builder['rust_channel']}-*/{library}"))
    require(installed, f"no {library} in {rustup}")
    changed = temp / "changed-rustup"
    copy = shutil.copytree(installed[0], changed / "toolchains" / f"{builder['rust_channel']}-copy" / library)
    victim = max((p for p in copy.rglob("*") if p.is_file()), key=lambda p: p.stat().st_size)
    data = bytearray(victim.read_bytes())
    data[len(data) // 2] ^= 1
    victim.write_bytes(data)
    refuse("changed-library", "does not match builder-pin.json", RUSTUP_HOME=str(changed))


def build(args, temp):
    args.out_receipt.unlink(missing_ok=True)  # A failed run must not leave an older receipt.
    pin_bytes = PIN.read_bytes()
    builder = json.loads(pin_bytes)
    require(builder["builder_image_status"] == "built", "builder-pin.json: builder image not built")
    first = temp / "a"
    second = temp / "deeper" / "longer capsule path"

    def ignore(directory, names):
        return {".DS_Store", "target", "dist", ".git"} if Path(directory) == args.scaffold else {".DS_Store"}

    shutil.copytree(args.scaffold, first, symlinks=True, ignore=ignore)
    inputs = dict(
        starter_source_sha256=source_hash(first),
        cargo_lock_sha256=hashlib.sha256((first / "Cargo.lock").read_bytes()).hexdigest(),
        builder_pin_sha256=hashlib.sha256(pin_bytes).hexdigest(),
        wasm_std_tree_sha256=builder["wasm_std_tree_sha256"],
        elastos_version=subprocess.check_output([args.elastos, "--version"], text=True).strip(),
        builder_image=builder["builder_image"])
    macos = json.loads(args.against.read_bytes()) if args.against else None
    if macos:
        refuse_stale(inputs, macos)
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
        # No --builder-image: the command must use the pin it was compiled with.
        result = run("capsule", "build", "--hermetic", directory, "--out", out, "--json")
        receipt = dict(host_os=platform.system().lower(), host_arch=platform.machine(), **inputs,
                       bundle_cid=result["bundle_cid"], component_sha256=result["component_sha256"])
        validate(receipt)
        manifest = json.loads((out / "capsule.json").read_bytes())
        entry = manifest["entrypoint"]
        expected = {"capsule.json", entry}
        # An empty folder changes no CID, so look for folders too.
        if manifest.get("icon"):
            expected.update(f"{manifest['icon']}/icon-{size}.png" for size in (32, 64, 128, 256))
        expected.update(p.as_posix() for name in list(expected) for p in Path(name).parents if p.name)
        found = {p.relative_to(out).as_posix() for p in out.rglob("*")}
        require(found == expected, f"unexpected bundle contents: {found ^ expected}")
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
    heading = b'"Starter"'
    require(original.count(heading) == 1, "expected the Bus v2 scaffold heading once in src/lib.rs")
    lib.write_bytes(original.replace(heading, b'"Ttarter"'))
    changed = compile_bundle(first, "mutation")
    require(changed["bundle_cid"] != baseline["bundle_cid"], "one-byte mutation kept the same bundle_cid")
    lib.write_bytes(original)
    refusals(args, temp, first, builder)
    if baseline["host_os"] == "darwin":
        baseline = dict(note=MADE_ON_MAC, **baseline)
    args.out_receipt.write_text(json.dumps(baseline, indent=2) + "\n")
    print(f"CC-2: built on {baseline['host_os']} {baseline['host_arch']}\n"
          f"  bundle    {baseline['bundle_cid']}\n  component {baseline['component_sha256']}")
    if macos:
        compare(macos, baseline)


parser = argparse.ArgumentParser(prog=sys.argv[1])
commands = parser.add_subparsers(required=True, dest="command")
build_parser = commands.add_parser("build")
build_parser.add_argument("--elastos", required=True)
for option in ("--scaffold", "--out-receipt"):
    build_parser.add_argument(option, type=Path, required=True)
build_parser.add_argument("--against", type=Path, help="committed receipt from the other system")
commands.add_parser("compare").add_argument("receipts", type=Path, nargs=2)
args = parser.parse_args(sys.argv[2:])
try:
    if args.command == "compare":
        compare(*[json.loads(path.read_bytes()) for path in args.receipts])
    else:
        with tempfile.TemporaryDirectory(prefix="cc2-") as scratch:
            build(args, Path(scratch))
except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
    sys.exit(f"CC-2: {error}")
PY
