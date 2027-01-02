#!/usr/bin/env python3
"""Decide whether a change must run the live macOS half of CC-2 (about 35 minutes).

It only saves machine time; the nightly run always builds both halves, and the
release check refuses an older record.

It is skipped only when the change touches none of the inputs of a hermetic
capsule build: the builder source compiled into elastos (the list in
build_cmd/source_digest.rs, read at the base and at the head), the pins, the
starter app, the check itself and its CI jobs. An empty change list, one of
those inputs, or anything that cannot be read runs it.

The cc2-macos-paths job in .github/workflows/ci.yml runs this on a pull request
and in the merge queue, with BASE_SHA and HEAD_SHA set and the full history
checked out. It loads this file from the base commit.
"""
import os
import re
import subprocess
import sys

SOURCE_LIST = "elastos/crates/elastos-server/src/build_cmd/source_digest.rs"
WORKFLOW = ".github/workflows/ci.yml"
# Most changes touch main.rs, so only the parts that start a capsule build count.
MAIN = "elastos/crates/elastos-server/src/main.rs"
BUILD_COMMAND = re.compile(r"build_cmd|BuildCapsule|CapsuleSubcommand|capsule_build")
PREFIXES = (
    "elastos/crates/elastos-server/src/build_cmd/",
    # elastos init writes these files into the starter app.
    "elastos/crates/elastos-server/src/init/",
    "elastos/crates/elastos-capsule-os/src/",
    "elastos/crates/elastos-frame-rules/src/",
    "elastos/app-library/elastos-pass/src/",
    "elastos/crates/elastos-bundle-identity/",
    "elastos/wit/packages/",
    "tools/capsule-builder/",
)
FILES = frozenset({
    # How the program that runs the build is itself compiled.
    "elastos/.cargo/config.toml",
    "elastos/crates/elastos-server/Cargo.toml",
    ".cargo/config.toml", "elastos/Cargo.toml", "elastos/crates/elastos-server/build.rs",
    # elastos init writes the starter app from these.
    "elastos/crates/elastos-server/src/init.rs", "elastos/crates/elastos-server/src/init_cmd.rs",
    "elastos/crates/elastos-server/src/app_library.rs", "elastos/crates/elastos-common/src/wit_pins.rs",
    "elastos/crates/elastos-common/src/access_proof.rs",
    "elastos/tests/fixtures/components/bus-v2/Cargo.lock",
    "rust-toolchain.toml",
    "scripts/cc2-cross-os-cid-check.sh",
    "scripts/ci-cc2-macos-paths.py",
})


def git(*args, cwd=None):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, check=True).stdout


def builder_sources(text):
    """The paths in source_digest.rs. An unreadable list is an error, never an empty answer."""
    listed = re.search(r"(?s)= sources!\[\n(.*?)\n\];", text)
    paths = re.findall(r'(?m)^    "(elastos/[^"]+)",$', listed[1]) if listed else []
    if not paths or len(paths) != len(listed[1].splitlines()):
        raise ValueError("the builder source list could not be read")
    return paths


def cc2_jobs(workflow):
    return re.findall(r"(?ms)^  cc2-[\w-]+:\n.*?(?=^  \S|\Z)", workflow)


def build_commands(main):
    """main.rs around each line that names the build command: a few lines on both sides."""
    lines = main.splitlines()
    near = {n for hit, line in enumerate(lines) if BUILD_COMMAND.search(line) for n in range(hit - 5, hit + 6)}
    if not near:
        raise ValueError("main.rs names no build command")
    return [line for n, line in enumerate(lines) if n in near]


def decide(environ, cwd=None):
    """(run, reason). Anything that cannot be read runs the job."""
    try:
        base, head = environ["BASE_SHA"], environ["HEAD_SHA"]
        listing = git("diff", "--no-renames", "--name-only", "-z", f"{base}...{head}", cwd=cwd)
        changed = [os.fsdecode(path) for path in listing.split(b"\0") if path]

        def show(commit, path):
            return git("show", f"{commit}:{path}", cwd=cwd).decode()

        inputs = {path for commit in (base, head) for path in builder_sources(show(commit, SOURCE_LIST))}
        hit = sorted(path for path in changed
                     if path in inputs or path in FILES or path.startswith(PREFIXES))
        if WORKFLOW in changed and cc2_jobs(show(base, WORKFLOW)) != cc2_jobs(show(head, WORKFLOW)):
            hit.append(f"{WORKFLOW} (a cc2 job)")
        if MAIN in changed and build_commands(show(base, MAIN)) != build_commands(show(head, MAIN)):
            hit.append(f"{MAIN} (the build command)")
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        return True, f"the change could not be read ({type(error).__name__})"
    if not changed:
        return True, "no changed path"
    if hit:
        return True, f"{len(hit)} of {len(changed)} changed paths are inputs, first {hit[0]!r}"
    return False, f"none of {len(changed)} changed paths is an input of a hermetic build"


def main():
    run, reason = decide(os.environ)
    print(f"live macOS half of CC-2 {'runs' if run else 'is skipped'}: {reason}")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write(f"run={'true' if run else 'false'}\n")


if __name__ == "__main__":
    sys.exit(main())
