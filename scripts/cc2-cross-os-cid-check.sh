#!/usr/bin/env bash
# CC-2: the same locked source gives the same bundle CID on macOS and on Linux.
# CI builds both halves live and compares them directly: Linux x86_64 and an Intel Mac.
# Apple chips are covered by a record, tools/capsule-builder/macos-receipt.json, made on a
# Mac Studio with this script. That record is not a live CI build.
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


REPO = Path(sys.argv[1]).resolve().parents[1]
PIN = REPO / "tools/capsule-builder/builder-pin.json"
SOURCE_LIST = REPO / "elastos/crates/elastos-server/src/build_cmd/source_digest.rs"
APPLE_CHIP = ("darwin", "arm64")
HOSTS = {APPLE_CHIP, ("darwin", "x86_64"), ("linux", "x86_64")}
MADE_ON_MAC = "Made on a Mac Studio with elastos capsule build --hermetic. Not a live CI build."
REMAKE = """To make it again, on an Apple Silicon Mac with Docker or Podman and this commit checked out:
  scripts/cc2-remake-macos-receipt.sh
Then commit tools/capsule-builder/macos-receipt.json."""
OLDER = "the Mac half is older than the build code; remake it before a release"


def validate(record):
    # CIDv1 dag-pb sha2-256 (01 70 12 20), including zero base32 padding bits.
    sha256 = r"[0-9a-f]{64}"
    for field, pattern in (("bundle_cid", r"bafybei[a-h][a-z2-7]{50}[aeimquy4]"),
                           ("component_sha256", sha256),
                           ("starter_source_sha256", sha256), ("cargo_lock_sha256", sha256),
                           ("builder_pin_sha256", sha256), ("wasm_std_tree_sha256", sha256),
                           ("builder_source_sha256", sha256),
                           ("elastos_version", r"elastos \S+"),
                           ("builder_image", r"[^@\s]+@sha256:[0-9a-f]{64}")):
        value = record.get(field)
        require(isinstance(value, str) and re.fullmatch(pattern, value), f"invalid {field}: {value!r}")


def equal(first, second, *fields):
    for key in fields:
        require(first[key] == second[key], f"{key} differs: {first[key]} != {second[key]}")


def refuse_changed(inputs, receipt, reason, remedy):
    require(isinstance(receipt, dict), "the other half is not a receipt")
    changed = [f"{key}: receipt {receipt.get(key)}, now {value}"
               for key, value in inputs.items() if receipt.get(key) != value]
    require(not changed, reason + "\n  " + "\n  ".join(changed) + "\n" + remedy)


def refuse_stale(inputs, receipt):
    refuse_changed(inputs, receipt, "the macOS receipt is stale because its inputs changed.", REMAKE)


def load_other_half(path, inputs, host, commit):
    """Read the other system's receipt. Refuse it before any build if it cannot count.

    A receipt from an Intel Mac or from Linux must be the other live half of this same CI
    run, built from exactly the same inputs. The Apple chip receipt is a record from a Mac
    Studio: for it alone, newer build code is a warning here and stops a release."""
    receipt = json.loads(path.read_bytes())
    require(isinstance(receipt, dict), "the other half is not a receipt")
    other = receipt.get("host_os"), receipt.get("host_arch")
    require({host[0], other[0]} == {"darwin", "linux"} and {host, other} <= HOSTS,
            f"expected one half from macOS and one from Linux x86_64, got {host} and {other}")
    if other != APPLE_CHIP:
        run = os.environ.get("GITHUB_RUN_ID")
        require(run and receipt.get("github_run") == run,
                f"the other live half must come from this CI run ({run}), not {receipt.get('github_run')!r}")
        # A manual run can name a branch that moves between the two jobs.
        require(commit and receipt.get("commit") == commit,
                f"the other live half was built from commit {receipt.get('commit')!r}, this one from {commit!r}")
        refuse_changed(inputs, receipt, "the two live halves were built from different inputs.", "")
        validate(receipt)
        return receipt
    refuse_stale({key: value for key, value in inputs.items() if key != "builder_source_sha256"}, receipt)
    validate(receipt)
    if receipt["builder_source_sha256"] != inputs["builder_source_sha256"]:
        print(f"::warning title=CC-2::{OLDER}")
        summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if summary:
            with open(summary, "a", encoding="utf-8") as file:
                file.write(f"**CC-2 warning:** {OLDER}. This is the record for Apple chips. For the newest "
                           f"build code, macOS is proven live on Intel only.\n\n```text\n{REMAKE}\n```\n")
    return receipt


def checkout_commit():
    """The commit checked out here, or nothing for a copy without its history."""
    # Git's own variables, set inside a hook, would make -C name another repository.
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    found = subprocess.run(["git", "-C", REPO, "rev-parse", "--verify", "HEAD"], stdout=subprocess.PIPE,
                           stderr=subprocess.DEVNULL, text=True, env=env)
    return found.stdout.strip() if found.returncode == 0 else ""


def machine_folders(temp):
    """Every folder the build could learn from this machine. Always: this run's own, the checkout, the
    home folder, CARGO_HOME and RUSTUP_HOME, also a short one such as /root. Besides these, each folder
    that any other environment variable names, but no top folder: /usr says nothing about a machine."""
    def names(places):
        return {name for place in places for name in (os.path.abspath(place), os.path.realpath(place))} - {"/"}

    always = names([temp, REPO, Path.home(), *filter(None, map(os.environ.get, ("CARGO_HOME", "RUSTUP_HOME")))])
    named = names(value for value in os.environ.values() if value.startswith("/") and os.path.isdir(value))
    return sorted(always | {name for name in named if len(Path(name).parts) > 2})


def pinned_inputs():
    pin_bytes = PIN.read_bytes()
    builder = json.loads(pin_bytes)
    require(builder["builder_image_status"] == "built", "builder-pin.json: builder image not built")
    return builder, dict(
        builder_pin_sha256=hashlib.sha256(pin_bytes).hexdigest(),
        builder_source_sha256=builder_source_hash(),
        wasm_std_tree_sha256=builder["wasm_std_tree_sha256"],
        builder_image=builder["builder_image"])


def require_current_receipt():
    """The release check: no release goes out with a Mac half older than its build code."""
    receipt = json.loads((REPO / "tools/capsule-builder/macos-receipt.json").read_bytes())
    refuse_stale(pinned_inputs()[1], receipt)
    validate(receipt)
    require((receipt.get("host_os"), receipt.get("host_arch")) == APPLE_CHIP,
            "the macOS receipt was not made on an Apple Silicon Mac")
    print("CC-2: the macOS receipt was made with this build code and pin")


def compare(live, committed):
    """One half is always the build this run just made, so two old receipts can never be compared."""
    for receipt in sorted((live, committed), key=lambda r: r["host_os"]):
        how = ("built by this job" if receipt is live else "built live by the other job of this CI run"
               if (receipt["host_os"], receipt["host_arch"]) != APPLE_CHIP
               else "receipt from a Mac Studio, not a live build")
        print(f"CC-2: {receipt['host_os']} {receipt['host_arch']} ({how})\n"
              f"  bundle    {receipt['bundle_cid']}\n  component {receipt['component_sha256']}")
    recorded = (committed["host_os"], committed["host_arch"]) == APPLE_CHIP
    equal(committed, live, *(() if recorded else ("commit",)), "bundle_cid", "component_sha256")
    print("CC-2: the bundle and component fingerprints match")


def builder_source_hash():
    # This checkout's builder code, from the list that is compiled into elastos.
    listed = re.search(r"(?s)= sources!\[\n(.*?)\n\];", SOURCE_LIST.read_text(encoding="utf-8"))
    paths = re.findall(r'(?m)^    "(elastos/[^"]+)",$', listed[1]) if listed else []
    require(paths and len(paths) == len(listed[1].splitlines()), f"cannot read the source list in {SOURCE_LIST}")
    digest = hashlib.sha256()
    for path in paths:
        digest.update(path.encode() + b"\0")
        digest.update(hashlib.sha256((REPO / path).read_bytes()).digest())
    return digest.hexdigest()


def source_hash(root, version):
    """The starter app that this elastos wrote. Its app library names that elastos in the first two lines of
    lib/VERSION, with a digest of name and library. A release and a development build have other names and write the
    same library, and the name is an input of its own. So here the name must be right, and only the rest counts."""
    # NUL delimits relative names. Each content digest has fixed length.
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink(), f"source symlink at {path}")
        # The lockfile is its own input, so a stale receipt names the one that changed.
        if path.is_file() and path != root / "Cargo.lock":
            content = path.read_bytes()
            if path == root / "lib/VERSION":
                name, of_library, content = (content.split(b"\n", 2) + [b"", b""])[:3]
                require(name.decode() == version and re.fullmatch(rb"[0-9a-f]{64}", of_library),
                        f"lib/VERSION names {name.decode()!r} with {of_library.decode()!r}, and this is {version}")
            digest.update(path.relative_to(root).as_posix().encode() + b"\0")
            digest.update(hashlib.sha256(content).digest())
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
    refuse("no-library", f"rustup toolchain install {builder['rust_channel']} --target wasm32-unknown-unknown", RUSTUP_HOME=str(empty_rustup))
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
    commit = checkout_commit()  # Before any input is read: it is compared again at the end.
    builder, pinned = pinned_inputs()
    # elastos makes its own temporary folder; keep it where the scan below knows its name.
    scratch = temp / "scratch"
    scratch.mkdir()
    os.environ["TMPDIR"] = str(scratch)
    first = temp / "a"
    second = temp / "deeper" / "longer capsule path"

    def ignore(directory, names):
        return {".DS_Store", "target", "dist", ".git"} if Path(directory) == args.scaffold else {".DS_Store"}

    shutil.copytree(args.scaffold, first, symlinks=True, ignore=ignore)
    version = subprocess.check_output([args.elastos, "--version"], text=True).strip()
    inputs = dict(
        starter_source_sha256=source_hash(first, version),
        cargo_lock_sha256=hashlib.sha256((first / "Cargo.lock").read_bytes()).hexdigest(),
        elastos_version=version,
        **pinned)
    host = platform.system().lower(), platform.machine()
    other = load_other_half(args.against, inputs, host, commit) if args.against is not None else None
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
        # What the program says it used, not what this checkout says it should use.
        for key in ("builder_image", "wasm_std_tree_sha256", "builder_source_sha256"):
            require(result.get(key) == inputs[key], f"elastos used {key} {result.get(key)}, not {inputs[key]}")
        receipt = dict(host_os=host[0], host_arch=host[1], github_run=os.environ.get("GITHUB_RUN_ID", ""),
                       commit=commit, **inputs,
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
        component = (out / entry).read_bytes()
        # elastos scans for these itself. Look again, so that dropping its scan is noticed.
        for name in machine_folders(temp):
            require(name.encode() not in component, f"the component names a folder of this machine: {name}")
        digest = hashlib.sha256(component).hexdigest()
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
    require(checkout_commit() == commit, f"the checkout moved away from commit {commit!r} during the run")
    if host == APPLE_CHIP:
        baseline = dict(note=MADE_ON_MAC, **baseline)
    print(f"CC-2: built on {baseline['host_os']} {baseline['host_arch']}\n"
          f"  bundle    {baseline['bundle_cid']}\n  component {baseline['component_sha256']}")
    if other is not None:
        compare(baseline, other)
    args.out_receipt.write_text(json.dumps(baseline, indent=2) + "\n")


parser = argparse.ArgumentParser(prog=sys.argv[1])
commands = parser.add_subparsers(required=True, dest="command")
build_parser = commands.add_parser("build")
build_parser.add_argument("--elastos", required=True)
for option in ("--scaffold", "--out-receipt"):
    build_parser.add_argument(option, type=Path, required=True)
build_parser.add_argument("--against", type=Path, help="receipt of the other system: live from this CI run, or the committed record")
commands.add_parser("require-current-receipt")
args = parser.parse_args(sys.argv[2:])
try:
    if args.command == "require-current-receipt":
        require_current_receipt()
    else:
        with tempfile.TemporaryDirectory(prefix="cc2-") as scratch:
            build(args, Path(scratch))
except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
    sys.exit(f"CC-2: {error}")
PY
