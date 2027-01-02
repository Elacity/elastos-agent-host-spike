#!/usr/bin/env python3
"""Check CI release/cache decisions without builds, Docker, or publication."""
import contextlib
import base64
import errno
from datetime import date
import os
import hashlib
import importlib.util
import io
import itertools
import json
from pathlib import Path
import re
import runpy
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
import unittest
from unittest import mock

git_env_spec = importlib.util.spec_from_file_location("fixture_git_env", Path(__file__).with_name("fixture-git-env.py"))
fixture_git = importlib.util.module_from_spec(git_env_spec)
git_env_spec.loader.exec_module(fixture_git)

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"
ENGINE_WORKFLOW = WORKFLOW.with_name("engine-llama-amd64.yml")
ENGINE_CALL = "    uses: ./.github/workflows/engine-llama-amd64.yml\n    with:\n"


def with_called_engine(source, called):
    """ci.yml with the engine job of the shared workflow in place of its call.

    Every rule below reads that job as it runs, as if it stood in ci.yml."""
    call = re.search(r"(?ms)^  engine-llama-amd64:\n    name: engine-llama-amd64\n(.*?)" + re.escape(ENGINE_CALL)
                     + r"      ref: ([^\n]+)\n      use-cache: ([^\n]+)\n\n", source)
    if not call or source.count(ENGINE_CALL) != 1:
        raise AssertionError("ci.yml must call the shared engine workflow once, with its commit and cache rule")
    if call[3] != re.search(r"(?m)^  CI_USE_CACHE: (.*)$", source)[1]:
        raise AssertionError("the engine workflow must get ci.yml's own cache rule")
    guard, needs = re.fullmatch(r"(?s)(.*?)(    needs: [^\n]+\n)", call[1]).groups()
    head, job = called.split("\njobs:\n  engine-llama-amd64:\n", 1)
    if re.findall(r"(?m)^  \w+:$", head.split("\non:\n", 1)[1].split("\n\n", 1)[0]) != ["  workflow_call:"]:
        raise AssertionError("the engine workflow may only be called")
    if re.search(r"(?m)^  [\w-]+:\n", job):
        raise AssertionError("the engine workflow has one job")
    job = job.replace("    timeout-minutes: 45\n", guard + "    timeout-minutes: 45\n" + needs, 1)
    return source.replace(call[0], "  engine-llama-amd64:\n" + job.replace("${{ inputs.ref }}", call[2]) + "\n")


SOURCE = with_called_engine(WORKFLOW.read_text(), ENGINE_WORKFLOW.read_text())
# CI source-gate steps run sections of this script; it owns the command list.
SOURCE_GATE = (WORKFLOW.parents[2] / "scripts/test-source-gate.sh").read_text()
HOSTED_REDTEAM_STEP = (
    'name: hosted red-team suite\n'
    '        working-directory: lab/redteam\n'
    '        run: |\n'
    '          set -euo pipefail\n'
    '          python3 -I ../../scripts/redteam-gate.py hosted\n'
    '          if ! dirty="$(git -C ../.. status --porcelain --untracked-files=all -- lab/redteam)"; then\n'
    '            echo "redteam: git status failed" >&2\n'
    '            exit 1\n'
    '          fi\n'
    '          if [[ -n "$dirty" ]]; then\n'
    '            printf \'redteam: dirty tree under lab/redteam:\\n%s\\n\' "$dirty" >&2\n'
    '            exit 1\n'
    '          fi\n'
)

CACHE_ACTION = WORKFLOW.parents[1] / "actions/rust-compile-cache/action.yml"
LOCAL_CACHE_ACTION = "./.github/actions/rust-compile-cache"
UNIT_CACHE_JOBS = {"lint", "test-elastos", "test-elastos-agents", "test-elastos-programs", "test-elastos-linked", "test-capsules"}
SOURCE_HOME_CACHE_JOBS = {"source-home-linux", "source-home-linux-arm64", "source-home-macos", "update-hop-linux", "update-hop-linux-arm64"}
# Jobs that share the nightly-managed Swatinem compile-cache namespace (the action's
# own platform suffix keeps the ARM entry separate); macOS keeps a lockfile-hashed key.
JOURNEY_CACHE_JOBS = {"source-home-linux", "source-home-linux-arm64", "update-hop-linux", "update-hop-linux-arm64"}
# The per-arch musl release checks use the journey release profile.
MUSL_CHECK_JOBS = {"musl-check-linux", "musl-check-linux-arm64"}
# The helpers that those jobs start as a release ships them.
MUSL_HELPERS = ("localhost-provider", "object-provider", "chain-provider", "did-provider", "wallet-provider")
ARM_FENCE = "musl-check-linux-arm64"
COMPILE_CACHE_JOBS = UNIT_CACHE_JOBS | SOURCE_HOME_CACHE_JOBS | {ARM_FENCE}
# Jobs whose guard skips a spark/* pull request. The journeys and their engines run on every change.
FULL_PROOF_JOBS = {
    "test-elastos", "test-elastos-agents", "test-elastos-programs", "test-elastos-linked", "test-capsules", "page-layouts",
    "custody-harness-smoke", "release-upstream-paths", "release-upstream-assets",
    "installed-app-paths", "source-home-linux", "source-home-linux-arm64", "source-home-macos", "update-hop-linux", "update-hop-linux-arm64",
    "musl-check-linux", "musl-check-linux-arm64", "cc2-repro-linux", "cc2-repro-macos",
}
# Keep checking the inputs of the Linux journeys even though they now run on every change.
INSTALLED_APP_JOBS = {"source-home-linux", "source-home-linux-arm64", "update-hop-linux", "update-hop-linux-arm64",
                      "musl-check-linux", "musl-check-linux-arm64", "v3-journeys-programs-linux", "v3-journeys-linux"}
PATH_FILTERED_JOBS = INSTALLED_APP_JOBS - {"v3-journeys-programs-linux", "v3-journeys-linux"}
SPARK_SKIP = "!(github.event_name == 'pull_request' && startsWith(github.head_ref, 'spark/'))"
# Jobs that run only after merge (pushes and the nightly schedule), never on a PR, batch or baseline run.
POST_MERGE_JOBS = {"source-home-macos", "release-upstream-inputs"}
# The static engine box also runs on a manual run, so a branch can be proved before it merges.
STATIC_BOX_JOBS = {"engine-box-static"}
STATIC_BOX_GUARD = ("${{ github.event_name == 'push' || github.event_name == 'schedule' || "
                    "github.event_name == 'workflow_dispatch' }}")
# Jobs that run only on a pull request.
PR_ONLY_JOBS = {"pr-substance"}
POST_MERGE_GUARD = "${{ github.event_name == 'push' || github.event_name == 'schedule' }}"
# source-gate and its two parts that have a clock of their own.
GATES = ("source-gate", "release-proofs", "production-callers")
# Every job the required check sums up: all but itself and cancel-on-failure.
REQUIRED_NEEDS = ("source-gate", "release-proofs", "production-callers", "fork-gate", "pr-substance", "test-behaviour", "test-behaviour-both", "cargo-audit-diff", "cargo-audit", "core-size", "engine-llama-amd64",
                  "engine-llama-arm64",
                  "lint", "unsupported-os", "windows-check", "lab-gates", "lab-standin", "scaffold-journey", "lab-operator-effects-macos", "lab-wasm-capsule", "test-elastos", "test-elastos-agents", "test-elastos-programs", "test-elastos-linked", "test-capsules", "page-layouts", "custody-harness-smoke", "release-upstream-paths",
                  "release-upstream-inputs", "release-upstream-assets", "installed-app-paths", "archive-viewer-paths", "archive-viewer-parser", "source-home-linux", "source-home-linux-arm64",
                  "source-home-macos", "update-hop-linux", "update-hop-linux-arm64", "musl-check-linux", "musl-check-linux-arm64", "cc2-repro-linux",
                  "cc2-macos-paths", "cc2-repro-macos",
                  "engine-box-static", "v3-journeys-programs-linux", "v3-journeys-programs-macos", "v3-journeys-linux", "v3-journeys-macos")
# The check names that GitHub's branch protection requires (read there on 26 Dec 2026). A name that
# no job reports never arrives, and GitHub then refuses the merge queue without a red check.
PROTECTED_CHECKS = ("lint", "required", "test-behaviour")
# Read the fixed job/step indentation used here; actionlint checks YAML syntax.
def jobs(source):
    return dict(re.findall(r"(?ms)^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)",
                           source.split("\njobs:\n", 1)[1]))


JOBS = jobs(SOURCE)
# The Studio runner's job-started hook (ops/studio-runner/README.md; the live host copy must match it).
STUDIO_HOOK = WORKFLOW.parents[2] / "ops/studio-runner/mq-only.sh"
STUDIO_QUEUE_PREFIX = "refs/heads/gh-readonly-queue/spike/agent-host/pr-"
# Merge-group refs that are not the configured queue: another base, a base that
# shares the prefix, a base nested under the integration branch, and the branch itself.
STUDIO_REFUSED_QUEUE_REFS = ("refs/heads/gh-readonly-queue/main/pr-1-abc",
                             "refs/heads/gh-readonly-queue/spike/agent-host-other/pr-1-abc",
                             "refs/heads/gh-readonly-queue/spike/agent-host/other/pr-1-abc",
                             "refs/heads/spike/agent-host")
TEST_ELASTOS_RUNS_ON = '(github.event_name == \'merge_group\' && github.repository == \'Elacity/elastos-agent-host-spike\' && startsWith(github.ref, \'refs/heads/gh-readonly-queue/spike/agent-host/pr-\')) && fromJSON(\'["self-hosted","linux","arm64","elastos-mq"]\') || \'ubuntu-24.04\''
LAB_MACOS_RUNS_ON = '(github.event_name == \'merge_group\' && github.repository == \'Elacity/elastos-agent-host-spike\' && startsWith(github.ref, \'refs/heads/gh-readonly-queue/spike/agent-host/pr-\')) && fromJSON(\'["self-hosted","macOS","ARM64","studio-macos"]\') || \'macos-15\''
STUDIO_MACOS_JOBS = ("lab-gates", "lab-operator-effects-macos", "lab-wasm-capsule", "v3-journeys-programs-macos", "v3-journeys-macos")
CACHE_RE = re.compile(
    r"uses: (?:Swatinem/rust-cache|actions/cache(?:/restore|/save)?)@"
    r"|uses: \./\.github/actions/rust-compile-cache\b"
    r"|^\s+cache(?:-from|-to)?:|type=gha", re.M)


def field(block, name):
    match = re.search(rf"(?m)^\s*{re.escape(name)}: ([^\n]+)$", block)
    if not match:
        raise AssertionError(f"missing {name}")
    return match[1]


def steps(job, workflow_jobs=JOBS):
    block = workflow_jobs[job]
    header = re.search(r"(?m)^    steps:([^\n]*)\n", block)
    if not header:
        raise AssertionError(f"missing steps in {job}")
    suffix = header[1].strip()
    if suffix == "*source_home_linux_steps":
        if job != "source-home-linux-arm64" or not re.search(
                r"(?m)^    steps: &source_home_linux_steps$", workflow_jobs["source-home-linux"]):
            raise AssertionError("Linux steps alias requires its known source-home anchor")
        return steps("source-home-linux", workflow_jobs)
    if suffix and (job != "source-home-linux" or suffix != "&source_home_linux_steps"):
        raise AssertionError(f"unknown steps anchor or alias in {job}")
    return re.split(r"(?m)^      - ", block[header.end():])[1:]


def evaluate(expression, context):
    # Evaluate only this repository's workflow/action expressions, never external input.
    # startsWith is GitHub's prefix function; str.startswith is the same check.
    expression = expression.removeprefix("${{").removesuffix("}}").strip()
    expression = expression.replace("&&", " and ").replace("||", " or ")
    expression = re.sub(r"!(?!=)", " not ", expression)
    expression = re.sub(r"(?:github|inputs|env|steps|matrix|needs)\.[\w.-]+",
                        lambda match: repr(context[match[0]]), expression)
    return eval(expression, {"__builtins__": {}},
                {"startsWith": str.startswith, "fromJSON": json.loads, "true": True, "false": False})


def event_context(event, ref, ref_type="", override="", head_ref=None, **extra):
    """One simulated GitHub context.

    github.head_ref is the pull request head branch. GitHub leaves it empty on
    every other event. A pull_request case that omits the branch is an ordinary
    non-spark branch, which is what the historical cases are.
    """
    if head_ref is None:
        head_ref = "feature" if event == "pull_request" else ""
    context = {
        "github.event_name": event,
        "github.ref": ref,
        "github.ref_type": ref_type,
        "inputs.ref": override,
        "github.repository": "Elacity/elastos-agent-host-spike",
        "github.head_ref": head_ref,
        # installed-app-paths answers run on every event but a notes-only pull request.
        "needs.installed-app-paths.outputs.run": "true",
        # archive-viewer-paths answers run on a merge queue, a manual run, and a
        # pull request whose decision step did not say run=false.
        "needs.archive-viewer-paths.outputs.run": "true",
        # cc2-macos-paths answers run unless its rule said run=false, or after a merge.
        "needs.cc2-macos-paths.outputs.run": "true",
        # release-upstream-paths answers run on a merge queue, a manual run and changed inputs.
        "needs.release-upstream-paths.outputs.run": "true",
    }
    context.update(extra)
    return context


def validate_action_pins(source, cache_action):
    commits = {}
    for index, block in enumerate((source, cache_action)):
        uses = re.findall(r"(?m)^\s+(?:- )?uses: (\S+)(.*)$", block)
        if not uses and index == 0:
            raise AssertionError("missing action pins")
        for action, comment in uses:
            if index == 0 and action == LOCAL_CACHE_ACTION:
                continue
            if not re.fullmatch(r"[\w.-]+/[\w./-]+@[0-9a-f]{40}", action):
                raise AssertionError(f"unrecognized local action or mutable action: {action}")
            if not re.fullmatch(r" # \S+", comment):
                raise AssertionError(f"missing version comment: {action}")
            commits.setdefault((action.split("@")[0], comment), set()).add(action.split("@")[1])
    # One version comment names one commit, including nested external actions.
    if any(len(value) > 1 for value in commits.values()):
        raise AssertionError("action pin drifts under the same version label")


def run_compile_cache_fixture(source, download_status=0, server_status=0,
                              platform=("Linux", "X64"), archive=None, checksum=None):
    """Execute the action's shell step as the runner does: no Actions runtime."""
    install = textwrap.dedent(source.split("      run: |\n", 1)[1])
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        shims = root / "shims"
        shims.mkdir()
        for name, body in {
            "curl": 'printf "%s\\n" "$@" > "$DOWNLOAD_LOG"\nwhile [ "$1" != -o ]; do shift; done\nprintf fixture > "$2"\nexit "$DOWNLOAD_STATUS"\n',
            # tar -xzf ARCHIVE -C DIRECTORY MEMBER
            "tar": 'mkdir -p "$4/${5%/*}"\ncp "$SERVER_SHIM" "$4/$5"\n',
        }.items():
            path = shims / name
            path.write_text("#!/bin/bash\n" + body)
            path.chmod(0o700)
        sccache = root / "sccache-shim"
        sccache.write_text('#!/bin/bash\n[ "$*" = --start-server ] || exit 99\nenv > "$SERVER_LOG"\nexit "$SERVER_STATUS"\n')
        sccache.chmod(0o700)
        # Hash for real; the corrupt-archive test checks real verification.
        for name in ("sha256sum", "shasum"):
            path = shims / name
            path.write_text(f"#!{sys.executable}\n" + textwrap.dedent("""\
                import os, pathlib, sys
                pathlib.Path(os.environ['CHECKSUM_LOG']).write_bytes(sys.stdin.buffer.read())
                """))
            path.chmod(0o700)
        env = {**os.environ, "PATH": str(shims) + os.pathsep + os.environ["PATH"],
               "RUNNER_OS": platform[0], "RUNNER_ARCH": platform[1], "RUNNER_TEMP": str(root),
               "GITHUB_PATH": str(root / "path"), "GITHUB_ENV": str(root / "env"),
               "DOWNLOAD_STATUS": str(download_status), "SERVER_STATUS": str(server_status),
               "SERVER_LOG": str(root / "server"), "SERVER_SHIM": str(sccache),
               "DOWNLOAD_LOG": str(root / "download"),
               "CHECKSUM_LOG": str(root / "checksum")}
        for name in list(env):
            if name.startswith(("ACTIONS_", "SCCACHE_")) or name == "RUSTC_WRAPPER":
                del env[name]
        result = subprocess.run(["bash", "-e", "-c", install], env=env,
                                capture_output=True, text=True, cwd=root, timeout=10)
        if archive is not None:
            assert result.returncode == 0, result.stderr
            assert f"/v0.18.0/{archive}.tar.gz" in (root / "download").read_text()
            assert (root / "checksum").read_text() == f"{checksum}  {root}/rust-compile-cache/{archive}.tar.gz\n"
        exports = dict(line.split("=", 1) for line in (root / "env").read_text().splitlines()) \
            if (root / "env").exists() else {}
        daemon = dict(line.split("=", 1) for line in (root / "server").read_text().splitlines()
                      if "=" in line) if (root / "server").exists() else None
        return result.returncode, exports, daemon


# event, workflow ref, ref type, checkout override, caches
CASES = [
    ("push", "refs/heads/main", "branch", "", True),
    ("push", "refs/heads/develop", "branch", "", True),
    ("push", "refs/heads/spike/agent-host", "branch", "", True),
    ("schedule", "refs/heads/spike/agent-host", "branch", "", True),
    ("push", "refs/heads/v-work", "branch", "", True),
    ("push", "refs/tags/v0.7.1", "tag", "", False),
    ("push", "refs/tags/candidate", "tag", "", False),
    ("pull_request", "refs/pull/1/merge", "branch", "", True),
    ("merge_group", "refs/heads/gh-readonly-queue/develop/pr-1", "branch", "", True),
    ("workflow_dispatch", "refs/heads/main", "branch", "", True),
    ("workflow_dispatch", "refs/tags/v0.7.1", "tag", "", False),
    ("workflow_dispatch", "refs/heads/main", "branch", "v0.7.1", False),
    ("workflow_dispatch", "refs/heads/main", "branch", "refs/tags/v0.7.1", False),
    ("workflow_dispatch", "refs/heads/main", "branch", "refs/heads/work", False),
    ("workflow_dispatch", "refs/heads/main", "branch", "a" * 40, False),
    ("workflow_dispatch", "refs/tags/v0.7.1", "tag", "main", False),
]
# Pushes to these branches run every trusted proof.
SAVING_REFS = {"refs/heads/spike/agent-host", "refs/heads/develop", "refs/heads/main"}
# The only (event, ref) runs that write shared caches: trusted pushes to the default
# integration branch (and to develop if it exists), and the nightly on the integration branch.
CACHE_WRITERS = {("push", "refs/heads/spike/agent-host"), ("push", "refs/heads/develop"),
                 ("schedule", "refs/heads/spike/agent-host")}
# The writer condition, spelled out in github context in every save guard.
TRUSTED_WRITER = ("(github.event_name == 'push' && (github.ref == 'refs/heads/spike/agent-host' || "
                  "github.ref == 'refs/heads/develop')) || (github.event_name == 'schedule' && "
                  "github.ref == 'refs/heads/spike/agent-host')")
# The journey compile caches narrow the writer condition to the nightly alone.
NIGHTLY_WRITER = "github.event_name == 'schedule' && github.ref == 'refs/heads/spike/agent-host'"
# Shapes no writer guard may admit: other pushes, queues, dispatches and every pull request.
NON_WRITER_CASES = [
    ("push", "refs/heads/feature", "branch", "", True),
    ("push", "refs/heads/spike/agent-host-copy", "branch", "", True),
    ("merge_group", "refs/heads/gh-readonly-queue/spike/agent-host/pr-2-abc", "branch", "", True),
    ("workflow_dispatch", "refs/heads/spike/agent-host", "branch", "", True),
    ("pull_request", "refs/heads/spike/agent-host", "branch", "", True),
    ("schedule", "refs/heads/main", "branch", "", True),
]
# Linux journey jobs build the PR profile on the nightly too, so its caches match PR runs;
# macOS, which no PR runs, keeps the shipped profile on every push and nightly.
NIGHTLY_PR_PROFILE_JOBS = {"source-home-linux", "source-home-linux-arm64", "update-hop-linux", "update-hop-linux-arm64",
                           "musl-check-linux", "musl-check-linux-arm64"}
# A cache with build outputs is restored under the same lock files only. One that holds packages and
# sccache objects is not bound to them: both are looked up by what they are made of.
RUST_CACHE_KEY = "-${{ hashFiles('**/Cargo.lock', 'rust-toolchain.toml') }}"
RUST_OBJECTS_KEY = "-${{ hashFiles('rust-toolchain.toml') }}"
# The shared-key input both x64 journey Swatinem caches set, replacing the action's
# automatic job-id key so they resolve one cache entry.
JOURNEY_SHARED_KEY = "journey"
# test-elastos and test-elastos-agents compile the same crates and share one entry, which
# test-elastos writes.
ELASTOS_SUITE_JOBS = {"test-elastos", "test-elastos-agents", "test-elastos-programs", "test-elastos-linked"}
ELASTOS_SHARED_KEY = "test-elastos"
# rustsec/rustsec release cargo-audit/v0.22.2, x86_64-unknown-linux-musl archive.
AUDIT_ARCHIVE_SHA256 = "7fb9497f8594b389e5fce5ef9b92db08432996895b2e0c5a0167a69ed445c428"
# A restored non-Rust input and the step that checks it against its pinned hash.
RESTORE_VERIFIERS = {
    "restore pinned ARM64 engine": 'build-llama-server-bundle.sh --verify-archive "$RUNNER_TEMP/llama-arm64-bundle"',
    "restore pinned AMD64 engine": 'build-llama-server-bundle.sh --platform linux-amd64 --verify-archive "$RUNNER_TEMP/llama-amd64-bundle"',
    "restore engine build-tool archives": "bash scripts/ci-apt-prerequisites.sh",
    "restore Ubuntu prerequisite archives": "bash scripts/ci-apt-prerequisites.sh",
    "restore verified Kubo inputs": "python3 scripts/ci-kubo-cache.py fetch ",
    "restore pinned upstream inputs": "python3 scripts/release-upstream-assets.py --fetch-only --platform ",
    "restore the pinned published release": "python3 scripts/update-hop-compare.py fetch-previous-release",
    "restore the stable release for UPG-1": "python3 scripts/update-hop-compare.py --from-stable fetch-previous-release",
}
NO_CACHE_HIT = {"steps.engine-cache.outputs.cache-hit": "false",
                "steps.previous-release-cache.outputs.cache-hit": "false",
                "steps.stable-release-cache.outputs.cache-hit": "false",
                "steps.kubo-cache.outputs.cache-hit": "false",
                "steps.upstream-cache.outputs.cache-hit": "false",
                "steps.apt-prerequisites.outputs.changed": "true"}


def job_runs(job, context, workflow_jobs=JOBS):
    guard = re.search(r"(?m)^    if: (.*)$", workflow_jobs[job])
    return evaluate(guard[1], context) if guard else True


def matrix_rows(block):
    rows = re.match(r"(?:          .*\n)+", block.split("        include:\n", 1)[1])[0]
    return [dict(re.findall(r"(\w+): (\S+)", row)) for row in re.split(r"(?m)^          - ", rows)[1:]]


def check_names(workflow_jobs):
    """The check names the jobs report. A matrix name is expanded over the lists it names; one that
    cannot be expanded keeps its ${{ }} and so equals no required name."""
    names = []
    for block in workflow_jobs.values():
        expanded = [re.search(r"(?m)^    name: (.+)$", block)[1]]
        for key in dict.fromkeys(re.findall(r"\$\{\{ matrix\.(\w+) \}\}", expanded[0])):
            values = re.search(rf"(?m)^        {key}: \[([^\]\n]+)\]$", block)
            if values:
                expanded = [name.replace("${{ matrix.%s }}" % key, value.strip(" \"'"))
                            for name in expanded for value in values[1].split(",")]
        names += expanded
    return names


def custody_should_run(source, context, paths):
    workflow_jobs = jobs(source)
    if not job_runs("custody-harness-smoke", context, workflow_jobs):
        return False
    step, = [step for step in steps("custody-harness-smoke", workflow_jobs) if "id: should-run" in step]
    script = textwrap.dedent(step.split("        run: |\n", 1)[1])
    context = {**context, "steps.filter.outputs.custody": paths}
    script = re.sub(r"\$\{\{.*?\}\}", lambda match: str(evaluate(match[0], context)), script)
    with tempfile.TemporaryDirectory() as directory:
        output = Path(directory) / "output"
        subprocess.run(["bash", "-e", "-c", script], check=True,
                       env={**os.environ, "GITHUB_OUTPUT": str(output),
                            "GITHUB_STEP_SUMMARY": str(Path(directory) / "summary")})
        return output.read_text() == "run=true\n"


REPO = WORKFLOW.parents[2]
CANARY = WORKFLOW.with_name("canary-holder-linux.yml")
TRACKED = frozenset(subprocess.check_output(["git", "ls-files"], cwd=REPO, text=True).splitlines())
CALLED_PATH = re.compile(r"\$\{?(?:ROOT|REPO_ROOT)\}?/([\w./-]+)|\$\{?SCRIPT_DIR\}?/([\w./-]+)"
                         r"|(?<![\w./$}-])((?:scripts|deploy|capsules|elastos)/[\w./-]+|components\.json)")
CARGO_WORKSPACE = re.compile(r"--manifest-path ([\w./-]+)/Cargo\.toml|\bcd ([\w./-]+) && cargo\b")
CARGO_PACKAGE = re.compile(r"(?:\s-p|\s--package)[ =]([\w-]+)")
PATH_DEPENDENCY = re.compile(r'(?m)^[\w-]+\s*=\s*\{[^}\n]*\bpath\s*=\s*"([^"]+)"')
# The custody proof driver calls setup-source-home.sh with a mismatched
# ELASTOS_DATA_DIR on purpose; it refuses before it reads any other input.
FILTER_LEAVES = {"custody-harness-smoke": {"scripts/setup-source-home.sh"}}
# The release upstream build loads helper modules and packages every repository
# file its recipes name; those are inputs too, not leaves.
FILTER_FOLLOWS = {"release-upstream-assets": {"scripts/release-upstream-assets.py"}}


def tracked_under(path):
    return {path} if path in TRACKED else {name for name in TRACKED if name.startswith(path.rstrip("/") + "/")}


def cargo_configs(directory):
    """Cargo reads .cargo/config.toml (or .cargo/config) in its directory and every ancestor."""
    parts = Path(directory).parts
    return {name for depth in range(len(parts) + 1) for config in (".cargo/config.toml", ".cargo/config")
            for name in [Path(*parts[:depth], config).as_posix()] if name in TRACKED}


def capsule_inputs(crate):
    """A release build reads dev manifests but compiles only normal and build dependencies."""
    found, queue, seen = set(), [(crate, True)], set()
    while queue:
        crate, compiled = queue.pop()
        if (crate, compiled) in seen:
            continue
        seen.add((crate, compiled))
        if compiled:
            found |= tracked_under(crate)
        else:
            found |= tracked_under(crate + "/Cargo.toml")
        table = ""
        for line in (REPO / crate / "Cargo.toml").read_text().splitlines():
            header = re.fullmatch(r"\s*\[([^]]+)\]\s*", line)
            if header:
                table = header[1]
            for dependency in PATH_DEPENDENCY.findall(line):
                path = os.path.normpath(f"{crate}/{dependency}")
                is_dev = table == "dev-dependencies" or table.endswith(".dev-dependencies")
                queue.append((path, compiled and not is_dev))
    return found


def workspace_member(workspace, package):
    manifest = (REPO / workspace / "Cargo.toml").read_text()
    members = re.findall(r'"([^"]+)"', manifest.split("members", 1)[1].split("]", 1)[0])
    return next(f"{workspace}/{member}" for member in members if re.search(
        r'(?m)^name\s*=\s*"' + re.escape(package) + '"', (REPO / workspace / member / "Cargo.toml").read_text()))


def called_inputs(text, directory):
    """Tracked repository files a script or step names outside comments.

    A Cargo build brings its toolchain pin, the Cargo configuration it reads and
    its workspace manifest and lock; a capsule workspace or a capsule package
    selected with -p is wholly an input, with its path dependencies. Elastos
    crates stay scoped to the modules a filter names."""
    found = set()
    for line in text.splitlines():
        if line.lstrip().startswith("#"):
            continue
        for rooted, local, bare in CALLED_PATH.findall(line):
            path = os.path.normpath(rooted or bare or f"{directory}/{local}")
            if path != ".":
                found |= tracked_under(path)
        for manifest, directory_change in CARGO_WORKSPACE.findall(line):
            workspace = manifest or directory_change
            found |= tracked_under(workspace + "/Cargo.toml") | tracked_under(workspace + "/Cargo.lock")
            found |= cargo_configs(workspace if directory_change else ".")
            if workspace.startswith("capsules/"):
                found |= capsule_inputs(workspace)
            for package in CARGO_PACKAGE.findall(line):
                member = workspace_member(workspace, package)
                if "/capsules/" in "/" + member:
                    found |= capsule_inputs(member)
        if re.search(r"\bcargo (?:build|test|clippy|run)\b", line):
            found |= {"rust-toolchain.toml"} | cargo_configs(".")
    return found


def job_inputs(workflow, source, job, leaves=frozenset(), follows=frozenset()):
    """The workflow file plus every input the job's run steps call, following
    shell scripts and Dockerfiles; Python and Node callees are leaf inputs,
    except followed entry points, whose Python and JSON inputs are followed too."""
    texts = []
    for step in steps(job, jobs(source)):
        if "        run: |\n" in step:
            texts.append(textwrap.dedent(step.split("        run: |\n", 1)[1]))
        else:
            texts += re.findall(r"(?m)^        run: (.+)$", step)
    inputs = {workflow.relative_to(REPO).as_posix()}
    queue = [(text, ".", False) for text in texts]
    while queue:
        text, directory, following = queue.pop()
        for path in sorted(called_inputs(text, directory) - inputs):
            inputs.add(path)
            follow = path in follows or (following and path.endswith((".py", ".json")))
            if (path.endswith(".sh") or Path(path).name.startswith("Dockerfile") or follow) and path not in leaves:
                queue.append(((REPO / path).read_text(), Path(path).parent.as_posix(), follow))
    return inputs


RULE = "scripts/ci-installed-app-paths.py"
TEST_TARGET = re.compile(r"""(?:cargo|CARGO_BIN\}?)["',]*\s+["']?(?:test|clippy|bench)\b|--(?:tests|all-targets|benches|examples)\b""")


# A script named with one of these modes runs only that mode's block, which ends in `exit 0`:
# `test-behaviour.sh inputs` installs the pinned Browser inputs and never reaches the suite.
SCRIPT_MODES = {("scripts/test-behaviour.sh", "inputs"): 'if [ "${1:-}" = inputs ]; then\n'}


def script_mode_text(script, line, text):
    """The part of a reached script's text that a line runs: the lines above the mode test plus
    that mode's block when the line names the script with that mode and the block ends in
    `exit 0`, else the whole text."""
    for (path, mode), opening in SCRIPT_MODES.items():
        named = rf"(?:^|[\s/\"']){re.escape(os.path.basename(path))}[\"']?\s+{mode}(?:[\s;&|)]|$)"
        if path == script and re.search(named, line) and opening in text:
            # Lines above the mode test run on every call, so they stay in the part read.
            prefix, rest = text.split(opening, 1)
            block = rest.split("\nfi\n", 1)[0]
            if block.rstrip().endswith("\n  exit 0"):
                return mode, prefix + block
    return None, text


def installed_app_lines(source, texts=None):
    """(file, line) for each line outside a comment that the installed-app jobs run or reach:
    their steps, then every tracked script under scripts/ that such a line names by repository
    path or, from its own folder, by file name. texts replaces the text of a script. A script
    named with a mode in SCRIPT_MODES is read as that mode's block; named any other way, whole."""
    scripts = {name for name in TRACKED if name.startswith("scripts/") and name.endswith((".sh", ".py", ".mjs", ".js"))}
    # The journeys still install apps even though they now run on every PR.
    scanned = INSTALLED_APP_JOBS | {"v3-journeys-programs-macos", "v3-journeys-macos"}
    queue = [("", step) for job in sorted(scanned) for step in steps(job, jobs(source))]
    reached, lines = set(), []
    while queue:
        name, text = queue.pop()
        for line in re.sub(r"\s*\\\n\s*", " ", text).splitlines():  # a line continued with a backslash is one line
            if line.lstrip().startswith(("#", "//", "*")):
                continue
            lines.append((name or "ci.yml", line.strip()))
            for token in re.findall(r"[\w./-]+", line):
                parts = token.strip("/").split("/")
                for tail in ("/".join(parts[start:]) for start in range(len(parts))):
                    for script in {tail, os.path.dirname(name) + "/" + tail} & scripts:
                        if (script, None) in reached:
                            continue
                        mode, part = script_mode_text(
                            script, line, (texts or {}).get(script) or (REPO / script).read_text(errors="replace"))
                        if (script, mode) not in reached:
                            reached.add((script, mode))
                            queue.append((script, part))
    return lines


def notes_named(lines, rule):
    """(file, path) for each notes path a line names: anything under a bare docs/ or lab/, a
    tracked file the rule would skip, with or without one leading variable such as $ROOT, and
    the folder name alone as a quoted word, as in Path("docs") / name."""
    found = set()
    for name, line in lines:
        found |= {(name, folder) for folder in re.findall(r"""["'](docs|lab)["']""", line)}
        for token in re.findall(r"[\w./-]+", line):
            path = re.sub(r"\A[A-Z][A-Z_]*/", "", token.strip("/"))
            folder = path in ("docs", "lab") and token != path  # written as a path: $ROOT/lab, lab/
            if folder or path.startswith(("docs/", "lab/")) or (path in TRACKED and rule.is_notes_or_lab(path)):
                found.add((name, path))
    return found


def glob_regex(pattern):
    return re.compile("".join(".*" if part == "**" else "[^/]*" if part == "*" else re.escape(part)
                              for part in re.split(r"(\*\*|\*)", pattern)) + r"\Z")


def paths_filter(source, job, name):
    step, = [step for step in steps(job, jobs(source)) if "id: filter" in step]
    return re.findall(r"(?m)^              - '([^']+)'$", step.split(f"            {name}:\n", 1)[1].split("\n\n", 1)[0])


def custody_filter(source):
    return paths_filter(source, "custody-harness-smoke", "custody")


def upstream_filter(source):
    return paths_filter(source, "release-upstream-paths", "upstream")


def upstream_assets_run(source, context, changed):
    """The path job's output decides the build job's guard, as Actions evaluates them."""
    workflow_jobs = jobs(source)
    output = field(workflow_jobs["release-upstream-paths"].split("    outputs:\n", 1)[1], "run")
    run = evaluate(output, {**context, "steps.filter.outputs.upstream": changed})
    return job_runs("release-upstream-assets",
                    {**context, "needs.release-upstream-paths.outputs.run": str(run).lower()}, workflow_jobs)


def installed_app_runs(source, job, context, decided):
    """The path job's output decides an installed-app job's guard, as Actions evaluates them.
    decided is the decision step's output, empty when the step did not run."""
    workflow_jobs = jobs(source)
    if not job_runs("installed-app-paths", context, workflow_jobs):
        return False  # a job is skipped with the job it needs
    output = field(workflow_jobs["installed-app-paths"].split("    outputs:\n", 1)[1], "run")
    run = evaluate(output, {**context, "steps.decide.outputs.run": decided})
    return job_runs(job, {**context, "needs.installed-app-paths.outputs.run": str(run).lower()}, workflow_jobs)


def canary_filter(source):
    block = source.split("\n  pull_request:\n    ", 1)[1].split("\n  workflow_dispatch:", 1)[0]
    return re.findall(r"(?m)^      - (\S+)$", block.split("paths:\n", 1)[1])


def validate_filter_inputs(workflow, source, job, patterns):
    """A path filter skips a required check only when none of its inputs changed."""
    matchers = [glob_regex(pattern) for pattern in patterns]
    missing = sorted(path for path in job_inputs(workflow, source, job, FILTER_LEAVES.get(job, frozenset()),
                                                 FILTER_FOLLOWS.get(job, frozenset()))
                     if not any(matcher.match(path) for matcher in matchers))
    if missing:
        raise AssertionError(f"{job} filter misses inputs: {', '.join(missing)}")


def validate_cache_guards(source):
    workflow_jobs = jobs(source)
    for job in workflow_jobs:
        for step in steps(job, workflow_jobs):
            if not CACHE_RE.search(step):
                continue
            guard = field(step, "if")
            # A save is guarded by the trusted writer condition, which no uncached run meets.
            if "env.CI_USE_CACHE == 'true'" not in guard and not guard.startswith(f"({TRUSTED_WRITER}) && "):
                raise AssertionError(f"unguarded cache in {job}")
            for event, ref, ref_type, override, cached in CASES:
                if cached:
                    continue
                context = event_context(event, ref, ref_type, override, **NO_CACHE_HIT)
                context["env.CI_USE_CACHE"] = str(evaluate(field(source, "CI_USE_CACHE"), context)).lower()
                context["steps.should-run.outputs.run"] = str(custody_should_run(source, context, "true")).lower()
                if job_runs(job, context, workflow_jobs) and evaluate(guard, context):
                    raise AssertionError(f"cache guard permits uncached build in {job}")


CREDENTIAL_CHECK = "name: Rust compile cache holds no Actions credential\n"


def validate_cache_credential_scope(source, action):
    """The compile-cache daemon runs rustc and proc macros for every later step."""
    # The runner gives its cache credential to Node actions, never to shell steps.
    if re.search(r"(?m)^\s*(?:- )?uses:", action):
        raise AssertionError("cache action may run only shell steps")
    if re.search(r"ACTIONS_|exportVariable|(?i:gha)", action):
        raise AssertionError("cache action names an Actions credential or remote cache")
    if re.search(r"exportVariable\(\s*['\"`]ACTIONS_|^\s+ACTIONS_\w+:|ACTIONS_\w+=\S*\s*>>"
                 r"|SCCACHE_(?:GHA|MULTILEVEL)", source, re.M):
        raise AssertionError("workflow passes an Actions credential or remote cache to later steps")
    workflow_jobs = jobs(source)
    scripts = set()
    for job in workflow_jobs:
        job_steps = steps(job, workflow_jobs)
        setup = [index for index, step in enumerate(job_steps) if f"uses: {LOCAL_CACHE_ACTION}" in step]
        if not setup:
            continue
        checks = [index for index, step in enumerate(job_steps) if step.startswith(CREDENTIAL_CHECK)]
        if len(checks) != 1 or checks[0] < setup[0]:
            raise AssertionError(f"{job} lacks one credential check after the cache action")
        check = job_steps[checks[0]]
        if field(check, "if") != "always() && env.RUSTC_WRAPPER == 'sccache'":
            raise AssertionError(f"{job} credential check must run whenever sccache is enabled")
        # Every shell step, and so every compile, precedes the check.
        if any(re.search(r"(?m)^\s+run:", step) for step in job_steps[checks[0] + 1:]):
            raise AssertionError(f"{job} runs shell steps after its credential check")
        body = re.match(r"(?:(?: {10}[^\n]*)?\n)*", check.split("        run: |\n", 1)[1])[0]
        scripts.add(textwrap.dedent(body).strip() + "\n")
    if len(scripts) != 1:
        raise AssertionError("every cache job runs the same credential check")
    return scripts.pop()


def save_sites(source):
    """Every step that can write the Actions cache, with the guard that decides it
    and whether the step is a Swatinem journey compile cache."""
    workflow_jobs = jobs(source)
    sites = []
    for job in workflow_jobs:
        for step in steps(job, workflow_jobs):
            if "actions/cache@" in step:
                raise AssertionError(f"{job} uses actions/cache, which saves on every run")
            if "actions/cache/save@" in step or "Swatinem/rust-cache@" in step:
                guard = field(step, "save-if" if "Swatinem/rust-cache@" in step else "if")
                sites.append((job, guard.removeprefix("${{").removesuffix("}}").strip(),
                              "Swatinem/rust-cache@" in step))
    if not sites:
        raise AssertionError("missing cache writers")
    return sites


def adversarial_contexts(guard, context):
    """The github context, with every value a step or input could set given each value."""
    names = sorted(set(re.findall(r"(?:env|steps|needs|inputs|matrix)\.[\w.-]+", guard)))
    for values in itertools.product(("true", "false", ""), repeat=len(names)):
        yield {**context, **dict(zip(names, values))}


def validate_cache_writers(source):
    """Only CACHE_WRITERS runs write any shared cache, decided by github context alone.
    The journey compile caches narrow this further: only their Swatinem sites save on
    the nightly alone, a guard naming another job leaves an aliased site restore-only,
    and every other save site keeps the trusted writer condition."""
    if re.search(r"type=gha|cache-to", source):
        raise AssertionError("BuildKit layers bypass pinned-hash checks; no remote layer cache")
    # The two suite jobs share an entry: one guard names the job that writes it, the other job restores.
    shared_guard = f"({TRUSTED_WRITER}) && github.job == '{ELASTOS_SHARED_KEY}'"
    nightly_guard = re.compile(r"^\((?P<guard>" + re.escape(NIGHTLY_WRITER) + r")\) && github\.job == '(?P<job>[\w-]+)'$")
    for job, guard, rust_cache in save_sites(source):
        # A step can set env through GITHUB_ENV; only github context is fixed for the run.
        if re.search(r"\b(?:env|inputs|vars|needs|matrix)\.", guard):
            raise AssertionError(f"save guard in {job} reads context a step or input can change: {guard}")
        if (guard == NIGHTLY_WRITER or nightly_guard.fullmatch(guard)) \
                and not (rust_cache and job in JOURNEY_CACHE_JOBS):
            raise AssertionError(
                f"nightly-only save guard outside the journey compile caches in {job}: {guard}")
        if guard != TRUSTED_WRITER and not (guard.startswith(f"({TRUSTED_WRITER}) && ")
                                            and "||" not in guard[len(TRUSTED_WRITER) + 2:]) \
                and guard != NIGHTLY_WRITER and not nightly_guard.fullmatch(guard):
            raise AssertionError(f"save guard in {job} is not a trusted or nightly writer condition: {guard}")
        if "github.job" in guard and not nightly_guard.fullmatch(guard) and (guard != shared_guard or job not in ELASTOS_SUITE_JOBS):
            raise AssertionError(f"save guard in {job} names a job outside the shared entries: {guard}")
        for event, ref, ref_type, override, _ in [*CASES, *NON_WRITER_CASES]:
            context = event_context(event, ref, ref_type, override)
            context["github.job"] = job
            if (event, ref) not in CACHE_WRITERS:
                if any(evaluate(guard, values) for values in adversarial_contexts(guard, context)):
                    raise AssertionError(f"{job} saves a cache on {event} {ref}")
            elif guard == NIGHTLY_WRITER or nightly_guard.fullmatch(guard):
                # Nightly-only guards skip the trusted push runs by design; the
                # nightly must still save where the guard's own job allows it.
                if (event, ref) != ("schedule", "refs/heads/spike/agent-host"):
                    continue
                match = nightly_guard.fullmatch(guard)
                if match and match["job"] != job:
                    # A guard naming another job leaves this aliased site restore-only.
                    if evaluate(guard, {**context, **NO_CACHE_HIT}):
                        raise AssertionError(f"{job} saves the journey cache on the nightly {ref}")
                elif not evaluate(guard, {**context, **NO_CACHE_HIT}):
                    raise AssertionError(f"{job} never saves on the nightly {ref}")
            elif guard == shared_guard and job != ELASTOS_SHARED_KEY:
                if evaluate(guard, {**context, **NO_CACHE_HIT}):
                    raise AssertionError(f"{job} writes the entry of {ELASTOS_SHARED_KEY} on {event} {ref}")
            elif not evaluate(guard, {**context, **NO_CACHE_HIT}):
                raise AssertionError(f"{job} never saves on {event} {ref}")


def validate_pull_requests_restore_only(source):
    """A pull_request run, from a branch, a lane or a fork, never saves a cache, whatever
    its own steps write to GITHUB_ENV or their outputs."""
    for head_ref in ("feature", "spark/lane", "batch/20261108"):
        context = event_context("pull_request", "refs/pull/7/merge", "branch", "", head_ref)
        for job, guard, _ in save_sites(source):
            context["github.job"] = job
            if any(evaluate(guard, values) for values in adversarial_contexts(guard, context)):
                raise AssertionError(f"a pull_request run saves a cache: {job} ({head_ref})")


# Every action implementation any workflow uses, by exact commit, with what it can write to
# the Actions cache. Each was read at that commit; a new commit fails until it is reviewed
# here: a newer release can cache on its own (setup-node v6 caches npm without a cache input).
NO_CACHE, GUARDED, CACHE_INPUT_OFF, CACHE_BINARY_OFF = "no cache", "guarded save", "cache input off", "cache-binary off"
REVIEWED_ACTIONS = {
    "actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09": NO_CACHE,
    "actions/upload-artifact@330a01c490aca151604b8cf639adc76d48f6c5d4": NO_CACHE,
    "actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02": NO_CACHE,
    "actions/download-artifact@634f93cb2916e3fdff6788551b99b062d0335ce0": NO_CACHE,
    "actions/cache/restore@0057852bfaa89a56745cba8c7296529d2fc39830": NO_CACHE,
    "actions/attest-build-provenance@977bb373ede98d70efdf65b84cb5f73e068dcc2a": NO_CACHE,
    "dorny/paths-filter@0e4a8c6effa4802afeda77dc8d303f8176d7dfad": NO_CACHE,
    "dtolnay/rust-toolchain@72504271e02fb719eb4eb3eaece3a8e3d06f57c0": NO_CACHE,
    "dtolnay/rust-toolchain@7e38f4b43b4db5c8dd498af069a4f6196df1d067": NO_CACHE,
    # The 1.95.0 branch commit: a composite action of shell steps only (rustup install, then
    # settings), with no nested action. Its `cachekey` output is a string; it writes no cache.
    "dtolnay/rust-toolchain@035fceb3c12fb0c6a9461b52775e16473133e591": NO_CACHE,
    # Writers whose guard save_sites checks: ci.yml only.
    "actions/cache/save@0057852bfaa89a56745cba8c7296529d2fc39830": GUARDED,
    "Swatinem/rust-cache@6323deb102c322ba6fcbdcafc7e3dddab59af2b6": GUARDED,
    # v4 caches only when a cache input names a package manager.
    "actions/setup-node@49933ea5288caeca8642d1e84afbd3f7d6820020": CACHE_INPUT_OFF,
    # Saves its binary unless cache-binary is false.
    "docker/setup-buildx-action@8d2750c68a42422c14e847fe6c8ac0403b4cbd6f": CACHE_BINARY_OFF,
}
WORKFLOWS = sorted(WORKFLOW.parent.glob("*.yml"))


def validate_no_indirect_cache_writers(sources):
    """Only the guarded save sites can write the Actions cache, in any workflow."""
    for name, source in sources.items():
        workflow_jobs = jobs(source)
        # A job without steps may only be the call of the shared engine job, which is read here as a file of its own.
        blocks = [step for job, block in workflow_jobs.items() if ENGINE_CALL not in block for step in steps(job, workflow_jobs)]
        for action in re.findall(r"(?m)^\s*(?:- )?uses: (\S+)", source):
            if action == "./.github/workflows/" + ENGINE_WORKFLOW.name:
                continue  # read above, one job, checked as a part of ci.yml
            if action == LOCAL_CACHE_ACTION:
                continue  # sccache on local disk; validate_cache_credential_scope forbids its GHA backend
            if action not in REVIEWED_ACTIONS:
                raise AssertionError(f"{name} uses an unreviewed action implementation that may write the Actions cache: {action}")
            # The shared engine job stands in SOURCE, where validate_cache_writers checks each of its saves.
            if REVIEWED_ACTIONS[action] == GUARDED and name not in ("ci.yml", ENGINE_WORKFLOW.name):
                raise AssertionError(f"{name} writes a cache outside ci.yml's guarded saves: {action}")
        for step in blocks:
            action = re.search(r"(?m)^\s*(?:- )?uses: (\S+)", step)
            policy = REVIEWED_ACTIONS.get(action[1]) if action else None
            if policy == CACHE_INPUT_OFF and re.search(r"(?m)^\s+cache(?:-dependency-path)?:", step):
                raise AssertionError(f"{name}: setup-node caches, and saves from every run that has a cache input")
            if policy == CACHE_BINARY_OFF and "          cache-binary: false\n" not in step:
                raise AssertionError(f"{name}: setup-buildx saves its binary to the Actions cache unless cache-binary is false")


def validate_rust_cache_keys(source):
    """A Rust cache with build outputs restores only under the same lockfiles, and every one under the same toolchain."""
    workflow_jobs = jobs(source)
    caches = [(job, step) for job in workflow_jobs for step in steps(job, workflow_jobs)
              if "Swatinem/rust-cache@" in step]
    if not caches:
        raise AssertionError("missing Rust caches")
    for job, step in caches:
        if job in JOURNEY_CACHE_JOBS:
            # The journey compile caches share one nightly-managed namespace; the
            # action's own platform suffix keeps the ARM entry separate.
            if field(step, "prefix-key") != "source-home-registry":
                raise AssertionError(f"{job} Rust cache must share the journey namespace")
            # The shared key replaces the action's automatic job-id key, so the x64
            # journeys resolve one cache entry.
            shared = re.search(r"(?m)^\s+shared-key: (\S+)$", step)
            if not shared or shared[1] != JOURNEY_SHARED_KEY:
                raise AssertionError(f"{job} Rust cache must pin the shared journey key")
        # rust-cache's fallback restore key is prefix-key, the shared or job key, the
        # runner OS and CPU architecture, and the rustc environment hash; its lockfile
        # hash covers only the named workspace. Without target directories and programs the
        # entry holds the registry and the sccache folder, and nothing that a build takes unasked.
        elif ("\n          cache-targets: false\n" in step
              and "\n          cache-directories: ${{ env.SCCACHE_DIR }}\n" in step):
            if not field(step, "prefix-key").endswith(RUST_OBJECTS_KEY):
                raise AssertionError(f"{job} Rust cache prefix lacks the toolchain")
            if not any(f"uses: {LOCAL_CACHE_ACTION}" in other for other in steps(job, workflow_jobs)):
                raise AssertionError(f"{job} caches compiler objects that no sccache made")
        elif not field(step, "prefix-key").endswith(RUST_CACHE_KEY):
            raise AssertionError(f"{job} Rust cache prefix lacks every lockfile and the toolchain")
        allowed = {"shared-key": JOURNEY_SHARED_KEY} if job in JOURNEY_CACHE_JOBS else \
            {"shared-key": ELASTOS_SHARED_KEY} if job in ELASTOS_SUITE_JOBS else {}
        for name in ("add-rust-environment-hash-key", "add-job-id-key", "key", "shared-key"):
            match = re.search(rf"(?m)^\s+{re.escape(name)}:(?:\s+(\S+))?\s*$", step)
            if match and allowed.get(name) != (match[1] or ""):
                raise AssertionError(f"{job} Rust cache key must keep its compiler and job parts")


def run_script(step):
    """The shell text of a step's run key, inline or as a block scalar."""
    match = re.search(r"(?m)^        run:([^\n]*)$", step)
    if not match or not match.group(1).strip():
        raise AssertionError("verify step has no run script")
    value = match.group(1).strip()
    if value != "|":
        return value
    lines = []
    for line in step[match.end() + 1:].splitlines():
        if re.match(r"^        \S", line):
            break
        lines.append(line)
    return textwrap.dedent("\n".join(lines))


def shell_commands(script):
    """Logical commands, with backslash continuations joined and comments omitted."""
    commands = []
    pending = ""
    for raw in script.splitlines():
        stripped = raw.strip()
        if pending and (not stripped or stripped.startswith("#")):
            raise AssertionError("a continued command is split by a comment")
        if not pending and (not stripped or stripped.startswith("#")):
            continue
        continued = stripped.endswith("\\")
        piece = stripped[:-1].rstrip() if continued else stripped
        pending = f"{pending} {piece}".strip() if pending else piece
        if continued:
            continue
        commands.append(pending)
        pending = ""
    if pending:
        commands.append(pending)
    return commands


def assert_verifier_is_first_command(step, verifier):
    """The pinned-hash command is the first command in the verify step.

    The published-release fetch already starts with exactly ``set -euo pipefail``.
    That line sets shell options and reads no restored input. No other command
    may precede the verifier. The verifier command may begin with ``bash`` and
    directory fragments of its own path.
    """
    commands = shell_commands(run_script(step))
    if commands and commands[0] == "set -euo pipefail":
        commands.pop(0)
    if not commands:
        raise AssertionError("verify step runs no command")
    first = commands[0]
    at = first.find(verifier)
    if at < 0:
        raise AssertionError(f"command before verifier: {first}")
    prefix = first[:at]
    if not re.fullmatch(r"(?:bash\s+)?(?:[\w.+-]+/)*", prefix):
        raise AssertionError(f"command before verifier: {prefix!r}")


def validate_restores_are_verified(source):
    """Every restored non-Rust input passes its pinned-hash check before any use.

    That check is the first command in its own step. Nothing in the step reads
    the restored input before the verifier runs.
    """
    workflow_jobs = jobs(source)
    for job in workflow_jobs:
        job_steps = steps(job, workflow_jobs)
        for index, step in enumerate(job_steps):
            if "actions/cache/restore@" not in step:
                continue
            name = field(step, "name")
            if name not in RESTORE_VERIFIERS:
                raise AssertionError(f"{job} restores {name} without a known verifier")
            step_id = field(step, "id") if re.search(r"(?m)^\s+id:", step) else None
            for later in job_steps[index + 1:]:
                if RESTORE_VERIFIERS[name] in later:
                    if re.search(r"(?m)^        if:", later):
                        raise AssertionError(f"{job} may skip verifying {name}")
                    assert_verifier_is_first_command(later, RESTORE_VERIFIERS[name])
                    break
                # Only a cache-miss build or a save may run before the check.
                miss = step_id and field(later, "if").startswith(f"steps.{step_id}.outputs.cache-hit != 'true'") \
                    if re.search(r"(?m)^        if:", later) else False
                if not (miss or "actions/cache/save@" in later):
                    raise AssertionError(f"{job} uses {name} before verifying it")
            else:
                raise AssertionError(f"{job} never verifies {name}")


def validate_jetson_package_lifecycle(source):
    job_steps = steps("source-home-linux-arm64", jobs(source))
    package, = [step for step in job_steps if step.startswith("name: build and package release binaries\n")]
    verify, = [step for step in job_steps if step.startswith("name: verify Jetson release compatibility\n")]
    if job_steps.index(package) >= job_steps.index(verify):
        raise AssertionError("Jetson verification requires an earlier package step")
    if "scripts/package-release-binaries.sh" not in package:
        raise AssertionError("Jetson verification requires the package producer")
    # The packaged binaries come from the committed lockfile, never a fresh resolution.
    if any("--locked" not in build for build in re.findall(r"cargo build[^\n]*", package)):
        raise AssertionError("release package builds require --locked")
    for event, ref, ref_type, override, _ in CASES:
        for runner in ("ubuntu-24.04", "ubuntu-22.04-arm"):
            context = event_context(event, ref, ref_type, override, **{"matrix.os": runner})
            if evaluate(field(verify, "if"), context) and not evaluate(field(package, "if"), context):
                raise AssertionError(f"Jetson verification lacks its package on {event} {runner}")


def validate_audit_review_dates(source, today):
    for raw in re.findall(r"\bre-review by\s+(\S+)", source, re.I):
        deadline = raw.rstrip(".;,")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", deadline):
            raise AssertionError(f"invalid audit re-review date: {raw}")
        try:
            due = date.fromisoformat(deadline)
        except ValueError as error:
            raise AssertionError(f"invalid audit re-review date: {raw}") from error
        if due < today:
            raise AssertionError(f"audit exception re-review by {deadline} has passed ({today})")


def validate_dependency_audit(source):
    """Every tracked lockfile meets the current RustSec database on every event."""
    workflow_jobs = jobs(source)
    if "cargo-audit" not in workflow_jobs:
        raise AssertionError("missing cargo-audit job")
    job = workflow_jobs["cargo-audit"]
    if re.search(r"(?m)^\s+(?:if|needs|continue-on-error):", job):
        raise AssertionError("cargo-audit runs and fails on every event")
    if CACHE_RE.search(job):
        raise AssertionError("cargo-audit restores nothing; its database must be fresh")
    job_steps = steps("cargo-audit", workflow_jobs)
    install, = [step for step in job_steps if step.startswith("name: install checksummed cargo-audit\n")]
    audit, = [step for step in job_steps if step.startswith("name: audit every Cargo.lock\n")]
    if job_steps.index(install) >= job_steps.index(audit):
        raise AssertionError("cargo-audit is installed before the audit")
    digest = '| sha256sum -c -'
    if not (f"{AUDIT_ARCHIVE_SHA256}  " in install and digest in install
            and install.index(digest) < install.index("tar -xzf") < install.index("GITHUB_PATH")):
        raise AssertionError("cargo-audit archive is checked against its pinned digest before use")
    # Reviewed exceptions live only in elastos/.cargo/audit.toml, read from this directory.
    if field(audit, "working-directory") != "elastos" or re.search(r"--ignore\b|audit\.toml|CARGO_HOME", audit):
        raise AssertionError("cargo-audit uses only the reviewed exceptions in elastos/.cargo/audit.toml")
    script = textwrap.dedent(audit.split("        run: |\n", 1)[1])
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory) / "repo"
        locks = ["Cargo.lock", "capsules/one/Cargo.lock", "elastos/Cargo.lock", "examples/two/Cargo.lock"]
        for lock in locks:
            (root / lock).parent.mkdir(parents=True, exist_ok=True)
            (root / lock).write_text("")
        (root / "untracked").mkdir()
        (root / "untracked/Cargo.lock").write_text("")
        subprocess.run(["git", "init", "-q", str(root)], check=True, env=fixture_git.fixture_git_env(directory))
        subprocess.run(["git", "-C", str(root), "add", *locks], check=True, env=fixture_git.fixture_git_env(directory))
        tools = Path(directory) / "bin"
        tools.mkdir()
        (tools / "cargo-audit").write_text(
            '#!/bin/sh\nprintf \'%s|%s\\n\' "$(pwd -P)" "$*" >> "$AUDIT_LOG"\n'
            'case " $* " in *" ../$AUDIT_FAIL "*) exit 1 ;; esac\n')
        (tools / "cargo-audit").chmod(0o755)
        (tools / "python3").write_text(
            '#!/bin/sh\n'
            '[ "$#" = 4 ] && [ "$1" = ../scripts/check-carrier-vendor.py ] && '
            '[ "$2" = --audit ] && [ "$3" = --db ] || exit 97\n'
            'printf \'%s|%s\\n\' "$(pwd -P)" "$*" >> "$VENDOR_AUDIT_LOG"\n'
            '[ "$AUDIT_FAIL" != vendored ]\n')
        (tools / "python3").chmod(0o755)
        for failing in (None, *locks, "vendored"):
            log = Path(directory) / "audit.log"
            log.write_text("")
            vendor_log = Path(directory) / "vendor-audit.log"
            vendor_log.write_text("")
            env = {**os.environ, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
                   "RUNNER_TEMP": directory, "AUDIT_LOG": str(log),
                   "VENDOR_AUDIT_LOG": str(vendor_log), "AUDIT_FAIL": failing or "none"}
            result = subprocess.run(["/bin/bash", "-c", script], cwd=root / "elastos", env=env,
                                    capture_output=True, text=True, timeout=30)
            calls = [line.split("|", 1) for line in log.read_text().splitlines()]
            if sorted(args.split("--file ../", 1)[-1] for _, args in calls) != sorted(locks):
                raise AssertionError(f"cargo-audit checks every tracked Cargo.lock (failing {failing})")
            if {cwd for cwd, _ in calls} != {str((root / "elastos").resolve())}:
                raise AssertionError("cargo-audit runs where elastos/.cargo/audit.toml applies")
            if any("--no-fetch" in args for _, args in calls):
                raise AssertionError("cargo-audit retains online yanked checks for every lockfile")
            if vendor_log.read_text().splitlines() != [
                    f"{(root / 'elastos').resolve()}|../scripts/check-carrier-vendor.py --audit --db {directory}/advisory-db"]:
                raise AssertionError("cargo-audit checks vendored forks under the same exception policy")
            if (result.returncode != 0) != (failing is not None):
                raise AssertionError(f"cargo-audit result ignores {failing or 'a clean run'}")
        # A lockfile listing that prints part of the list and then fails must fail the job.
        broken = Path(directory) / "broken-git"
        broken.mkdir()
        (broken / "git").write_text('#!/bin/sh\necho Cargo.lock\nexit 2\n')
        (broken / "git").chmod(0o755)
        log = Path(directory) / "audit.log"
        log.write_text("")
        env = {**os.environ, "PATH": f"{broken}{os.pathsep}{tools}{os.pathsep}{os.environ['PATH']}",
               "RUNNER_TEMP": directory, "AUDIT_LOG": str(log), "AUDIT_FAIL": "none"}
        result = subprocess.run(["/bin/bash", "-c", script], cwd=root / "elastos", env=env,
                                capture_output=True, text=True, timeout=30)
        if result.returncode == 0:
            raise AssertionError("cargo-audit fails when the Cargo.lock listing fails")


def validate_journey_builds(source, release_source):
    overrides = {"CARGO_PROFILE_RELEASE_LTO": "false",
                 "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16"}
    for key in overrides:
        if key in release_source or key in source.split("\njobs:\n", 1)[0]:
            raise AssertionError("journey profiles belong only to CI journey jobs")
    for job, block in jobs(source).items():
        if job not in SOURCE_HOME_CACHE_JOBS | MUSL_CHECK_JOBS:
            if any(key in block for key in overrides):
                raise AssertionError(f"journey profile override in {job}")
            continue
        job_steps = steps(job, jobs(source))
        profile, = [step for step in job_steps if step.startswith("name: use CI journey release profile\n")]
        for event, ref, ref_type, override, _ in CASES:
            context = event_context(event, ref, ref_type, override)
            expected = event in ("pull_request", "merge_group") or (event == "push" and ref == "refs/heads/develop") \
                or (event == "schedule" and job in NIGHTLY_PR_PROFILE_JOBS)
            if evaluate(field(profile, "if"), context) != expected:
                raise AssertionError(f"journey profile changes shipped build: {job} {event} {ref}")
        if job in MUSL_CHECK_JOBS:
            # The journey build directories and freshness rules are source-home specific.
            continue
        # Runner paths are available in steps, not in job-level env expressions.
        environment = re.search(r"(?ms)^    env:\n(.*?)(?=^    \S|\Z)", block)
        if environment and re.search(r"CARGO_(?:TARGET_DIR|BUILD_BUILD_DIR):|runner\.temp", environment[1]):
            raise AssertionError(f"runner build paths belong in the first step: {job}")
        step_source = "\n".join(job_steps)
        directory_job = "source-home-linux" if job in JOURNEY_CACHE_JOBS else job
        paths, = [step for step in job_steps if step.startswith("name: set job build directories\n")]
        if paths != job_steps[0] or re.search(r"(?m)^        if:", paths):
            raise AssertionError(f"build paths must be set by the first unconditional step: {job}")
        for key, value in {"CARGO_TARGET_DIR": "$RUNNER_TEMP/" + directory_job + "-target",
                           "CARGO_BUILD_BUILD_DIR": "$RUNNER_TEMP/" + directory_job + "-build"}.items():
            if f'echo "{key}={value}" >> "$GITHUB_ENV"' not in paths or step_source.count(key + "=") != 1:
                raise AssertionError(f"one shared job build setting required: {job} {key}")
        for key, value in overrides.items():
            if f'echo "{key}={value}" >> "$GITHUB_ENV"' not in profile or step_source.count(key) != 1:
                raise AssertionError(f"missing journey profile setting: {job} {key}")
        cache, = [step for step in job_steps if "Swatinem/rust-cache@" in step]
        # Only the action's content-addressed sccache objects join Cargo inputs.
        if field(cache, "cache-targets") != "false" or "source-home-registry" not in cache or \
                re.findall(r"(?m)^\s*cache-directories: (.*)$", cache) != ["${{ env.SCCACHE_DIR }}"]:
            raise AssertionError(f"source journey cache contains build artifacts: {job}")
        fresh, = [step for step in job_steps if 'test ! -e "$directory"' in step]
        if re.search(r"(?m)^        if:", fresh):
            raise AssertionError(f"freshness check must run on every event: {job}")
        for token in ('"$CARGO_TARGET_DIR"', '"$CARGO_BUILD_BUILD_DIR"', 'test ! -L "$directory"'):
            if token not in fresh:
                raise AssertionError(f"fresh job artifacts required: {job}")
        setup, = [step for step in job_steps if step.startswith("name: source-home into isolated")]
        if job_steps.index(fresh) >= job_steps.index(setup):
            raise AssertionError(f"freshness check must precede source-home: {job}")
        if re.search(r"(?:CARGO_TARGET_DIR|CARGO_BUILD_BUILD_DIR|RUSTFLAGS)=|--target-dir",
                     "\n".join(step for step in job_steps if step != paths)):
            raise AssertionError(f"step changes the shared build environment: {job}")


def validate_release_builds_are_hermetic(source):
    workflow_jobs = jobs(source)
    if field(source.split("\njobs:\n", 1)[0], "RUSTC_WRAPPER") != "''":
        raise AssertionError("release jobs must clear any inherited compiler wrapper")
    if re.search(r"(?i)sccache|rust-compile-cache|RUSTC_WRAPPER\s*[=:]\s*['\"]?\w|CI_SAVE_CACHE", source):
        raise AssertionError("shipped release builds use no compiler cache")
    if re.search(r"CARGO_PROFILE_RELEASE_(?:LTO|CODEGEN_UNITS)", source):
        raise AssertionError("release profile retains its owner")
    if re.search(r"uses: actions/cache(?:/save)?@|uses: Swatinem/rust-cache|cache-targets: true|restore-keys:", source):
        raise AssertionError("release workflow permits only exact engine input restore")
    for job in ("mac", "linux"):
        build, = [step for step in steps(job, workflow_jobs)
                  if step.startswith("name: build N, then N+1 with N's support, each in fresh Cargo directories\n")]
        for token in ('for build in "N $INSTALL_VERSION" "N1 $UPDATE_VERSION"',
                      'CARGO_TARGET_DIR="$RUNNER_TEMP/release-cargo-target"',
                      'CARGO_BUILD_BUILD_DIR="$RUNNER_TEMP/release-cargo-build"',
                      '[[ ! -e "$CARGO_TARGET_DIR" && ! -L "$CARGO_TARGET_DIR" && ! -e "$CARGO_BUILD_BUILD_DIR" && ! -L "$CARGO_BUILD_BUILD_DIR" ]]',
                      '[[ "$name" == N ]] || reuse=(--reuse-support "$inputs/N")',
                      'rm -rf "$CARGO_TARGET_DIR" "$CARGO_BUILD_BUILD_DIR"'):
            if token not in build:
                raise AssertionError(f"release builds retain fresh outputs and support parity: {job}")


class PlaywrightDependenciesTests(unittest.TestCase):
    def test_installed_home_tests_reach_their_gates(self):
        # Let Bash expand the actual suite arguments without running the suites recursively.
        stubs = r"""
            function exec { "$@"; }
            bash() { :; }
            python3() { :; }
            node() {
              if [[ $1 == -p ]]; then
                if [[ $2 == *playwright-core* ]]; then echo 1.59.1; else echo 1.60.0; fi
              elif [[ $1 == scripts/run-node-tests.mjs ]]; then printf '%s\n' "$@"; fi
            }
            source "$0" "$@"
        """
        run = runpy.run_path(str(REPO / "scripts/fixture-subprocess-timeout.py"))["run_subprocess"]
        for command, suites in [(["scripts/test-source-gate.sh", "release"], ["launch", "failure"]),
                                (["scripts/test-behaviour.sh"], ["navigation", "launch", "failure"])]:
            files = run(["/bin/bash", "-c", stubs, *command], cwd=REPO, text=True,
                        stdout=subprocess.PIPE, check=True, timeout=10).stdout.splitlines()
            for suite in suites:
                self.assertEqual(files.count(f"scripts/ci-installed-home-{suite}.test.mjs"), 1, (command, suite))

    def test_the_six_rows_of_the_behaviour_suite_are_all_of_it(self):
        # Which file a row takes, and that six rows run each file once, is tested in run-node-tests.test.mjs.
        self.assertEqual(field(JOBS["test-behaviour"], "part"), "[1/6, 2/6, 3/6, 4/6, 5/6, 6/6]")
        suite, = [step for step in steps("test-behaviour") if step.startswith("name: JavaScript behavior tests\n")]
        self.assertEqual(field(suite, "run"), "./scripts/test-behaviour.sh ${{ matrix.part }}")
        self.assertNotRegex(suite, r"(?m)^        (?:if|continue-on-error):")
        # No two rows can save one artifact under one name.
        self.assertEqual(field(JOBS["test-behaviour"].split("upload-artifact@", 1)[1], "name"),
                         "browser-startup-status-${{ strategy.job-index }}")

    def test_hosted_install_and_rootless_parity(self):
        for job in ("test-behaviour", "test-elastos", "page-layouts"):
            job_steps = steps(job)
            install, = [s for s in job_steps if s.startswith("name: install Playwright system libraries\n")]
            parity, = [s for s in job_steps if s.startswith("name: verify Playwright system library parity\n")]
            self.assertEqual(field(install, "if"), "runner.environment == 'github-hosted'")
            self.assertIn("bash scripts/ci-apt-prerequisites.sh", install)
            self.assertIn("${{ env.CI_PLAYWRIGHT_APT_PACKAGES }}", install)
            self.assertEqual(field(parity, "if"), "runner.environment == 'github-hosted'")
            self.assertIn("python3 -I scripts/ci-playwright-deps-check.py", parity)
            self.assertNotIn("sudo", parity)
            self.assertLess(job_steps.index(install), job_steps.index(parity))
            for step in job_steps:
                self.assertNotRegex(step, r"uses: actions/cache(?:/restore|/save)?@")
            if job != "test-behaviour":
                fixture, = [s for s in job_steps if s.startswith("name: install content boundary browser fixture\n" if job == "test-elastos" else "name: install browser layout smoke tools\n")]
                self.assertIn('RUNNER_ENVIRONMENT: ${{ runner.environment }}', fixture)
                self.assertIn('if [ "$RUNNER_ENVIRONMENT" = github-hosted ]; then', fixture)
                hosted, other = fixture.split('if [ "$RUNNER_ENVIRONMENT" = github-hosted ]; then', 1)[1].split('else', 1)
                self.assertNotIn('--with-deps', hosted)
                self.assertIn('--with-deps', other)
                self.assertIn('chromium webkit', parity)
                self.assertLess(job_steps.index(install), job_steps.index(fixture))
                self.assertLess(job_steps.index(fixture), job_steps.index(parity))
                self.assertLess(job_steps.index(parity), next(i for i, s in enumerate(job_steps) if s.startswith(
                    'name: Rust compile cache statistics\n' if job == "test-elastos" else 'name: browser layout smokes\n')))
            else:
                self.assertIn("PLAYWRIGHT_SYSTEM_DEPS: ${{ runner.environment == 'github-hosted' && 'installed' || '' }}", JOBS[job])
                self.assertIn('browser/node_modules/.bin/playwright" chromium webkit', parity)
                self.assertIn('--node "${inputs}/core/node_modules/node/bin/node"', parity)
                self.assertIn('core/node_modules/playwright-core/cli.js" chromium', parity)

    def test_installed_home_hosted_dependencies(self):
        for job in sorted(JOURNEY_CACHE_JOBS):
            with self.subTest(job=job):
                job_steps = steps(job)
                guard = "runner.environment == 'github-hosted'"
                install, = [s for s in job_steps if s.startswith('name: install Playwright system libraries\n')]
                parity, = [s for s in job_steps if s.startswith('name: verify Playwright system library parity\n')]
                browser, = [s for s in job_steps if s.startswith('name: prepare installed Home browser\n')]
                self.assertEqual(field(install, 'if'), guard)
                self.assertEqual(field(parity, 'if'), guard)
                self.assertIn('bash scripts/ci-apt-prerequisites.sh', install)
                if job == 'update-hop-linux-arm64':
                    self.assertIn('CI_APT_PACKAGES: ${{ env.CI_PLAYWRIGHT_APT_PACKAGES_UBUNTU_22_04 }}', install)
                elif job == 'update-hop-linux':
                    self.assertIn('CI_APT_PACKAGES: ${{ env.CI_PLAYWRIGHT_APT_PACKAGES }}', install)
                else:
                    self.assertEqual(field(install, 'timeout-minutes'), '13')
                    self.assertIn('MATRIX_OS: ${{ matrix.os }}', install)
                    self.assertIn('${CI_PLAYWRIGHT_APT_PACKAGES:?}', install)
                    self.assertIn('${CI_PLAYWRIGHT_APT_PACKAGES_UBUNTU_22_04:?}', install)
                self.assertIn('RUNNER_ENVIRONMENT: ${{ runner.environment }}', browser)
                condition = 'if [ "$RUNNER_ENVIRONMENT" = github-hosted ]'
                self.assertNotIn('MATRIX_OS', browser)
                hosted, other = browser.split(condition + '; then', 1)[1].split('else', 1)
                self.assertIn('playwright install chromium --only-shell', hosted)
                self.assertNotIn('--with-deps', hosted)
                self.assertIn('playwright install chromium --with-deps --only-shell', other)
                self.assertIn('python3 -I scripts/ci-playwright-deps-check.py elastos/tools/browser-playwright-engine/node_modules/.bin/playwright chromium', parity)
                self.assertNotIn('sudo', parity)
                self.assertLess(job_steps.index(install), job_steps.index(browser) - 1)
                self.assertGreater(job_steps.index(parity), job_steps.index(browser) + 1)
        self.assertIn('steps: *source_home_linux_steps', JOBS['source-home-linux-arm64'])
        self.assertIn('ubuntu-22.04-arm', JOBS['source-home-linux-arm64'])
        two_home, = [s for s in steps('source-home-linux') if s.startswith('name: installed two-Home Community and direct messages\n')]
        self.assertIn("PLAYWRIGHT_SYSTEM_DEPS: ${{ runner.environment == 'github-hosted' && 'installed' || '' }}", two_home)
        journey = (WORKFLOW.parents[2] / 'scripts/ci-installed-journeys.sh').read_text()
        parity = journey.split('scripts/test-behaviour.sh inputs', 1)[1].split('export NODE_PATH', 1)[0]
        self.assertIn('if [[ "${PLAYWRIGHT_SYSTEM_DEPS:-}" == installed ]]; then', parity)
        self.assertIn('python3 -I scripts/ci-playwright-deps-check.py "$inputs/browser/node_modules/.bin/playwright" chromium', parity)
        self.assertIn('python3 -I scripts/ci-playwright-deps-check.py --node "$inputs/core/node_modules/node/bin/node" "$inputs/core/node_modules/playwright-core/cli.js" chromium', parity)

    def test_installed_home_hosted_os_dispatch(self):
        def package_list(name):
            match = re.search(rf"(?m)^  {name}: >-\n((?:    [^\n]+\n)+)", SOURCE)
            self.assertIsNotNone(match, name)
            tokens = match[1].split()
            self.assertEqual(len(tokens), len(set(tokens)))
            for token in tokens:
                self.assertRegex(token, r"^[a-z0-9][a-z0-9+.-]*$")
            return tokens

        current = package_list('CI_PLAYWRIGHT_APT_PACKAGES')
        jammy = package_list('CI_PLAYWRIGHT_APT_PACKAGES_UBUNTU_22_04')
        # Playwright 1.59.1 ubuntu22.04-arm64 tools + chromium, extracted offline.
        expected = """
            fonts-freefont-ttf fonts-ipafont-gothic fonts-liberation fonts-noto-color-emoji
            fonts-tlwg-loma-otf fonts-unifont fonts-wqy-zenhei libasound2
            libatk-bridge2.0-0 libatk1.0-0 libatspi2.0-0 libcairo2 libcups2 libdbus-1-3
            libdrm2 libfontconfig1 libfreetype6 libgbm1 libglib2.0-0 libnspr4 libnss3
            libpango-1.0-0 libwayland-client0 libx11-6 libxcb1 libxcomposite1 libxdamage1
            libxext6 libxfixes3 libxkbcommon0 libxrandr2 xfonts-cyrillic xfonts-scalable xvfb
        """.split()
        self.assertEqual(set(jammy), set(expected))
        self.assertFalse(any('t64' in package for package in jammy))
        for job in ('source-home-linux', 'source-home-linux-arm64'):
            install, = [s for s in steps(job) if s.startswith('name: install Playwright system libraries\n')]
            shell = textwrap.dedent(install.split('        run: |\n', 1)[1])
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / 'scripts').mkdir()
                receipt = root / 'packages'
                (root / 'scripts/ci-apt-prerequisites.sh').write_text(
                    '#!/bin/bash\nset -euo pipefail\nprintf "%s\\n" "${CI_APT_PACKAGES:?}" > packages\n')
                env = {**os.environ,
                       'CI_PLAYWRIGHT_APT_PACKAGES': ' '.join(current),
                       'CI_PLAYWRIGHT_APT_PACKAGES_UBUNTU_22_04': ' '.join(jammy),
                       'CI_APT_PACKAGES': 'inherited-job-packages'}
                for matrix_os, packages in (('ubuntu-24.04', current),
                                             ('ubuntu-22.04-arm', jammy),
                                             ('ubuntu-future', None)):
                    with self.subTest(job=job, matrix_os=matrix_os):
                        receipt.unlink(missing_ok=True)
                        result = subprocess.run(['bash', '-euo', 'pipefail', '-c', shell],
                                                cwd=root, env={**env, 'MATRIX_OS': matrix_os},
                                                capture_output=True, text=True, timeout=10)
                        if packages is None:
                            self.assertNotEqual(result.returncode, 0)
                            self.assertIn('::error::', result.stdout + result.stderr)
                            self.assertFalse(receipt.exists())
                        else:
                            self.assertEqual(result.returncode, 0, result.stderr)
                            self.assertEqual(receipt.read_text().split(), packages)

    def test_report_parity(self):
        checker = WORKFLOW.parents[2] / 'scripts/ci-playwright-deps-check.py'
        passed = 'All system dependencies are installed.'
        missing = 'Missing system dependencies:\n  liba\n  libb'
        cases = [
            (passed, '', 0, True),
            (missing, '', 1, False),
            ('', missing, 1, False),
            (passed, '', 1, False),
            (passed + '\nextra junk', '', 0, False),
            ('prefix ' + passed, '', 0, False),
            ('', '', 0, False),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            cli = Path(tmp) / 'playwright'
            cli.write_text("#!/usr/bin/env python3\nimport os, sys\nassert sys.argv[1:] == ['install-deps', '--dry-run', 'chromium']\nprint(os.environ['DRY_RUN'])\nprint(os.environ['DRY_ERR'], file=sys.stderr)\nsys.exit(int(os.environ['DRY_STATUS']))\n")
            cli.chmod(0o755)
            dpkg = Path(tmp) / 'dpkg-query'
            dpkg.write_text('#!/bin/sh\necho unexpected-dpkg >&2\nexit 1\n')
            dpkg.chmod(0o755)
            for stdout, stderr, status, success in cases:
                with self.subTest(stdout=stdout, stderr=stderr, status=status):
                    env = dict(os.environ, PATH=tmp + os.pathsep + os.environ['PATH'], DRY_RUN=stdout, DRY_ERR=stderr, DRY_STATUS=str(status))
                    result = subprocess.run([sys.executable, '-I', str(checker), str(cli), 'chromium'], env=env, capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
                    if missing in (stdout, stderr):
                        self.assertIn('liba', result.stderr)
                        self.assertIn('libb', result.stderr)
                    if success:
                        self.assertIn('all system dependencies installed', result.stdout)

    def test_parity_subprocess_bounds(self):
        checker = runpy.run_path(str(WORKFLOW.parents[2] / 'scripts/ci-playwright-deps-check.py'))
        for phase in ('dry-run', 'dpkg'):
            with self.subTest(phase=phase):
                calls = []
                def run(command, **kwargs):
                    calls.append((command, kwargs))
                    if phase == 'dpkg' and len(calls) == 1:
                        return subprocess.CompletedProcess(command, 0, 'apt-get install liba', '')
                    raise subprocess.TimeoutExpired(command, kwargs['timeout'])
                with mock.patch.object(sys, 'argv', ['checker', 'playwright', 'chromium']), mock.patch.object(subprocess, 'run', side_effect=run), mock.patch('sys.stderr', new_callable=io.StringIO) as stderr:
                    self.assertEqual(checker['main'](), 1)
                self.assertEqual(calls[0][1]['timeout'], 60)
                self.assertFalse(calls[0][1]['check'])
                if phase == 'dpkg':
                    self.assertEqual(calls[1][1]['timeout'], 30)
                self.assertIn('timed out', stderr.getvalue())

    def test_each_engine_apt_restore_keeps_its_verifier(self):
        # Keep this job-specific check alongside the existing first-call mutation.
        for job in ('engine-llama-amd64', 'engine-llama-arm64'):
            with self.subTest(job=job):
                changed_job = JOBS[job].replace('run: bash scripts/ci-apt-prerequisites.sh', 'run: true', 1)
                self.assertNotEqual(changed_job, JOBS[job])
                with self.assertRaises(AssertionError):
                    validate_restores_are_verified(SOURCE.replace(JOBS[job], changed_job, 1))

    def test_dry_run_package_parity(self):
        checker = WORKFLOW.parents[2] / "scripts/ci-playwright-deps-check.py"
        cases = [
            ("apt-get update && apt-get install -y liba libb", 0, {}, True),
            ("sudo -- sh -c 'apt-get update && apt-get install -y libb liba'", 0, {}, True),
            ('bash -c "apt-get -o A=B install --no-install-recommends -t noble liba; apt-get install libb"', 0, {}, True),
            ("apt-get install -y liba \\\n libb", 0, {}, True),
            ("apt-get install liba \\\r\n libb", 0, {}, True),
            ("apt-get install liba || apt-get install libb", 0, {}, True),
            ("apt-get install -o A=B liba -t noble libb", 0, {}, True),
            ("sudo -- sh -c 'bash -c \"apt-get install liba libb\"'", 0, {}, True),
            ("apt-get install liba; apt-get install", 0, {}, False),
            ("apt-get install liba\napt-get install libb", 0, {}, True),
            ("apt-get install liba liba libb", 0, {}, True),
            ("apt-get install liba libb", 0, {"liba": "install ok installed\ninstall ok installed\n"}, True),
            ("apt-get install liba libb", 0, {"liba": "deinstall ok config-files\n"}, False),
            ("apt-get install liba libb", 0, {"liba": "missing"}, False),
            ("apt-get install liba libb", 0, {"liba": "prefix install ok installed suffix\n"}, False),
            ("apt-get install liba libb", 0, {"liba": "error-installed"}, False),
            ("", 0, {}, False),
            ("apt-get update", 0, {}, False),
            ("apt-get install -y", 0, {}, False),
            ("apt-get install liba BAD", 0, {}, False),
            ("apt-get install liba $(whoami)", 0, {}, False),
            ("sudo -- sh -c 'unterminated", 0, {}, False),
            ("apt-get install -o", 0, {}, False),
            ("apt-get install liba libb", 1, {}, False),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cli = root / "playwright"
            cli.write_text("#!/usr/bin/env python3\nimport os, sys\nassert sys.argv[1:] == ['install-deps', '--dry-run', 'chromium', 'webkit']\nprint(os.environ['DRY_RUN'])\nsys.exit(int(os.environ['DRY_STATUS']))\n")
            dpkg = root / "dpkg-query"
            dpkg.write_text("#!/usr/bin/env python3\nimport json, os, sys\nassert sys.argv[1:4] == ['-W', '-f=${Status}\\n', '--']\ns = json.loads(os.environ['PKG_STATUS']).get(sys.argv[4], 'install ok installed\\n')\nif s == 'missing': sys.exit(1)\nif s == 'error-installed': print('install ok installed'); sys.exit(1)\nprint(s, end='')\n")
            node = root / "node"
            node.write_text('#!/bin/sh\nexec "$@"\n')
            for f in (cli, dpkg, node):
                f.chmod(0o755)
            for output, status, packages, success in cases:
                for with_node in (False, True):
                    with self.subTest(output=output, packages=packages, status=status, node=with_node):
                        env = dict(os.environ, PATH=tmp + os.pathsep + os.environ['PATH'], DRY_RUN=output, DRY_STATUS=str(status), PKG_STATUS=json.dumps(packages))
                        result = subprocess.run([sys.executable, '-I', str(checker), *(['--node', str(node)] if with_node else []), str(cli), 'chromium', 'webkit'], env=env, capture_output=True, text=True)
                        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
                        if packages and not success:
                            self.assertIn('liba', result.stderr)
                        if success:
                            self.assertIn('2 packages', result.stdout)
            result = subprocess.run([sys.executable, '-I', str(checker), str(cli)], capture_output=True)
            self.assertNotEqual(result.returncode, 0)

    def test_behaviour_inputs_system_deps_matrix(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            inputs = root / 'inputs'
            shims = root / 'bin'
            shims.mkdir()
            node = shims / 'node'
            node.write_text("#!/usr/bin/env python3\nimport sys\ns = sys.argv[-1]\nprint('1.60.0' if '/playwright/package.json' in s else '1.59.1' if '/playwright-core/package.json' in s else '24.21.0' if '/node/package.json' in s else '2.23.9')\n")
            node.chmod(0o755)
            for relative in ('browser/node_modules/.bin/playwright', 'core/node_modules/node/bin/node'):
                shim = inputs / relative
                shim.parent.mkdir(parents=True)
                shim.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$CALLS"\n')
                shim.chmod(0o755)
            wallet = inputs / 'walletconnect'
            wallet.mkdir()
            shutil.copyfile(WORKFLOW.parents[2] / 'scripts/walletconnect/package-lock.json', wallet / 'package-lock.json')
            for ci, deps in itertools.product((None, '', 'true'), (None, '', 'installed', 'other')):
                with self.subTest(ci=ci, deps=deps):
                    calls = root / 'calls'
                    calls.write_text('')
                    env = dict(os.environ, PATH=str(shims) + os.pathsep + os.environ['PATH'], BEHAVIOUR_INPUTS=str(inputs), CALLS=str(calls))
                    for key, value in (('CI', ci), ('PLAYWRIGHT_SYSTEM_DEPS', deps)):
                        env.pop(key, None)
                        if value is not None:
                            env[key] = value
                    result = subprocess.run(['bash', 'scripts/test-behaviour.sh', 'inputs'], cwd=WORKFLOW.parents[2], env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    commands = calls.read_text().splitlines()
                    self.assertEqual(len(commands), 2)
                    self.assertEqual(commands[0], 'install chromium webkit --only-shell' + (' --with-deps' if ci and deps != 'installed' else ''))
                    self.assertEqual(commands[1], str(inputs / 'core/node_modules/playwright-core/cli.js') + ' install chromium')


class PageLayoutTests(unittest.TestCase):
    """CI's page-layouts runs every page test of scripts/product-ui-browser.sh once, and each one says its result."""

    def run_pages(self, *arguments, red=(), environment=None):
        """Run a copy of the script with a node that only writes down what it was given."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            shutil.copy(REPO / "scripts/product-ui-browser.sh", root / "scripts")
            (root / "node").write_text('#!/bin/bash\necho "$*" >> "$ROOT/calls"\n'
                                       'for red in $RED; do [[ "${@: -1}" != "$red" ]] || exit 3; done\n')
            (root / "node").chmod(0o700)
            (root / "calls").write_text("")
            result = subprocess.run(["bash", "scripts/product-ui-browser.sh", *arguments], cwd=root, capture_output=True, text=True,
                                    timeout=30, env={"PATH": f"{root}:{os.environ['PATH']}", "ROOT": str(root), "RED": " ".join(red),
                                                     **(environment or {})})
            return result, (root / "calls").read_text().splitlines()

    def test_the_rows_run_every_page_test_once(self):
        whole, everything = self.run_pages()
        self.assertEqual(whole.returncode, 0, whole.stderr)
        parts = {}
        self.assertEqual(field(JOBS["page-layouts"], "part"), "[desks, screens, market, pages]")
        for part in ("desks", "screens", "market", "pages"):
            result, parts[part] = self.run_pages(part)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(parts[part])
        self.assertEqual(sorted(call for calls in parts.values() for call in calls), sorted(everything))
        self.assertEqual(len(everything), len(set(everything)))
        for call in everything:
            path = call.split()[-1]
            self.assertTrue((REPO / path).is_file(), path)
            # node:test files need the guard that notices an unfinished test.
            self.assertEqual(call, f"scripts/run-node-tests.mjs {path}" if path.endswith(".test.mjs") else path)
        self.assertGreaterEqual(len(everything), 24)
        self.assertIn('\nproduct-ui-browser part="all":\n    bash scripts/product-ui-browser.sh {{part}}\n',
                      (REPO / "justfile").read_text())
        smoke, = [step for step in steps("page-layouts") if step.startswith("name: browser layout smokes\n")]
        self.assertIn("\n          just product-ui-browser ${{ matrix.part }}\n", smoke)
        self.assertEqual(field(smoke, "timeout-minutes"), "25")
        self.assertNotRegex(smoke, r"(?m)^        (?:if|continue-on-error):")
        # The pictures of the wallet's sign-in come from the row that takes them.
        pictures, = [step for step in steps("page-layouts") if step.startswith("name: wallet sign-in browser evidence\n")]
        self.assertEqual(field(pictures, "if"), "always() && matrix.part == 'market'")
        self.assertIn("scripts/wallet-signin-browser-smoke.mjs", parts["market"])
        self.assertEqual(field(JOBS["page-layouts"], "fail-fast"), "false")
        self.assertNotIn("just product-ui-browser", JOBS["test-capsules"])

    def test_a_red_page_test_is_named_and_the_others_still_run(self):
        _, everything = self.run_pages()
        files = [call.partition("run-node-tests.mjs ")[2] or call for call in everything]
        for red in ([files[0]], [files[-1]], [files[1], files[5]], files):
            with self.subTest(red=len(red)):
                result, calls = self.run_pages(red=red, environment={"GITHUB_ACTIONS": "true"})
                self.assertEqual(result.returncode, 1)
                self.assertEqual(calls, everything)
                self.assertEqual(re.findall(r"(?m)^::error file=(\S+)::", result.stdout), [name.partition(" on ")[0] for name in red])
                self.assertEqual(result.stderr.splitlines(),
                                 [f"{len(red)} of {len(files)} page tests are red:", *("  " + name for name in red)])
        for wrong in (["page"], [""], ["pages", "desks"]):
            result, calls = self.run_pages(*wrong)
            self.assertEqual((result.returncode, calls), (2, []), wrong)


class ReleasePolicyTests(unittest.TestCase):
    def test_seed_build_and_receipt_share_the_explicit_release_pair(self):
        release = (WORKFLOW.parent / "release-package.yml").read_text()
        seed_steps = steps("seed", jobs(release))
        build, = [step for step in seed_steps if step.startswith("name: build Runtime N and the IPFS provider")]
        shell = textwrap.dedent(build.split("        run: |\n", 1)[1])
        seal, = [step for step in seed_steps if step.startswith("name: check and seal the seed package")]
        receipt_code = textwrap.dedent(seal.split("<<'PYTHON'\n", 1)[1].split("          PYTHON", 1)[0])
        for paired in (False, True):
            with self.subTest(paired=paired), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                seed, tools, package = root / "seed", root / "tools", root / "package"
                for path in (seed, tools, package):
                    path.mkdir()
                (seed / "scripts").mkdir()
                source_files = ["scripts/" + name for name in ("release-platform-input.py", "components-release-integrity-check.py", "release-platforms.json", "release-signer.py", "browser-host-release.py")]
                for name in source_files:
                    (seed / name).write_bytes((WORKFLOW.parents[2] / name).read_bytes())
                common = seed / "elastos/crates/elastos-common/src/lib.rs"
                common.parent.mkdir(parents=True)
                common.write_bytes((WORKFLOW.parents[2] / "elastos/crates/elastos-common/src/lib.rs").read_bytes())
                (seed / "carrier-relay-spki-sha256.txt").write_text("ab" * 32 + "\n")
                git_env = fixture_git.fixture_git_env(root)
                subprocess.run(["git", "init", "-q", str(seed)], check=True, env=git_env)
                subprocess.run(["git", "-C", str(seed), "add", *source_files, "carrier-relay-spki-sha256.txt", "elastos/crates/elastos-common/src/lib.rs"], check=True, env=git_env)
                subprocess.run(["git", "-C", str(seed), "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture"], check=True, env=git_env)
                (tools / "cargo").write_text(
                    '#!/bin/sh\nprintf \'%s|%s\\n\' "${ELASTOS_RELEASE_RELAY_URL-unset}" '
                    '"${ELASTOS_RELEASE_RELAY_SPKI_SHA256-unset}" >> "$PAIR_LOG"\n')
                (tools / "cargo").chmod(0o755)
                # The release shell runs git in SEED_SOURCE_ROOT; an inherited GIT_* would redirect it.
                environment = {**git_env, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
                               "SEED_SOURCE_ROOT": str(seed), "PAIR_LOG": str(root / "pair.log"),
                               "PYTHONDONTWRITEBYTECODE": "1",
                               "ELASTOS_RELEASE_RELAY_URL": "https://unapproved.fixture/",
                               "ELASTOS_RELEASE_RELAY_SPKI_SHA256": "cd" * 32}
                for name in ("RELEASE_CARRIER_RELAY_URL", "RELEASE_CARRIER_RELAY_CERT_SHA256"):
                    environment.pop(name, None)
                if paired:
                    environment.update(RELEASE_CARRIER_RELAY_URL="https://meeting.fixture:4433/")
                result = subprocess.run(["/bin/bash", "-c", shell], env=environment, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stderr)
                pair = "https://meeting.fixture:4433/|unset" if paired else "unset|unset"
                self.assertEqual((root / "pair.log").read_text().splitlines(), [pair, pair])
                for name in ("elastos", "ipfs-provider", "source.tar.gz"):
                    (package / name).write_bytes(b"checksum fixture only")
                result = subprocess.run([sys.executable, "-", str(package), "a" * 40, "b" * 40, "2.0.2"],
                                        input=receipt_code, env=environment, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stderr)
                expected = {"origin": "https://meeting.fixture:4433/", "spki_sha256": ["ab" * 32]} if paired else None
                self.assertEqual(json.loads((package / "seed-input.json").read_text())["carrier_relay"], expected)

    def test_musl_gate_covers_both_native_linux_release_sets(self):
        root = WORKFLOW.parents[2]
        for job, target in (("musl-check-linux", "x86_64-unknown-linux-musl"),
                            ("musl-check-linux-arm64", "aarch64-unknown-linux-musl")):
            gate, = [step for step in steps(job) if "name: check native musl release crates" in step]
            self.assertIn(f"bash scripts/check-release-musl.sh {target}", gate)
            self.assertIn("timeout-minutes: 30", gate)
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory)
            log = fixture / "commands.jsonl"
            for tool in ("cargo", "rustup"):
                shim = fixture / tool
                shim.write_text(
                    "#!/usr/bin/env python3\n"
                    "import json, os, pathlib, sys\n"
                    "with open(os.environ['MUSL_FIXTURE_LOG'], 'a') as out:\n"
                    " out.write(json.dumps([pathlib.Path(sys.argv[0]).name, str(pathlib.Path.cwd()), sys.argv[1:]]) + '\\n')\n"
                )
                shim.chmod(0o755)
            for target, platform in (("x86_64-unknown-linux-musl", "linux-amd64"),
                                     ("aarch64-unknown-linux-musl", "linux-arm64")):
                for mode in ("check", "build"):
                    with self.subTest(target=target, mode=mode):
                        log.write_text("")
                        result = subprocess.run(
                            ["bash", "scripts/check-release-musl.sh", target, mode], cwd=root,
                            env={**os.environ, "PATH": f"{fixture}:{os.environ['PATH']}",
                                 "MUSL_FIXTURE_LOG": str(log)}, capture_output=True, text=True,
                        )
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertIn(f"musl {mode} PASS: {target}", result.stdout)
                        commands = [json.loads(line) for line in log.read_text().splitlines()]
                        self.assertEqual(commands[0][2], ["target", "add", target])
                        builds = [command for command in commands if command[0] == "cargo"]
                        self.assertEqual(builds[0][2], [mode, "--locked", "--release", "--target",
                                                           target, "-p", "elastos-server", "--bin", "elastos"])
                        external = json.loads((root / "components.json").read_text())["external"]
                        if platform in external["browser-vz-engine-supervisor"]["platforms"]:
                            supervisor = builds.pop()
                            self.assertEqual(Path(supervisor[1]), root / "elastos")
                            self.assertEqual(supervisor[2], [mode, "--locked", "--release", "-p",
                                                            "elastos-vz", "--bin", "browser-vz-engine-supervisor",
                                                            "--target", target])
                        # Compare to the producer's actual lock-prerequisite selection.
                        producer = (root / "scripts/publish-release.sh").read_text()
                        names = re.search(r"SUPPORT_BINARY_ASSETS=\((.*?)\)", producer, re.S)[1].split()
                        integrity = runpy.run_path(str(root / "scripts/components-release-integrity-check.py"))
                        expected = {name for name in names + ["home-cli"]
                                    if integrity["resolve_platform_info"](external[name], platform)[1] is not None}
                        self.assertEqual({Path(command[1]).name for command in builds[1:]}, expected)
                        self.assertEqual(len(builds), len(expected) + 1)
                        for command in builds[1:]:
                            self.assertEqual(command[2], [mode, "--locked", "--release", "--target", target])
                            # musl has no cdylib: a package with no other library does not build there.
                            package = (Path(command[1]) / "Cargo.toml").read_text()
                            kinds = re.findall(r"(?m)^crate-type\s*=\s*\[(.*?)\]", package)
                            self.assertNotIn('"cdylib"', kinds, command[1])

    def test_the_installed_paths_build_what_a_release_ships(self):
        """One place says how a release is built. The release job, the platform table and the v3 paths agree with it."""
        root = WORKFLOW.parents[2]
        platforms = runpy.run_path(str(root / "scripts/release-platform-input.py"))["PLATFORMS"]
        release = (WORKFLOW.parent / "release-package.yml").read_text()
        clean = {name: value for name, value in os.environ.items()
                 if name not in ("MACOSX_DEPLOYMENT_TARGET", "V3_START", "CARGO_TARGET_DIR") and "MUSL" not in name}
        external = json.loads((root / "components.json").read_text())["external"]
        integrity = runpy.run_path(str(root / "scripts/components-release-integrity-check.py"))
        names = re.search(r"SUPPORT_BINARY_ASSETS=\((.*?)\)", (root / "scripts/publish-release.sh").read_text(), re.S)[1].split()
        for name, (platform, target, _) in platforms.items():
            told = subprocess.run(["bash", "-c", "source scripts/publish-release.sh; release_build_settings " + platform + """
                echo "$RELEASE_TARGET|${RELEASE_TARGET_ARGS[*]+${RELEASE_TARGET_ARGS[*]}}"
                env | grep -E '^(MACOSX_DEPLOYMENT_TARGET|CARGO_TARGET_.*_LINKER)='
                env | grep '^CARGO_PROFILE_'"""],
                                  cwd=root, env=clean, capture_output=True, text=True, check=True).stdout.splitlines()
            mac = platform.startswith("darwin")
            self.assertEqual(told[0], f"{target}|" + ("" if mac else f"--target {target}"))
            setting, value = told[1].split("=")
            # Every program without its table of names, and otherwise as Cargo builds a release.
            self.assertEqual(told[2:], ["CARGO_PROFILE_RELEASE_STRIP=symbols"])
            self.assertRegex(release, rf'(?m)^      {setting}: "?{re.escape(value)}"?$')
            if not mac:
                self.assertRegex(release, rf"(?m)^            platform: {name}\n            target: {target}$")
            # The v3 paths: a stand-in for cargo writes down each build and its settings.
            system, machine = {"linux-amd64": ("Linux", "x86_64"), "linux-arm64": ("Linux", "aarch64"),
                               "darwin-arm64": ("Darwin", "arm64")}[platform]
            with tempfile.TemporaryDirectory() as directory, self.subTest(platform):
                folder = Path(directory)
                (folder / "cargo").write_text("#!/usr/bin/env python3\nimport json, os, sys\n"
                                              "with open(os.environ['BUILDS'], 'a') as out: out.write(json.dumps("
                                              "[os.getcwd(), sys.argv[1:], os.environ.get(os.environ['SETTING']), "
                                              "os.environ.get('ELASTOS_RELEASE_VERSION'), "
                                              "sorted(set(os.environ) & set(os.environ['OWN'].split())), "
                                              "os.environ.get('ELASTOS_DIRECT_LINE_LIBRARY')]) + '\\n')\n"
                                              "if sys.argv[-1] == 'elastos-direct-line':\n"
                                              "    made = os.environ['CARGO_TARGET_DIR'] + '/release'\n"
                                              "    os.makedirs(made, exist_ok=True)\n"
                                              "    open(made + '/libelastos_direct_line.dylib', 'w').close()\n")
                (folder / "uname").write_text(f'#!/bin/sh\n[ "$1" = -m ] && echo {machine} || echo {system}\n')
                for shim in ("cargo", "uname"):
                    (folder / shim).chmod(0o755)
                # What somebody sets for their own builds does not reach the shipped one.
                own = {"CARGO_PROFILE_RELEASE_LTO": "false", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16",
                       "RUSTFLAGS": "-Cdebug-assertions", "CARGO_ENCODED_RUSTFLAGS": "-g", "CARGO_BUILD_TARGET": "x",
                       "CARGO_TARGET_X_LINKER": "ld", "CFLAGS_x": "-g", "CC": "false",
                       "ELASTOS_RELEASE_RELAY_URL": "https://example.invalid"}
                (folder / "cargo-home").mkdir()
                dirty = {**clean, **own, "OWN": " ".join(own), "CARGO_HOME": str(folder / "cargo-home")}
                done = subprocess.run(
                    ["bash", "scripts/v3-installed-binary-acceptance.sh", "--out", str(folder / "out"), "--path", "4"], cwd=root,
                    env={**dirty, "V3_BUILD": "shipped", "BUILDS": str(folder / "builds"), "SETTING": setting,
                         "CARGO_TARGET_DIR": str(folder / "target"), "PATH": f"{folder}:{os.environ['PATH']}"},
                    capture_output=True, text=True)
                self.assertNotEqual(done.returncode, 0)  # nothing was built, so there is no program to test
                # Building ahead of a run makes the same programs and leaves nothing beside them.
                ahead = subprocess.run(
                    ["bash", "scripts/v3-installed-binary-acceptance.sh", "--build-only", "--path", "4"], cwd=root,
                    env={**dirty, "V3_BUILD": "shipped", "BUILDS": str(folder / "ahead"), "SETTING": setting,
                         "CARGO_TARGET_DIR": str(folder / "ahead-target"), "PATH": f"{folder}:{os.environ['PATH']}"},
                    capture_output=True, text=True)
                if not mac:  # there the signing step needs a real program
                    self.assertEqual(ahead.returncode, 0, ahead.stderr)
                    self.assertEqual(list((folder / "ahead-target").iterdir()), [])
                    self.assertEqual((folder / "ahead").read_text(), (folder / "builds").read_text())
                builds = [json.loads(line) for line in (folder / "builds").read_text().splitlines()]
                self.assertEqual(builds.pop(0)[1][-4:], ["-p", "elastos-bundle-identity", "--bin", "bundle-cid"])
                version = re.search(r'(?ms)^\[workspace\.package\]\n.*?^version = "(.*?)"$',
                                    (root / "elastos/Cargo.toml").read_text())[1]
                # The Mac's Runtime can load the module that it brings, so the module is built before it.
                module = str(folder / "target/release/libelastos_direct_line.dylib") if mac else None
                if mac:
                    self.assertEqual(builds.pop(0)[1:], [["build", "--locked", "--release", "-p", "elastos-direct-line"],
                                                         value, version, [], None])
                start = ["build", "--locked", "--release", "--message-format=json-render-diagnostics",
                         *([] if mac else ["--target", target])]
                for build in builds:
                    self.assertEqual((build[1][:len(start)], build[2:]), (start, [value, version, [], module]), build)
                rest = [(Path(build[0]).name, build[1][len(start):]) for build in builds]
                self.assertEqual(rest.pop(0), ("elastos", ["-p", "elastos-component-worker", "--bin", "elastos-component-worker"]))
                self.assertEqual(rest.pop(0), ("elastos", ["-p", "elastos-server", "--bin", "elastos"]))
                # A machine whose own Cargo settings change every build cannot make the shipped one.
                (folder / "config.toml").write_text("[profile.release]\nlto = false\n")
                other = subprocess.run(
                    ["bash", "scripts/v3-installed-binary-acceptance.sh", "--build-only", "--path", "4"], cwd=root,
                    env={**dirty, "V3_BUILD": "shipped", "BUILDS": str(folder / "other"), "SETTING": setting,
                         "CARGO_HOME": str(folder), "CARGO_TARGET_DIR": str(folder / "other-target"),
                         "PATH": f"{folder}:{os.environ['PATH']}"}, capture_output=True, text=True)
                self.assertNotEqual(other.returncode, 0)
                self.assertIn("this would not be the shipped build", other.stderr)
                if platform in external["browser-vz-engine-supervisor"]["platforms"]:
                    self.assertEqual(rest.pop(), ("elastos", ["-p", "elastos-vz", "--bin", "browser-vz-engine-supervisor"]))
                self.assertEqual(rest, [(one, []) for one in [*names, "home-cli"]
                                        if integrity["resolve_platform_info"](external[one], platform)[1] is not None])

    def test_arm64_musl_compile_cache(self):
        # Start from the same pinned actions as lint. Only compiler
        # objects and registry inputs can return, never a built helper or test.
        linux = steps("lint")
        setup, = [step for step in linux if step.startswith("name: configure Rust compile cache\n")]
        setup += "        with:\n          sccache-cache-size: 4G\n"
        registry, = [step for step in linux if step.startswith("uses: Swatinem/rust-cache@")]
        profile, = [s for s in steps(ARM_FENCE) if s.startswith("name: use CI journey release profile\n")]
        variant = "${{ (" + field(profile, "if") + ") && 'pr' || 'shipped' }}"
        registry = registry.replace("-elastos-bd-", "-musl-fence-bd-" + variant + "-")
        self.assertEqual(field(registry, "prefix-key"),
                         "${{ runner.os }}-musl-fence-bd-" + variant + RUST_OBJECTS_KEY)

        def check(block):
            actual = steps(ARM_FENCE, {ARM_FENCE: block})
            self.assertEqual([step for step in actual if CACHE_RE.search(step)], [setup, registry])
            self.assertTrue(actual[1].startswith("uses: dtolnay/rust-toolchain@"))
            self.assertEqual(actual[2:4], [setup, registry])
            self.assertEqual(field(block.split("    steps:", 1)[0], "CARGO_INCREMENTAL"), "'0'")

        block = JOBS[ARM_FENCE]
        check(block)
        # Drop each setting in turn, including each of the two event guards.
        for step in (setup, registry):
            for line in step.splitlines(keepends=True):
                with self.subTest(line=line.strip()), self.assertRaises(AssertionError):
                    check(block.replace(step, step.replace(line, "", 1), 1))
        with self.assertRaises(AssertionError):
            check(block.replace("CARGO_INCREMENTAL: '0'", "CARGO_INCREMENTAL: '1'"))
        with self.assertRaises(AssertionError):
            check(block.replace(variant + "-", ""))

    def test_arm64_musl_cache_tracks_release_profile(self):
        registry, = [s for s in steps(ARM_FENCE) if s.startswith("uses: Swatinem/rust-cache@")]
        prefix = field(registry, "prefix-key").removesuffix(RUST_OBJECTS_KEY)
        base = "${{ runner.os }}-musl-fence-bd-"
        self.assertTrue(prefix.startswith(base), f"missing release profile in {prefix}")
        expression = prefix.removeprefix(base)
        for event, ref, ref_type, override, cached in CASES + NON_WRITER_CASES:
            if cached:
                with self.subTest(event=event, ref=ref):
                    ctx = event_context(event, ref, ref_type, override)
                    journey = event in ("pull_request", "merge_group", "schedule") or (
                        event == "push" and ref == "refs/heads/develop")
                    self.assertEqual(evaluate(expression, ctx), "pr" if journey else "shipped")

    def test_musl_fence_cold_host_profile_and_elapsed_time(self):
        # Exercise both Cargo calls with and without cache statistics. A different
        # profile on the second call triggers a rebuild under the start timer.
        for arch in ("aarch64", "x86_64"):
            with self.subTest(arch=arch), tempfile.TemporaryDirectory() as directory:
                fixture = Path(directory)
                target = f"{arch}-unknown-linux-musl"
                release = fixture / target / "release"
                release.mkdir(parents=True)
                helpers = MUSL_HELPERS
                for name in helpers:
                    (release / name).touch()
                for tool, body in {
                    "rustc": f"echo 'host: {arch}-unknown-linux-gnu'",
                    "python3": 'echo "$2 $3" >> "$CARGO_TARGET_DIR/limits"\n'
                               f'exec "{sys.executable}" "$@"',
                    "sccache": '[ "$*" = --show-stats ] || exit 1\n'
                               'echo "Cache hits rate (C/C++)    50.33 %"\n'
                               'echo "Cache hits rate (Rust)      0.13 %"',
                    "cargo": 'printf "%s\\n" "$*" >> "$CARGO_TARGET_DIR/calls"\n'
                             'case " $* " in *" --no-run "*) sleep 1 ;;\n'
                             '  *" --exact "*) echo "musl helper fence: started" ;; esac',
                    "timeout": 'echo "$1 $2" > "$CARGO_TARGET_DIR/start"\n'
                               f'echo "$CARGO_TARGET_{arch.upper()}_UNKNOWN_LINUX_GNU_RUNNER" '
                               '>> "$CARGO_TARGET_DIR/start"\nshift 2\nexec "$@"',
                }.items():
                    shim = fixture / tool
                    shim.write_text("#!/bin/sh\n" + body + "\n")
                    shim.chmod(0o755)
                env = {**os.environ, "PATH": f"{fixture}:{os.environ['PATH']}",
                       "CARGO_TARGET_DIR": directory}
                env.pop("MUSL_FENCE_LIMIT", None)
                env.pop("RUSTC_WRAPPER", None)
                if arch == "aarch64":
                    env["RUSTC_WRAPPER"] = "sccache"
                started = time.monotonic()
                result = subprocess.run(["/bin/bash", "scripts/musl-helper-fence.sh", target],
                                        cwd=REPO, env=env, capture_output=True, text=True, timeout=40)
                elapsed = time.monotonic() - started
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                host = "test --locked -p elastos-server --lib"
                if arch == "aarch64":
                    host += ' --config profile.test.package."*".opt-level=0'
                with self.subTest(check="cargo commands"):
                    self.assertEqual((fixture / "calls").read_text().splitlines(), [
                        *(f"build --locked --release --target {target} -p {name} --bin {name}" for name in helpers),
                        host + " --no-run",
                        host + " -- --exact --nocapture confine_helper_tests::musl_release_helpers_start_under_the_fence",
                    ])
                arm = arch == "aarch64"
                with self.subTest(check="effective deadlines"):
                    self.assertEqual((fixture / "limits").read_text().splitlines(), ["2100s cargo"] * len(helpers) +
                                     (["4200s cargo", "5s sccache"] if arm else ["2340s cargo"]) + ["2340s bash"])
                    self.assertIn("fence budget 99m" if arm else "fence budget 64m", result.stdout)
                    self.assertEqual((fixture / "start").read_text().splitlines(),
                                     ["--kill-after=20s 600", "timeout --verbose --kill-after=5s 180s"])
                rate = "0.13%" if arm else "unavailable"
                timing = re.findall(r"(?m)^musl helper fence: host test compile took (\d+)s \(status 0\) "
                                    + re.escape(f"job Rust cache hit rate {rate}") + "$", result.stdout)
                self.assertEqual(len(timing), 1, result.stdout)
                self.assertGreaterEqual(int(timing[0]), 1)
                self.assertLessEqual(int(timing[0]), elapsed + 1)

    def test_musl_fence_preserves_failed_host_compile(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory)
            target = "aarch64-unknown-linux-musl"
            release = fixture / target / "release"
            release.mkdir(parents=True)
            # Even with all files present, a failed rebuild must stop the fence.
            for name in MUSL_HELPERS:
                (release / name).touch()
            # A successful start would mask the failed compile if the fence continued.
            for tool, body in {
                "rustc": "echo 'host: aarch64-unknown-linux-gnu'",
                "sccache": 'echo "Cache hits rate (Rust) $RATE %"\n'
                           'case "$RATE" in 99.99) echo "timeout: sending signal" >&2; exit 7 ;; 23.45) exec sleep 6 ;; esac',
                "cargo": 'if [ "$1" = build ]; then\n'
                         '  [ "$*" = "build --locked --release --target aarch64-unknown-linux-musl '
                         '-p $BROKEN --bin $BROKEN" ] && exit 42\n'
                         '  exit 0\nfi\nexit "$COMPILE_STATUS"',
                "timeout": 'touch "$CARGO_TARGET_DIR/started"\necho "musl helper fence: started"',
            }.items():
                shim = fixture / tool
                shim.write_text("#!/bin/sh\n" + body + "\n")
                shim.chmod(0o755)
            # The fence maps a command timeout (124) to its deadline status (123).
            # Its 15s budget plus 15s TERM grace and 6s reap fit inside 40s.
            # A query one second over its 5s cap, a nonzero exit or malformed
            # output cannot mask the failure or publish a partial percentage.
            cases = [(name, 0, 42, "", "") for name in MUSL_HELPERS]
            cases += [("", 41, 41, rate, "unavailable") for rate in ("23.45", "99.99", "100.01", "bad")]
            cases += [("", 124, 123, "0.00", "0.00%"), ("", 0, 0, "100.00", "100.00%")]
            for broken, status, expected, rate, reported in cases:
                with self.subTest(broken=broken, compile_status=status, rate=rate):
                    result = subprocess.run(
                        ["/bin/bash", "scripts/musl-helper-fence.sh", target], cwd=REPO,
                        env={**os.environ, "PATH": f"{fixture}:{os.environ['PATH']}",
                             "BROKEN": broken, "RUSTC_WRAPPER": "sccache", "RATE": rate,
                             "CARGO_TARGET_DIR": directory, "COMPILE_STATUS": str(status),
                             "MUSL_FENCE_LIMIT": "15s"}, capture_output=True, text=True, timeout=40)
                    self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                    self.assertEqual((fixture / "started").exists(), expected == 0)
                    if rate == "23.45":
                        self.assertIn("musl helper fence: Rust cache statistics did not finish within 5s", result.stderr)
                    if rate == "99.99":
                        self.assertIn("timeout: sending signal", result.stderr)
                    if broken:
                        self.assertNotIn("building host test", result.stdout)
                    else:
                        self.assertRegex(result.stdout, rf"host test compile took \d+s \(status {expected}\) "
                                         + re.escape(f"job Rust cache hit rate {reported}") + r"\n")

    def test_musl_fence_reports_the_start_limit_apart_from_the_budget(self):
        # GNU timeout exits 124 (or 137 after --kill-after) when the 600s start limit fires.
        # That is not the step budget: the fence names the start limit and exits 122. A start
        # that outlives the step budget is the budget's 123 and "did not finish within".
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory)
            release = fixture / "probe/release"
            release.mkdir(parents=True)
            for name in MUSL_HELPERS:
                (release / name).touch()
            for tool, body in {
                "rustc": "echo 'host: x86_64-unknown-linux-gnu'",
                "cargo": "exit 0",
                "timeout": '[ "$START_STATUS" = hang ] && exec sleep 60\nexit "$START_STATUS"',
            }.items():
                shim = fixture / tool
                shim.write_text("#!/bin/sh\n" + body + "\n")
                shim.chmod(0o755)
            started = "the start exceeded 600s and was killed"
            budget = "host test compile and run for probe did not finish within"
            for start, expected, says, never in (("124", 122, started, budget), ("137", 122, started, budget),
                                                 ("hang", 123, budget, started)):
                with self.subTest(start=start):
                    result = subprocess.run(
                        ["/bin/bash", "scripts/musl-helper-fence.sh", "probe"], cwd=REPO,
                        env={**os.environ, "PATH": f"{fixture}:{os.environ['PATH']}",
                             "CARGO_TARGET_DIR": directory, "START_STATUS": start,
                             "RUSTC_WRAPPER": "", "MUSL_FENCE_LIMIT": "4s"}, capture_output=True, text=True, timeout=40)
                    output = result.stdout + result.stderr
                    self.assertEqual(result.returncode, expected, output)
                    self.assertIn(says, output)
                    self.assertNotIn(never, output)

    def test_the_three_elastos_jobs_prepare_alike_and_share_no_suite(self):
        """Two jobs run a half of the elastos-server library's tests each, one of them the suites with other features too, and
        the third runs every other test of the workspace. Nothing else about them differs."""
        main, agents, programs = "test-elastos", "test-elastos-agents", "test-elastos-programs"
        for key in ("runs-on", "if", "needs"):
            self.assertEqual(field(JOBS[agents], key), field(JOBS[main], key), key)
        for key in ("if", "needs"):
            self.assertEqual(field(JOBS[programs], key), field(JOBS[main], key), key)
        self.assertEqual([field(JOBS[job], "timeout-minutes").split()[0] for job in (main, agents, programs)], ["120"] * 3)

        def whole(job):
            # Comments between steps, or above the next job, belong to no step.
            return [re.sub(r"(?m)^(?:  |      )#[^\n]*\n", "", step).rstrip("\n") + "\n" for step in steps(job)]

        def title(step):
            return re.match(r"(?:name|uses): ([^\n]+)", step)[1]
        first, second, third = whole(main), whole(agents), whole(programs)
        own = ["cargo test with prototype-agents", "cargo test custody without product-bundle",
               "Agent Host real guest and joined planner rows"]
        self.assertEqual([title(step) for step in second if step not in first], own)
        others = ["prove stock Ubuntu AppArmor refusal then allow confined engine tests", "exercise plain provider confinement", "cargo test"]
        self.assertEqual([title(step) for step in third if step not in first], others)
        for name in own + others[:2]:
            self.assertNotIn(name, [title(step) for step in first])
        # A suite that is skipped, or may fail, would leave the job green.
        suites = ["cargo test", "B4-R named localhost decision tests", "gateway content sandbox browser regression", *own, others[1]]
        for name in suites:
            for step in [step for step in first + second + third if title(step) == name]:
                self.assertNotRegex(step, r"(?m)^        (?:if|continue-on-error):", name)
        # All prepare in the same order, and the two other jobs end as the main one does.
        ends = ["report Rust compile memory after every compile", "remove the lib-test swap",
                "Rust compile cache statistics", "Rust compile cache holds no Actions credential",
                "save the list of repeated tests"]
        for prepared, more in ((second, 10), (third, 9)):
            self.assertEqual(prepared[:6], first[:6])
            self.assertEqual([title(step) for step in prepared[more:]], ends)
        allow = second[6]
        self.assertIn(allow, first)
        self.assertEqual(field(allow, "if"), "runner.environment == 'github-hosted'")
        self.assertEqual(field(allow, "run"), "sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0")
        # The stock refusal is still proved once, before its job turns the setting off.
        self.assertEqual(sum("stock_ubuntu_apparmor_refuses_engine_start" in step for step in first + second + third), 1)
        self.assertIn("cargo test --workspace --exclude elastos-server --locked --lib --", third[6])

    def test_every_program_of_the_workspace_is_tested_in_one_of_the_three_jobs(self):
        """The library of elastos-server has its two halves. Cargo's own words name everything else, in four lines: a target that
        none of them means would run nowhere."""
        unit, = [step for step in steps("test-elastos") if step.startswith("name: cargo test\n")]
        half, = [step for step in steps("test-elastos-agents") if step.startswith("name: cargo test with prototype-agents\n")]
        rest, = [step for step in steps("test-elastos-programs") if step.startswith("name: cargo test\n")]
        self.assertIn("cargo test --locked -p elastos-server --lib -- $(bash ../scripts/server-suite-halves.sh skips)\n", unit)
        self.assertIn("cargo test --locked -p elastos-server --lib --features prototype-agents -- $(bash ../scripts/server-suite-halves.sh names)\n", half)
        script = run_script(rest)
        self.assertEqual([line.strip() for line in script.strip().splitlines()][1:], [
            "cargo build --workspace --locked --examples", "failed=0", *(f"python3 -I ../scripts/repeat-failed-test.py cargo test --workspace {words} || failed=1" for words in (
                "--locked --no-fail-fast --bins --test '*' -- --skip linked_path_native_journeys_use_cargo_builds", "--exclude elastos-server --locked --no-fail-fast --lib",
                "--locked --no-fail-fast --doc")), 'exit "$failed"'])
        # The one test that it leaves out asks Cargo for the whole workspace once more and refuses every new compile. So a job
        # builds all of it first, with the same words, and the test has to say that it used that and ran its ten journeys.
        whole, linked = [step for step in steps("test-elastos-linked") if re.search(r"(?m)^          (?:\S+ )*cargo test |repeat-failed-test", step)]
        self.assertIn("cargo test --workspace --locked --no-run", [line.strip() for line in run_script(whole).splitlines()])
        self.assertIn(" cargo test --workspace --locked --test linked_path_journeys -- linked_path_native_journeys_use_cargo_builds --exact --nocapture 2>&1 | tee ", linked)
        for step in (whole, linked):
            self.assertNotRegex(step, r"(?m)^        (?:if|continue-on-error):")
        for step in steps("test-elastos-linked"):
            # Every other step is one of test-elastos, so nothing else differs between the four.
            if step not in (whole, linked):
                self.assertIn(re.sub(r"(?m)^ *#[^\n]*\n", "", step).rstrip("\n"), [re.sub(r"(?m)^ *#[^\n]*\n", "", other).rstrip("\n") for other in steps("test-elastos")])
        shape = "linked journeys shape: workspace\n"
        ten, one = "test result: ok. 10 passed; 0 failed; 0 ignored\n", "test result: ok. 1 passed; 0 failed; 0 ignored\n"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "python3").write_text('#!/bin/sh\nprintf %s "$SAYS"\n')
            (root / "python3").chmod(0o755)
            for says, good in ((shape + ten + one, True), (shape.replace("workspace", "package") + ten + one, False), (ten + one, False),
                               (shape + one, False), (shape + ten, False), ("", False)):
                done = subprocess.run(["bash", "-e", "-c", run_script(linked)], timeout=30, capture_output=True,
                                      env={"PATH": f"{root}:/usr/bin:/bin", "RUNNER_TEMP": directory, "SAYS": says})
                self.assertEqual(done.returncode == 0, good, says)
        self.assertRegex((REPO / "elastos/crates/elastos-server/tests/linked_path_journeys.rs").read_text(),
                         r"#\[test\]\nfn linked_path_native_journeys_use_cargo_builds\(\)")
        # Each line runs although one before it was red, and one red line makes the job red.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "python3").write_text('#!/bin/sh\necho "$*" >> "$ASKED"\ncase "$*" in *"$RED"*) exit 1 ;; esac\n')
            (root / "python3").chmod(0o755)
            (root / "cargo").write_text('#!/bin/sh\n[ "$RED" != examples ]\n')
            (root / "cargo").chmod(0o755)
            for red, status in (("no such words", 0), ("--exclude", 1), ("--bins", 1), ("--doc", 1)):
                asked = root / "asked"
                asked.unlink(missing_ok=True)
                done = subprocess.run(["bash", "-e", "-c", script], timeout=30, env={"PATH": f"{root}:/usr/bin:/bin", "ASKED": str(asked), "RED": red})
                self.assertEqual((done.returncode, len(asked.read_text().splitlines())), (status, 3), red)
            done = subprocess.run(["bash", "-e", "-c", script], timeout=30, env={"PATH": f"{root}:/usr/bin:/bin", "ASKED": str(asked), "RED": "examples"})
            self.assertNotEqual(done.returncode, 0, "an example that does not build is red")
        # No crate has a kind of test that these lines leave out: a benchmark is none, and a target may not switch itself off.
        manifests = [*(REPO / "elastos/crates").glob("*/Cargo.toml"), *(REPO / "elastos/capsules").glob("*/Cargo.toml")]
        self.assertGreater(len(manifests), 30)
        self.assertEqual([str(path.relative_to(REPO)) for path in manifests if "[[bench]]" in path.read_text()], [])

    def test_the_two_halves_of_the_server_suite_come_from_one_build(self):
        """The two jobs may share the suite only while both build it with the same features."""
        manifest = (REPO / "elastos/crates/elastos-server/Cargo.toml").read_text()
        section = re.search(r"(?ms)^\[features\]\n(.*?)^\[", manifest)[1]
        features = {name: re.findall(r'"([^"]+)"', values) for name, values in re.findall(r"(?ms)^([\w-]+) = \[(.*?)\]", section)}

        def closure(names):
            found, waiting = set(), list(names)
            while waiting:
                if (name := waiting.pop()) not in found:
                    found.add(name)
                    waiting += features.get(name, [])
            return found
        half, = [step for step in steps("test-elastos-agents") if step.startswith("name: cargo test with prototype-agents\n")]
        asked = re.search(r"cargo test --locked -p elastos-server --lib --features (\S+) -- ", half)[1].split(",")
        self.assertEqual(closure(["default"]), closure(["default", *asked]),
                         "with other features each job must run the whole suite again")
        self.assertNotIn("--no-default-features", half)

    def run_suite_halves(self, listed, skip_ignored=()):
        """Run `server-suite-halves.sh check` with a cargo that lists these programs as libtest does:
        {program: names}. skip_ignored are filters that this cargo forgets to skip. Only the server is asked for."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "listed.json").write_text(json.dumps(listed))
            (root / "cargo").write_text(textwrap.dedent(f"""\
                #!{sys.executable}
                import json, sys
                listed = json.load(open({str(root / "listed.json")!r}))
                args = sys.argv[1:]
                cut = args.index("--")
                cargo, rest = args[:cut], args[cut + 1:]
                assert cargo[0] == "test" and rest.pop(0) == "--list", args
                skips, names = [], []
                while rest:
                    word = rest.pop(0)
                    skips.append(rest.pop(0)) if word == "--skip" else names.append(word)
                programs = {{"server": listed["server"]}}
                assert cargo[1:5] == ["--locked", "-p", "elastos-server", "--lib"] and cargo[5:] in ([], ["--features", "prototype-agents"]), args
                for tests in programs.values():
                    kept = [t for t in tests if (not names or any(n in t for n in names))
                            and not any(s in t for s in skips if s not in {list(skip_ignored)!r})]
                    print("".join(t + ": test\\n" for t in kept) + f"\\n{{len(kept)}} tests, 0 benchmarks")
                """))
            (root / "cargo").chmod(0o700)
            result = subprocess.run(["bash", str(REPO / "scripts/server-suite-halves.sh"), "check"], capture_output=True, text=True,
                                    timeout=60, cwd=root, env={**os.environ, "PATH": f"{root}{os.pathsep}{os.environ['PATH']}"})
            return result.returncode, result.stdout, result.stderr

    def test_the_two_halves_are_the_whole_suite_or_the_job_fails(self):
        def form(mode):
            return subprocess.run(["bash", str(REPO / "scripts/server-suite-halves.sh"), mode], capture_output=True, text=True, check=True).stdout.split()
        names, skips = form("names"), form("skips")
        self.assertEqual(skips, [word for name in names for word in ("--skip", name)])
        self.assertEqual(len(set(names)), len(names))
        server = ["api::a", "carrier::tests::b", "auth::c", "wire_u15_messaging_tests::d", "a_test_of_tomorrow"]
        whole = {"server": server, "common": ["wire::x", "auth::c"], "doc": ["src/x.rs - collaboration_carrier::join (line 1)"]}
        status, output, error = self.run_suite_halves(whole)
        self.assertEqual((status, output), (0, "Tests of elastos-server: 5 (3 here, 2 in test-elastos-agents)\n"), error)
        # Another program and the documentation tests run elsewhere and without these names, so one may stand there too.
        for program, name in (("common", "x::api::there"), ("doc", "src/x.rs - api::there (line 1)")):
            self.assertEqual(self.run_suite_halves({**whole, program: [name]})[0], 0)
        # A test that both run is no gain, and an empty list proves nothing.
        self.assertEqual(self.run_suite_halves(whole, skip_ignored=("api::",))[0], 1)
        self.assertEqual(self.run_suite_halves({"server": ["auth::c"], "common": ["x"]})[0], 1)
        self.assertEqual(self.run_suite_halves({"server": [], "common": []})[0], 1)
        # The live two-Home message test needs programs that only test-elastos makes, before its tests.
        made, unit = ([step for step in steps("test-elastos") if step.startswith(f"name: {name}\n")][0]
                      for name in ("build the programs of the live two-Home test", "cargo test"))
        self.assertIn("cargo build --locked -p elastos-server -p localhost-provider -p elastos-component-worker\n", made)
        self.assertLess(steps("test-elastos").index(made), steps("test-elastos").index(unit))
        source = (REPO / "elastos/crates/elastos-server/src/wire_u15_messaging_tests.rs").read_text()
        self.assertIn("fn find_binary(", source)
        self.assertFalse([name for name in names if name in "wire_u15_messaging_tests::live_two_homes::"])

    def test_every_test_that_only_the_feature_off_build_has_is_run_there(self):
        """The step names these tests. With the lists of the two programs it finds a missing name itself."""
        step, = [step for step in steps("test-elastos-agents") if step.startswith("name: cargo test custody without product-bundle\n")]
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        named = re.findall(r"(?m)^  ([a-z_0-9:]+)(?: \\)?$", script)
        self.assertIn("api::gateway::gateway_tests::agent_routes::off::feature_off_has_no_agent_surface", named)
        both, ignored = ["auth::in_both_builds", "zz::ignored_in_both"], ["zz::ignored_in_both", "x::rows_are_not_compiled"]

        def run(on, off):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                for name, tests in (("on", on), ("off", off), ("ignored", ignored)):
                    (root / name).write_text("".join(f"{test}: test\n" for test in tests) + f"\n{len(tests)} tests, 0 benchmarks\n")
                (root / "python3").write_text('#!/bin/bash\n[ "$1 $2" = "-I ../scripts/repeat-failed-test.py" ] && shift 2 && exec "$@"\n')
                (root / "cargo").write_text(textwrap.dedent("""\
                    #!/bin/bash
                    cd "$RUNNER_TEMP" && [ "$1 $2 $3 $4 $5" = "test --locked -p elastos-server --lib" ] || exit 9
                    shift 5
                    case "$*" in
                      "--features prototype-agents -- --list") cat on ;;
                      "--no-default-features -- --list") cat off ;;
                      "--no-default-features -- --list --ignored") cat ignored ;;
                      "--no-default-features $2 -- --exact")
                        echo "$2" >> ran
                        echo "test result: ok. $(grep -cx "$2: test" off) passed; 0 failed; 0 ignored" ;;
                      *) exit 9 ;;
                    esac
                    """))
                for program in ("python3", "cargo"):
                    (root / program).chmod(0o700)
                env = {key: value for key, value in os.environ.items() if key != "CI_COMPILE_CGROUP"}
                result = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script], capture_output=True, text=True, timeout=60,
                                        cwd=root, env={**env, "RUNNER_TEMP": directory, "PATH": f"{root}{os.pathsep}{env['PATH']}"})
                return result.returncode, result.stdout + result.stderr, (root / "ran").read_text().split()
        whole = [*both, *named, "x::rows_are_not_compiled"]
        status, output, ran = run(both, whole)
        self.assertEqual((status, ran), (0, named), output)
        # A test of tomorrow that nobody named, a name that the other build has as well, and no list of that build.
        for on, off, says in ((both, [*whole, "auth::of_tomorrow"], "> auth::of_tomorrow: test\n"),
                              ([*both, named[0]], whole, f"< {named[0]}: test\n"),
                              ([], whole, "> auth::in_both_builds: test\n")):
            status, output, _ = run(on, off)
            self.assertEqual((status, says in output), (1, True), output)
        # A name that selects no test still stops the step.
        status, output, ran = run(both, [test for test in whole if test != named[-1]])
        self.assertEqual((status, f"::error::{named[-1]} selected no test or failed" in output, ran[-1]), (1, True, named[-1]), output)

    def test_musl_check_linux_compiles_inside_the_test_elastos_memory_cap(self):
        # Run 47819202349 lost the 16 GB hosted runner in this job's elastos-server lib-test
        # compile, the rustc test-elastos caps. Only x86 omits the daemon move.
        def named(job, name):
            found = [step for step in steps(job) if step.startswith(f"name: {name}\n")]
            self.assertEqual(len(found), 1, (job, name))
            # Comments between steps belong to neither step.
            return re.sub(r"(?m)^      #[^\n]*\n", "", found[0]).rstrip("\n") + "\n"

        cap = "cap Rust compile memory below the runner's"
        report = "report Rust compile memory after every compile"
        remove = "remove the lib-test swap"
        join = ('          if [ -n "${CI_COMPILE_CGROUP:-}" ]; then echo $$ | sudo tee '
                '"$CI_COMPILE_CGROUP/cgroup.procs" >/dev/null; fi\n')
        daemon = re.compile(r"(?ms)^          # The sccache daemon .*?^          fi\n")
        elastos_cap = named("test-elastos", cap)
        self.assertEqual(len(daemon.findall(elastos_cap)), 1)
        self.assertEqual(named("musl-check-linux", cap), daemon.sub("", elastos_cap))
        for name in (report, remove):
            self.assertEqual(named("musl-check-linux", name), named("test-elastos", name), name)
        self.assertEqual(named("musl-check-linux", "check native musl release crates"),
                         "name: check native musl release crates\n        timeout-minutes: 30\n        run: |\n"
                         + join + "          bash scripts/check-release-musl.sh x86_64-unknown-linux-musl\n")
        self.assertEqual(named("musl-check-linux", "start musl helpers under the fence"),
                         "name: start musl helpers under the fence\n"
                         "        # 65: the script's own 64-minute clock fires first and names the command.\n"
                         "        timeout-minutes: 65\n        run: |\n"
                         + join + "          bash scripts/musl-helper-fence.sh x86_64-unknown-linux-musl\n")
        self.assertEqual(named("musl-check-linux", "exercise plain provider confinement with musl binaries"),
                         "name: exercise plain provider confinement with musl binaries\n        run: |\n"
                         + join + "          bash scripts/plain-provider-fence-tests.sh x86_64-unknown-linux-musl\n")
        # The cap goes on after the toolchain install and before the first compile; the job
        # ends with the report and then the swap removal.
        order = [re.match(r"name: ([^\n]+)\n", step)[1] for step in steps("musl-check-linux")
                 if step.startswith("name: ")]
        self.assertEqual(order[order.index("install the musl toolchain"):],
                         ["install the musl toolchain", cap, "check native musl release crates",
                          "start musl helpers under the fence",
                          "exercise plain provider confinement with musl binaries", report, remove])
        # Run 51154903221 lost the same size of runner in lint, which compiles the lib-test for its refusal rows.
        for name in (cap, report, remove):
            self.assertEqual(named("lint", name), named("test-elastos", name), name)
        order = [re.match(r"name: ([^\n]+)\n", step)[1] for step in steps("lint") if step.startswith("name: ")]
        self.assertEqual(order[order.index(cap):order.index(cap) + 4], [cap, "cargo clippy", report, remove])
        # Those refusal rows have a job of their own, which every run that has lint has too.
        for name in (cap, report, remove):
            self.assertEqual(named("unsupported-os", name), named("musl-check-linux", name), name)
        self.assertIn("        run: |\n" + join, named("unsupported-os", "unsupported operating system arm"))
        order = [re.match(r"name: ([^\n]+)\n", step)[1] for step in steps("unsupported-os") if step.startswith("name: ")]
        self.assertEqual(order, [cap, "unsupported operating system arm", report, remove])
        self.assertEqual(JOBS["unsupported-os"].split("    steps:", 1)[0].replace("unsupported-os", "lint"), JOBS["lint"].split("    steps:", 1)[0])
        # The run at dd70aff67 lost it in lab-standin, whose scaffold journey compiles the lib-test. It has a job of its own now.
        for name in (cap, report, remove):
            self.assertEqual(named("scaffold-journey", name), named("musl-check-linux", name), name)
        self.assertIn("        run: |\n" + join, named("scaffold-journey", "generated Bus v2 scaffold journey"))
        order = [re.match(r"name: ([^\n]+)\n", step)[1] for step in steps("scaffold-journey") if step.startswith("name: ")]
        self.assertEqual(order, [cap, "generated Bus v2 scaffold journey", report, remove])
        self.assertEqual(JOBS["scaffold-journey"].split("    steps:", 1)[0].replace("scaffold-journey", "lab-standin"),
                         JOBS["lab-standin"].split("    steps:", 1)[0])
        self.assertNotIn("-p elastos-server", JOBS["lab-standin"])
        # The holder canary compiles no lib-test. What it named is tested for the same commit in the two jobs that
        # run every test of these crates, and none of them may be left out there.
        holder = steps("holder", jobs(CANARY.read_text()))
        self.assertEqual([step for step in holder if "cargo test" in step], [])
        census, = [step for step in holder if "holder-idle-ci-test.py" in step]
        self.assertLessEqual(int(field(census, "timeout-minutes")), 30)
        crates = WORKFLOW.parents[2] / "elastos/crates"
        for path, name in (("elastos-server/src/ipfs.rs", "runtime_host_role_init_is_explicit_and_user_is_default"),
                           ("elastos-server/src/gateway_cmd.rs", "browser_home_public_mode_refuses_before_provider_setup"),
                           ("elastos-server/src/gateway_cmd.rs", "public_gateway_ipfs_refresh_verifies_then_settles_before_one_gateway_init"),
                           ("elastos-server/src/gateway_cmd.rs", "public_gateway_ipfs_refresh_refusals_preserve_custody_and_reservation"),
                           ("elastos-runtime/src/provider/registry.rs", "private_ipfs_generic_and_remote_dispatch_rejected_before_transmission")):
            marks = re.search(rf"((?: *#\[[^\n]+\]\n)+) *(?:async )?fn {name}\(", (crates / path).read_text())
            self.assertIsNotNone(marks, f"{name} is gone from {path}")
            self.assertRegex(marks[1], r"#\[(tokio::)?test\b")
            self.assertNotIn("ignore", marks[1], name)
        # test_every_program_of_the_workspace_is_tested_in_one_of_the_three_jobs holds those jobs to that.
        # The arm64 runner is the same 16 GB size. Runs 50360387360 and
        # 50289033448 sat in this fence step until GitHub killed it at 45 minutes.
        self.assertEqual(named(ARM_FENCE, cap), elastos_cap)
        self.assertEqual(named("musl-check-linux-arm64", report), named("musl-check-linux", report))
        self.assertEqual(named(ARM_FENCE, remove), named("musl-check-linux", remove))
        stats = "Rust compile cache statistics"
        self.assertEqual(named(ARM_FENCE, stats), named("test-elastos", stats))
        self.assertEqual(named("musl-check-linux-arm64", "check native musl release crates"),
                         "name: check native musl release crates\n        timeout-minutes: 30\n        run: |\n"
                         + join + "          bash scripts/check-release-musl.sh aarch64-unknown-linux-musl\n")
        # 100 is the backstop. The script's own 99-minute deadline kills the
        # stalled cargo's process group first (see test_musl_fence_limits_nest).
        fence_step = named("musl-check-linux-arm64", "start musl helpers under the fence")
        self.assertIn("        timeout-minutes: 100\n", fence_step)
        self.assertNotIn("timeout-minutes: 40\n", fence_step)
        self.assertIn("          bash scripts/musl-helper-fence.sh "
                      "aarch64-unknown-linux-musl\n", fence_step)
        self.assertNotIn("MUSL_FENCE_LIMIT", fence_step)
        arm_order = [re.match(r"name: ([^\n]+)\n", step)[1] for step in steps("musl-check-linux-arm64")
                     if step.startswith("name: ")]
        self.assertEqual(arm_order[arm_order.index("install the musl toolchain"):],
                         ["install the musl toolchain", cap, "check native musl release crates",
                          "start musl helpers under the fence",
                          "exercise plain provider confinement with musl binaries", report, remove, stats,
                          CREDENTIAL_CHECK.removeprefix("name: ").strip()])
        script = (WORKFLOW.parents[2] / "scripts/musl-helper-fence.sh").read_text()
        self.assertIn('cargo test --locked -p elastos-server --lib "$@" -- --exact --nocapture '
                      "confine_helper_tests::musl_release_helpers_start_under_the_fence", script)
        self.assertIn('run_with_budget 35m "release build of $name for $target"', script)
        self.assertIn('run_with_budget 39m "host test compile and run for $target"', script)
        self.assertNotIn('run_bounded "${MUSL_FENCE_LIMIT:-39m}" "musl helper fence for $target"', script)
        self.assertNotIn("MUSL_FENCE_BOUNDED", script)
        self.assertIn("timeout --verbose --kill-after=5s $limit", script)
        self.assertIn("--self-test", script)
        # Finding 2: the self-test must run, not only appear as a substring.
        self_test = subprocess.run(
            ["bash", str(WORKFLOW.parents[2] / "scripts/musl-helper-fence.sh"), "--self-test"],
            check=False, capture_output=True, text=True)
        self.assertEqual(self_test.returncode, 0, self_test.stderr)

    def test_musl_fence_limits_nest(self):
        script = (WORKFLOW.parents[2] / "scripts/musl-helper-fence.sh").read_text()

        def minutes(name, expected):
            pattern = rf"(?m)^ *{name}=(\d+)m$"
            values = [int(n) for n in re.findall(pattern, script)]
            self.assertEqual(values, expected)
            return values

        x86_wall, arm_wall = minutes("FENCE_DEFAULT_LIMIT", [64, 99])
        _, arm_compile = minutes("host_compile_limit", [39, 70])
        # Cold ARM64 job 156920248064: "No cache found.", "host test compile took 2043s (status 0)".
        # Job 157235715695 needed more than 2340s. Its 49m39s includes the helpers.
        self.assertGreaterEqual(arm_compile * 60 * 3, 2043 * 4)  # 25% spare on the completed compile
        self.assertGreater(arm_compile * 60, 2340)
        watcher = int(field(JOBS["cancel-on-failure"], "timeout-minutes"))
        self.assertGreaterEqual(arm_wall, arm_compile + 15 + 11)  # helpers and start
        self.assertIn('FENCE_LIMIT="${MUSL_FENCE_LIMIT:-$FENCE_DEFAULT_LIMIT}"', script)
        self.assertNotIn(":-39m}", script)
        for job in ("musl-check-linux", "musl-check-linux-arm64"):
            with self.subTest(job=job):
                job_limit = re.findall(r"(?m)^    timeout-minutes: (\d+)\b", JOBS[job])
                fence = [step for step in steps(job)
                         if step.startswith("name: start musl helpers under the fence\n")]
                self.assertEqual(len(fence), 1)
                step_limit = re.findall(r"(?m)^        timeout-minutes: (\d+)$", fence[0])
                arm = job == ARM_FENCE
                self.assertEqual((job_limit, step_limit), (["140"], ["100"]) if arm else (["90"], ["65"]))
                self.assertLess(arm_wall if arm else x86_wall, int(step_limit[0]))
                self.assertGreaterEqual(int(job_limit[0]), int(step_limit[0]) + 15)
                self.assertGreaterEqual(watcher, int(job_limit[0]) + 70)  # retain the pre-change queue allowance

    def test_source_home_missing_linux_engine_bundle_refuses_before_tools_or_writes(self):
        for arch, platform, variable in (("x86_64", "linux-amd64", "ELASTOS_LLAMA_AMD64_BUNDLE"),
                                          ("aarch64", "linux-arm64", "ELASTOS_LLAMA_ARM64_BUNDLE")):
            for value in (None, "missing.tar.gz"):
                with self.subTest(platform=platform, bundle=value), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory).resolve()
                    tools = root / "tools"
                    tools.mkdir()
                    (tools / "dirname").symlink_to(shutil.which("dirname"))
                    (tools / "uname").write_text(f'#!/bin/bash\nif [[ "$1" == -s ]]; then echo Linux; else echo {arch}; fi\n')
                    for name in ("cargo", "node", "rustc", "python3"):
                        (tools / name).write_text('#!/bin/bash\necho "$0" >> "$TOOL_LOG"\nexit 91\n')
                    for path in tools.iterdir():
                        if not path.is_symlink():
                            path.chmod(0o700)
                    environment = {**os.environ, "HOME": str(root / "home"), "XDG_DATA_HOME": str(root / "data"),
                                   "PATH": str(tools), "TOOL_LOG": str(root / "tools-called"),
                                   "ELASTOS_CARGO_BIN": str(tools / "cargo"), "ELASTOS_NODE_BIN": str(tools / "node"),
                                   "SETUP_SOURCE_HOME_CONFIG_ONLY": "0", "SETUP_SOURCE_HOME_INSTALL_LLAMA_SERVER": "1"}
                    for name in ("ELASTOS_DATA_DIR", "ELASTOS_LLAMA_AMD64_BUNDLE", "ELASTOS_LLAMA_ARM64_BUNDLE"):
                        environment.pop(name, None)
                    if value:
                        environment[variable] = str(root / value)
                    result = subprocess.run(["/bin/bash", str(WORKFLOW.parents[2] / "scripts/setup-source-home.sh")],
                                            env=environment, capture_output=True, text=True, timeout=10)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(variable + " must name the qualified Linux engine archive", result.stderr)
                    self.assertIn("GGML_OPENMP=OFF", result.stderr)
                    self.assertIn("build-llama-server-bundle.sh --platform " + platform, result.stderr)
                    self.assertIn("SETUP_SOURCE_HOME_INSTALL_LLAMA_SERVER=1 scripts/setup-source-home.sh", result.stderr)
                    self.assertNotIn("KeyError", result.stderr)
                    self.assertFalse((root / "tools-called").exists())
                    self.assertFalse((root / "home").exists())
                    self.assertFalse((root / "data").exists())

    def test_source_home_callers_bind_executable_tools_before_isolating_home(self):
        for job in sorted(SOURCE_HOME_CACHE_JOBS):
            setup, = [step for step in steps(job) if step.startswith("name: source-home into isolated")]
            shell = textwrap.dedent(setup.split("        run: |\n", 1)[1])
            prefix = shell.split("scripts/setup-source-home.sh", 1)[0]
            for missing in (None, "node", "turnserver"):
                with self.subTest(job=job, missing=missing), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory).resolve()
                    tools = root / "tools"
                    tools.mkdir()
                    for tool in ("mkdir", "install"):
                        (tools / tool).symlink_to(shutil.which(tool))
                    for tool in ("node", "turnserver", "ffmpeg", "ffprobe"):
                        if tool != missing:
                            (tools / tool).write_text("#!/bin/bash\nexit 0\n")
                            (tools / tool).chmod(0o700)
                    cargo = root / "cargo/bin/cargo"
                    cargo.parent.mkdir(parents=True)
                    cargo.write_text('#!/bin/bash\necho \'{"packages":[{"name":"elastos-server","version":"1.2.3"}]}\'\n')
                    cargo.chmod(0o700)
                    # This runner prefix executes the actual workflow without building Home.
                    # Resolving tools happens while the runner still owns the original HOME/PATH.
                    environment = {**os.environ, "HOME": str(root / "user"), "PATH": str(tools),
                                   "CARGO_HOME": str(cargo.parent.parent), "RUSTUP_HOME": str(root / "rustup"),
                                   "RUNNER_TEMP": str(root / "run"), "GITHUB_ENV": str(root / "github-env")}
                    if "ELASTOS_UPDATE_HOP_TARGET_VERSION" in JOBS[job]:
                        environment["ELASTOS_UPDATE_HOP_TARGET_VERSION"] = field(JOBS[job], "ELASTOS_UPDATE_HOP_TARGET_VERSION").strip('"')
                    result = subprocess.run(["/bin/bash", "-c", prefix +
                        '\nprintf "%s\\n" "$ELASTOS_NODE_BIN" "$ELASTOS_BROWSER_VM_TURNSERVER_BIN"\n'],
                        env=environment, capture_output=True, text=True, timeout=10)
                    if missing:
                        self.assertNotEqual(result.returncode, 0, result.stdout)
                    else:
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual(result.stdout.splitlines(), [str(tools / "node"), str(tools / "turnserver")])

    def test_source_home_resolvers_accept_managed_or_explicit_tools_and_refuse_path_only(self):
        source = (WORKFLOW.parents[2] / "scripts/setup-source-home.sh").read_text()
        definitions = "\n".join(re.search(rf"(?ms)^{name}\(\) \{{.*?^\}}$", source)[0]
                                for name in ("find_node", "find_turnserver", "find_vz_turn_program"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            tools, managed = root / "tools", root / "data/bin"
            tools.mkdir()
            managed.mkdir(parents=True)
            for parent in (tools, managed):
                for name in ("node", "turnserver"):
                    (parent / name).write_text("#!/bin/bash\nexit 0\n")
                    (parent / name).chmod(0o700)
            environment = {**os.environ, "PATH": str(tools), "DATA_DIR": str(managed.parent)}
            for name in ("ELASTOS_NODE_BIN", "ELASTOS_BROWSER_VM_TURNSERVER_BIN",
                         "ELASTOS_TURNSERVER_BIN", "ELASTOS_BROWSER_VM_TURN_PROGRAM"):
                environment.pop(name, None)
            cases = [("managed", {}, managed),
                     ("explicit", {"ELASTOS_NODE_BIN": str(tools / "node"),
                                   "ELASTOS_BROWSER_VM_TURNSERVER_BIN": str(tools / "turnserver")}, tools),
                     ("path only", {"DATA_DIR": str(root / "empty")}, None),
                     ("relative explicit", {"ELASTOS_NODE_BIN": "node",
                                            "ELASTOS_BROWSER_VM_TURNSERVER_BIN": "turnserver"}, None)]
            for label, overrides, expected in cases:
                for resolver, tool in (("find_node", "node"), ("find_turnserver", "turnserver"),
                                       ("find_vz_turn_program", "turnserver")):
                    with self.subTest(case=label, resolver=resolver):
                        result = subprocess.run(["/bin/bash", "-c", definitions + "\n" + resolver],
                            env={**environment, **overrides}, capture_output=True, text=True, timeout=10)
                        if expected is None:
                            self.assertNotEqual(result.returncode, 0, result.stdout)
                        else:
                            self.assertEqual(result.returncode, 0, result.stderr)
                            self.assertEqual(result.stdout.strip(), str(expected / tool))

    def test_every_ci_action_has_a_full_commit_pin(self):
        for action, pin in re.findall(r'uses: ([\w/-]+)@([^\s]+)', SOURCE):
            self.assertRegex(pin, r'^[0-9a-f]{40}$', action)

    def test_merge_groups_run_every_proof_on_the_queued_commit(self):
        triggers = SOURCE.split("\npermissions:", 1)[0]
        self.assertIn("\n  merge_group:\n    types: [checks_requested]\n", triggers)
        self.assertIn("\n  pull_request:\n", triggers)
        self.assertIn("branches: [main, develop, spike/agent-host]", triggers)
        self.assertIn("\n  schedule:\n", triggers)
        context = event_context("merge_group", "refs/heads/gh-readonly-queue/develop/pr-1")
        for job in JOBS:
            if job in ("cancel-on-failure", "fork-gate", "required", "test-behaviour-both"):
                continue
            guard = re.search(r"(?m)^    if: (.*)$", JOBS[job])
            if job == "release-upstream-assets":
                self.assertTrue(upstream_assets_run(SOURCE, context, ""), job)
            elif job in PATH_FILTERED_JOBS:
                self.assertTrue(installed_app_runs(SOURCE, job, context, ""), job)
            elif job in POST_MERGE_JOBS | PR_ONLY_JOBS | STATIC_BOX_JOBS:
                self.assertFalse(evaluate(guard[1], context), job)
            elif guard:
                self.assertTrue(evaluate(guard[1], context), job)
            checkouts = [step for step in steps(job) if "uses: actions/checkout@" in step]
            self.assertEqual(len(checkouts), 2 if job in ("engine-llama-amd64", "engine-llama-arm64") else 1, job)
            for checkout in checkouts:
                self.assertEqual(field(checkout, "ref"),
                                 "${{ github.event_name == 'workflow_dispatch' && inputs.ref || github.sha }}")
        for event, ref, ref_type, override, _ in CASES:
            context = event_context(event, ref, ref_type, override)
            expected_job = event in ("merge_group", "workflow_dispatch", "pull_request") or \
                (event == "push" and ref in SAVING_REFS)
            self.assertEqual(job_runs("custody-harness-smoke", context), expected_job)
            for paths in ("true", "false"):
                with self.subTest(event=event, ref=ref, paths=paths):
                    expected = expected_job and (event != "pull_request" or paths == "true")
                    self.assertEqual(custody_should_run(SOURCE, context, paths), expected)
                    # Release upstream builds: changed inputs on a PR, every merge group and manual run.
                    filtered = paths if event == "pull_request" else ""
                    self.assertEqual(upstream_assets_run(SOURCE, context, filtered),
                                     event in ("merge_group", "workflow_dispatch") or filtered == "true")

    def test_spark_pull_requests_skip_full_jobs_and_other_runs_keep_them(self):
        def job_level_if(job):
            guard = re.search(r"(?m)^    if: (.*)$", JOBS[job])
            return guard[1] if guard else ""

        self.assertEqual({job for job in JOBS if SPARK_SKIP in job_level_if(job)}, FULL_PROOF_JOBS - POST_MERGE_JOBS)
        only_spark = "${{ " + SPARK_SKIP + " }}"
        for job in POST_MERGE_JOBS:
            self.assertEqual(job_level_if(job), POST_MERGE_GUARD, job)
        for job in STATIC_BOX_JOBS:
            self.assertEqual(job_level_if(job), STATIC_BOX_GUARD, job)
        for job in FULL_PROOF_JOBS - {"custody-harness-smoke", "release-upstream-assets", "cc2-repro-macos"} - POST_MERGE_JOBS - PATH_FILTERED_JOBS:
            self.assertEqual(job_level_if(job), only_spark, job)
        for job in PATH_FILTERED_JOBS:
            self.assertEqual(job_level_if(job), "(needs.installed-app-paths.outputs.run != 'false') && " + SPARK_SKIP, job)
        self.assertEqual(
            job_level_if("custody-harness-smoke"),
            "(github.event_name == 'workflow_dispatch' || github.event_name == 'pull_request' || "
            "github.event_name == 'merge_group' || (github.event_name == 'push' && "
            "(github.ref == 'refs/heads/spike/agent-host' || github.ref == 'refs/heads/develop' || "
            "github.ref == 'refs/heads/main'))) && " + SPARK_SKIP)
        self.assertEqual(
            job_level_if("release-upstream-assets"),
            "(needs.release-upstream-paths.outputs.run == 'true') && " + SPARK_SKIP)
        self.assertEqual(
            job_level_if("cc2-repro-macos"),
            "(needs.cc2-macos-paths.outputs.run == 'true') && " + SPARK_SKIP)
        for job in ("source-gate", "release-proofs", "production-callers", "test-behaviour", "cargo-audit", "lint", "unsupported-os", "scaffold-journey"):
            self.assertEqual(job_level_if(job), "", job)
        self.assertNotIn(SPARK_SKIP, job_level_if("cancel-on-failure"))

        def run(event, ref, head_ref):
            return event_context(event, ref, "branch", "", head_ref)

        spark = run("pull_request", "refs/pull/9/merge", "spark/lane")
        nested = run("pull_request", "refs/pull/9/merge", "spark/lane/child")
        ordinary = run("pull_request", "refs/pull/9/merge", "feature/ordinary")
        batch = run("pull_request", "refs/pull/9/merge", "batch/20261027")
        # The guard is the prefix spark/, not the substring spark.
        bare = run("pull_request", "refs/pull/9/merge", "spark")
        sparked = run("pull_request", "refs/pull/9/merge", "sparked/lane")
        develop = run("push", "refs/heads/develop", "")
        merge = run("merge_group", "refs/heads/gh-readonly-queue/develop/pr-1", "")
        side_push = run("push", "refs/heads/v-work", "")
        manual = run("workflow_dispatch", "refs/heads/main", "")
        tag = event_context("push", "refs/tags/v0.7.1", "tag", "", "")
        kept = (ordinary, batch, bare, sparked, develop, merge, side_push, manual, tag)
        always = FULL_PROOF_JOBS - {"custody-harness-smoke", "release-upstream-assets"} - POST_MERGE_JOBS
        spike_push = run("push", "refs/heads/spike/agent-host", "")
        nightly = run("schedule", "refs/heads/spike/agent-host", "")
        for job in POST_MERGE_JOBS:
            for context in (spike_push, nightly, develop, side_push, tag):
                self.assertTrue(job_runs(job, context), (job, context["github.event_name"], context["github.ref"]))
            for context in (spark, nested, ordinary, batch, bare, sparked, merge, manual):
                self.assertFalse(job_runs(job, context), (job, context["github.event_name"], context["github.head_ref"]))
        for job in STATIC_BOX_JOBS:
            for context in (spike_push, nightly, develop, side_push, tag, manual):
                self.assertTrue(job_runs(job, context), (job, context["github.event_name"], context["github.ref"]))
            for context in (spark, nested, ordinary, batch, bare, sparked, merge):
                self.assertFalse(job_runs(job, context), (job, context["github.event_name"], context["github.head_ref"]))
        for job in always:
            self.assertFalse(job_runs(job, spark), job)
            self.assertFalse(job_runs(job, nested), job)
            for context in kept:
                self.assertTrue(
                    job_runs(job, context),
                    (job, context["github.event_name"], context["github.ref"], context["github.head_ref"]))
        for context in (spark, nested):
            self.assertFalse(job_runs("custody-harness-smoke", context), context["github.head_ref"])
            self.assertFalse(upstream_assets_run(SOURCE, context, "true"), context["github.head_ref"])
        for context in (ordinary, batch, bare, sparked):
            self.assertTrue(job_runs("custody-harness-smoke", context), context["github.head_ref"])
            self.assertTrue(upstream_assets_run(SOURCE, context, "true"), context["github.head_ref"])
            self.assertFalse(upstream_assets_run(SOURCE, context, "false"), context["github.head_ref"])
        for context in (develop, merge, manual):
            self.assertTrue(job_runs("custody-harness-smoke", context), context["github.event_name"])
        self.assertFalse(job_runs("custody-harness-smoke", side_push))
        self.assertFalse(job_runs("custody-harness-smoke", tag))
        self.assertTrue(upstream_assets_run(SOURCE, merge, ""))
        self.assertTrue(upstream_assets_run(SOURCE, manual, ""))
        self.assertFalse(upstream_assets_run(SOURCE, develop, ""))
        self.assertTrue(upstream_assets_run(SOURCE, develop, "true"))
        for job in ("source-gate", "release-proofs", "production-callers", "test-behaviour", "cargo-audit", "lint", "unsupported-os", "scaffold-journey"):
            self.assertTrue(job_runs(job, spark), job)
        same_repo = event_context(
            "pull_request", "refs/pull/9/merge", "branch", "", "spark/lane",
            **{"github.repository": "Elacity/elastos-runtime",
               "github.event.pull_request.head.repo.full_name": "Elacity/elastos-runtime"})
        self.assertTrue(job_runs("cancel-on-failure", same_repo))

    def test_sccache_is_scoped_to_test_jobs(self):
        expected = COMPILE_CACHE_JOBS
        self.assertEqual({job for job in JOBS if any(f"uses: {LOCAL_CACHE_ACTION}" in step
                                                   for step in steps(job))}, expected)
        for job in UNIT_CACHE_JOBS:
            setup, = [step for step in steps(job) if f"uses: {LOCAL_CACHE_ACTION}" in step]
            self.assertEqual(field(setup, "if"), "env.CI_USE_CACHE == 'true'")
            # The first Cargo command, on a run: line or inside a run block, by itself or through the repeat script.
            self.assertLess(JOBS[job].index(setup), re.search(r"(?m)^ +(?:run: )?(?:python3 -I \S+/repeat-failed-test\.py )?cargo ", JOBS[job]).start()
                            if job != "test-capsules" else JOBS[job].index("name: lint and test"))
            self.assertIn("run: sccache --show-stats", JOBS[job])
        uncached = SOURCE.split("\njobs:\n", 1)[0] + "\n".join(
            JOBS[job] for job in JOBS if job not in expected)
        self.assertNotRegex(uncached, r"(?i)sccache|RUSTC_WRAPPER|rust-compile-cache")

    def assert_redteam_gates(self, source=SOURCE, source_gate=SOURCE_GATE, runner=None):
        workflow_jobs = jobs(source)
        for job in ("lab-gates", "source-gate"):
            self.assertNotRegex(workflow_jobs[job], r"(?m)^    (?:if|continue-on-error):")
        lab = steps("lab-gates", workflow_jobs)
        redteam = [step for step in lab if step.startswith('name: hosted red-team suite\n')]
        self.assertEqual(len(redteam), 1)
        self.assertEqual(field(workflow_jobs["lab-gates"], "runs-on"), "${{ " + LAB_MACOS_RUNS_ON + " }}")
        checkout, = [step for step in lab if step.startswith('uses: actions/checkout@')]
        self.assertEqual(field(checkout, "fetch-depth"), "0")
        step_lines = redteam[0].splitlines()
        while step_lines and (not step_lines[-1].strip() or step_lines[-1].lstrip().startswith("#")):
            step_lines.pop()
        self.assertEqual("\n".join(step_lines) + "\n", HOSTED_REDTEAM_STEP)
        source_steps = steps("source-gate", workflow_jobs)
        redteam_source = [step for step in source_steps if step.startswith('name: lab red-team plant anchors\n')]
        self.assertEqual(redteam_source, ['name: lab red-team plant anchors\n'
                                          '        run: ./scripts/test-source-gate.sh redteam\n'])
        start = source_gate.index("redteam() {\n")
        end = source_gate.index("\n}\n", start)
        lines = source_gate[start:end].splitlines()
        for command in ("  python3 -I scripts/redteam-gate.py source",
                        "  python3 -I scripts/redteam-gate-test.py"):
            self.assertEqual(lines.count(command), 1)
        self.assertIn("test_every_plant_anchor_appears_exactly_once", source_gate[start:end])
        if runner is None:
            runner = (WORKFLOW.parents[2] / "scripts/redteam-gate.py").read_text()
        self.assertIn("if result.testsRun == 0 or result.skipped:", runner)
        self.assertIn("return result.wasSuccessful()", runner)
        self.assertIn('loader.discover(str(PY), pattern="test_*.py")', runner)

    def test_redteam_gates_run_and_fail_closed(self):
        self.assert_redteam_gates()

    def test_redteam_gate_removals_are_rejected(self):
        runner = (WORKFLOW.parents[2] / "scripts/redteam-gate.py").read_text()
        mutations = [
            (SOURCE.replace('      - ' + HOSTED_REDTEAM_STEP, '', 1), SOURCE_GATE, runner),
            (SOURCE.replace('        run: ./scripts/test-source-gate.sh redteam\n', '', 1), SOURCE_GATE, runner),
            (SOURCE, SOURCE_GATE, runner.replace('if result.testsRun == 0 or result.skipped:', 'if False:')),
            (SOURCE.replace('python3 -I ../../scripts/redteam-gate.py hosted', 'python3 ../../scripts/redteam-gate.py hosted', 1), SOURCE_GATE, runner),
            (SOURCE.replace(HOSTED_REDTEAM_STEP, HOSTED_REDTEAM_STEP.split('          if ! dirty=', 1)[0] +
                            '          test -z "$(git -C ../.. status --porcelain -- lab/redteam)"\n'), SOURCE_GATE, runner),
            (SOURCE.replace(JOBS['lab-gates'], JOBS['lab-gates'].replace('          fetch-depth: 0\n', '', 1), 1), SOURCE_GATE, runner),
        ]
        for job in ("lab-gates", "source-gate"):
            for field_line in ("if: false", "continue-on-error: true"):
                mutations.append((SOURCE.replace(f"  {job}:\n", f"  {job}:\n    {field_line}\n", 1), SOURCE_GATE, runner))
                mutations.append((SOURCE.replace(JOBS[job], JOBS[job] + f"    {field_line}\n", 1), SOURCE_GATE, runner))
        for name in ("hosted red-team suite", "lab red-team plant anchors"):
            for field_line in ("if: false", "continue-on-error: true"):
                mutations.append((SOURCE.replace(f"      - name: {name}\n",
                                                 f"      - name: {name}\n        {field_line}\n", 1), SOURCE_GATE, runner))
        for field_line in ("if: false", "continue-on-error: true"):
            for comment in ("\n  # comment\n", "  # comment\n"):
                mutations.append((SOURCE.replace(
                    HOSTED_REDTEAM_STEP,
                    HOSTED_REDTEAM_STEP + comment + f"        {field_line}\n", 1),
                    SOURCE_GATE, runner))
        for command in ("  python3 -I scripts/redteam-gate.py source",
                        "  python3 -I scripts/redteam-gate-test.py"):
            for replacement in ("", "#" + command, command + " || true", command + "\n" + command):
                mutations.append((SOURCE, SOURCE_GATE.replace(command + "\n", replacement + "\n", 1), runner))
        for command in ("          python3 -I ../../scripts/redteam-gate.py hosted",
                        "        run: ./scripts/test-source-gate.sh redteam"):
            for replacement in ("#" + command, command + " || true"):
                mutations.append((SOURCE.replace(command + "\n", replacement + "\n", 1), SOURCE_GATE, runner))
        for index, (workflow, gate, candidate) in enumerate(mutations):
            self.assertNotEqual((workflow, gate, candidate), (SOURCE, SOURCE_GATE, runner))
            with self.subTest(mutation=index), self.assertRaises((AssertionError, ValueError)):
                self.assert_redteam_gates(workflow, gate, candidate)

    def test_compile_free_source_gate_keeps_one_nested_installer_suite(self):
        source_gate = JOBS["source-gate"]
        self.assertNotRegex(source_gate + JOBS["release-proofs"], r"(?i)sccache|RUSTC_WRAPPER|rust-compile-cache")
        self.assertIn("run: ./scripts/test-source-gate.sh audit", source_gate)
        self.assertIn("run: ./scripts/test-source-gate.sh trusted", source_gate)
        self.assertIn("python3 -I scripts/audit-re-review.py", SOURCE_GATE)
        self.assertIn("python3 -I scripts/trusted-code-test.py", SOURCE_GATE)
        self.assertIn('output="$(python3 -I scripts/trusted-code.py)"', SOURCE_GATE)
        self.assertNotIn("trusted-code.py >/dev/null", SOURCE_GATE)
        self.assertIn("printf '%s\\n' \"$output\" >&2", SOURCE_GATE)
        self.assertNotIn("python3 scripts/install-bootstrap-test.py", SOURCE_GATE)
        self.assertEqual(SOURCE_GATE.count("python3 scripts/release-platform-input-test.py"), 1)
        nested = (WORKFLOW.parents[2] / "scripts/release-platform-input-test.py").read_text()
        self.assertIn('"install-bootstrap-test.py"', nested)
        self.assertIn('[sys.executable, str(script), "--bash", "/bin/bash"]', nested)

    def test_ci_actions_and_sccache_release_are_immutable(self):
        action = WORKFLOW.parents[1] / "actions/rust-compile-cache/action.yml"
        # SOURCE is ci.yml as it runs, with the shared engine job in place of its call.
        for name, text in (("ci.yml", SOURCE), (ENGINE_WORKFLOW.name, ENGINE_WORKFLOW.read_text()), (action.name, action.read_text()),
                           ("release-package.yml", (WORKFLOW.parent / "release-package.yml").read_text())):
            for uses in re.findall(r"(?m)^\s*(?:- )?uses: (\S+)", text):
                if uses == LOCAL_CACHE_ACTION:
                    continue
                self.assertRegex(uses, r"^[\w./-]+@[0-9a-f]{40}$", name)
        setup_source = action.read_text()
        self.assertIn("sccache-v0.18.0-x86_64-unknown-linux-musl", setup_source)
        self.assertIn("45f1447fbe231e3037bde351ef70677dd212216c8d62ae7ca409fecc4d6acc89", setup_source)
        self.assertLess(setup_source.index('"${checksum[@]}" -c'), setup_source.index("tar -xzf"))
        self.assertLess(setup_source.index("tar -xzf"), setup_source.index('echo "RUSTC_WRAPPER=sccache"'))

    def test_release_preflight_gates_all_builds(self):
        source = (WORKFLOW.parent / "release-package.yml").read_text()
        release = jobs(source)
        self.assertIn("default: true", source.split("      seed_package:\n", 1)[1].split("\n\n", 1)[0])
        self.assertEqual(field(release["attest-platform"], "if"), "github.repository == 'elastos/elastos-runtime' && !inputs.build_only")
        for name in ("seed", "attest-seed"):
            self.assertEqual(field(release[name], "if"), "github.repository == 'elastos/elastos-runtime' && inputs.seed_package")
        for job, block in release.items():
            if job == "admit":
                continue
            self.assertIn("admit", re.findall(r"[\w-]+", field(block, "needs")), job)
            self.assertNotRegex(block, r"(?m)^    if:.*(?:always|failure|cancelled)\(")
        gate, = [step for step in steps("admit", release) if step.startswith("name: check release inputs before builds\n")]
        self.assertNotIn("if:", gate)
        self.assertNotIn("continue-on-error:", gate)
        for value in ("inputs.seed_package", "inputs.build_only", "steps.admit.outputs.source_tree",
                      "release-platform-input.py preflight", "https://elastos.elacitylabs.com/release-head.json"):
            self.assertIn(value, gate)

    def test_walletconnect_project_is_scoped_to_capsule_build_jobs(self):
        source = (WORKFLOW.parent / "release-package.yml").read_text()
        release_jobs = jobs(source)
        for job, block in release_jobs.items():
            if job in {"mac", "linux"}:
                self.assertEqual(block.count("secrets.REOWN_PROJECT_ID"), 1)
            else:
                self.assertNotIn("secrets.REOWN_PROJECT_ID", block, job)
        seal = next(step for job in release_jobs for step in steps(job, release_jobs)
                    if step.startswith("name: hash native payloads and seal original-input receipts"))
        self.assertRegex(seal, r"\n        env:\n(?:          [^\n]+\n)+        run:")

    def test_release_builds_are_hermetic_with_fresh_outputs(self):
        source = (WORKFLOW.parent / "release-package.yml").read_text()
        validate_release_builds_are_hermetic(source)
        for job, platform in (("mac", "aarch64-darwin"), ("linux", "aarch64-linux"), ("linux", "x86_64-linux")):
            job_steps = steps(job, jobs(source))
            parity, = [step for step in job_steps if step.startswith("name: check native versions, source and support parity\n")]
            for token in ('cmp "$inputs/N1/support-input.json" "$inputs/N/platform-input.json"',
                          '--version', '$SOURCE_COMMIT $SOURCE_TREE', 'elastos $version'):
                self.assertIn(token, parity)
            build, = [step for step in job_steps if step.startswith("name: build N, then N+1 with N's support, each in fresh Cargo directories\n")]
            script = textwrap.dedent(build.split("        run: |\n", 1)[1])
            for existing in (None, "target", "build", "target-link", "build-link"):
                with self.subTest(job=job, platform=platform, existing=existing), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    (root / "scripts").mkdir()
                    (root / "shims").mkdir()
                    release = root / "release"
                    release.mkdir()
                    producer = root / "scripts/prepare-release-platform.sh"
                    producer.write_text(f"#!{sys.executable}\n" + textwrap.dedent("""\
                        import json, os, pathlib, sys
                        target = pathlib.Path(os.environ['CARGO_TARGET_DIR'])
                        build = pathlib.Path(os.environ['CARGO_BUILD_BUILD_DIR'])
                        target.mkdir()
                        build.mkdir()
                        output = pathlib.Path(sys.argv[sys.argv.index('--output') + 1])
                        output.mkdir(parents=True)
                        with open(os.environ['BUILD_CALLS'], 'a') as log:
                            number = pathlib.Path(os.environ['ELASTOS_WALLETCONNECT_PROJECT_FILE'])
                            assert number.stat().st_mode & 0o777 == 0o600 and 'REOWN_PROJECT_ID' not in os.environ
                            assert number.read_text() == 'fixture-project-id'
                            log.write(json.dumps({'target': str(target), 'build': str(build),
                                                  'args': sys.argv[1:]}) + '\\n')
                        """))
                    producer.chmod(0o700)
                    verifier = root / "shims/python3"
                    verifier.write_text('#!/bin/bash\n[[ "$1 $2 $3 $4" == "-I -S scripts/release-platform-input.py verify" && -d "$5" ]]\n')
                    verifier.chmod(0o700)
                    target, build_dir = (root / "release-cargo-target", root / "release-cargo-build")
                    if existing:
                        output = target if existing.startswith("target") else build_dir
                        if existing.endswith("-link"):
                            output.symlink_to(root / "missing")
                        else:
                            output.mkdir()
                    calls = root / "calls.jsonl"
                    env = {**os.environ, "PATH": str(root / "shims") + os.pathsep + os.environ["PATH"],
                           "RUNNER_TEMP": str(root), "RELEASE_ROOT": str(release),
                           "CARGO_HOME": str(root / "cargo-home"), "RUSTUP_HOME": str(root / "rustup-home"),
                           "INSTALL_VERSION": "1.2.3", "UPDATE_VERSION": "1.2.4", "BUILD_CALLS": str(calls),
                           "BROWSER_IMAGE_CID": "bafkreiaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                           "BROWSER_IMAGE_SHA256": "ab" * 32, "BROWSER_IMAGE_SIZE": "1024",
                           "RELEASE_PLATFORM": platform, "REOWN_PROJECT_ID": "fixture-project-id"}
                    if existing is None:
                        for number in (None, ""):
                            without = {k: v for k, v in env.items() if k != "REOWN_PROJECT_ID"}
                            if number is not None:
                                without["REOWN_PROJECT_ID"] = number
                            refused = subprocess.run(["bash", "-c", script], cwd=root, env=without,
                                                     capture_output=True, text=True, timeout=10)
                            self.assertNotEqual(refused.returncode, 0)
                            self.assertEqual(refused.stderr, "The secret REOWN_PROJECT_ID with the WalletConnect project number "
                                             "is missing, so people would lose WalletConnect with this release\n")
                            self.assertFalse(calls.exists())
                    result = subprocess.run(["bash", "-c", script], cwd=root, env=env,
                                            capture_output=True, text=True, timeout=10)
                    self.assertNotIn("fixture-project-id", result.stdout + result.stderr)
                    self.assertEqual(list(root.glob("wc-project.*")), [], "the number stayed on the runner")
                    self.assertEqual(result.returncode == 0, existing is None, result.stderr)
                    if existing:
                        self.assertFalse(calls.exists())
                        self.assertTrue(output.exists() or output.is_symlink())
                    else:
                        built = [json.loads(line) for line in calls.read_text().splitlines()]
                        self.assertEqual(len(built), 2)
                        # Both ARM64 hosts (Mac and Jetson) take the one admitted guest
                        # archive from the workflow inputs; x86-64 Linux takes none.
                        image = (['--browser-vm-image-cid', env['BROWSER_IMAGE_CID'],
                                  '--browser-vm-image-sha256', env['BROWSER_IMAGE_SHA256'],
                                  '--browser-vm-image-size', env['BROWSER_IMAGE_SIZE']] if platform != "x86_64-linux" else [])
                        self.assertEqual({item['target'] for item in built}, {str(target)})
                        self.assertEqual({item['build'] for item in built}, {str(build_dir)})
                        # A Linux input also takes the Runtime of its own version that can load connection modules.
                        second = {name: ['--glibc-runtime', str(root / 'glibc-runtime' / name)] if job == "linux" else []
                                  for name in ("N", "N1")}
                        self.assertEqual(built[0]['args'], ['--version', '1.2.3', '--output', str(release / 'inputs/N'),
                                                            *second["N"], '--components', str(root / 'release-components'), *image])
                        self.assertEqual(built[1]['args'], ['--version', '1.2.4', '--output', str(release / 'inputs/N1'),
                                                          *second["N1"], '--reuse-support', str(release / 'inputs/N')])
                        self.assertFalse(target.exists() or target.is_symlink())
                        self.assertFalse(build_dir.exists() or build_dir.is_symlink())

    def test_the_second_linux_runtime_is_linked_on_the_engine_baseline_for_both_processors(self):
        release_jobs = jobs((WORKFLOW.parent / "release-package.yml").read_text())
        job = "glibc-runtime"
        rows = {row["platform"]: row for row in matrix_rows(release_jobs[job])}
        linux = {row["platform"]: row for row in matrix_rows(release_jobs["linux"])}
        self.assertEqual(set(rows), {"x86_64-linux", "aarch64-linux"})
        for platform, arch in (("x86_64-linux", "amd64"), ("aarch64-linux", "arm64")):
            self.assertEqual(rows[platform]["image"], field(release_jobs["engine-llama-" + arch], "image"))
            self.assertEqual((rows[platform]["os"], rows[platform]["arch"]), (linux[platform]["os"], linux[platform]["arch"]))
            self.assertEqual(rows[platform]["target"], linux[platform]["target"].replace("-musl", "-gnu"))
        self.assertIn("      image: ${{ matrix.image }}\n", release_jobs[job])
        self.assertIn(job, re.findall(r"[\w-]+", field(release_jobs["linux"], "needs")))
        toolchains = [re.search(r"uses: dtolnay/rust-toolchain@(\S+)[^-]*toolchain: (\S+)", release_jobs[name]).groups()
                      for name in (job, "linux")]
        self.assertEqual(toolchains[0], toolchains[1])
        upload, = [step for step in steps(job, release_jobs) if "actions/upload-artifact@" in step]
        download, = [step for step in steps("linux", release_jobs) if step.startswith("name: download the Runtime for glibc 2.35\n")]
        self.assertIn("          name: " + field(upload, "name") + "\n", download)
        self.assertNotIn("if:", download)
        names = [step.split("\n", 1)[0] for step in steps("linux", release_jobs)]
        journey = names.index("name: install both Runtimes with this source's installer")
        self.assertLess(names.index("name: check native versions, source and support parity"), journey)
        self.assertLess(journey, names.index("name: seal the inputs in mode-preserving parts"))
        self.assertNotIn("if:", steps("linux", release_jobs)[journey])
        self.assertIn("python3 scripts/linux-runtimes-install-journey.py ", steps("linux", release_jobs)[journey])
        build, = [step for step in steps(job, release_jobs)
                  if step.startswith("name: build N and N+1 for glibc 2.35, each in fresh Cargo directories\n")]
        script = textwrap.dedent(build.split("        run: |\n", 1)[1])
        for answers, passes in ((("elastos 1.2.3", "elastos 1.2.4"), True), (("elastos 1.2.3", "elastos 1.2.3"), False)):
            with self.subTest(answers=answers), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / "scripts").mkdir()
                (root / "tools").mkdir()
                (root / "scripts/build-glibc-runtime.sh").write_text(
                    'printf "%s\\n" "$*" >> "$BUILD_CALLS"\n[[ -n "$CARGO_TARGET_DIR" && ! -e "$CARGO_TARGET_DIR" ]]\n'
                    'mkdir -p "$CARGO_TARGET_DIR" "$CARGO_BUILD_BUILD_DIR" "$4"\n'
                    '[[ "$2" == 1.2.3 ]] && answer="$FIRST" || answer="$SECOND"\n'
                    'printf "#!/bin/sh\\necho %s\\n" "$answer" > "$4/elastos-$RELEASE_PLATFORM-glibc"\n'
                    'chmod +x "$4/elastos-$RELEASE_PLATFORM-glibc"\n')
                (root / "tools/git").write_text(
                    '#!/bin/sh\ncase "$*" in "rev-parse HEAD") echo c;; "rev-parse HEAD^{tree}") echo t;; esac\n')
                (root / "tools/git").chmod(0o755)
                result = subprocess.run(["bash", "-c", script], cwd=root, capture_output=True, text=True, timeout=10, env={
                    **os.environ, "PATH": f"{root / 'tools'}{os.pathsep}{os.environ['PATH']}", "RUNNER_TEMP": str(root),
                    "RUNNER_ENVIRONMENT": "github-hosted", "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "RELEASE_ARCH": "X64",
                    "SOURCE_COMMIT": "c", "SOURCE_TREE": "t", "INSTALL_VERSION": "1.2.3", "UPDATE_VERSION": "1.2.4",
                    "RELEASE_PLATFORM": "x86_64-linux", "BUILD_CALLS": str(root / "calls"),
                    "FIRST": answers[0], "SECOND": answers[1]})
                self.assertEqual(result.returncode == 0, passes, result.stderr)
                self.assertEqual((root / "calls").read_text().splitlines(), [
                    f"--version 1.2.3 --output {root}/glibc-runtime/N", f"--version 1.2.4 --output {root}/glibc-runtime/N1"])

    def test_a_release_build_does_not_begin_without_words_for_people(self):
        # prepare reads them from the changelog after all builds and downloads.
        step, = [step for step in steps("admit", jobs((WORKFLOW.parent / "release-package.yml").read_text()))
                 if step.startswith("name: require this version's words for people in the changelog\n")]
        command = step.split("        run: ", 1)[1].strip()
        for version, code, words in (("2.0.2", 0, ""), ("999.0.0", 1, "elastos/CHANGELOG.md has no [999.0.0] section")):
            result = subprocess.run(["bash", "-c", command], cwd=WORKFLOW.parents[2], env={**os.environ, "INSTALL_VERSION": version},
                                    capture_output=True, text=True, timeout=60)
            self.assertEqual(result.returncode, code, result.stderr)
            self.assertIn(words, result.stderr)

    def test_release_policy_rejects_compiler_cache_profile_changes_and_target_reuse(self):
        source = (WORKFLOW.parent / "release-package.yml").read_text()
        toolchain = "      - uses: dtolnay/rust-toolchain@"
        mutations = (
            source.replace(toolchain, "      - name: configure Rust compile cache\n"
                           "        uses: ./source/.github/actions/rust-compile-cache\n" + toolchain, 1),
            source.replace("RUSTC_WRAPPER: ''", "RUSTC_WRAPPER: sccache", 1),
            source.replace("  RUSTC_WRAPPER: ''\n", "", 1),
            source.replace('echo "RELEASE_ROOT=$root" >> "$GITHUB_ENV"',
                           'echo "RELEASE_ROOT=$root" >> "$GITHUB_ENV"\n          echo "RUSTC_WRAPPER=sccache" >> "$GITHUB_ENV"', 1),
            source.replace('[[ ! -e "$CARGO_TARGET_DIR" && ! -L "$CARGO_TARGET_DIR" && ! -e "$CARGO_BUILD_BUILD_DIR" && ! -L "$CARGO_BUILD_BUILD_DIR" ]]', "true", 1),
            source.replace('CARGO_TARGET_DIR="$RUNNER_TEMP/release-cargo-target"', 'CARGO_TARGET_DIR="$RELEASE_ROOT/cargo-$name"', 1),
            source.replace('CARGO_BUILD_BUILD_DIR="$RUNNER_TEMP/release-cargo-build"', 'CARGO_BUILD_BUILD_DIR="$RELEASE_ROOT/cargo-build-$name"', 1),
            source.replace('--reuse-support "$inputs/N"', '--reuse-support "$inputs/other"', 1),
            source + '\nCARGO_PROFILE_RELEASE_LTO=false\n',
            source.replace("actions/cache/restore@", "actions/cache@", 1),
        )
        for index, changed in enumerate(mutations):
            self.assertNotEqual(changed, source)
            with self.subTest(mutation=index), self.assertRaises(AssertionError):
                validate_release_builds_are_hermetic(changed)

    def test_release_engine_restore_matches_ci_recipe_and_always_verifies(self):
        release_jobs = jobs((WORKFLOW.parent / "release-package.yml").read_text())
        for arch in ("amd64", "arm64"):
            with self.subTest(arch=arch):
                self.assert_release_engine_parity(arch, release_jobs)

    def assert_release_engine_parity(self, arch, release_jobs):
        job = "engine-llama-" + arch
        engine = steps(job, release_jobs)
        recipe, = [step for step in engine if "id: engine-recipe\n" in step]
        ci_recipe, = [step for step in steps(job) if "id: engine-recipe\n" in step]
        self.assertEqual(run_script(recipe), run_script(ci_recipe))
        for key in ("image", "BUILD_CONTAINER_IMAGE", "ENGINE_BUILD_TOOLS"):
            self.assertEqual(field(release_jobs[job], key), field(JOBS[job], key))
        if arch == "amd64":
            install, = [step for step in engine if step.startswith("name: install engine build tools\n")]
            self.assertEqual(run_script(install), RESTORE_VERIFIERS["restore engine build-tool archives"])
            bootstrap, checkout = [i for i, step in enumerate(engine) if "actions/checkout@" in step]
            for index in (bootstrap, checkout):
                self.assertEqual(field(engine[index], "ref"), "${{ inputs.source_commit }}")
                self.assertEqual(field(engine[index], "path"), field(release_jobs[job], "working-directory"))
            self.assertLess(bootstrap, engine.index(install))
            self.assertLess(engine.index(install), checkout)
            self.assertLess(checkout, engine.index(recipe))
        restore, = [step for step in engine if "actions/cache/restore@" in step]
        ci_restore, = [step for step in steps(job)
                       if step.startswith(f"name: restore pinned {arch.upper()} engine\n")]
        self.assertIn("actions/cache/restore@", ci_restore)
        for key in ("uses", "key", "path"):
            self.assertEqual(field(restore, key), field(ci_restore, key))
        self.assertEqual(field(restore, "key"), "${{ steps.engine-recipe.outputs.cache-key }}")
        self.assertNotIn("restore-keys:", restore)
        build, = [step for step in engine if "id: engine-build\n" in step]
        for hit in ("true", "false"):
            self.assertEqual(evaluate(field(build, "if"), {"steps.engine-cache.outputs.cache-hit": hit}), hit != "true")
        verify, = [step for step in engine if step.startswith(f"name: verify accepted {arch.upper()} engine archive\n")]
        self.assertNotIn("if:", verify)
        self.assertIn(f'--verify-archive "$RUNNER_TEMP/llama-{arch}-bundle"', verify)
        upload, = [step for step in engine if "actions/upload-artifact@" in step]
        self.assertLess(engine.index(recipe), engine.index(restore))
        self.assertLess(engine.index(restore), engine.index(build))
        self.assertLess(engine.index(build), engine.index(verify))
        self.assertLess(engine.index(verify), engine.index(upload))

    def test_release_upstream_assets_build_every_source_platform_as_the_release_does(self):
        recipes = json.loads((REPO / "scripts/release-upstream-recipes.json").read_text())["recipes"]
        rows = matrix_rows(JOBS["release-upstream-assets"])
        self.assertEqual({row["platform"] for row in rows}, {recipe["platform"] for recipe in recipes if "build" in recipe})
        release_jobs = jobs((WORKFLOW.parent / "release-package.yml").read_text())
        release_names = {"aarch64-linux": "linux-arm64", "x86_64-linux": "linux-amd64"}
        release = {"darwin-arm64": ("mac", {"os": field(release_jobs["mac"], "runs-on")}),
                   **{release_names[row["platform"]]: ("linux", row) for row in matrix_rows(release_jobs["linux"])}}

        def toolchain(job, workflow_jobs, row):
            step, = [step for step in steps(job, workflow_jobs) if "uses: dtolnay/rust-toolchain@" in step]
            version = re.search(r"(?m)^\s+toolchain: (\S+)$", step) or re.search(r" # (\S+)$", field(step, "uses"))
            return version[1], field(step, "targets").replace("${{ matrix.target }}", row.get("target", ""))

        def host_packages(job, workflow_jobs, row):
            text = "\n".join(steps(job, workflow_jobs)).replace('"${{ matrix.host }}"', row.get("host", ""))
            self.assertNotRegex(text, r"apt-get|brew install", job)
            return re.findall(r"(?m)^\s+(?:run: )?(bash scripts/release-host-prerequisites\.sh \w+)$", text)

        for row in rows:
            job, release_row = release[row["platform"]]
            with self.subTest(platform=row["platform"]):
                self.assertEqual(row["os"], release_row["os"])
                self.assertEqual(toolchain("release-upstream-assets", JOBS, row), toolchain(job, release_jobs, release_row))
                packages = host_packages("release-upstream-assets", JOBS, row)
                self.assertEqual(len(packages), 1)
                self.assertEqual(packages, host_packages(job, release_jobs, release_row))

    def test_sccache_jobs_keep_registry_caches_without_target_artifacts(self):
        for job in ("source-gate", "release-proofs", "lint", "test-elastos", "test-elastos-agents", "test-elastos-programs", "test-elastos-linked", "test-capsules", ARM_FENCE):
            for step in steps(job):
                if "Swatinem/rust-cache@" in step:
                    self.assertEqual(field(step, "cache-targets"), "false", job)
                    self.assertEqual(field(step, "cache-bin"), "false", job)
                self.assertNotRegex(step, r"uses: actions/cache(?:/restore|/save)?@", job)
        for job in COMPILE_CACHE_JOBS:
            job_steps = steps(job)
            setup, = [index for index, step in enumerate(job_steps) if f"uses: {LOCAL_CACHE_ACTION}" in step]
            registry, = [index for index, step in enumerate(job_steps) if "Swatinem/rust-cache@" in step]
            # The trusted registry cache restores and saves the action's local objects.
            self.assertLess(setup, registry, job)
            self.assertEqual(field(job_steps[registry], "cache-directories"), "${{ env.SCCACHE_DIR }}", job)

    def test_sccache_sizes_are_ones_the_action_accepts(self):
        default = re.search(r"(?m)^    default: '([^']*)'", CACHE_ACTION.read_text())[1]
        for job in JOBS:
            for step in steps(job):
                if LOCAL_CACHE_ACTION in step:
                    size = field(step, "sccache-cache-size") if "sccache-cache-size:" in step else default
                    self.assertRegex(size, r"^[1-9][0-9]*[MG]$", f"{job} invalid sccache-cache-size: {size}")

    def test_sccache_failures_leave_normal_builds_enabled(self):
        source = CACHE_ACTION.read_text()
        for download, server, expected in ((22, 0, False), (0, 1, False), (0, 0, True)):
            with self.subTest(download=download, server=server):
                status, exported, daemon = run_compile_cache_fixture(source, download, server)
                self.assertEqual(status == 0, download == 0)
                self.assertEqual(daemon is not None, download == 0)
                self.assertEqual(exported.get("RUSTC_WRAPPER"), "sccache" if expected else None)
        self.assertEqual(field(source, "continue-on-error"), "true")

    def test_sccache_daemon_holds_no_actions_credential(self):
        action = CACHE_ACTION.read_text()
        validate_cache_credential_scope(SOURCE, action)
        _, exported, daemon = run_compile_cache_fixture(action)
        self.assertEqual(exported["RUSTC_WRAPPER"], "sccache")
        self.assertEqual(daemon["SCCACHE_DIR"], exported["SCCACHE_DIR"])
        self.assertEqual(daemon["SCCACHE_IDLE_TIMEOUT"], "0")
        self.assertFalse([name for name in {**daemon, **exported} if name.startswith(("ACTIONS_", "SCCACHE_GHA"))])
        node = ("    - name: start Rust compile cache\n"
                "      uses: actions/github-script@f28e40c7f34bde8b3046d885e986cb6290c5673b # v7\n"
                "      with:\n        script: |\n"
                "          spawnSync('sccache', ['--start-server'], {env: process.env});\n")
        check = re.search(r"(?ms)^      - name: Rust compile cache holds no Actions credential\n.*?(?=^      - |\Z)",
                          JOBS["lint"])[0]
        mutations = {
            "Node step starts the daemon": (SOURCE, action + node),
            "action exports the runtime": (SOURCE, action.replace(
                'echo "CARGO_INCREMENTAL=0"', 'echo "CARGO_INCREMENTAL=0"\n            echo "ACTIONS_RUNTIME_TOKEN=$t"', 1)),
            "action enables a remote cache": (SOURCE, action.replace(
                'SCCACHE_IDLE_TIMEOUT=0', 'SCCACHE_IDLE_TIMEOUT=0 SCCACHE_GHA_ENABLED=on', 1)),
            "workflow exports the runtime": (SOURCE.replace(
                "      - name: Rust compile cache statistics\n",
                "      - uses: actions/github-script@f28e40c7f34bde8b3046d885e986cb6290c5673b # v7\n"
                "        with:\n          script: core.exportVariable('ACTIONS_RUNTIME_TOKEN', process.env.ACTIONS_RUNTIME_TOKEN)\n"
                "      - name: Rust compile cache statistics\n", 1), action),
            "workflow writes the runtime to GITHUB_ENV": (SOURCE.replace(
                'echo "CARGO_PROFILE_RELEASE_LTO=false" >> "$GITHUB_ENV"',
                'echo "CARGO_PROFILE_RELEASE_LTO=false" >> "$GITHUB_ENV"\n'
                '          echo "ACTIONS_RUNTIME_TOKEN=$t" >> "$GITHUB_ENV"', 1), action),
            "workflow maps the runtime into a step": (SOURCE.replace(
                "        run: cargo clippy", "        env:\n          ACTIONS_RUNTIME_TOKEN: x\n        run: cargo clippy", 1), action),
            "workflow restores a remote level": (SOURCE.replace(
                'echo "CARGO_TARGET_DIR=$RUNNER_TEMP/source-home-macos-target" >> "$GITHUB_ENV"',
                'echo "SCCACHE_MULTILEVEL_CHAIN=disk,gha" >> "$GITHUB_ENV"', 1), action),
            "a job loses its check": (SOURCE.replace(check, "", 1), action),
            "a check precedes later builds": (SOURCE.replace(check, "", 1).replace(
                "      - name: cargo clippy\n", check + "      - name: cargo clippy\n", 1), action),
            "a check never runs": (SOURCE.replace(
                check, check.replace("if: always() && env.RUSTC_WRAPPER == 'sccache'", "if: false", 1), 1), action),
            "a check is weakened": (SOURCE.replace(
                check, check.replace('test -z "${ACTIONS_RUNTIME_TOKEN:-}"', "true", 1), 1), action),
        }
        for name, (source, candidate) in mutations.items():
            self.assertNotEqual((source, candidate), (SOURCE, action), name)
            with self.subTest(mutation=name), self.assertRaises(AssertionError):
                validate_cache_credential_scope(source, candidate)

    def test_credential_check_fails_on_a_daemon_or_step_holding_the_runtime(self):
        script = validate_cache_credential_scope(SOURCE, CACHE_ACTION.read_text())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            pgrep = root / "pgrep"
            pgrep.write_text('#!/bin/bash\n[ "$*" = "-x sccache" ] || exit 99\n[ -n "$DAEMON" ] || exit 1\necho "$DAEMON"\n')
            pgrep.chmod(0o700)
            base = {name: value for name, value in os.environ.items()
                    if not name.startswith(("ACTIONS_", "SCCACHE_"))}
            base.update(PATH=f"{root}{os.pathsep}{os.environ['PATH']}",
                        RUNNER_OS="Linux" if Path("/proc/self/environ").exists() else "macOS")

            def check(daemon_env, step_env=()):
                # macOS hides the environment of platform binaries such as sleep.
                daemon = subprocess.Popen([sys.executable, "-c", "import time; print(1, flush=True); time.sleep(30)"],
                                          env={**base, **daemon_env}, stdout=subprocess.PIPE) if daemon_env is not None else None
                try:
                    if daemon:  # the system shows its environment once the program runs
                        daemon.stdout.readline()
                    return subprocess.run(["bash", "-e", "-c", script], capture_output=True, text=True, timeout=10,
                                          env={**base, **dict(step_env), "DAEMON": str(daemon.pid) if daemon else ""}).returncode
                finally:
                    if daemon:
                        daemon.kill()
                        daemon.wait()
                        daemon.stdout.close()

            daemon = {"SCCACHE_DIR": str(root / "objects")}
            self.assertEqual(check(daemon), 0)
            self.assertNotEqual(check(daemon, {"ACTIONS_RUNTIME_TOKEN": "fixture"}), 0)
            self.assertNotEqual(check({**daemon, "ACTIONS_RUNTIME_TOKEN": "fixture"}), 0)
            # A check that reads no daemon environment proves nothing.
            self.assertNotEqual(check(None), 0)
            self.assertNotEqual(check({}), 0)

    def test_sccache_smoke_clients_discard_inherited_runtime(self):
        smoke = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-rust-cache-smoke.py"))
        inherited = {"ACTIONS_RUNTIME_TOKEN": "real-job-token-fixture",
                     "ACTIONS_RESULTS_URL": "https://real-job.invalid/",
                     "ACTIONS_CACHE_SERVICE_V2": "True", "SCCACHE_GHA_RW_MODE": "READ_WRITE",
                     "CARGO_TARGET_DIR": "/real-job-target", "OPENDAL_TEST": "ghac"}
        with mock.patch.dict(os.environ, inherited):
            clients = smoke["client_environment"]()
        self.assertFalse(set(inherited) & clients.keys())

    def test_journey_profiles_and_fresh_targets_are_job_scoped(self):
        release = (WORKFLOW.parent / "release-package.yml").read_text()
        validate_journey_builds(SOURCE, release)

    def test_journey_build_policy_rejects_profile_leaks_and_split_targets(self):
        release = (WORKFLOW.parent / "release-package.yml").read_text()
        shipped = "if: github.event_name == 'pull_request' || github.event_name == 'merge_group' || (github.event_name == 'push'"
        nightly = "if: github.event_name == 'pull_request' || github.event_name == 'merge_group' || github.event_name == 'schedule' ||"
        mutations = (
            SOURCE.replace('CARGO_PROFILE_RELEASE_LTO=false', 'CARGO_PROFILE_RELEASE_LTO=true', 1),
            SOURCE.replace('CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16', 'CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1', 1),
            SOURCE.replace('source-home-linux-target', 'separate-target', 1),
            SOURCE.replace('name: set job build directories\n',
                           'name: set job build directories\n        if: false\n', 1),
            SOURCE.replace('  source-home-linux:\n',
                           '  source-home-linux:\n    env:\n      CARGO_TARGET_DIR: ${{ runner.temp }}/source-home-linux-target\n', 1),
            SOURCE.replace("if: github.event_name == 'pull_request' || github.event_name == 'merge_group' || (github.event_name == 'push' && github.ref == 'refs/heads/develop')",
                           "if: github.event_name == 'push'", 1),
            SOURCE.replace('name: require fresh Linux build artifacts\n',
                           'name: require fresh Linux build artifacts\n        if: false\n', 1),
            SOURCE.replace('name: require fresh Mac build intermediates\n',
                           'name: require fresh Mac build intermediates\n        if: false\n', 1),
            SOURCE.replace('test ! -L "$directory"', 'true', 1),
            SOURCE.replace('journey artifacts start fresh.\n          cache-targets: false',
                           'journey artifacts start fresh.\n          cache-targets: true', 1),
            SOURCE.replace('scripts/setup-source-home.sh 2>&1', 'CARGO_TARGET_DIR=other scripts/setup-source-home.sh 2>&1', 1),
            SOURCE.replace('  lint:\n', '  lint:\n    env:\n      CARGO_PROFILE_RELEASE_LTO: "false"\n', 1),
            # The nightly Linux journeys stop warming PR caches, or macOS loses its shipped nightly build.
            SOURCE.replace(nightly, nightly.replace(" github.event_name == 'schedule' ||", ""), 1),
            SOURCE.replace(shipped, shipped.replace(" ||", " || github.event_name == 'schedule' ||", 1), 1),
        )
        for index, changed in enumerate(mutations):
            self.assertNotEqual(changed, SOURCE)
            with self.subTest(mutation=index), self.assertRaises(AssertionError):
                validate_journey_builds(changed, release)
        with self.assertRaises(AssertionError):
            validate_journey_builds(SOURCE, release + '\nCARGO_PROFILE_RELEASE_LTO: "false"\n')

    def test_fresh_job_directories_refuse_restored_outputs_and_links(self):
        for job in SOURCE_HOME_CACHE_JOBS:
            paths, = [step for step in steps(job) if step.startswith("name: set job build directories\n")]
            exports = textwrap.dedent(paths.split("        run: |\n", 1)[1])
            fresh, = [step for step in steps(job) if 'test ! -e "$directory"' in step]
            script = textwrap.dedent(fresh.split("        run: |\n", 1)[1])
            for existing in (None, "target", "build", "link"):
                with self.subTest(job=job, existing=existing), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    env = {**os.environ, "RUNNER_TEMP": str(root), "GITHUB_ENV": str(root / "env")}
                    subprocess.run(["bash", "-e", "-c", exports], env=env, check=True)
                    env.update(dict(line.split("=", 1) for line in (root / "env").read_text().splitlines()))
                    target, build = Path(env["CARGO_TARGET_DIR"]), Path(env["CARGO_BUILD_BUILD_DIR"])
                    directory_job = "source-home-linux" if job in JOURNEY_CACHE_JOBS else job
                    self.assertEqual(target, root / (directory_job + "-target"))
                    self.assertEqual(build, root / (directory_job + "-build"))
                    self.assertFalse(target.exists())
                    self.assertFalse(build.exists())
                    if existing == "link":
                        target.symlink_to(root / "missing")
                    elif existing:
                        (target if existing == "target" else build).mkdir()
                    result = subprocess.run(["bash", "-c", script], capture_output=True, text=True,
                                            env=env)
                    self.assertEqual(result.returncode == 0, existing is None, result.stderr)

    def test_packages_select_shared_outputs_and_preserve_binary_hashes(self):
        for shared in (False, True):
            with self.subTest(shared=shared), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                script = root / "scripts/package-release-binaries.sh"
                script.parent.mkdir()
                script.write_bytes((WORKFLOW.parents[2] / "scripts/package-release-binaries.sh").read_bytes())
                shims = root / "shims"
                shims.mkdir()
                cargo = shims / "cargo"
                cargo.write_text("#!" + sys.executable + "\n" + textwrap.dedent('''\
                    import json, pathlib, sys
                    assert sys.argv[1:6] == ['metadata', '--locked', '--offline', '--no-deps', '--format-version']
                    manifest = pathlib.Path(sys.argv[sys.argv.index('--manifest-path') + 1])
                    name = 'elastos' if manifest.parent.name == 'elastos' else 'custody-provider'
                    print(json.dumps({'workspace_members': ['member'], 'packages': [
                        {'id': 'member', 'targets': [{'name': name, 'kind': ['bin']},
                                                    {'name': 'unused.rlib', 'kind': ['lib']}]},
                        {'id': 'dependency', 'targets': [{'name': 'dependency-tool', 'kind': ['bin']}]}]}))
                    '''))
                cargo.chmod(0o755)
                capsule = root / 'capsules/custody-provider'
                capsule.mkdir(parents=True)
                (capsule / 'Cargo.lock').touch()
                target = root / "shared"
                env = dict(os.environ)
                env["COPYFILE_DISABLE"] = "1"
                env["PATH"] = str(shims) + os.pathsep + env["PATH"]
                env.pop("CARGO_TARGET_DIR", None)
                if shared:
                    env["CARGO_TARGET_DIR"] = str(target)
                outputs = target / "release" if shared else root / "elastos/target/release"
                outputs.mkdir(parents=True)
                for name in ("elastos", "unused.rlib", "dependency-tool", "browser-local-exit",
                             "browser-engine-supervisor", "browser-native-proxy-engine", "browser-stream-bridge"):
                    path = outputs / name
                    path.write_bytes(name.encode())
                    path.chmod(0o755)
                capsule_outputs = outputs if shared else capsule / "target/release"
                capsule_outputs.mkdir(parents=True, exist_ok=True)
                provider = capsule_outputs / "custody-provider"
                provider.write_bytes(b"custody-provider")
                provider.chmod(0o755)
                if shared:
                    stale = root / "elastos/target/release/stale"
                    stale.parent.mkdir(parents=True)
                    stale.write_bytes(b"restored artifact")
                    stale.chmod(0o755)
                subprocess.run(["bash", str(script)], cwd=root, env=env, capture_output=True, check=True)
                package, = root.glob("*.tar.gz")
                checksum = Path(str(package) + ".sha256").read_text().split()[0]
                self.assertEqual(checksum, hashlib.sha256(package.read_bytes()).hexdigest())
                with tarfile.open(package) as archive:
                    binaries = {Path(item.name).name: hashlib.sha256(archive.extractfile(item).read()).hexdigest()
                                for item in archive if item.isfile()}
                self.assertEqual(binaries, {name: hashlib.sha256(name.encode()).hexdigest()
                                            for name in ("elastos", "custody-provider")})

    def test_carrier_binary_paths_use_the_shared_target_or_workspace_default(self):
        source = (WORKFLOW.parents[2] / "scripts/local-carrier-setup-smoke.sh").read_text()
        function = "cargo_release_binary() {" + source.split("cargo_release_binary() {", 1)[1].split("\n}\n", 1)[0] + "\n}"
        self.assertNotIn("/target/release/", source)
        for target in ("", "/shared job/target"):
            env = {**os.environ, "CARGO_TARGET_DIR": target, "REPO_ROOT": "/checkout"}
            for workspace, name in (("elastos", "elastos"), ("elastos", "localhost-provider"),
                                    ("capsules/custody-provider", "custody-provider")):
                result = subprocess.run(["bash", "-c", function + '\ncargo_release_binary "$1" "$2"', "paths", workspace, name],
                                        env=env, capture_output=True, text=True, check=True)
                self.assertEqual(result.stdout.strip(), f"{target or '/checkout/' + workspace + '/target'}/release/{name}")

        prefix = source.split('\nif [[ "$(uname -s)" != "Linux" ]]', 1)[0]
        runtime_build, = re.findall(r'(?m)^\(cd "\$\{ELASTOS_ROOT\}" && cargo build[^\n]*\)$', source)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "elastos").mkdir()
            script = root / "scripts/carrier-runtime-fixture.sh"
            script.parent.mkdir()
            script.write_text(prefix + '\n' + runtime_build + '\nprintf "%s\\n" "$ELASTOS_BIN"\n')
            shims = root / "shims"
            shims.mkdir()
            cargo = shims / "cargo"
            cargo.write_text("#!" + sys.executable + "\n" + textwrap.dedent('''\
                import json, os, pathlib, sys
                pathlib.Path(os.environ["CARGO_CALLS"]).write_text(json.dumps({
                    "args": sys.argv[1:], "target": os.environ.get("CARGO_TARGET_DIR")}))
                sys.exit(int(os.environ.get("CARGO_STATUS", "0")))
                '''))
            cargo.chmod(0o755)
            for target in (None, "/shared job/target", "relative target"):
                with self.subTest(target=target):
                    env = {**os.environ, "PATH": str(shims) + os.pathsep + os.environ["PATH"],
                           "CARGO_CALLS": str(root / "calls")}
                    env.pop("CARGO_TARGET_DIR", None)
                    env.pop("CARGO_STATUS", None)
                    if target is not None:
                        env["CARGO_TARGET_DIR"] = target
                    normalized = str(root / target) if target and not target.startswith("/") else target
                    result = subprocess.run(["bash", str(script)], env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout.strip(), f"{normalized or str(root / 'elastos/target')}/release/elastos")
                    calls = json.loads((root / "calls").read_text())
                    self.assertEqual(calls, {"args": ["build", "--locked", "--release", "-p", "elastos-server"],
                                             "target": normalized})
                    # A failed source freshness check must stop before using the binary.
                    refused = subprocess.run(["bash", str(script)], env={**env, "CARGO_STATUS": "19"},
                                             capture_output=True, text=True)
                    self.assertEqual(refused.returncode, 19)
                    self.assertEqual(refused.stdout, "")

    def test_lab_standin_runs_componentize_unit_tests_and_formatting(self):
        step, = [step for step in steps("lab-standin")
                 if step.startswith("name: componentize unit tests and formatting\n")]
        self.assertIn("cargo test --locked --manifest-path elastos/tools/componentize/Cargo.toml\n", step)
        self.assertIn("cargo fmt --manifest-path elastos/tools/componentize/Cargo.toml -- --check", step)
        self.assertNotIn("working-directory:", step)

    def test_component_build_and_componentizer_share_the_job_target(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            capsule = root / "capsule"
            capsule.mkdir()
            (capsule / "Cargo.toml").write_text('[package]\nname="fixture"\nversion="0.1.0"\n')
            wit = WORKFLOW.parents[2] / "elastos/wit/elastos-bus-v1.wit"
            (capsule / "capsule.json").write_text(json.dumps({"runtime_abi": "elastos.component/v1",
                "bus_contract": "elastos:bus@v1", "execution": "component", "entrypoint": "fixture.component.wasm",
                "wit_world_sha256": hashlib.sha256(wit.read_bytes()).hexdigest()}))
            cargo = root / "fake-cargo"
            cargo.write_text("#!" + sys.executable + "\n" + textwrap.dedent('''
                import json, os, pathlib, sys
                args = sys.argv[1:]
                target = pathlib.Path(os.environ['CARGO_TARGET_DIR'])
                with open(os.environ['BUILD_CALLS'], 'a') as log:
                    log.write(json.dumps({'command': args[0], 'target': str(target)}) + '\\n')
                if args[0] == 'metadata':
                    print(json.dumps({'packages': [{'manifest_path': args[args.index('--manifest-path') + 1],
                          'targets': [{'crate_types': ['cdylib'], 'name': 'fixture'}]}]}))
                elif args[0] == 'build':
                    output = target / 'wasm32-unknown-unknown/release/fixture.wasm'
                    output.parent.mkdir(parents=True)
                    output.write_bytes(b'fixture wasm')
                else:
                    source, output = map(pathlib.Path, args[args.index('--') + 1:])
                    output.write_bytes(source.read_bytes())
            '''))
            cargo.chmod(0o755)
            rustc = root / "fake-rustc"
            rustc.write_text("#!/bin/sh\nprintf '/fixture/rust\\n'\n")
            rustc.chmod(0o755)
            target = root / "shared target"
            env = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_BIN": str(cargo),
                   "RUSTC_BIN": str(rustc), "BUILD_CALLS": str(root / "calls")}
            subprocess.run(["bash", str(WORKFLOW.parents[2] / "scripts/build-component-capsule.sh"), str(capsule)],
                           env=env, capture_output=True, text=True, check=True)
            calls = [json.loads(line) for line in (root / "calls").read_text().splitlines()]
            self.assertEqual([call['command'] for call in calls], ['metadata', 'build', 'run'])
            self.assertEqual({call['target'] for call in calls}, {str(target)})
            self.assertEqual((capsule / "fixture.component.wasm").read_bytes(), b'fixture wasm')

    def test_event_ref_matrix_controls_every_cache_action(self):
        validate_cache_guards(SOURCE)
        caches = [(job, step) for job in JOBS for step in steps(job)
                  if CACHE_RE.search(step)]
        self.assertEqual(sum(job not in ("update-hop-linux-arm64", ARM_FENCE) for job, _ in caches), 47)
        self.assertEqual(sum(job == ARM_FENCE for job, _ in caches), 2)
        self.assertEqual(sum(job == "update-hop-linux-arm64" for job, _ in caches), 4)
        for event, ref, ref_type, override, cached in CASES:
            with self.subTest(event=event, ref=ref, override=override):
                context = event_context(event, ref, ref_type, override)
                use_cache = evaluate(field(SOURCE, "CI_USE_CACHE"), context)
                self.assertEqual(use_cache, cached)
                context["env.CI_USE_CACHE"] = str(use_cache).lower()
                save = (event, ref) in CACHE_WRITERS
                context.update(NO_CACHE_HIT)
                for paths in ("true", "false"):
                    should_run = custody_should_run(SOURCE, context, paths)
                    context["steps.should-run.outputs.run"] = str(should_run).lower()
                    for kubo_hit in ("true", "false"):
                        context["steps.kubo-cache.outputs.cache-hit"] = kubo_hit
                        for job, step in caches:
                            for apt_changed in ("true", "false"):
                                context["steps.apt-prerequisites.outputs.changed"] = apt_changed
                                allowed = job_runs(job, context)
                                expected = allowed and cached and (job != "custody-harness-smoke" or should_run)
                                if "actions/cache/save@" in step:
                                    expected = expected and save
                                    if step.startswith("name: save verified Kubo inputs\n"):
                                        expected = expected and kubo_hit != "true"
                                    if step.startswith(("name: save Ubuntu prerequisite archives\n",
                                                        "name: save engine build-tool archives\n")):
                                        expected = expected and apt_changed == "true"
                                self.assertEqual(allowed and evaluate(field(step, "if"), context), expected,
                                                 f"cache guard in {job} (Kubo hit={kubo_hit}, apt changed={apt_changed})")

    def test_the_queue_restores_the_upstream_inputs_that_a_merge_stores(self):
        writer, reader = (steps(job) for job in ("release-upstream-inputs", "release-upstream-assets"))
        save, = [step for step in writer if "actions/cache/save@" in step]
        restores = [step for step in (*writer, *reader) if "actions/cache/restore@" in step]
        self.assertEqual(len(restores), 2)
        for step in (save, *restores):
            # One path text on Linux and macOS: GitHub finds an entry by its key and its path as written.
            self.assertEqual(field(step, "path"), "~/release-upstream-inputs")
            self.assertEqual(field(step, "key"),
                             "release-upstream-inputs-${{ hashFiles('scripts/release-upstream-recipes.json') }}")
        self.assertEqual(["restore-keys: release-upstream-inputs-\n" in step for step in restores], [False, True])
        # Both platforms' inputs are stored, and the build reads the folder that was checked.
        stored, = [step for step in writer if "--fetch-only" in step]
        rows = matrix_rows(JOBS["release-upstream-assets"])
        self.assertEqual(set(re.findall(r"--platform (\S+) --cache \"\$HOME/release-upstream-inputs\"", stored)),
                         {row["platform"] for row in rows})
        checked, = [step for step in reader if "--fetch-only" in step]
        build, = [step for step in reader if "--output" in step]
        self.assertIn('--cache "$HOME/release-upstream-inputs"', checked)
        self.assertIn('inputs="$HOME/release-upstream-inputs"\n', build)
        self.assertIn('--cache "$inputs" --output', build)

    def test_custody_smoke_always_runs_on_develop_and_filters_only_prs(self):
        self.assertNotIn("changes", list(JOBS))
        self.assertEqual(field(JOBS["custody-harness-smoke"], "needs"), "fork-gate")
        filter_step, = [step for step in steps("custody-harness-smoke") if "id: filter" in step]
        self.assertEqual(field(filter_step, "if"), "github.event_name == 'pull_request'")
        self.assertEqual(field(filter_step, "uses"), "dorny/paths-filter@0e4a8c6effa4802afeda77dc8d303f8176d7dfad # v3")
        decision, = [step for step in steps("custody-harness-smoke") if "id: should-run" in step]
        script = textwrap.dedent(decision.split("        run: |\n", 1)[1])
        for event, ref, _, _, _ in CASES:
            context = event_context(event, ref)
            eligible = event in ("pull_request", "merge_group", "workflow_dispatch") or (event == "push" and ref in SAVING_REFS)
            self.assertEqual(evaluate(field(JOBS["custody-harness-smoke"], "if"), context), eligible)
            self.assertEqual(evaluate(field(filter_step, "if"), context), event == "pull_request")
            if not eligible:
                continue
            for changed in ("true", "false", ""):
                values = {**context, "steps.filter.outputs.custody": changed}
                command = re.sub(r"\$\{\{\s*(.*?)\s*\}\}", lambda match: values[match[1]], script)
                with tempfile.TemporaryDirectory() as root:
                    output = Path(root) / "output"
                    subprocess.run(["bash", "-eo", "pipefail", "-c", command], check=True,
                                   env={**os.environ, "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(Path(root) / "summary")})
                    expected = event != "pull_request" or changed == "true"
                    self.assertEqual(output.read_text().strip(), "run=" + str(expected).lower())
        # The Runtime is built once, in the image, and the smoke gets that program.
        image, smoke = (next(step for step in steps("custody-harness-smoke") if step.startswith(f"name: {name}\n"))
                        for name in ("pre-build custody-host image", "custody harness smoke"))
        self.assertIn('docker cp "$made:/opt/elastos-image/bin/elastos" elastos/target/release/elastos\n', image)
        self.assertIn("          elastos/target/release/elastos --version\n", image)
        self.assertEqual([step for step in steps("custody-harness-smoke") if re.search(r"uses: \S*rust-", step)], [])
        # A filter error fails the required job; the decision step has the default success guard.
        self.assertNotIn("continue-on-error", filter_step)
        self.assertNotIn("if:", decision)
        self.assertIn(
            "elastos/crates/elastos-server/src/identity_cmd.rs",
            custody_filter(SOURCE),
        )

    def test_path_filters_cover_every_input_their_jobs_call(self):
        validate_filter_inputs(WORKFLOW, SOURCE, "custody-harness-smoke", custody_filter(SOURCE))
        canary = CANARY.read_text()
        validate_filter_inputs(CANARY, canary, "holder", canary_filter(canary))
        for entry in ("'scripts/setup-source-home.sh'", "'capsules/chain-provider/**'", "'elastos/Cargo.lock'",
                      "'rust-toolchain.toml'", "'.github/workflows/ci.yml'", "'.cargo/config.toml'",
                      "'elastos/.cargo/config.toml'", "'elastos/crates/elastos-auth/**'"):
            with self.subTest(removed=entry):
                trimmed = SOURCE.replace(f"              - {entry}\n", "", 1)
                self.assertNotEqual(trimmed, SOURCE)
                with self.assertRaisesRegex(AssertionError, "custody-harness-smoke filter misses inputs: .*"
                                            + re.escape(entry.strip("'").rstrip("*/"))):
                    validate_filter_inputs(WORKFLOW, trimmed, "custody-harness-smoke", custody_filter(trimmed))
        for entry in ("scripts/update-hop-compare.py", "scripts/seed-kubo-cache.sh", "components.json",
                      "elastos/Cargo.lock", "scripts/release-upstream-input.py", ".cargo/config.toml",
                      "elastos/capsules/localhost-provider/**", "elastos/crates/elastos-guest/**"):
            with self.subTest(removed=entry):
                trimmed = canary.replace(f"      - {entry}\n", "", 1)
                self.assertNotEqual(trimmed, canary)
                with self.assertRaisesRegex(AssertionError, "holder filter misses inputs: .*" + re.escape(entry.rstrip("*/"))):
                    validate_filter_inputs(CANARY, trimmed, "holder", canary_filter(trimmed))
        upstream = upstream_filter(SOURCE)
        validate_filter_inputs(WORKFLOW, SOURCE, "release-upstream-assets", upstream)
        # Following the Python entry point reaches its helper modules, its recipes and the
        # files they package; the step itself reaches the workflow and the shell script.
        for entry in ("scripts/release-upstream-input.py", "scripts/release-upstream-recipes.json",
                      "scripts/browser-upstream-build.py", "scripts/build/licenses/libcap-LICENSE.txt",
                      "scripts/build/crosvm-lifecycle-fds.patch",
                      "scripts/release-host-prerequisites.sh", "scripts/repeat-download.py", ".github/workflows/ci.yml"):
            with self.subTest(removed=entry):
                self.assertIn(entry, upstream)
                with self.assertRaisesRegex(AssertionError, "release-upstream-assets filter misses inputs: .*" + re.escape(entry)):
                    validate_filter_inputs(WORKFLOW, SOURCE, "release-upstream-assets", [p for p in upstream if p != entry])
        # A new script call joins the job's inputs; one level of `*` stays in its folder.
        called = canary.replace("          python3 -I -S scripts/holder-idle-ci.py\n",
                                "          python3 -I -S scripts/holder-idle-ci.py\n          scripts/ci-apt-prerequisites.sh\n", 1)
        self.assertNotEqual(called, canary)
        with self.assertRaisesRegex(AssertionError, "scripts/ci-apt-prerequisites.sh"):
            validate_filter_inputs(CANARY, called, "holder", canary_filter(called))
        self.assertTrue(glob_regex("capsules/chain-provider/**").match("capsules/chain-provider/src/main.rs"))
        self.assertFalse(glob_regex("elastos/crates/elastos-protected-content-*/**").match("elastos/crates/x/elastos-protected-content-a/b"))

    def test_only_pr_runs_share_a_cancellable_concurrency_group(self):
        # A burst of pushes to the integration branch shares one group and does not
        # cancel a run that has started, so the header must not say every merge.
        self.assertNotIn("runs for every merge onto this branch", SOURCE)
        self.assertIn(
            "the macOS proof runs for that started merge and for the newest merge still queued on this branch",
            SOURCE,
        )
        concurrency = SOURCE.split("\nconcurrency:\n", 1)[1].split("\nenv:\n", 1)[0]
        group = field(concurrency, "group")
        for event, ref, _, _, _ in CASES:
            groups = []
            for run_id in ("101", "102", "103"):
                context = event_context(event, ref, **{"github.workflow": "CI", "github.run_id": run_id})
                groups.append(re.sub(r"\$\{\{\s*(.*?)\s*\}\}", lambda match: str(evaluate(match[1], context)), group))
                self.assertEqual(evaluate(field(concurrency, "cancel-in-progress"), context), event == "pull_request")
            shared = event == "pull_request" or (event, ref) == ("push", "refs/heads/spike/agent-host")
            self.assertEqual(len(set(groups)), 1 if shared else 3)
        # Pushes to the integration branch share one group that never cancels a started run: a burst of merges
        # queues the newest commit only, and a running post-merge macOS job finishes.
        for event, ref, shared in (("push", "refs/heads/spike/agent-host", True),
                                   ("push", "refs/heads/develop", False),
                                   ("schedule", "refs/heads/spike/agent-host", False)):
            groups = []
            for run_id in ("101", "102", "103"):
                context = event_context(event, ref, **{"github.workflow": "CI", "github.run_id": run_id})
                groups.append(re.sub(r"\$\{\{\s*(.*?)\s*\}\}", lambda match: str(evaluate(match[1], context)), group))
                self.assertFalse(evaluate(field(concurrency, "cancel-in-progress"), context))
            self.assertEqual(len(set(groups)), 1 if shared else 3, (event, ref))

    def test_linux_builds_and_runs_the_runtime_that_loads_connection_modules(self):
        paths = jobs(WORKFLOW.with_name("v3-installed-paths.yml").read_text())
        for job in ("v3-programs", "v3-installed-paths"):
            with self.subTest(job=job):
                setup = paths[job].split("    steps:", 1)[0]
                self.assertEqual((field(setup, "V3_BUILD"), field(setup, "V3_RUNTIME")), ("shipped", "glibc"))
                for arch in ("amd64", "arm64"):
                    self.assertIn(f"- arch: {arch}", setup)
        self.assertNotIn("V3_RUNTIME", paths["v3-updates-macos"])

    def test_mac_runs_the_installed_update_from_2_0_2(self):
        paths = jobs(WORKFLOW.with_name("v3-installed-paths.yml").read_text())
        job = paths["v3-updates-macos"]
        self.assertEqual((field(job, "runs-on"), field(job, "V3_BUILD"), field(job, "V3_START")),
                         ("macos-15", "shipped", "home"))
        self.assertIn("aarch64-apple-darwin", job)
        self.assertIn("run: *install-path-browser", job)
        self.assertIn("playwright install chromium", paths["v3-installed-paths"].split("run: &install-path-browser |")[1])
        self.assertIn("scripts/v3-installed-binary-acceptance.sh --path 10 --path 9 --path 23 --path 2 --require-all", job)
        self.assertNotIn("continue-on-error", job)
        # Four machines build, and this one takes the file of each by its own word.
        maker, shares = paths["v3-programs-macos"], ("runtime", "helpers", "earlier", "later")
        self.assertEqual((field(job, "needs"), field(maker, "runs-on"), field(maker, "V3_BUILD"), field(maker, "share"), field(maker, "fail-fast")),
                         ("v3-programs-macos", "macos-15", "shipped", f"[{', '.join(shares)}]", "false"))
        self.assertNotRegex(maker, r"continue-on-error|CARGO_PROFILE|\|\| true")
        self.assertIn('--build-only --hand-on "$RUNNER_TEMP/v3-programs/$SHARE.tar" --share "$SHARE"\n', maker)
        self.assertEqual([field(step, "if") for step in steps("v3-programs-macos", paths) if "rustup toolchain install 1.91.0" in step],
                         ["matrix.share == 'earlier'"])
        for share in shares:
            self.assertEqual(field(maker, f"sha256-{share}"), f"${{{{ steps.build.outputs.sha256-{share} }}}}")
            self.assertEqual(field(job, f"{share.upper()}_SHA256"), f"${{{{ needs.v3-programs-macos.outputs.sha256-{share} }}}}")
            self.assertIn(f'--handed "$RUNNER_TEMP/v3-programs/{share}.tar" "${share.upper()}_SHA256"', job)
            self.assertIn(f"          name: v3-programs-macos-{share}\n", job)
        with self.subTest(resource="time"):
            self.assertGreaterEqual(int(field(job.split("    steps:", 1)[0], "timeout-minutes")), 180)
        with self.subTest(resource="disk"):
            mac = steps("v3-updates-macos", paths)
            build, = [step for step in mac if "scripts/v3-installed-binary-acceptance.sh" in step]
            self.assertIn("python3 scripts/update-hop-compare.py prepare-ci-disk",
                          [run_script(step).strip() for step in mac[:mac.index(build)] if "        run:" in step])
        stable = WORKFLOW.parents[2] / "scripts/update-hop-stable-release.json"
        self.assertEqual(json.loads(stable.read_text())["version"], "2.0.2")

    def test_the_installed_paths_get_a_browser_only_with_its_libraries(self):
        source = (WORKFLOW.parent / "v3-installed-paths.yml").read_text()
        libraries = source.split("- name: install Playwright system libraries\n", 1)[1].split("\n      - ", 1)[0]
        browser = source.split("- name: install the browser of the paths that click through a page\n", 1)[1].split("\n      - ", 1)[0]
        self.assertIn("        id: playwright-libraries\n", libraries)
        # Both may fail without failing the job. "conclusion" would say success all the same; "outcome" tells the truth.
        self.assertIn("        continue-on-error: true\n", libraries)
        self.assertIn("        if: steps.playwright-libraries.outcome == 'success'\n", browser)

    def test_a_part_of_the_installed_paths_is_red_when_a_check_fails_or_has_no_result(self):
        source = WORKFLOW.with_name("v3-installed-paths.yml").read_text()
        *_, upload, last = steps("v3-installed-paths", jobs(source))
        # After the table is safe, in every part, and nothing passes over it.
        self.assertIn("actions/upload-artifact@", upload)
        self.assertNotRegex(last, r"(?m)^        (if|continue-on-error):")
        kinds = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/v3-acceptance/run.py"))["OUTSIDE"]
        self.assertLess({"kvm", "builder", "engine"}, set(kinds))

        def row(check, state, ran=True, **more):
            return {"check": check, "state": state, "ran": ran, "reason": "why", **more}
        good = [row("CORE-2", "PASS"), row("APP-1", "NOT CONNECTED"), row("UPG-1", "NO RESULT", ran=False)]
        never = [row("CORE-1", "NO RESULT", outside=["kvm"]), row("KIT-1", "NO RESULT", outside=["builder"])]
        arm, intel = "Linux-aarch64", "Linux-x86_64"
        # A journey with a step that is not offered yet is no fault. One that people have today and that went away is.
        journeys = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/v3-acceptance/run.py"))["JOURNEYS"]
        steps_of = journeys["E2E-4"]
        known = {step: "NOT CONNECTED" if why else "PASS" for step, why in steps_of.items()}
        gone = next(step for step, why in steps_of.items() if not why)
        friend = dict.fromkeys(journeys["E2E-3"], "PASS")
        workers = next(step for step in friend if "worker" in step)
        friend[workers] = "NOT CONNECTED"
        offered = "NOT CONNECTED" if "NOT CONNECTED" in known.values() else "PASS"
        for platform, rows, red, said in (
                (arm, good + [row("E2E-4", offered, steps=known)], False, "Nothing is open here."),
                (arm, good + [row("E2E-4", "NOT CONNECTED", steps=dict(known, **{gone: "NOT CONNECTED"}))], True,
                 f"E2E-4 lost a step: {gone}"),
                (arm, good + [row("E2E-3", "NOT CONNECTED", steps=friend)], True, f"E2E-3 lost a step: {workers}"),
                (arm, good, False, "Nothing is open here."), (intel, good, False, "Nothing is open here."),
                (arm, good + never, False, "Not possible on this machine: CORE-1, KIT-1"),
                # Browser's image is made in the lab, and no machine of GitHub has it. What Home does wrong there stays red.
                *((machine, good + [row("BROWSER-2", "NO RESULT", outside=["engine"])], False, "Not possible on this machine: BROWSER-2")
                  for machine in (arm, intel)),
                (arm, good + [row("BROWSER-2", "NO RESULT", outside=["tool"])], True, "BROWSER-2 NO RESULT: why"),
                (intel, good + [row("BROWSER-2", "FAIL", outside=["engine"])], True, "BROWSER-2 FAIL: why"),
                # An Intel machine has KVM and fetches the builder.
                (intel, good + never, True, "CORE-1 NO RESULT: why\nKIT-1 NO RESULT: why"),
                (arm, good + [row("E2E-1", "FAIL")], True, "E2E-1 FAIL: why"),
                (arm, good + [row("CORE-1", "FAIL", outside=["kvm"])], True, "CORE-1 FAIL: why"),
                (arm, good + [row("SEC-CON-2", "NO RESULT")], True, "SEC-CON-2 NO RESULT: why"),
                (arm, good + [row("WEB-1", "NO RESULT", outside=["service"])], True, "WEB-1 NO RESULT: why"),
                (arm, good + [row("CC-2", "NO RESULT", outside=["builder", "tool"])], True, "CC-2 NO RESULT: why"),
                (arm, [row("CORE-2", "PASS", ran=False)], True, "No check was tried.")):
            with self.subTest(platform=platform, said=said), tempfile.TemporaryDirectory() as directory:
                table = Path(directory) / "v3-acceptance/v3-acceptance.json"
                table.parent.mkdir()
                table.write_text(json.dumps({"platform": platform, "rows": rows}))
                done = subprocess.run(["bash", "-e", "-c", run_script(last)], env={**os.environ, "RUNNER_TEMP": directory},
                                      capture_output=True, text=True, timeout=30)
                self.assertEqual(done.returncode != 0, red, done.stdout + done.stderr)
                self.assertIn(said, done.stderr if red else done.stdout)

    def test_the_limits_are_measured_on_every_system_and_on_a_home_server(self):
        source = WORKFLOW.with_name("performance.yml").read_text()
        job = jobs(source)["performance"]
        self.assertEqual((field(job, "V3_START"), field(job, "V3_BUILD")), ("home", "shipped"))
        rows = [dict(re.findall(r"(\w+): (\S+)", row))
                for row in job.split("        include:\n", 1)[1].split("    runs-on:", 1)[0].split("          - ")[1:]]
        platforms = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/release-platform-input.py"))["PLATFORMS"].values()
        self.assertEqual({row["target"] for row in rows}, {target for _, target, _ in platforms} - {"aarch64-apple-darwin"})
        self.assertEqual([row["result"] for row in rows if row["home_server"] == "'1'"], ["performance-home-server"])
        # Every change that reaches the branch has a run of its own, which no later one stops.
        self.assertIn("  push:\n    branches: [spike/agent-host, develop, main]\n  schedule:\n", source)
        self.assertIn("  group: performance-${{ github.event_name == 'pull_request' && github.ref || github.run_id }}\n"
                      "  cancel-in-progress: ${{ github.event_name == 'pull_request' }}\n", source)
        # Every night, whole, with its receipt kept; the gate's own exit code is the verdict.
        self.assertIn("    - cron:", source)
        self.assertEqual((field(job, "fail-fast"), field(job, "runs-on")), ("false", "${{ matrix.os }}"))
        self.assertNotIn("continue-on-error", job)
        measure, = [step for step in steps("performance", jobs(source)) if "--perf" in step]
        self.assertIn("|| status=$?", measure)
        self.assertTrue(measure.rstrip().endswith('exit "$status"'))
        # The gate names two processors for a home server, and a stock Ubuntu does not let a user do that.
        share, = [step for step in steps("performance", jobs(source)) if "enable-linger" in step]
        self.assertLess(share.index("Delegate=cpu cpuset memory pids"), share.index("daemon-reload"))
        self.assertLess(share.index("daemon-reload"), share.index("enable-linger"))
        self.assertIn('restart "user@$(id -u).service"', share)
        # The file for a real home server comes from the ARM machine, after its own reading.
        order = steps("performance", jobs(source))
        made, = [place for place, step in enumerate(order) if "home-server-check.py pack" in step]
        self.assertLess(order.index(measure), made)
        self.assertEqual(field(order[made], "if"), field(order[made + 1], "if"))
        self.assertIn("matrix.result == 'performance-arm64'", field(order[made], "if"))
        # The step as a runner starts it, with a gate that holds and one that lost a limit.
        script = textwrap.dedent(measure.split("        run: |\n", 1)[1]).replace("${{ matrix.result }}", "performance-mac")
        self.assertNotIn("${{", script)
        # The Mac measures in a job of its own, with the programs that two others built, and judges alike.
        mac, maker = (jobs(source)[name] for name in ("performance-mac", "performance-mac-programs"))
        self.assertEqual((field(mac, "V3_START"), field(mac, "V3_BUILD"), field(maker, "V3_BUILD")), ("home", "shipped", "shipped"))
        self.assertEqual((field(mac, "needs"), field(mac, "runs-on"), field(maker, "runs-on")), ("performance-mac-programs", "macos-15", "macos-15"))
        for block in (mac, maker):
            self.assertIn("          targets: wasm32-unknown-unknown,aarch64-apple-darwin\n", block)
            self.assertIn("          ref: ${{ github.event.pull_request.head.sha || github.sha }}\n", block)
            self.assertNotRegex(block, r"continue-on-error|CARGO_PROFILE|\|\| true")
            self.assertEqual(field(block, "timeout-minutes"), field(job, "timeout-minutes"))
        on_mac, = [step for step in steps("performance-mac", jobs(source)) if "--perf" in step]
        handed = "".join(f' --handed "$RUNNER_TEMP/programs/{share}.tar" "${share.upper()}_SHA256"' for share in ("runtime", "helpers"))
        self.assertEqual(re.sub(r"\s*\\\n\s*", " ", textwrap.dedent(on_mac.split("        run: |\n", 1)[1])).replace(handed, ""), script)
        build, = [step for step in steps("performance-mac-programs", jobs(source)) if "--hand-on" in step]
        self.assertIn('--perf --build-only --hand-on "$RUNNER_TEMP/programs/$SHARE.tar" --share "$SHARE"\n', build)
        self.assertIn('echo "sha256-$SHARE=$(shasum -a 256 "$RUNNER_TEMP/programs/$SHARE.tar" ', build)
        self.assertIn("        share: [runtime, helpers]\n", maker)
        send = steps("performance-mac-programs", jobs(source))[-1]
        self.assertIn("          name: performance-mac-${{ matrix.share }}\n", send)
        for share in ("runtime", "helpers"):
            self.assertEqual(field(maker, f"sha256-{share}"), f"${{{{ steps.build.outputs.sha256-{share} }}}}")
            self.assertEqual(field(on_mac, f"{share.upper()}_SHA256"), f"${{{{ needs.performance-mac-programs.outputs.sha256-{share} }}}}")
            self.assertEqual(mac.count(f"          name: performance-mac-{share}\n"), 1)
        for verdict in (0, 1):
            with tempfile.TemporaryDirectory() as folder:
                gate, summary = Path(folder, "scripts/v3-installed-binary-acceptance.sh"), Path(folder, "summary")
                gate.parent.mkdir()
                gate.write_text(f"#!/bin/sh\necho built\necho 'round 1: idle'\necho verdict >&2\nexit {verdict}\n")
                gate.chmod(0o755)
                Path(folder, "step.sh").write_text(script)
                ended = subprocess.run(["bash", "-e", "step.sh"], cwd=folder, capture_output=True, text=True,
                                       env={"PATH": os.environ["PATH"], "RUNNER_TEMP": folder, "GITHUB_STEP_SUMMARY": str(summary)})
                self.assertEqual((ended.returncode, ended.stderr), (verdict, ""))
                self.assertEqual(summary.read_text(), "### performance-mac\n```\nround 1: idle\nverdict\n```\n")
        def packages(block, name):
            return re.search(rf"(?m)^ *{name}: >-\n((?: +[^\n]*\n)+?)(?=\n| *run:)", block)[1].split()
        libraries, = [step for step in steps("performance", jobs(source)) if "install Playwright system libraries" in step]
        self.assertEqual(packages(libraries, "CI_APT_PACKAGES"), packages(SOURCE, "CI_PLAYWRIGHT_APT_PACKAGES"))

    def test_a_run_of_the_installed_paths_on_the_branch_always_finishes(self):
        source = WORKFLOW.with_name("v3-installed-paths.yml").read_text()
        job = jobs(source)["v3-installed-paths"]
        self.assertEqual((field(job, "V3_START"), field(job, "V3_BUILD")), ("home", "shipped"))
        # Both Linux systems get the same steps, each on a machine of its own kind with the target its release has. One job
        # builds the programs, once, and the others try the parts of the paths with them.
        platforms = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/release-platform-input.py"))["PLATFORMS"].values()
        maker = jobs(source)["v3-programs"]

        def rows(block):
            return [dict(re.findall(r"(\w+): (\S+)", row))
                    for row in block.split("        include:\n", 1)[1].split("    runs-on:", 1)[0].split("          - ")[1:]]
        self.assertEqual(rows(maker), [
            {"arch": arch, "os": "ubuntu-24.04" + machine, "target": target, "made": made}
            for machine, arch in (("", "amd64"), ("-arm", "arm64")) for name, target, _ in platforms if name == "linux-" + arch
            for made in ("programs", "earlier", "later")])
        self.assertEqual(rows(job), [
            {"arch": arch, "result": "v3-installed-paths" + suffix, "os": "ubuntu-24.04" + machine}
            for suffix, machine, arch in (("", "", "amd64"), ("-arm64", "-arm", "arm64"))])
        for block in (maker, job):
            self.assertEqual((field(block, "fail-fast"), field(block, "runs-on"), field(block, "V3_BUILD")),
                             ("false", "${{ matrix.os }}", "shipped"))
            self.assertLessEqual(int(field(block, "timeout-minutes")), 120)
        # Every part has a job and a result of its own, for each system.
        parts = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/v3-acceptance/run.py"))["PARTS"]
        self.assertEqual((field(job, "arch"), field(job, "part")), ("[amd64, arm64]", str(list(parts))))
        own = "${{ matrix.result }}-part-${{ matrix.part }}"
        self.assertEqual(field(job, "name"), own)
        upload, = [step for step in steps("v3-installed-paths", jobs(source)) if "actions/upload-artifact@" in step]

        def given(step):  # below "with:", where "name" is the artifact's
            return step.split("        with:\n", 1)[1]
        self.assertEqual((field(upload, "if"), field(given(upload), "name")), ("always()", own))
        # Nothing but the file of the build job is tried, and that job says itself, not in the file, what its SHA-256 is.
        building = steps("v3-programs", jobs(source))
        build, = [step for step in building if "--hand-on" in step]
        send, = [step for step in building if "actions/upload-artifact@" in step]
        fetch, = [step for step in steps("v3-installed-paths", jobs(source)) if "v3-programs-${{ matrix.arch }}" in step]
        more = [next(step for step in steps("v3-installed-paths", jobs(source)) if f"v3-{made}-${{{{ matrix.arch }}}}" in step)
                for made in ("earlier", "later")]
        attempt, = [step for step in steps("v3-installed-paths", jobs(source)) if "v3-installed-binary-acceptance.sh --out" in step]
        self.assertEqual([field(given(step), "name") for step in (send, fetch, *more)],
                         [f"v3-{made}-${{{{ matrix.arch }}}}" for made in ("${{ matrix.made }}", "programs", "earlier", "later")])
        self.assertEqual(field(send, "path"), "${{ runner.temp }}/v3-programs/${{ matrix.made }}.tar")
        for step in (fetch, *more):
            self.assertEqual(field(step, "path"), "${{ runner.temp }}/v3-programs")
        # Without the other releases path 10 alone has no result, as when they could not be built.
        self.assertEqual([field(step, "continue-on-error") for step in more], ["true", "true"])
        self.assertNotIn("continue-on-error", build + send + fetch + attempt)
        for made in ("programs", "earlier", "later"):
            self.assertEqual(field(attempt, f"{made.upper()}_SHA256"),
                             f"${{{{ needs.v3-programs.outputs[format('sha256-{made}-{{0}}', matrix.arch)] }}}}")
        self.assertEqual(field(attempt, "PART"), "${{ matrix.part }}")
        self.assertIn('--part "$PART" --handed "$RUNNER_TEMP/v3-programs/programs.tar" "$PROGRAMS_SHA256"',
                      " ".join(run_script(attempt).replace("\\\n", " ").split()))
        for name in (f"sha256-{made}-{arch}" for made in ("programs", "earlier", "later") for arch in ("amd64", "arm64")):
            self.assertEqual(field(maker, name), f"${{{{ steps.build.outputs.{name} }}}}")
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            (folder / "scripts").mkdir()
            script = folder / "scripts/v3-installed-binary-acceptance.sh"
            script.write_text('#!/bin/sh\necho "$*" >> "$ASKED"\n[ "$1 $2" = "--build-only --hand-on" ] || exit 0\n'
                              'mkdir -p "$(dirname "$3")"\nprintf x > "$3"\n')
            script.chmod(0o755)
            (folder / "sha256sum").write_text("#!/bin/sh\nexec shasum -a 256 \"$@\"\n")
            (folder / "sha256sum").chmod(0o755)
            sha256, place, asked = hashlib.sha256(b"x").hexdigest(), f"{directory}/v3-programs", folder / "asked"
            env = {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}", "RUNNER_TEMP": directory, "ASKED": str(asked),
                   "GITHUB_OUTPUT": str(folder / "output")}

            def runs(step, **more):
                asked.write_text("")
                subprocess.run(["bash", "-e", "-c", run_script(step)], cwd=folder, check=True, timeout=30, env={**env, **more})
                return asked.read_text()
            tried = f"--out {directory}/v3-acceptance --part 3 --handed {place}/programs.tar one"
            there = {"programs": "", "earlier": f" --handed {place}/earlier.tar two", "later": f" --handed {place}/earlier.tar two --handed {place}/later.tar three"}
            for made, share in (("programs", "--share runtime --share helpers"), ("earlier", "--share earlier"), ("later", "--share later")):
                self.assertEqual(runs(build, ARCH="arm64", MADE=made), f"--build-only --hand-on {place}/{made}.tar {share}\n")
                # A part takes the files of the other releases that are there.
                self.assertEqual(runs(attempt, PART="3", PROGRAMS_SHA256="one", EARLIER_SHA256="two", LATER_SHA256="three"), tried + there[made] + "\n")
            self.assertEqual((folder / "output").read_text(),
                             "".join(f"sha256-{made}-arm64={sha256}\n" for made in there))
        self.assertIn("          targets: wasm32-unknown-unknown,${{ matrix.target }}\n", maker)
        self.assertIn("          targets: wasm32-unknown-unknown\n", job)
        only_one = [step for step in steps("v3-installed-paths", jobs(source)) if "matrix.arch ==" in step]
        self.assertEqual([field(step, "if") for step in only_one], ["matrix.arch == 'amd64'"])
        self.assertIn("docker pull --platform=linux/amd64", only_one[0])
        self.assertNotIn("CARGO_PROFILE", maker + job)  # a release has no profile of its own
        # The browser of the paths, with ci.yml's pins, before the paths run. A browser that does not install costs
        # its own rows, never the table.
        def packages(block, name):
            return re.search(rf"(?m)^ *{name}: >-\n((?: +[^\n]*\n)+?)(?=\n| *run:)", block)[1].split()
        libraries, = [step for step in steps("v3-installed-paths", jobs(source)) if "install Playwright system libraries" in step]
        self.assertEqual(packages(libraries, "CI_APT_PACKAGES"), packages(SOURCE, "CI_PLAYWRIGHT_APT_PACKAGES"))
        browser, = [step for step in steps("v3-installed-paths", jobs(source)) if "playwright install chromium" in step]
        for step in (libraries, browser):
            self.assertEqual(field(step, "continue-on-error"), "true")
        engine = "elastos/tools/browser-playwright-engine"
        for line in (f"python3 -I scripts/repeat-download.py npm ci --ignore-scripts --prefix {engine}",
                     f"npx --prefix {engine} playwright install chromium"):
            self.assertIn(f"          {line}\n", browser)
            self.assertIn(line, SOURCE)
        self.assertIn(f'"ELASTOS_PLAYWRIGHT_MODULE=$GITHUB_WORKSPACE/{engine}/node_modules/playwright/index.mjs"', browser)
        self.assertEqual(json.loads((WORKFLOW.parents[2] / engine / "package.json").read_text())["dependencies"]["playwright"], "1.59.1")
        self.assertLess(job.index("ELASTOS_PLAYWRIGHT_MODULE="), job.index("scripts/v3-installed-binary-acceptance.sh"))
        self.assertEqual(re.findall(r"node-version: '(\d+)'", job), ["24", "26"])
        concurrency = source.split("\nconcurrency:\n", 1)[1].split("\njobs:\n", 1)[0]
        for event, ref in (("pull_request", "refs/pull/9/merge"), ("push", "refs/heads/spike/agent-host"),
                           ("schedule", "refs/heads/spike/agent-host"), ("workflow_dispatch", "refs/heads/spike/agent-host")):
            groups = set()
            for run_id in ("101", "102", "103"):
                context = event_context(event, ref, **{"github.run_id": run_id})
                groups.add(re.sub(r"\$\{\{\s*(.*?)\s*\}\}", lambda match: str(evaluate(match[1], context)),
                                  field(concurrency, "group")))
                self.assertIs(evaluate(field(concurrency, "cancel-in-progress"), context), event == "pull_request")
            # One shared group would also drop a run that still waits, not only one that has started.
            self.assertEqual(len(groups), 1 if event == "pull_request" else 3, event)

    def test_jetson_package_exists_before_verification_on_every_event(self):
        validate_jetson_package_lifecycle(SOURCE)
        guard = "name: build and package release binaries\n        if: matrix.os == 'ubuntu-22.04-arm'"
        self.assertIn(guard, JOBS["source-home-linux"])
        regressed = SOURCE.replace(guard, "name: build and package release binaries\n        if: github.event_name != 'pull_request'", 1)
        with self.assertRaisesRegex(AssertionError, "lacks its package on pull_request ubuntu-22.04-arm"):
            validate_jetson_package_lifecycle(regressed)
        omitted = SOURCE.replace("scripts/package-release-binaries.sh", "echo package omitted", 1)
        with self.assertRaisesRegex(AssertionError, "requires the package producer"):
            validate_jetson_package_lifecycle(omitted)
        unlocked = SOURCE.replace("cargo build --locked --manifest-path elastos/Cargo.toml --workspace",
                                  "cargo build --manifest-path elastos/Cargo.toml --workspace", 1)
        with self.assertRaisesRegex(AssertionError, "require --locked"):
            validate_jetson_package_lifecycle(unlocked)

    def test_audit_exception_review_dates_are_current(self):
        policy = (WORKFLOW.parents[2] / "elastos/.cargo/audit.toml").read_text()
        validate_audit_review_dates(policy, date.today())

    def test_audit_review_dates_check_every_deadline_and_allow_the_due_day(self):
        today = date(2026, 11, 23)
        validate_audit_review_dates("# re-review by 2026-11-23 at the latest.", today)
        validate_audit_review_dates("# Re-review by 2026-12-23.", today)
        with self.assertRaisesRegex(AssertionError, "2026-11-22 has passed"):
            validate_audit_review_dates(
                "# re-review by 2026-12-23\n# re-review by 2026-11-22", today)
        for invalid in ("2026-02-30", "2026-11", "20261123"):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(AssertionError, "invalid audit"):
                validate_audit_review_dates(f"# re-review by {invalid}", today)

    def test_every_tracked_lockfile_is_audited_on_every_event(self):
        validate_dependency_audit(SOURCE)
        audit = "name: audit every Cargo.lock\n        working-directory: elastos\n"
        for old, new, message in (
                ("cargo-audit:\n    name: cargo-audit\n",
                 "cargo-audit:\n    name: cargo-audit\n    if: github.event_name == 'pull_request'\n", "every event"),
                (audit, audit + "        continue-on-error: true\n", "every event"),
                (audit, "name: audit every Cargo.lock\n        working-directory: .\n", "reviewed exceptions"),
                ('--file "../$lock"', '--ignore RUSTSEC-0000-0000 --file "../$lock"', "reviewed exceptions"),
                ("| sha256sum -c -", "| cat", "pinned digest"),
                (' || failed=1', '', "every tracked Cargo.lock"),
                ('exit "$failed"', 'exit 0', "result ignores Cargo.lock"),
                ('audit --db "$db" --file', 'audit --db "$db" --no-fetch --file', "online yanked")):
            with self.subTest(new=new):
                self.assertIn(old, SOURCE)
                with self.assertRaisesRegex(AssertionError, message):
                    validate_dependency_audit(SOURCE.replace(old, new, 1))

    def test_only_the_arm_compatibility_gate_packages_and_nothing_publishes_binaries(self):
        # Signed releases over Carrier are the only distribution; CI uploads no release packages.
        self.assertNotRegex(SOURCE, r"action-gh-release|elastos-runtime-\*|contents: write")
        for job, runner in (("source-home-linux", "ubuntu-24.04"),
                            ("source-home-linux-arm64", "ubuntu-22.04-arm"),
                            ("source-home-macos", "macos-15")):
            packages = [step for step in steps(job) if step.startswith("name: build and package release binaries\n")]
            for event, ref, ref_type, override, _ in CASES:
                context = event_context(event, ref, ref_type, override, **{"matrix.os": runner})
                with self.subTest(job=job, event=event, ref=ref, override=override):
                    self.assertEqual(any(evaluate(field(step, "if"), context) for step in packages),
                                     job == "source-home-linux-arm64")

    def test_linux_steps_alias_is_exact_and_rejects_other_bindings(self):
        self.assertEqual(steps("source-home-linux-arm64"), steps("source-home-linux"))
        for old, new in (("steps: *source_home_linux_steps", "steps: *unknown_steps"),
                         ("steps: &source_home_linux_steps", "steps: &unknown_steps")):
            with self.subTest(new=new), self.assertRaises(AssertionError):
                steps("source-home-linux-arm64", jobs(SOURCE.replace(old, new, 1)))

    def test_pull_requests_never_save_shared_caches(self):
        validate_pull_requests_restore_only(SOURCE)
        writer = "save-if: ${{ " + TRUSTED_WRITER + " }}"
        mutations = {
            "pull requests join the writers": SOURCE.replace(
                "save-if: ${{ ", "save-if: ${{ github.event_name == 'pull_request' || ", 1),
            "a Rust cache saves on PRs": SOURCE.replace(writer, "save-if: true", 1),
            "a save reads env, which a PR step can set": SOURCE.replace(
                writer, "save-if: ${{ env.CI_SAVE_CACHE == 'true' }}", 1),
            "an engine save drops the writer guard": SOURCE.replace(
                f"if: ({TRUSTED_WRITER}) && steps.engine-cache", "if: steps.engine-cache", 1),
        }
        for name, changed in mutations.items():
            self.assertNotEqual(changed, SOURCE, name)
            with self.subTest(mutation=name), self.assertRaisesRegex(AssertionError, "a pull_request run"):
                validate_pull_requests_restore_only(changed)
        journey_guards = {
            "source-home-linux": "${{ (" + NIGHTLY_WRITER + ") && github.job == 'update-hop-linux' }}",
            "source-home-linux-arm64": "${{ (" + NIGHTLY_WRITER + ") && github.job == 'update-hop-linux' }}",
            **dict.fromkeys(ELASTOS_SUITE_JOBS, "${{ (" + TRUSTED_WRITER + ") && github.job == 'test-elastos' }}"),
            "update-hop-linux": "${{ " + NIGHTLY_WRITER + " }}",
            "update-hop-linux-arm64": "${{ " + NIGHTLY_WRITER + " }}",
        }
        for job in JOBS:
            for step in steps(job):
                if "Swatinem/rust-cache@" in step:
                    self.assertEqual(field(step, "save-if"),
                                     journey_guards.get(job, "${{ " + TRUSTED_WRITER + " }}"),
                                     f"rust-cache in {job} must use its pinned writer guard")
                if "actions/cache@" in step:
                    self.fail(f"{job} uses actions/cache, which also saves from PR runs")

    def test_every_action_is_pinned_to_one_commit_with_its_version(self):
        validate_action_pins(SOURCE, CACHE_ACTION.read_text())

    def test_action_pins_reject_unknown_local_and_mutable_nested_actions(self):
        action = CACHE_ACTION.read_text()
        with self.assertRaisesRegex(AssertionError, "unrecognized local action"):
            validate_action_pins(SOURCE.replace(LOCAL_CACHE_ACTION, "./.github/actions/unknown"), action)
        nested = action + "    - uses: actions/github-script@v7\n"
        with self.assertRaisesRegex(AssertionError, "mutable action"):
            validate_action_pins(SOURCE, nested)

    def test_source_home_cache_action_follows_actual_event_policy(self):
        action = CACHE_ACTION.read_text()
        expected_jobs = SOURCE_HOME_CACHE_JOBS
        self.assertEqual({job for job in JOBS if any(f"uses: {LOCAL_CACHE_ACTION}" in step
                                                   for step in steps(job))},
                         COMPILE_CACHE_JOBS)
        for job in expected_jobs:
            environment = JOBS[job].split("    steps:", 1)[0]
            # The shared action owns every sccache setting.
            self.assertNotIn("SCCACHE_", environment)
            setup, = [step for step in steps(job) if f"uses: {LOCAL_CACHE_ACTION}" in step]
            job_source = "\n".join(steps(job))
            self.assertNotIn("SCCACHE_", job_source.split(setup, 1)[0])
            self.assertLess(job_source.index("uses: dtolnay/rust-toolchain@"), job_source.index(setup))
            self.assertLess(job_source.index(setup), job_source.index("scripts/setup-source-home.sh"))
            statistics, = [step for step in steps(job) if step.startswith("name: Rust compile cache statistics\n")]
            self.assertEqual(field(statistics, "if"), "always() && env.RUSTC_WRAPPER == 'sccache'")
            self.assertIn("sccache --show-stats", statistics)
            self.assertIn("sccache --show-stats --stats-format=json", statistics)
        for event, ref, ref_type, override, cached in CASES:
            context = event_context(event, ref, ref_type, override)
            context["env.CI_USE_CACHE"] = str(evaluate(field(SOURCE, "CI_USE_CACHE"), context)).lower()
            for job in expected_jobs:
                setup, = [step for step in steps(job) if f"uses: {LOCAL_CACHE_ACTION}" in step]
                self.assertEqual(evaluate(field(setup, "if"), context), cached, job)
        _, exported, _ = run_compile_cache_fixture(action)
        self.assertEqual(exported["RUSTC_WRAPPER"], "sccache")
        self.assertEqual(exported["CARGO_INCREMENTAL"], "0")

    def test_sccache_platform_pins_and_activation_failures(self):
        action = CACHE_ACTION.read_text()
        releases = (
            (("Linux", "X64"), "x86_64-unknown-linux-musl",
             "45f1447fbe231e3037bde351ef70677dd212216c8d62ae7ca409fecc4d6acc89"),
            (("Linux", "ARM64"), "aarch64-unknown-linux-musl",
             "2b3284d5da3b46a47dc4229e75bb7b88ac4aa99c8d754fb7d2f84997e5a4354a"),
            (("macOS", "ARM64"), "aarch64-apple-darwin",
             "308184519b646f5125289e8515b36f6ca65a13a041923994aebe702348674e8e"),
        )
        for platform, target, checksum in releases:
            with self.subTest(platform=platform):
                _, exported, daemon = run_compile_cache_fixture(
                    action, platform=platform, archive=f"sccache-v0.18.0-{target}", checksum=checksum)
                self.assertIsNotNone(daemon)
                self.assertEqual(exported["RUSTC_WRAPPER"], "sccache")
                for download, server in ((22, 0), (0, 1)):
                    status, failed, attempted = run_compile_cache_fixture(
                        action, download, server, platform=platform)
                    self.assertEqual(status == 0, download == 0)
                    self.assertEqual(attempted is not None, download == 0)
                    self.assertNotIn("RUSTC_WRAPPER", failed)
        status, exported, daemon = run_compile_cache_fixture(action, platform=("Windows", "X64"))
        self.assertNotEqual(status, 0)
        self.assertNotIn("RUSTC_WRAPPER", exported)
        self.assertIsNone(daemon)

    def test_sccache_corrupt_archive_refuses_extraction_and_activation(self):
        source = CACHE_ACTION.read_text()
        script = textwrap.dedent(source.split("      run: |\n", 1)[1].split("    - name:", 1)[0])
        for platform in (("Linux", "X64"), ("Linux", "ARM64"), ("macOS", "ARM64")):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                shims = root / "shims"
                shims.mkdir()
                for name, body in {
                    "curl": '#!/bin/bash\nwhile [ "$1" != -o ]; do shift; done\nprintf corrupt > "$2"\n',
                    "tar": '#!/bin/bash\ntouch "$RUNNER_TEMP/extracted"\n',
                }.items():
                    path = shims / name
                    path.write_text(body)
                    path.chmod(0o700)
                result = subprocess.run(["bash", "-e", "-c", script], capture_output=True, text=True,
                                        timeout=10, env={**os.environ, "PATH": str(shims) + os.pathsep + os.environ["PATH"],
                                                        "RUNNER_OS": platform[0], "RUNNER_ARCH": platform[1], "RUNNER_TEMP": str(root),
                                                        "GITHUB_PATH": str(root / "path"), "GITHUB_ENV": str(root / "env")})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("FAILED", result.stdout)
                self.assertFalse((root / "extracted").exists())
                self.assertFalse((root / "path").exists())
                self.assertFalse((root / "env").exists())

    def test_unguarded_cache_paths_are_rejected(self):
        additions = [
            "      - uses: ./.github/actions/rust-compile-cache\n",
            "      - uses: actions/cache/restore@v4\n",
            "      - uses: actions/cache/save@v4\n",
            "      - uses: actions/setup-node@v4\n        with:\n          cache: npm\n",
            "      - uses: docker/build-push-action@v6\n        with:\n          cache-from: type=gha\n",
            "      - uses: docker/build-push-action@v6\n        with:\n          cache-to: type=gha,mode=max\n",
            "      - run: docker buildx build --cache-from type=gha .\n",
            '      - run: |\n          if [[ "${CI_USE_CACHE}" == "true" ]]; then\n'
            '            echo cached\n          else\n'
            '            docker buildx build --cache-from type=gha .\n          fi\n',
            "      - if: env.CI_USE_CACHE == 'true' || startsWith(github.ref, 'refs/tags/')\n"
            "        uses: actions/cache/restore@v4\n",
        ]
        for addition in additions:
            with self.subTest(step=addition):
                injected = SOURCE.replace("    steps:\n", "    steps:\n" + addition, 1)
                with self.assertRaises(AssertionError):
                    validate_cache_guards(injected)

    def test_only_trusted_default_branch_runs_write_caches(self):
        validate_cache_writers(SOURCE)
        writers = "(github.ref == 'refs/heads/spike/agent-host' || github.ref == 'refs/heads/develop')"
        mutations = {
            "main writes": SOURCE.replace(writers, writers[:-1] + " || github.ref == 'refs/heads/main')", 1),
            "every push writes": SOURCE.replace("github.event_name == 'push' && " + writers, "github.event_name == 'push'", 1),
            "spike/agent-host stops writing": SOURCE.replace("github.ref == 'refs/heads/spike/agent-host' || github.ref == 'refs/heads/develop'",
                                                             "github.ref == 'refs/heads/develop'", 1),
            "a ref prefix writes": SOURCE.replace("github.ref == 'refs/heads/spike/agent-host' ||",
                                                  "startsWith(github.ref, 'refs/heads/spike/agent-host') ||", 1),
            "any nightly writes": SOURCE.replace("(github.event_name == 'schedule' && github.ref == 'refs/heads/spike/agent-host')",
                                                 "github.event_name == 'schedule'", 1),
            "the nightly stops writing": SOURCE.replace(" || (github.event_name == 'schedule' && github.ref == 'refs/heads/spike/agent-host')", "", 1),
            "a Rust cache saves on PRs": SOURCE.replace("save-if: ${{ " + TRUSTED_WRITER + " }}", "save-if: true", 1),
            "a save ignores the writer guard": SOURCE.replace(
                f"if: ({TRUSTED_WRITER}) && steps.kubo-cache", "if: steps.kubo-cache", 1),
            "a save reads env": SOURCE.replace(
                f"if: ({TRUSTED_WRITER}) && steps.kubo-cache", "if: env.CI_SAVE_CACHE == 'true' && steps.kubo-cache", 1),
            "a step output widens a save": SOURCE.replace(
                f"if: ({TRUSTED_WRITER}) && steps.kubo-cache.outputs.cache-hit != 'true'",
                f"if: ({TRUSTED_WRITER}) || steps.kubo-cache.outputs.cache-hit != 'true'", 1),
            "BuildKit restores remote layers": SOURCE.replace(
                "            --load \\\n", "            --cache-from type=gha \\\n            --load \\\n", 1),
            "the Kubo save goes nightly-only": SOURCE.replace(
                f"if: ({TRUSTED_WRITER}) && steps.kubo-cache.outputs.cache-hit != 'true'",
                f"if: {NIGHTLY_WRITER}", 1),
            "an engine apt save goes nightly-only": SOURCE.replace(
                f"if: ({TRUSTED_WRITER}) && steps.apt-prerequisites.outputs.changed == 'true'",
                f"if: {NIGHTLY_WRITER}", 1),
        }
        for name, changed in mutations.items():
            self.assertNotEqual(changed, SOURCE, name)
            with self.subTest(mutation=name), self.assertRaises(AssertionError):
                validate_cache_writers(changed)

    def test_no_action_writes_the_cache_outside_the_guarded_saves(self):
        sources = {path.name: path.read_text() for path in WORKFLOWS} | {"ci.yml": SOURCE}
        self.assertEqual(
            set(sources),
            {"canary-holder-linux.yml", "ci.yml", "engine-llama-amd64.yml", "examples-nightly.yml", "performance.yml",
             "release-package.yml", "v3-installed-paths.yml"},
        )
        validate_no_indirect_cache_writers(sources)
        node = "      - uses: actions/setup-node@49933ea5288caeca8642d1e84afbd3f7d6820020 # v4\n        with:\n"
        save = "      - uses: actions/cache/save@0057852bfaa89a56745cba8c7296529d2fc39830 # v4\n"
        mutations = {
            "setup-node caches npm": ("ci.yml", SOURCE.replace(node, node + "          cache: npm\n", 1)),
            "setup-buildx caches its binary": ("ci.yml", SOURCE.replace("          cache-binary: false\n", "", 1)),
            "an unreviewed action": ("ci.yml", SOURCE.replace(
                node, "      - uses: actions/setup-python@a26af69be951a213d495a4c3e4e4022e16d87065 # v5\n" + node, 1)),
            "setup-node v6, which caches npm without a cache input": ("ci.yml", SOURCE.replace(
                node, node.replace("49933ea5288caeca8642d1e84afbd3f7d6820020 # v4", "249970729cb0ef3589644e2896645e5dc5ba9c38 # v6"), 1)),
            "a cache save in another workflow": ("canary-holder-linux.yml", sources["canary-holder-linux.yml"] + save),
        }
        for name, (path, changed) in mutations.items():
            self.assertNotEqual(changed, sources[path], name)
            with self.subTest(mutation=name), self.assertRaisesRegex(AssertionError, "cache"):
                validate_no_indirect_cache_writers({**sources, path: changed})

    def test_the_nightly_compiles_the_released_runtime_that_the_merge_line_builds(self):
        """The mixed-version shard finds the released Runtime's crates in the compile cache only when the one
        writer of that entry compiled the same tag, with the same script, folders, profile and cache room."""
        nightly = event_context("schedule", "refs/heads/spike/agent-host", "branch", "")
        queue = event_context(*QUEUE)
        warm, = [step for step in steps("update-hop-linux") if step.startswith("name: compile the released Runtime for the merge line\n")]
        shard = {step.splitlines()[0].removeprefix("name: "): step for step in steps("source-home-linux")}
        checkout = shard["check out the released tag beside the candidate"]
        install = shard["install the released Runtime beside the candidate"]
        self.assertTrue(evaluate(field(warm, "if"), nightly))
        self.assertFalse(evaluate(field(warm, "if"), queue), "only the nightly pays for it")
        self.assertEqual(run_script(warm).split("set -euo pipefail\n", 1)[1].splitlines(),
                         [field(checkout, "run"), field(install, "run")])
        mode = "ELASTOS_COLLABORATION_STARTUP_MODE"
        self.assertEqual(field(warm, mode), field(install, mode))
        self.assertNotIn("CI_MIXED_VERSION_TAG", warm + checkout + install)  # both read the workflow's own tag
        # The writer is the only one: a run without the released crates must not take the key first.
        writers = [job for job, guard, rust_cache in save_sites(SOURCE) if rust_cache and job in JOURNEY_CACHE_JOBS
                   and evaluate(guard, {**nightly, "github.job": job})]
        self.assertEqual(writers, ["update-hop-linux", "update-hop-linux-arm64"])
        names = [step.splitlines()[0].removeprefix("name: ") for step in steps("update-hop-linux")]
        self.assertLess(names.index("source-home into isolated HOME"), names.index("compile the released Runtime for the merge line"))
        for step in ("set job build directories", "use CI journey release profile", "install host prerequisites"):
            one, other = ([re.sub(r"(?m)^ *#.*\n", "", s).strip() for s in steps(job) if s.startswith(f"name: {step}\n")][0]
                          for job in ("update-hop-linux", "source-home-linux"))
            self.assertEqual(re.sub(r"(?m)^        id: .*\n", "", one), re.sub(r"(?m)^        id: .*\n", "", other), step)
        self.assertEqual({field(step, "sccache-cache-size") for job in ("update-hop-linux", "source-home-linux")
                          for step in steps(job) if LOCAL_CACHE_ACTION in step}, {"5G"})
        self.assertNotIn("ELASTOS_RELEASE_VERSION", warm)

    def test_rust_cache_keys_bind_every_lockfile_and_the_toolchain(self):
        validate_rust_cache_keys(SOURCE)
        mutations = {
            "a prefix drops the toolchain": SOURCE.replace("prefix-key: ${{ runner.os }}-capsules-bd" + RUST_OBJECTS_KEY,
                                                           "prefix-key: ${{ runner.os }}-capsules-bd", 1),
            **{f"{job} saves its build outputs": SOURCE.replace(JOBS[job], JOBS[job].replace("          cache-targets: false\n", "", 1), 1)
               for job in sorted(UNIT_CACHE_JOBS | {"source-home-macos", "musl-check-linux-arm64"})},
            "the compiler leaves the key": SOURCE.replace(
                "          cache-bin: false\n", "          cache-bin: false\n          add-rust-environment-hash-key: false\n", 1),
            "a journey cache drops the shared key": SOURCE.replace("          shared-key: journey\n", "", 1),
            "another job joins the shared key": SOURCE.replace(
                "prefix-key: ${{ runner.os }}-elastos-bd" + RUST_OBJECTS_KEY,
                "prefix-key: ${{ runner.os }}-elastos-bd" + RUST_OBJECTS_KEY + "\n          shared-key: journey", 1),
        }
        for name, changed in mutations.items():
            self.assertNotEqual(changed, SOURCE, name)
            with self.subTest(mutation=name), self.assertRaises(AssertionError):
                validate_rust_cache_keys(changed)

    def test_restored_inputs_are_verified_before_use(self):
        validate_restores_are_verified(SOURCE)
        kubo = "      - name: verify or download Kubo inputs\n        timeout-minutes: 10\n"
        mutations = {
            "Kubo check removed": SOURCE.replace(
                kubo + '        run: python3 scripts/ci-kubo-cache.py fetch "$KUBO_PLATFORM" "$KUBO_CACHE_DIR"\n', "", 1),
            "Kubo check skipped on a hit": SOURCE.replace(
                kubo, kubo + "        if: steps.kubo-cache.outputs.cache-hit != 'true'\n", 1),
            "engine used before its check": SOURCE.replace(
                "      - name: verify accepted ARM64 engine archive\n",
                "      - name: use engine\n        run: tar -tf \"$RUNNER_TEMP/llama-arm64-bundle\"/*.tar.gz\n"
                "      - name: verify accepted ARM64 engine archive\n", 1),
            "engine archive read before its check": SOURCE.replace(
                "      - name: verify accepted ARM64 engine archive\n"
                "        run: bash scripts/build/build-llama-server-bundle.sh --verify-archive \"$RUNNER_TEMP/llama-arm64-bundle\"\n",
                "      - name: verify accepted ARM64 engine archive\n"
                "        run: |\n"
                "          tar -xOf \"$RUNNER_TEMP/llama-arm64-bundle\"/*.tar.gz >/dev/null\n"
                "          bash scripts/build/build-llama-server-bundle.sh --verify-archive \"$RUNNER_TEMP/llama-arm64-bundle\"\n",
                1),
            "engine archive read on the verifier line": SOURCE.replace(
                "      - name: verify accepted ARM64 engine archive\n"
                "        run: bash scripts/build/build-llama-server-bundle.sh --verify-archive \"$RUNNER_TEMP/llama-arm64-bundle\"\n",
                "      - name: verify accepted ARM64 engine archive\n"
                "        run: tar -xOf \"$RUNNER_TEMP/llama-arm64-bundle\"/*.tar.gz >/dev/null && "
                "bash scripts/build/build-llama-server-bundle.sh --verify-archive \"$RUNNER_TEMP/llama-arm64-bundle\"\n",
                1),
            "unknown restore": SOURCE.replace(
                "      - name: restore the pinned published release\n",
                "      - name: restore browser bundle\n        if: env.CI_USE_CACHE == 'true'\n"
                "        uses: actions/cache/restore@0057852bfaa89a56745cba8c7296529d2fc39830 # v4\n"
                "        with:\n          path: x\n          key: x\n"
                "      - name: restore the pinned published release\n", 1),
            "engine apt check removed": SOURCE.replace(
                "        run: bash scripts/ci-apt-prerequisites.sh\n",
                "        run: true\n", 1),
            "engine apt check skipped": SOURCE.replace(
                "      - name: install engine build tools\n",
                "      - name: install engine build tools\n        if: false\n", 1),
        }
        for name, changed in mutations.items():
            self.assertNotEqual(changed, SOURCE, name)
            with self.subTest(mutation=name), self.assertRaises(AssertionError):
                validate_restores_are_verified(changed)

    def test_only_the_fork_merge_queue_uses_the_studio_runner(self):
        """Evaluate test-elastos runs-on: only this fork's spike/agent-host merge queue gets the Studio runner."""
        runs_on = field(JOBS["test-elastos"], "runs-on")
        self.assertEqual(runs_on, "${{ " + TEST_ELASTOS_RUNS_ON + " }}")
        self.assertEqual(field(JOBS["test-elastos-agents"], "runs-on"), runs_on)
        studio = ["self-hosted", "linux", "arm64", "elastos-mq"]
        fork, upstream = "Elacity/elastos-agent-host-spike", "elastos/elastos-runtime"
        queue = "refs/heads/gh-readonly-queue/spike/agent-host/pr-1-abc"

        def pick(event, repo, ref):
            return evaluate(runs_on, event_context(event, ref, **{"github.repository": repo}))

        self.assertIn("startsWith(github.ref, '" + STUDIO_QUEUE_PREFIX + "')", runs_on)
        self.assertEqual(pick("merge_group", fork, queue), studio)
        for event in ("pull_request", "pull_request_target", "push", "schedule", "workflow_dispatch", "workflow_run"):
            for ref in (queue, "refs/heads/spike/agent-host", "refs/pull/1/merge"):
                self.assertEqual(pick(event, fork, ref), "ubuntu-24.04", (event, ref))
        self.assertEqual(pick("merge_group", upstream, queue), "ubuntu-24.04")
        for ref in STUDIO_REFUSED_QUEUE_REFS:
            self.assertEqual(pick("merge_group", fork, ref), "ubuntu-24.04", ref)
        # The workflow's triggers are exactly these; a new one needs this test changed on purpose.
        triggers = SOURCE.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertEqual(re.findall(r"(?m)^  ([\w-]+):", triggers),
                         ["workflow_dispatch", "push", "schedule", "pull_request", "merge_group"])
        # No other job in any workflow may ask for a self-hosted runner.
        for path in WORKFLOWS:
            for job, text in jobs(path.read_text()).items():
                if path == WORKFLOW and job in ("test-elastos", "test-elastos-agents"):
                    continue
                self.assertNotIn("elastos-mq", text, (path.name, job))
                if path == WORKFLOW and job in STUDIO_MACOS_JOBS:
                    continue
                self.assertNotIn("self-hosted", text, (path.name, job))

    def test_only_the_fork_merge_queue_uses_the_studio_macos_runner(self):
        fork = "Elacity/elastos-agent-host-spike"
        queue = STUDIO_QUEUE_PREFIX + "1-abc"
        studio = ["self-hosted", "macOS", "ARM64", "studio-macos"]
        for job in STUDIO_MACOS_JOBS:
            runs_on = field(JOBS[job], "runs-on")
            for repo in (fork, "elastos/elastos-runtime", "other/elastos-agent-host-spike"):
                for event in ("merge_group", "pull_request", "pull_request_target", "push",
                              "schedule", "workflow_dispatch", "workflow_run"):
                    for ref in (queue, "refs/heads/spike/agent-host", "refs/pull/1/merge",
                                *STUDIO_REFUSED_QUEUE_REFS):
                        with self.subTest(job=job, repo=repo, event=event, ref=ref):
                            context = event_context(event, ref, **{"github.repository": repo})
                            expected = studio if (repo, event, ref) == (fork, "merge_group", queue) else "macos-15"
                            actual = evaluate(runs_on, context) if runs_on.startswith("${{") else runs_on
                            self.assertEqual(actual, expected)

    def test_studio_hook_accepts_only_the_fork_merge_queue(self):
        """Run the committed job-started hook: it admits only this fork's spike/agent-host queue ref."""
        fork, queue = "Elacity/elastos-agent-host-spike", STUDIO_QUEUE_PREFIX + "1-abc"

        def hook(event, repo, ref):
            env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                   "GITHUB_EVENT_NAME": event, "GITHUB_REPOSITORY": repo, "GITHUB_REF": ref}
            return subprocess.run(["bash", str(STUDIO_HOOK)], env=env, capture_output=True, text=True, timeout=30)

        accepted = hook("merge_group", fork, queue)
        self.assertEqual(accepted.returncode, 0, accepted.stdout + accepted.stderr)
        self.assertEqual(accepted.stdout, "")
        refused = [(event, fork, ref)
                   for event in ("pull_request", "pull_request_target", "push", "schedule",
                                 "workflow_dispatch", "workflow_run", "")
                   for ref in (queue, "refs/heads/spike/agent-host", "refs/pull/1/merge")]
        refused += [("merge_group", repo, queue)
                    for repo in ("elastos/elastos-runtime", "Elacity/elastos-agent-host-spike-other",
                                 "other/Elacity/elastos-agent-host-spike", "")]
        refused += [("merge_group", fork, ref) for ref in STUDIO_REFUSED_QUEUE_REFS + ("", "x" + queue)]
        for event, repo, ref in refused:
            with self.subTest(event=event, repo=repo, ref=ref):
                result = hook(event, repo, ref)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("::error::This runner takes only spike/agent-host merge-queue jobs", result.stdout)

    @unittest.skipIf(os.geteuid() == 0, "the shim hands root callers to the real sudo; check it as a normal user")
    def test_studio_sudo_shim_runs_nothing(self):
        """The runner's /usr/local/bin/sudo answers only Playwright's dependency request, and only when every
        package is already installed; it never runs anything it is handed."""
        shim = STUDIO_HOOK.parent / "sudo-shim.sh"
        with tempfile.TemporaryDirectory() as tmp:
            fake = Path(tmp) / "dpkg-query"
            fake.write_text('#!/bin/bash\ncase "${@: -1}" in libnss3|libgtk-3-0) printf "install ok installed";; '
                            '*) exit 1;; esac\n')
            fake.chmod(0o755)
            marker = Path(tmp) / "ran"
            env = {"PATH": tmp + ":" + os.environ.get("PATH", "/usr/bin:/bin")}

            def sudo(*args):
                return subprocess.run(["bash", str(shim), *args], env=env, capture_output=True, text=True, timeout=30)

            apt = "apt-get update && apt-get install -y --no-install-recommends "
            ok = sudo("--", "sh", "-c", apt + "libnss3 libgtk-3-0")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            refused = [("--", "sh", "-c", apt + "libnss3 missing-package"),
                       ("--", "sh", "-c", apt + f"libnss3; touch {marker}"),
                       ("--", "sh", "-c", f"touch {marker}"),
                       ("sh", "-c", apt + "libnss3"),
                       ("--", "sh", "-c", apt + "libnss3", "extra"),
                       ("touch", str(marker)), ("-n", "true"), ("iptables", "-F"), ()]
            for args in refused:
                with self.subTest(args=args):
                    self.assertEqual(sudo(*args).returncode, 1)
            self.assertFalse(marker.exists(), "the sudo shim ran a command it was handed")

    def test_studio_recipe_loop_and_files_agree(self):
        """ci-runner.yaml embeds fence.sh and sudo-shim.sh verbatim, forwards no VM port to the Studio, and
        slot-loop.sh pins the committed hook and shim by SHA-256."""
        here = STUDIO_HOOK.parent
        recipe = (here / "ci-runner.yaml").read_text()

        def indent(text):
            return "".join("    " + line if line.strip() else line for line in text.splitlines(True))

        fence = indent((here / "fence.sh").read_text())
        self.assertIn("  script: |\n" + fence, recipe)
        self.assertTrue(recipe.endswith(fence), "the fence must be the last provision step")
        self.assertIn("<<'SHIM'\n" + indent((here / "sudo-shim.sh").read_text()) + "    SHIM\n", recipe)
        # Exactly these rules, nothing before or after them: no VM port reaches the Studio, no host folder is shared.
        forwards = recipe[recipe.index("\nportForwards:\n") + 1:recipe.index("\nprovision:\n") + 1]
        rule = '- guestIP: "{}"\n  guestPortRange: [1, 65535]\n  proto: any\n  ignore: true\n'
        self.assertEqual(forwards, "portForwards:\n" + rule.format("0.0.0.0") + rule.format("127.0.0.1"))
        self.assertEqual(re.findall(r"(?m)^mounts:.*$", recipe), ["mounts: []"])
        loop = (here / "slot-loop.sh").read_text()
        for name, path in (("HOOK_SHA", STUDIO_HOOK), ("SHIM_SHA", here / "sudo-shim.sh")):
            with self.subTest(pin=name):
                self.assertIn(f"\n{name}={hashlib.sha256(path.read_bytes()).hexdigest()}\n", loop)
        self.assertIn('< "$M/lockcheck.sh"', loop)
        self.assertIn('want="$HOOK_SHA $SHIM_SHA $FENCE_SHA hooks=1/1 left=0 denied=1 groups=kvm,runner"', loop)
        self.assertIn('[ "$found" = 0 ] && bad=', loop)

    def test_studio_lockcheck_reports_each_lock(self):
        """Run the committed lockcheck.sh against a fake clone: a good clone gives the pinned line, and each broken
        lock changes it."""
        lockcheck = STUDIO_HOOK.parent / "lockcheck.sh"
        with tempfile.TemporaryDirectory() as tmp:
            root, bin_dir = Path(tmp) / "root", Path(tmp) / "bin"
            slot = root / "home/runner/slot1"
            slot.mkdir(parents=True)
            (root / "usr/local/bin").mkdir(parents=True)
            bin_dir.mkdir()
            (root / "home/runner/mq-only.sh").write_bytes(STUDIO_HOOK.read_bytes())
            (root / "usr/local/bin/sudo").write_text("shim\n")

            def tool(name, body):
                (bin_dir / name).write_text("#!/bin/bash\n" + body + "\n")
                (bin_dir / name).chmod(0o755)

            # Stock macOS has no sha256sum; this stand-in reads stdin like the real one.
            tool("sha256sum", 'python3 -c "import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest(), \'-\')"')
            tool("iptables", '[ -n "${IPT_FAIL:-}" ] && exit 1; echo "-P OUTPUT ACCEPT"; echo "-A OUTPUT -j REJECT"')
            tool("ip6tables", 'echo "-P OUTPUT ACCEPT"; echo "-A OUTPUT -j REJECT6"')
            tool("id", 'echo "${ID_GROUPS:-runner kvm}"')
            tool("fake-sudo", 'echo "${SUDO_SAYS:-User runner is not allowed to run sudo on vm.}"')

            def check(env_extra=None, env_file="ACTIONS_RUNNER_HOOK_JOB_STARTED=/home/runner/mq-only.sh\n"):
                (slot / ".env").write_text(env_file)
                env = {"PATH": f"{bin_dir}:" + os.environ.get("PATH", "/usr/bin:/bin"), "LOCKCHECK_ROOT": str(root),
                       "LOCKCHECK_SUDO": str(bin_dir / "fake-sudo"), **(env_extra or {})}
                done = subprocess.run(["bash", str(lockcheck)], env=env, capture_output=True, text=True, timeout=30)
                return done.returncode, done.stdout.split() if done.returncode == 0 else done.stderr

            digest = lambda data: hashlib.sha256(data).hexdigest()
            rules = b"-P OUTPUT ACCEPT\n-A OUTPUT -j REJECT\n-P OUTPUT ACCEPT\n-A OUTPUT -j REJECT6\n"
            good = [digest(STUDIO_HOOK.read_bytes()), digest(b"shim\n"), digest(rules),
                    "hooks=1/1", "left=0", "denied=1", "groups=kvm,runner"]
            self.assertEqual(check(), (0, good))
            cases = {
                "second hook line": ({}, "ACTIONS_RUNNER_HOOK_JOB_STARTED=/home/runner/mq-only.sh\n"
                                         "ACTIONS_RUNNER_HOOK_JOB_STARTED=/tmp/x\n", "hooks=2/1"),
                "other hook": ({}, "ACTIONS_RUNNER_HOOK_JOB_STARTED=/tmp/x\n", "hooks=1/0"),
                "sudo rule": ({"SUDO_SAYS": "User runner may run the following commands on vm:"}, None, "denied=0"),
                "sudo error": ({"SUDO_SAYS": "sudo: unable to read sudoers"}, None, "denied=0"),
                "extra group": ({"ID_GROUPS": "runner kvm sudo"}, None, "groups=kvm,runner,sudo"),
            }
            for name, (extra, env_file, expect) in cases.items():
                with self.subTest(case=name):
                    rc, out = check(extra, env_file) if env_file else check(extra)
                    self.assertEqual(rc, 0, out)
                    self.assertIn(expect, out)
                    self.assertNotEqual(out, good)
            (slot / ".credentials").write_text("x")
            self.assertIn("left=1", check()[1])
            (slot / ".credentials").unlink()
            (root / "home/runner/mq-only.sh").write_text("exit 0\n")
            self.assertNotEqual(check()[1][0], good[0], "an altered hook must change the hook digest")
            (root / "home/runner/mq-only.sh").write_bytes(STUDIO_HOOK.read_bytes())
            self.assertNotEqual(check({"IPT_FAIL": "1"})[0], 0, "a failed rule read must stop the check")
            (root / "usr/local/bin/sudo").unlink()
            self.assertNotEqual(check()[0], 0, "a missing shim must stop the check, not print a line")

    def test_github_runners_and_check_names_stay_fixed(self):
        expected = {
            "cargo-audit-diff": ("cargo-audit-diff", "ubuntu-24.04"),
            "source-gate": ("source-gate", "ubuntu-24.04"),
            "release-proofs": ("release-proofs", "ubuntu-24.04"),
            "production-callers": ("production-callers", "ubuntu-24.04"),
            "fork-gate": ("fork-gate", "ubuntu-24.04"),
            "pr-substance": ("pr-substance", "ubuntu-24.04"),
            "required": ("required", "ubuntu-24.04"),
            "engine-llama-arm64": ("engine-llama-arm64", "ubuntu-24.04-arm"),
            "engine-llama-amd64": ("engine-llama-amd64", "ubuntu-24.04"),
            "lint": ("lint", "ubuntu-24.04"),
            "unsupported-os": ("unsupported-os", "ubuntu-24.04"),
            "windows-check": ("windows-check", "windows-2025"),
            # Only the configured merge queue uses the dedicated runner.
            "test-elastos": ("test-elastos", "${{ " + TEST_ELASTOS_RUNS_ON + " }}"),
            "test-elastos-agents": ("test-elastos-agents", "${{ " + TEST_ELASTOS_RUNS_ON + " }}"),
            "test-elastos-programs": ("test-elastos-programs", "ubuntu-24.04"),
            "test-elastos-linked": ("test-elastos-linked", "ubuntu-24.04"),
            "test-behaviour": ("test-behaviour (${{ matrix.part }})", "ubuntu-24.04"),
            "test-behaviour-both": ("test-behaviour", "ubuntu-24.04"),
            "test-capsules": ("test-capsules", "ubuntu-24.04"),
            "page-layouts": ("page-layouts (${{ matrix.part }})", "ubuntu-24.04"),
            "custody-harness-smoke": ("custody-harness-smoke", "ubuntu-24.04"),
            "release-upstream-paths": ("release-upstream-paths", "ubuntu-24.04"),
            "release-upstream-inputs": ("release-upstream-inputs", "ubuntu-24.04"),
            "release-upstream-assets": ("release-upstream-assets (${{ matrix.platform }})", "${{ matrix.os }}"),
            "installed-app-paths": ("installed-app-paths", "ubuntu-24.04"),
            "archive-viewer-paths": ("archive-viewer-paths", "ubuntu-24.04"),
            "archive-viewer-parser": ("archive-viewer-parser", "ubuntu-24.04"),
            "cc2-repro-linux": ("cc2-repro-linux", "ubuntu-24.04"),
            "cc2-macos-paths": ("cc2-macos-paths", "ubuntu-24.04"),
            "cc2-repro-macos": ("cc2-repro-macos", "macos-15-intel"),
            "source-home-linux": ("source-home-linux (${{ matrix.os }}, ${{ matrix.shard }})", "${{ matrix.os }}"),
            "source-home-linux-arm64": ("source-home-linux (${{ matrix.check_name || matrix.os }})", "${{ matrix.os }}"),
            "source-home-macos": ("source-home-macos", "macos-15"),
            "cancel-on-failure": ("cancel-on-failure", "ubuntu-24.04"),
            "update-hop-linux": ("update-hop-linux", "ubuntu-24.04"),
            "update-hop-linux-arm64": ("update-hop-linux-arm64", "ubuntu-22.04-arm"),
            "musl-check-linux": ("musl-check-linux", "ubuntu-24.04"),
            "musl-check-linux-arm64": ("musl-check-linux-arm64", "ubuntu-22.04-arm"),
            "engine-box-static": ("engine-box-static (${{ matrix.target }})", "${{ matrix.os }}"),
            "cargo-audit": ("cargo-audit", "ubuntu-24.04"),
            "lab-gates": ("lab-gates", "${{ " + LAB_MACOS_RUNS_ON + " }}"),
            "lab-standin": ("lab-standin", "ubuntu-24.04"),
            "scaffold-journey": ("scaffold-journey", "ubuntu-24.04"),
            "lab-operator-effects-macos": ("lab-operator-effects-macos", "${{ " + LAB_MACOS_RUNS_ON + " }}"),
            "lab-wasm-capsule": ("lab-wasm-capsule", "${{ " + LAB_MACOS_RUNS_ON + " }}"),
            "v3-journeys-programs-linux": ("v3-journeys-programs-linux (${{ matrix.arch }})", "${{ matrix.os }}"),
            "v3-journeys-programs-macos": ("v3-journeys-programs-macos (${{ matrix.share }})", "${{ " + LAB_MACOS_RUNS_ON + " }}"),
            "v3-journeys-linux": ("v3-journeys-linux (${{ matrix.arch }})", "${{ matrix.os }}"),
            "v3-journeys-macos": ("v3-journeys-macos", "${{ " + LAB_MACOS_RUNS_ON + " }}"),
            "core-size": ("core-size", "ubuntu-24.04"),
        }
        self.assertEqual(set(JOBS), set(expected))
        for job, (name, runner) in expected.items():
            self.assertEqual(field(JOBS[job], "name"), name)
            self.assertEqual(field(JOBS[job], "runs-on"), runner)
        self.assertEqual(field(JOBS["source-home-linux"], "os"),
                         "[ubuntu-24.04]")
        self.assertEqual(field(JOBS["source-home-linux-arm64"], "os"), "[ubuntu-22.04-arm]")
        self.assertIn("- os: ubuntu-22.04-arm\n            check_name: ubuntu-24.04-arm",
                      JOBS["source-home-linux-arm64"])
        self.assertIn("  tests scripts/ci-release-policy-test.py\n", SOURCE_GATE)

    def test_every_run_audits_and_a_change_is_compared_with_its_base(self):
        # Our nightly run is the whole proof, so it is not cut down to the audit here.
        for event, ref, ref_type, override, _ in CASES:
            context = event_context(event, ref, ref_type, override)
            self.assertTrue(job_runs("cargo-audit", context), event)
            self.assertEqual(job_runs("cargo-audit-diff", context), event in ("pull_request", "merge_group"), event)
        self.assertNotRegex(JOBS["cargo-audit"], r"(?m)^    (?:if|needs):")
        self.assertNotRegex(JOBS["cargo-audit-diff"], r"(?m)^    needs:")

    def run_cancel_watcher(self, polls):
        """Run the watcher shell against successive job lists; return (status, cancels, polls used)."""
        step, = steps("cancel-on-failure")
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            shims, queue = root / "shims", root / "polls"
            shims.mkdir()
            queue.mkdir()
            for index, poll in enumerate(polls):
                (queue / f"{index:03}").write_text(json.dumps({"jobs": [
                    {"name": job[0], "status": job[1], "conclusion": job[2],
                     "steps": [{"name": name, "conclusion": done} for name, done in (job[3] if len(job) > 3 else [])]}
                    for job in poll]}))
            (shims / "sleep").write_text("#!/bin/bash\n")
            (shims / "gh").write_text(textwrap.dedent("""\
                #!/bin/bash
                if [ "$2" = -X ]; then echo "$4" >> "$CANCEL_LOG"; exit 0; fi
                next="$(ls "$POLL_DIR" | sort | sed -n 1p)"
                [ -n "$next" ] || exit 9
                jq -r "$4" "$POLL_DIR/$next" && rm "$POLL_DIR/$next"
                """))
            for shim in shims.iterdir():
                shim.chmod(0o700)
            result = subprocess.run(["bash", "-c", script], capture_output=True, text=True, timeout=10,
                                    env={**os.environ, "PATH": f"{shims}{os.pathsep}{os.environ['PATH']}",
                                         "GITHUB_REPOSITORY": "elastos/elastos-runtime", "GITHUB_RUN_ID": "7",
                                         "GITHUB_RUN_ATTEMPT": "1", "POLL_DIR": str(queue),
                                         "CANCEL_LOG": str(root / "cancels")})
            cancels = (root / "cancels").read_text().splitlines() if (root / "cancels").exists() else []
            return result.returncode, cancels, len(polls) - len(list(queue.iterdir()))

    def test_compile_jobs_start_beside_the_source_gate(self):
        # The whole job graph. Only post-merge macOS waits for source-gate and its parts with a clock
        # of their own, release-proofs and production-callers: it has no cancel-on-failure to stop it.
        # The other long jobs wait for fork-gate, which holds them only on a fork pull request.
        expected = {
            "source-gate": None, "release-proofs": None, "production-callers": None, "fork-gate": None, "pr-substance": None, "cargo-audit-diff": None, "cargo-audit": None, "core-size": None,
            "test-behaviour": "fork-gate", "test-behaviour-both": "test-behaviour",
            "engine-llama-amd64": "fork-gate", "engine-llama-arm64": "fork-gate", "lint": "fork-gate", "unsupported-os": "fork-gate", "windows-check": "fork-gate",
            "lab-gates": "fork-gate", "lab-standin": "fork-gate", "scaffold-journey": "fork-gate", "lab-operator-effects-macos": "fork-gate", "lab-wasm-capsule": "fork-gate", "test-elastos": "fork-gate", "test-elastos-agents": "fork-gate", "test-elastos-programs": "fork-gate", "test-elastos-linked": "fork-gate", "test-capsules": "fork-gate", "page-layouts": "fork-gate",
            "custody-harness-smoke": "fork-gate", "cc2-repro-linux": "fork-gate",
            "cc2-macos-paths": None, "cc2-repro-macos": "[cc2-macos-paths, fork-gate]",
            "release-upstream-paths": None, "release-upstream-inputs": None, "release-upstream-assets": "[release-upstream-paths, engine-llama-arm64]",
            "installed-app-paths": None, "archive-viewer-paths": None,
            "archive-viewer-parser": "[archive-viewer-paths, fork-gate]",
            "source-home-linux": "[installed-app-paths, engine-llama-amd64]",
            "source-home-linux-arm64": "[installed-app-paths, engine-llama-arm64]",
            "source-home-macos": "[source-gate, release-proofs, production-callers]", "update-hop-linux": "[installed-app-paths, fork-gate]",
            "update-hop-linux-arm64": "[installed-app-paths, fork-gate]",
            "musl-check-linux": "[installed-app-paths, fork-gate]", "musl-check-linux-arm64": "[installed-app-paths, fork-gate]",
            "engine-box-static": "[engine-llama-amd64, engine-llama-arm64]",
            "v3-journeys-programs-linux": "fork-gate", "v3-journeys-programs-macos": "fork-gate",
            "v3-journeys-linux": "[engine-llama-amd64, engine-llama-arm64, v3-journeys-programs-linux]", "v3-journeys-macos": "v3-journeys-programs-macos",
            "cancel-on-failure": None,
            "required": "[source-gate, release-proofs, production-callers, fork-gate, pr-substance, test-behaviour, test-behaviour-both, cargo-audit-diff, cargo-audit, core-size, engine-llama-amd64, engine-llama-arm64, "
                        "lint, unsupported-os, windows-check, lab-gates, lab-standin, scaffold-journey, lab-operator-effects-macos, lab-wasm-capsule, test-elastos, test-elastos-agents, test-elastos-programs, test-elastos-linked, test-capsules, page-layouts, custody-harness-smoke, release-upstream-paths, "
                        "release-upstream-inputs, release-upstream-assets, installed-app-paths, archive-viewer-paths, archive-viewer-parser, source-home-linux, source-home-linux-arm64, source-home-macos, "
                        "update-hop-linux, update-hop-linux-arm64, musl-check-linux, musl-check-linux-arm64, cc2-repro-linux, cc2-macos-paths, cc2-repro-macos, engine-box-static, "
                        "v3-journeys-programs-linux, v3-journeys-programs-macos, v3-journeys-linux, v3-journeys-macos]",
        }
        graph = {job: (re.search(r"(?m)^    needs: (.+)$", block) or [None, None])[1] for job, block in JOBS.items()}
        self.assertEqual(graph, expected)
        # None has outputs to wait for, and a failure of any fails the run.
        for job in ("source-gate", "release-proofs", "production-callers"):
            self.assertNotRegex(JOBS[job], r"(?m)^    (?:outputs|if|continue-on-error):")
            self.assertNotIn(f"needs.{job}", SOURCE)
        checkout, callers = steps("production-callers")
        self.assertIn("actions/checkout@", checkout)
        self.assertNotRegex(callers, r"(?m)^        (?:if|continue-on-error):")
        self.assertIn("\n          ./scripts/test-source-gate.sh callers\n", callers)
        # With the base commit's list beside it: without these lines the list of known cases could grow unseen.
        self.assertEqual(field(callers, "CALLERS_BASE"),
                         "${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha }}")
        self.assertIn('        run: |\n          [[ -z "$CALLERS_BASE" ]] || '
                      'python3 -I scripts/repeat-download.py --limit 120 --total 400 '
                      'git fetch --no-tags --depth=1 origin "$CALLERS_BASE"\n', callers)
        self.assertIn('scripts/check-production-callers.py ${CALLERS_BASE:+--base "$CALLERS_BASE"}\n', SOURCE_GATE)
        self.assertEqual(field(JOBS["production-callers"], "timeout-minutes"), "10")
        self.assertNotIn("test-source-gate.sh callers", JOBS["source-gate"])
        # The same commit, compiler and Node as source-gate, the packages of the lock file, and the whole section.
        *setup, packages, proofs = steps("release-proofs")
        self.assertIn("\n        run: cargo fetch --locked --manifest-path elastos/Cargo.toml", packages)
        self.assertNotRegex(packages, r"(?m)^        (?:if|continue-on-error):")
        same = steps("source-gate")[:3]
        self.assertEqual([step.rstrip() for step in setup],
                         [step.replace("        with:\n          components: rustfmt\n", "").rstrip() for step in same])
        self.assertEqual(proofs.rstrip().splitlines()[:2], ["name: release artifact source proofs",
                                                            "        run: ./scripts/test-source-gate.sh release"])
        self.assertNotRegex(proofs, r"(?m)^        (?:if|continue-on-error):")
        self.assertEqual(field(JOBS["release-proofs"], "timeout-minutes"), "15")
        self.assertEqual(field(JOBS["source-gate"], "timeout-minutes"), "15")
        self.assertEqual(re.findall(r"\./scripts/test-source-gate\.sh ([\w-]+)", "".join(
            JOBS[job] for job in ("source-gate", "release-proofs", "production-callers"))),
            ["locks", "audit", "product-data", "prepush", "product-ui", "redteam", "bus-wit", "trusted", "release", "callers"])
        self.assertEqual(SOURCE.count("./scripts/test-source-gate.sh release"), 1)

    def test_an_outdated_lock_file_or_record_is_named_in_the_source_gate(self):
        def run(stale=(), record="same\n", missing=(), locks=("a", "b/c", "d e", "vendored")):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                shims, paid = root / "shims", root / "elastos/tests/fixtures/components/bus-v2-paid"
                for folder in (shims, paid, root / "scripts", root / "elastos/vendor/iroh"):
                    folder.mkdir(parents=True)
                shutil.copy(REPO / "scripts/check-lock-files.sh", root / "scripts")
                (root / "scripts/paid-fixture-inputs.py").write_text('print("same")\n')
                (paid / "built-from.txt").write_text(record)
                for name in locks:
                    folder = root / (name if name != "vendored" else "elastos/vendor/iroh")
                    folder.mkdir(parents=True, exist_ok=True)
                    (folder / "Cargo.lock").write_text("")
                    if name not in missing:
                        (folder / "Cargo.toml").write_text("")
                (shims / "cargo").write_text(textwrap.dedent("""\
                    #!/bin/bash
                    echo "$*" >> "$ASKED"
                    [[ "$1 $2 $3 $4" == "update --workspace --locked --manifest-path" ]] || exit 9
                    [[ " $STALE " != *" $5 "* ]] || { echo "error: cannot update the lock file" >&2; exit 101; }
                    """))
                (shims / "cargo").chmod(0o700)
                (root / "asked").write_text("")
                environment = {**{key: value for key, value in os.environ.items() if not key.startswith("GIT_")},
                               "PATH": f"{shims}{os.pathsep}{os.environ['PATH']}", "ASKED": str(root / "asked"),
                               "STALE": " ".join(f"{name}/Cargo.toml" for name in stale)}
                subprocess.run(["git", "init", "-q", "."], cwd=root, check=True, env=environment)
                subprocess.run(["git", "add", "-A"], cwd=root, check=True, env=environment)
                result = subprocess.run(["bash", "scripts/check-lock-files.sh"], cwd=root, capture_output=True, text=True, timeout=60, env=environment)
                return result.returncode, result.stdout, result.stderr, (root / "asked").read_text().splitlines()
        status, output, error, asked = run()
        self.assertEqual((status, output), (0, "3 lock files and the paid test app's record are up to date.\n"), error)
        self.assertEqual(sorted(line.split(" ", 4)[4] for line in asked), ["a/Cargo.toml", "b/c/Cargo.toml", "d e/Cargo.toml"])
        status, _, error, asked = run(stale=("a", "b/c"))
        self.assertEqual((status, len(asked)), (1, 3), error)
        for name in ("a", "b/c"):
            self.assertIn(f"OUTDATED or unreadable: {name}/Cargo.lock\nerror: cannot update the lock file\n", error)
        self.assertIn("2 of 3 lock files are not up to date.", error)
        status, _, error, _ = run(missing=("d e",))
        self.assertEqual((status, "OUTDATED or unreadable: d e/Cargo.lock\n" in error), (1, True), error)
        status, _, error, _ = run(record="older\n")
        self.assertEqual((status, "OUTDATED: elastos/tests/fixtures/components/bus-v2-paid/built-from.txt" in error), (1, True), error)
        # No lock file at all proves nothing.
        self.assertNotEqual(run(locks=())[0], 0)

    def run_quick_gate(self, failing="", meeting=True):
        """Run `test-source-gate.sh quick` in a folder of its own, with a python3 and a node that do
        nothing. With meeting, each section's first command waits until all sections have started."""
        with tempfile.TemporaryDirectory(dir="/tmp") as directory:
            root = Path(directory)
            shims, met = root / "shims", root / "met"
            for folder in (shims, met, root / "scripts"):
                folder.mkdir()
            shutil.copy(REPO / "scripts/test-source-gate.sh", root / "scripts")
            for script in ("vendor-ui-tokens.sh", "browser-source-home-config-smoke.sh"):
                (root / "scripts" / script).write_text("exit 0\n")
            (root / "scripts/check-lock-files.sh").write_text("python3 scripts/check-lock-files.sh\n")
            shim = ('#!/bin/sh\ntouch "$MET/$PPID"\ntries=0\n'
                    'while [ "$MEETING" = 1 ] && [ "$(ls "$MET" | wc -l)" -lt "$SECTIONS" ]; do\n'
                    '  tries=$((tries + 1)); [ "$tries" -lt 600 ] || { echo "the other sections never started"; exit 9; }; sleep 0.05\ndone\n'
                    'echo "Ran 1 test: $*"\ncase " $* " in *" $FAILING "*) exit 7 ;; esac\n')
            for name in ("python3", "python3.11", "python3.12", "node"):
                (shims / name).write_text(shim)
                (shims / name).chmod(0o700)
            sections = re.search(r"(?m)^quick\(\) \{ side_by_side ([a-z -]+); \}$", SOURCE_GATE)[1].split()
            result = subprocess.run(["/bin/bash", "scripts/test-source-gate.sh", "quick"], cwd=root, capture_output=True, text=True, timeout=120,
                                    env={"PATH": f"{shims}{os.pathsep}/usr/bin{os.pathsep}/bin", "MET": str(met), "SECTIONS": str(len(sections)),
                                         "FAILING": failing or "-", "MEETING": str(int(meeting))})
            return sections, result

    def test_the_quick_gate_runs_every_section_at_the_same_time(self):
        # All sections but the release one, which is the list that CI runs one step at a time.
        listed = re.findall(r"(?m)^  ([a-z-]+)\) ([a-z_]+) ;;$", SOURCE_GATE)
        self.assertEqual([name.replace("-", "_") for name, _ in listed], [function for _, function in listed])
        sections, result = self.run_quick_gate()
        self.assertEqual(sorted([*sections, "release", "quick"]), sorted(name for name, _ in listed))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(re.findall(r"(?m)^== source gate: (\S+)$", result.stdout), sections)
        self.assertEqual(result.stdout.count("scripts/words.test.mjs"), 1)
        self.assertIn("\n  all) quick; release ;;\n", SOURCE_GATE)
        # A failed section fails the gate and is named; the others are shown all the same.
        for failing, section in (("scripts/audit-re-review.py", "audit"), ("scripts/check-elastos-bus-wit.mjs", "product-data bus-wit"),
                                 ("scripts/run-node-tests.mjs scripts/words.test.mjs", "product-data"),
                                 ("scripts/run-python-tests.py", "prepush callers")):
            _, result = self.run_quick_gate(failing, meeting=False)
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertEqual(result.stderr, f"source gate: failed: {section}\n")
            self.assertEqual(re.findall(r"(?m)^== source gate: (\S+)$", result.stdout), sections)

    def run_fork_gate(self, conclusions, attempts=(1, 1, 1)):
        """Run fork-gate's wait against successive conclusions of the three GATES, None while
        a job runs and "absent" before it appears; return (status, polls used). The stand-in for GitHub answers only
        the listing of the latest state of every job, whichever attempt it comes from."""
        step, = steps("fork-gate")
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            shims, queue = root / "shims", root / "polls"
            shims.mkdir()
            queue.mkdir()
            for index, verdicts in enumerate(conclusions):
                (queue / f"{index:03}").write_text(json.dumps({"jobs": [{"name": "lint", "conclusion": None}] + [
                    {"name": name, "conclusion": conclusion, "run_attempt": attempt}
                    for name, conclusion, attempt in zip(GATES, verdicts, attempts)
                    if conclusion != "absent"]}))
            (shims / "sleep").write_text("#!/bin/bash\n")
            (shims / "gh").write_text(textwrap.dedent("""\
                #!/bin/bash
                [ "$2" = "repos/Elacity/elastos-runtime/actions/runs/7/jobs?filter=latest&per_page=100" ] || exit 9
                next="$(ls "$POLL_DIR" | sort | sed -n 1p)"
                [ -n "$next" ] || exit 9
                jq -r "$4" "$POLL_DIR/$next" && rm "$POLL_DIR/$next"
                """))
            for shim in shims.iterdir():
                shim.chmod(0o700)
            result = subprocess.run(["bash", "-c", script], capture_output=True, text=True, timeout=10,
                                    env={**os.environ, "PATH": f"{shims}{os.pathsep}{os.environ['PATH']}",
                                         "GITHUB_REPOSITORY": "Elacity/elastos-runtime", "GITHUB_RUN_ID": "7",
                                         "GITHUB_RUN_ATTEMPT": str(max(attempts)), "POLL_DIR": str(queue)})
            return result.returncode, len(conclusions) - len(list(queue.iterdir()))

    def test_fork_pull_requests_compile_only_after_a_passing_source_gate(self):
        step, = steps("fork-gate")
        self.assertNotIn("actions/checkout@", JOBS["fork-gate"])
        self.assertNotRegex(JOBS["fork-gate"], r"(?m)^    (?:if|needs):")
        for event, ref, ref_type, override, _ in CASES:
            for head in ("Elacity/elastos-runtime", "someone/fork"):
                context = event_context(event, ref, ref_type, override, **{
                    "github.repository": "Elacity/elastos-runtime", "github.event.pull_request.head.repo.full_name": head})
                self.assertEqual(evaluate(field(step, "if"), context), event == "pull_request" and head == "someone/fork",
                                 f"fork-gate waits only on a fork pull request ({event}, {head})")
        good, still = ("success",) * 3, (None,) * 3

        def one(job, verdict, rest):
            return tuple(verdict if name == job else rest for name in GATES)
        # All must succeed: two successes beside a job that still runs, or is not listed yet, wait on.
        for waiting in (("absent",) * 3, still, *(one(job, verdict, rest) for job in GATES for verdict, rest in (
                (None, "success"), ("absent", "success"), ("success", None), ("success", "absent")))):
            self.assertEqual(self.run_fork_gate([still, waiting, good]), (0, 3), waiting)
        for conclusion in ("failure", "timed_out", "cancelled", "skipped"):
            for verdicts in (one(job, conclusion, rest) for job in GATES for rest in (None, "success")):
                self.assertEqual(self.run_fork_gate([still, verdicts, good]), (1, 2),
                                 f"{verdicts} must stop a fork pull request's compile jobs")
        # "Re-run failed jobs": two passed in the first attempt and are not run again, the third passes in the second.
        for job in GATES:
            attempts = one(job, 2, 1)
            self.assertEqual(self.run_fork_gate([one(job, None, "success"), good], attempts), (0, 2), attempts)

    def run_required(self, context, results, upstream="false", installed="true", archive=None, cc2=None):
        """Run the required job's check as Actions would for this context; return its exit status.
        installed is the installed-app-paths output; None leaves the output out.
        archive is the archive-viewer-paths output; None leaves that output out.
        cc2 is the cc2-macos-paths output; None leaves that output out."""
        step, = steps("required")
        env = {name: str(evaluate(field(step, name), context)).lower()
               for name in ("SPARK_PULL_REQUEST", "POST_MERGE", "STATIC_BOX_EVENT", "PULL_REQUEST", "AUDIT_DIFF_EVENT", "CUSTODY_EVENT")}
        needs = {job: {"result": "success", "outputs": {}} for job in REQUIRED_NEEDS}
        needs["release-upstream-paths"]["outputs"]["run"] = upstream
        if installed is not None:
            needs["installed-app-paths"]["outputs"]["run"] = installed
        if archive is not None:
            needs["archive-viewer-paths"]["outputs"]["run"] = archive
        if cc2 is not None:
            needs["cc2-macos-paths"]["outputs"]["run"] = cc2
        for job, result in results.items():
            needs[job]["result"] = result
        # The run block is its 10-space lines; the next job's leading comment follows it.
        script = textwrap.dedent(re.match(r"(?:(?: {10}[^\n]*)?\n)*", step.split("        run: |\n", 1)[1])[0])
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True, timeout=30,
                              env={**os.environ, **env, "NEEDS": json.dumps(needs)}).returncode

    def test_cc2_pulls_only_the_pinned_builder_and_compares_with_the_macos_receipt(self):
        job = steps("cc2-repro-linux")
        pull, = [step for step in job if " pull " in step]
        build, = [step for step in job if "scripts/cc2-cross-os-cid-check.sh build" in step]
        self.assertLess(job.index(pull), job.index(build))
        self.assertIn("--against tools/capsule-builder/macos-receipt.json", build)
        self.assertIn("not a live macOS build", build)
        for step in job:
            self.assertFalse(step_guard(step))
            self.assertNotIn("continue-on-error:", step)
        # elastos init refuses a name the pinned Bus v2 lockfile already holds.
        guest, = re.findall(r'"\$cli" init (\S+) --type bus2', build)
        locked = (REPO / "elastos/tests/fixtures/components/bus-v2/Cargo.lock").read_text(encoding="utf-8")
        self.assertNotIn(f'name = "{guest}"', locked)
        script = textwrap.dedent(pull.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            pin = root / "tools/capsule-builder/builder-pin.json"
            pin.parent.mkdir(parents=True)
            # Only jq, the script that repeats a broken pull and recording shims are on PATH, even on a host with Docker.
            (root / "jq").symlink_to(shutil.which("jq"))
            (root / "python3").write_text(f'#!/bin/bash\nexec "{sys.executable}" "$@"\n')
            (root / "python3").chmod(0o700)
            (root / "scripts").mkdir()
            shutil.copyfile(REPO / "scripts/repeat-download.py", root / "scripts/repeat-download.py")
            for engine in ("podman", "docker"):
                shim = root / engine
                shim.write_text('#!/bin/bash\nprintf "%s\\n" "${0##*/}" "$@" >> calls\n')
                shim.chmod(0o700)
                ref = f"registry.example.org/elastos/{engine}-builder"
                for image in (ref + "@sha256:" + "ab" * 32, ref + ":latest"):
                    with self.subTest(engine=engine, image=image):
                        pin.write_text(json.dumps({"builder_image": image}))
                        calls = root / "calls"
                        calls.write_text("")
                        result = subprocess.run(["/bin/bash", "-e", "-c", script], cwd=root,
                                                env={"PATH": directory}, capture_output=True, text=True)
                        if image.endswith(":latest"):
                            self.assertNotEqual(result.returncode, 0)
                            self.assertEqual(calls.read_text(), "")
                        else:
                            self.assertEqual(result.returncode, 0, result.stderr)
                            self.assertEqual(calls.read_text().splitlines(),
                                             [engine, "pull", "--platform=linux/amd64", image])

    def test_cc2_macos_half_waits_for_linux_and_compares_with_that_live_receipt(self):
        job = JOBS["cc2-repro-macos"]
        # Without a status function in its if, a job starts only when every job it needs passed.
        self.assertEqual(field(job, "needs"), "[cc2-macos-paths, fork-gate]")
        self.assertNotRegex(field(job, "if"), r"(?:always|failure|cancelled|success)\(")
        linux, macos = steps("cc2-repro-linux"), steps("cc2-repro-macos")
        upload, = [step for step in linux if "actions/upload-artifact@" in step]
        self.assertEqual(field(upload, "name"), "cc2-linux-receipt")
        self.assertEqual(field(upload, "path"), "${{ runner.temp }}/linux-receipt.json")
        self.assertEqual(field(upload, "if-no-files-found"), "error")
        download, = [step for step in macos if "actions/download-artifact@" in step]
        self.assertEqual(field(download, "name"), "cc2-linux-receipt")
        # No run-id or token: only this run's artifact can be read.
        self.assertNotRegex(download, r"run-id|github-token|repository|pattern")
        build, = [step for step in macos if "scripts/cc2-cross-os-cid-check.sh build" in step]
        self.assertIn('--against "$RUNNER_TEMP/linux/linux-receipt.json"', build)
        self.assertNotIn("tools/capsule-builder/macos-receipt.json", build)
        self.assertLess(macos.index(download), macos.index(build))
        # It starts beside the Linux half, so it waits for that half's verdict right before the download.
        wait, = [step for step in macos if step_name(step) == "wait for the live Linux half"]
        self.assertEqual(macos.index(wait) + 1, macos.index(download))
        self.assertEqual(field(wait, "timeout-minutes"), "30")
        self.assertEqual(field(wait, "GH_TOKEN"), "${{ github.token }}")
        self.assertRegex(SOURCE, r"(?m)^permissions:\n  contents: read\n  actions: read\n")
        self.assertNotRegex(job, r"(?m)^    permissions:")
        script = textwrap.dedent(re.match(r"(?:(?: {10}[^\n]*)?\n)*", wait.split("        run: |\n", 1)[1])[0])
        self.assertNotIn("${{", script)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # gh answers from a file of listings, one per call; the real jq reads them with the step's own filter.
            (root / "gh").write_text('#!/bin/bash\nset -e\necho "$2" >> "$ROOT/asked"\nn=$(wc -l < "$ROOT/asked")\n'
                                     'f="$ROOT/answer-$((n))"\n[ -s "$f" ] || exit 1\njq -r "$4" "$f"\n')
            (root / "sleep").write_text("#!/bin/bash\nexit 0\n")
            for name in ("gh", "sleep"):
                (root / name).chmod(0o700)
            other = {"name": "lint", "conclusion": "success"}
            for answers, expected, asked in (
                    ([[("cc2-repro-linux", "success")]], 0, 1),
                    ([[("cc2-repro-linux", None)], None, [], [("cc2-repro-linux", "success")]], 0, 4),
                    *(([[("cc2-repro-linux", None)], [("cc2-repro-linux", bad)]], 1, 2)
                      for bad in ("failure", "cancelled", "skipped", "timed_out"))):
                with self.subTest(answers=answers):
                    (root / "asked").write_text("")
                    for path in root.glob("answer-*"):
                        path.unlink()
                    for index, answer in enumerate(answers, 1):
                        listing = None if answer is None else {"jobs": [other, *({"name": n, "conclusion": c} for n, c in answer)]}
                        (root / f"answer-{index}").write_text("" if listing is None else json.dumps(listing))
                    result = subprocess.run(["bash", "-e", "-c", script], capture_output=True, text=True, timeout=30,
                                            env={"PATH": f"{root}:{os.environ['PATH']}", "ROOT": str(root),
                                                 "GITHUB_REPOSITORY": "o/r", "GITHUB_RUN_ID": "7"})
                    self.assertEqual(result.returncode, expected, result.stderr)
                    self.assertEqual((root / "asked").read_text().splitlines(),
                                     ["repos/o/r/actions/runs/7/jobs?filter=latest&per_page=100"] * asked)
        for step in macos:
            self.assertFalse(step_guard(step))
            self.assertNotIn("continue-on-error:", step)
        # Every downloaded file is checked before the first one is unpacked or run.
        fetch, = [step for step in macos if "shasum" in step]
        names = re.findall(r"(?m)^ +get (\S+) https://", fetch)
        self.assertEqual(len(names), 4)
        for name in names:
            self.assertRegex(fetch, rf"(?m)^ +[0-9a-f]{{64}}  {re.escape(name)}$")
        self.assertRegex(fetch, r"(?m)^ +[0-9a-f]{128}  disk\.raw\.gz$")
        last_check = fetch.rindex("SUMS\n")
        self.assertLess(fetch.rindex(" get "), fetch.index("shasum"))
        for use in ("install -m", "tar -xzf", "GITHUB_PATH"):
            self.assertLess(last_check, fetch.index(use))

    def test_cc2_macos_half_is_required_unless_its_rule_said_false(self):
        pr = event_context("pull_request", "refs/pull/9/merge")
        spark = event_context("pull_request", "refs/pull/9/merge", head_ref="spark/lane")
        merge = event_context("merge_group", "refs/heads/gh-readonly-queue/develop/pr-1")
        push = event_context("push", "refs/heads/spike/agent-host")
        nightly = event_context("schedule", "refs/heads/spike/agent-host")
        base = {"source-home-macos": "skipped", "release-upstream-inputs": "skipped", "release-upstream-assets": "skipped"}
        after = {"release-upstream-assets": "skipped", "pr-substance": "skipped"}
        for context, results in ((pr, base), (merge, {**base, "pr-substance": "skipped"}), (nightly, after)):
            with self.subTest(event=context["github.event_name"]):
                self.assertEqual(self.run_required(context, results, cc2="true"), 0)
                missing = {**results, "cc2-repro-macos": "skipped"}
                self.assertEqual(self.run_required(context, missing, cc2="false"), 0)
                for answer in ("true", "", "False", None):
                    self.assertEqual(self.run_required(context, missing, cc2=answer), 1, answer)
                for result in ("failure", "cancelled"):
                    self.assertEqual(self.run_required(context, {**results, "cc2-repro-macos": result}, cc2="false"), 1)
        # A paths job that failed gives no answer, so the skip it causes does not count.
        self.assertEqual(self.run_required(pr, {**base, "cc2-repro-macos": "skipped", "cc2-macos-paths": "failure"}), 1)
        answer = field(JOBS["cc2-macos-paths"], "run")
        for context, decided, expected in (
                (pr, "false", False), (pr, "true", True), (pr, "", True), (spark, "", True),
                (merge, "false", False), (merge, "true", True), (merge, "", True),
                (nightly, "", True), (event_context("workflow_dispatch", "refs/heads/main"), "", True), (push, "", False)):
            with self.subTest(event=context["github.event_name"], decided=decided):
                self.assertEqual(evaluate(answer, {**context, "steps.decide.outputs.run": decided}), expected)

    def test_cc2_stale_mac_half_stops_a_release_and_only_warns_elsewhere(self):
        command = "scripts/cc2-cross-os-cid-check.sh require-current-receipt"
        self.assertNotIn(command, SOURCE)
        release_jobs = jobs((WORKFLOW.parent / "release-package.yml").read_text())
        admit = steps("admit", release_jobs)
        checkout, = [i for i, step in enumerate(admit)
                     if "actions/checkout@" in step and field(step, "path") == "source"]
        check, = [i for i, step in enumerate(admit) if command in step]
        self.assertLess(checkout, check)
        self.assertEqual(field(admit[checkout], "ref"), "${{ inputs.source_commit }}")
        self.assertEqual(field(admit[check], "working-directory"), "source")
        self.assertFalse(step_guard(admit[check]))
        self.assertNotIn("continue-on-error:", admit[check])
        # Every other release job waits for admit, so none of them starts without the check.
        for job in set(release_jobs) - {"admit"}:
            self.assertIn("admit", re.findall(r"[\w-]+", field(release_jobs[job], "needs")), job)

    def test_every_check_the_branch_protection_requires_is_given_by_one_job(self):
        def not_given_once(source):
            names = check_names(jobs(source))
            return [name for name in PROTECTED_CHECKS if names.count(name) != 1]

        self.assertEqual(not_given_once(SOURCE), [])
        # The matrix names are expanded: its rows are there, and none of them is the required name.
        self.assertEqual([name for name in check_names(JOBS) if name.startswith("test-behaviour")],
                         [*(f"test-behaviour ({row}/6)" for row in range(1, 7)), "test-behaviour"])
        for name in PROTECTED_CHECKS:
            line = f"\n    name: {name}\n"
            self.assertEqual(not_given_once(SOURCE.replace(line, f"\n    name: {name} (${{{{ matrix.part }}}})\n")), [name])
        # A check must come in both runs that the protection looks at: no filter on the triggers,
        # and no guard of its job that is false there.
        triggers = SOURCE.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        for event in ("pull_request", "merge_group"):
            self.assertIn(f"\n  {event}:\n", triggers)
        self.assertNotRegex(triggers, r"(?m)^    paths(?:-ignore)?:")
        for block in JOBS.values():
            if field(block, "name") in PROTECTED_CHECKS:
                self.assertIn(re.findall(r"(?m)^    if: (.+)$", block), ([], ["always()"]), field(block, "name"))

    def test_the_behaviour_check_is_green_only_when_both_rows_passed(self):
        job = JOBS["test-behaviour-both"]
        self.assertEqual(re.findall(r"(?m)^    if: (.+)$", job), ["always()"])
        self.assertEqual(field(job, "timeout-minutes"), "5")
        self.assertNotIn("continue-on-error:", job)
        self.assertNotIn("continue-on-error:", JOBS["test-behaviour"])
        step, = steps("test-behaviour-both")
        self.assertNotRegex(step, r"(?m)^        if:")
        self.assertEqual(field(step, "RESULT"), "${{ needs.test-behaviour.result }}")
        script = textwrap.dedent(re.match(r"(?: {10}[^\n]*\n)+", step.split("        run: |\n", 1)[1])[0])
        for result in ("success", "failure", "cancelled", "skipped", ""):
            run = subprocess.run(["bash", "-e", "-c", script], capture_output=True, text=True, timeout=30,
                                 env={**os.environ, "RESULT": result})
            self.assertEqual(run.returncode == 0, result == "success", result)

    def test_every_job_is_in_required(self):
        # A job added to ci.yml must join required's needs; only the run controller stays out.
        needed = set(field(JOBS["required"], "needs").strip("[]").split(", "))
        missing = set(JOBS) - {"required", "cancel-on-failure"} - needed
        self.assertFalse(missing, f"jobs the required check does not need: {sorted(missing)}")
        self.assertNotIn("cancel-on-failure", needed)

    def test_required_fails_unless_every_job_passed_or_was_skipped_by_its_guard(self):
        self.assertEqual(field(JOBS["required"], "if"), "always()")
        self.assertNotIn("actions/checkout@", JOBS["required"])
        self.assertEqual(set(REQUIRED_NEEDS), set(JOBS) - {"required", "cancel-on-failure"})
        # The cases below run against REQUIRED_NEEDS, so the job must need exactly those.
        self.assertEqual(field(JOBS["required"], "needs"), "[" + ", ".join(REQUIRED_NEEDS) + "]")
        pr, spark = event_context("pull_request", "refs/pull/9/merge"), event_context("pull_request", "refs/pull/9/merge", head_ref="spark/lane")
        push, nightly = event_context("push", "refs/heads/spike/agent-host"), event_context("schedule", "refs/heads/spike/agent-host")
        mac, assets = {job: "skipped" for job in POST_MERGE_JOBS}, {"release-upstream-assets": "skipped"}
        skipped_full = {job: "skipped" for job in FULL_PROOF_JOBS}
        cases = [
            ("ordinary PR", pr, {**mac, **assets}, "false", 0),
            ("PR whose upstream inputs changed", pr, mac, "true", 0),
            ("spark lane PR", spark, skipped_full, "false", 0),
            ("push", push, {**assets, "pr-substance": "skipped"}, "false", 0),
            ("nightly", nightly, {**assets, "pr-substance": "skipped", "custody-harness-smoke": "skipped"}, "false", 0),
            ("a comment-only PR", pr, {**mac, **assets, "pr-substance": "failure"}, "false", 1),
            ("pr-substance skipped on a PR", pr, {**mac, **assets, "pr-substance": "skipped"}, "false", 1),
            ("failed source-gate skips test-behaviour", pr, {**mac, **assets, "source-gate": "failure", "test-behaviour": "skipped"}, "false", 1),
            *((f"{part} {result}", pr, {**mac, **assets, part: result}, "false", 1)
              for part in GATES[1:] for result in ("failure", "timed_out", "skipped")),
            ("fork PR whose gate failed", pr, {**mac, **assets, "source-gate": "failure", "fork-gate": "failure",
                                               **{job: "skipped" for job in FULL_PROOF_JOBS | {"lint", "lab-standin"}}}, "false", 1),
            ("a full proof skipped on an ordinary PR", pr, {**mac, **assets, "test-elastos": "skipped"}, "false", 1),
            ("the agents half skipped on an ordinary PR", pr, {**mac, **assets, "test-elastos-agents": "skipped"}, "false", 1),
            ("the agents half failed", pr, {**mac, **assets, "test-elastos-agents": "failure"}, "false", 1),
            ("macOS skipped after merge", push, {**mac, **assets}, "false", 1),
            ("static engine box skipped on a PR", pr, {**mac, **assets, "engine-box-static": "skipped"}, "false", 0),
            ("static engine box skipped after merge", push,
             {**assets, "pr-substance": "skipped", "engine-box-static": "skipped"}, "false", 1),
            ("static engine box skipped on a manual run", event_context("workflow_dispatch", "refs/heads/v-work"),
             {**mac, **assets, "pr-substance": "skipped", "engine-box-static": "skipped"}, "false", 1),
            ("manual run with the static engine box", event_context("workflow_dispatch", "refs/heads/v-work"),
             {**mac, **assets, "pr-substance": "skipped"}, "false", 0),
            ("upstream assets skipped though their inputs changed", pr, {**mac, **assets}, "true", 1),
            ("a cancelled job", pr, {**mac, **assets, "lint": "cancelled"}, "false", 1),
            ("custody skipped on a PR", pr, {**mac, **assets, "custody-harness-smoke": "skipped"}, "false", 1),
            ("core-size failed", pr, {**mac, **assets, "core-size": "failure"}, "false", 1),
        ]
        for name, context, results, upstream, expected in cases:
            self.assertEqual(self.run_required(context, results, upstream), expected, name)
        # The other jobs finish beside a red one, so one red job alone must be a red run: each of
        # them, on a pull request and in the merge queue.
        queue = event_context("merge_group", "refs/heads/gh-readonly-queue/develop/pr-1")
        for name, context, skips in (("pull request", pr, {**mac, **assets}),
                                     ("merge queue", queue, {**mac, **assets, "pr-substance": "skipped",
                                                             "engine-box-static": "skipped"})):
            self.assertEqual(self.run_required(context, skips), 0, name)
            for job in REQUIRED_NEEDS:
                self.assertEqual(self.run_required(context, {**skips, job: "failure"}), 1, f"{job} red, {name}")
        # The installed-app jobs may be skipped only when installed-app-paths said so on a pull request.
        base = {**mac, **assets}
        installed = {job: "skipped" for job in PATH_FILTERED_JOBS}
        after_merge = {**assets, "pr-substance": "skipped"}
        cases = [
            ("notes-only PR", pr, {**base, **installed}, "false", 0),
            ("notes-only PR whose installed-app jobs ran", pr, base, "false", 0),
            ("installed-app jobs skipped though the paths job said run", pr, {**base, **installed}, "true", 1),
            ("installed-app jobs skipped with no answer from the paths job", pr, {**base, **installed}, "", 1),
            ("installed-app jobs skipped with the answer left out", pr, {**base, **installed}, None, 1),
            ("an answer that is not the word false", pr, {**base, **installed}, "False", 1),
            ("the paths job failed", pr, {**base, **installed, "installed-app-paths": "failure"}, "", 1),
            ("the paths job failed after it said skip", pr, {**base, **installed, "installed-app-paths": "failure"}, "false", 1),
            ("the paths job skipped on an ordinary PR", pr, {**base, **installed, "installed-app-paths": "skipped"}, "", 1),
            ("the paths job cancelled", pr, {**base, **installed, "installed-app-paths": "cancelled"}, "false", 1),
            ("notes-only PR with another full proof skipped", pr, {**base, **installed, "test-capsules": "skipped"}, "false", 1),
            ("notes-only PR with a failed installed-app job", pr, {**base, "update-hop-linux": "failure"}, "false", 1),
            ("installed-app jobs skipped after merge", push, {**after_merge, **installed}, "false", 1),
            ("installed-app jobs skipped on the nightly", nightly,
             {**after_merge, "custody-harness-smoke": "skipped", **installed}, "false", 1),
            ("spark lane PR, whatever the paths job said", spark, skipped_full, "true", 0),
        ]
        for job in PATH_FILTERED_JOBS:
            cases.append((f"only {job} skipped on a notes-only PR", pr, {**base, job: "skipped"}, "false", 0))
            cases.append((f"only {job} skipped on an ordinary PR", pr, {**base, job: "skipped"}, "true", 1))
        for name, context, results, answer, expected in cases:
            self.assertEqual(self.run_required(context, results, installed=answer), expected, name)

    def test_a_red_journey_stops_a_change_on_each_of_the_three_systems(self):
        """The journeys of scripts/ci-journeys.sh. GitHub asks for "required" before anything lands, and "required" asks for them."""
        self.assertIn("required", PROTECTED_CHECKS)
        linux, mac = JOBS["v3-journeys-linux"], JOBS["v3-journeys-macos"]
        makers = ("v3-journeys-programs-linux", "v3-journeys-programs-macos")
        for block in (linux, JOBS["v3-journeys-programs-linux"]):
            self.assertEqual(matrix_rows(block), [{"arch": "amd64", "os": "ubuntu-24.04", "target": "x86_64-unknown-linux-musl"},
                                                  {"arch": "arm64", "os": "ubuntu-24.04-arm", "target": "aarch64-unknown-linux-musl"}])
            self.assertEqual(field(block, "fail-fast"), "false")
        for job in ("engine-llama-amd64", "engine-llama-arm64", *makers, "v3-journeys-linux", "v3-journeys-macos"):
            self.assertNotRegex(JOBS[job], r"(?m)^    if:", job)
        programs = '"$RUNNER_TEMP/v3-journeys-programs/programs.tar"'
        # One job builds the programs, once, and says itself, not in the file, what its SHA-256 is.
        # On the Mac two machines make a share each: elastos with its worker, and the rest.
        linux_file, mac_file = programs, '"$RUNNER_TEMP/v3-journeys-programs/$SHARE.tar"'
        self.assertIn("        share: [runtime, helpers]\n", JOBS[makers[1]])
        for job, tool, suffix, programs, share in ((makers[0], "sha256sum", "-$ARCH", linux_file, ""),
                                                   (makers[1], "shasum -a 256", "-$SHARE", mac_file, ' --share "$SHARE"')):
            block = JOBS[job]
            build, = [step for step in steps(job) if "ci-journeys.sh" in step]
            self.assertEqual([line.strip() for line in run_script(build).strip().splitlines()],
                             [f"scripts/ci-journeys.sh --programs {programs}{share}",
                              f'echo "sha256{suffix}=$({tool} {programs} | cut -d \' \' -f 1)" >> "$GITHUB_OUTPUT"'], job)
            self.assertEqual(field(build, "id"), "build")
            self.assertNotRegex(block, r"continue-on-error|\|\| true|repeat-failed|CARGO_PROFILE|actions/cache")
            self.assertLessEqual(int(field(block, "timeout-minutes")), 120)
            self.assertEqual(field(block, "RUSTFLAGS"), '""')
            send = steps(job)[-1]
            self.assertIn("actions/upload-artifact@", send)
            self.assertNotRegex(send, r"(?m)^        if:")
            self.assertEqual((field(send, "path"), field(send, "if-no-files-found")),
                             ("${{ runner.temp }}/v3-journeys-programs/" + ("${{ matrix.share }}" if share else "programs") + ".tar", "error"))
        self.assertEqual(re.findall(r"(?m)^      (sha256\S*): (.+)$", JOBS[makers[0]]),
                         [(f"sha256-{arch}", "${{ steps.build.outputs.sha256-" + arch + " }}") for arch in ("amd64", "arm64")])
        self.assertEqual(re.findall(r"(?m)^      (sha256\S*): (.+)$", JOBS[makers[1]]),
                         [(f"sha256-{share}", "${{ steps.build.outputs.sha256-" + share + " }}") for share in ("runtime", "helpers")])
        for job, block, maker, sent, files in (
                ("v3-journeys-linux", linux, makers[0], "v3-journeys-programs-linux-${{ matrix.arch }}",
                 [("v3-journeys-programs-linux-${{ matrix.arch }}", "programs", "PROGRAMS_SHA256", "[format('sha256-{0}', matrix.arch)]")]),
                ("v3-journeys-macos", mac, makers[1], "v3-journeys-programs-macos-${{ matrix.share }}",
                 [(f"v3-journeys-programs-macos-{share}", share, f"{share.upper()}_SHA256", f".sha256-{share}") for share in ("runtime", "helpers")])):
            # One command, once, and nothing after it or around it that makes a red one green. It walks with the programs of
            # the building job of this very run, known by that job's own word, and it builds none itself.
            walk, = [step for step in steps(job) if "ci-journeys.sh" in step]
            self.assertEqual(re.sub(r"\s*\\\n\s*", " ", run_script(walk)).strip(),
                             'scripts/ci-journeys.sh "$RUNNER_TEMP/v3-journeys"' + "".join(
                                 f' --handed "$RUNNER_TEMP/v3-journeys-programs/{file}.tar" "${key}"' for _, file, key, _ in files), job)
            self.assertEqual(field(steps(maker)[-1].split("        with:\n", 1)[1], "name"), sent)
            fetches = [step for step in steps(job) if "actions/download-artifact@" in step and "v3-journeys-programs" in step]
            self.assertEqual(len(fetches), len(files))
            for fetch, (name, _, key, word) in zip(fetches, files):
                self.assertEqual(field(walk, key), "${{ needs." + maker + ".outputs" + word + " }}")
                self.assertNotRegex(fetch, r"run-id|github-token|repository|pattern|(?m:^        if:)")
                self.assertEqual(field(fetch.split("        with:\n", 1)[1], "name"), name)
                self.assertEqual(field(fetch, "path"), "${{ runner.temp }}/v3-journeys-programs")
                self.assertLess(steps(job).index(fetch), steps(job).index(walk))
            self.assertNotRegex(block, r"continue-on-error|\|\| true|repeat-failed")
            self.assertNotRegex(walk, r"(?m)^        if:")
            self.assertLessEqual(int(field(block, "timeout-minutes")), 120)
            # The compiler's settings of the other jobs are not those of a release.
            self.assertEqual(field(block, "RUSTFLAGS"), '""')
            self.assertNotIn("CARGO_PROFILE", block)
            upload = steps(job)[-1]
            self.assertIn("actions/upload-artifact@", upload)
            self.assertEqual((field(upload, "if"), field(upload, "path")), ("always()", "${{ runner.temp }}/v3-journeys"))
            engine = "elastos/tools/browser-playwright-engine"
            self.assertIn(f"          python3 -I scripts/repeat-download.py npm ci --ignore-scripts --prefix {engine}\n", block)
            self.assertIn(f'"ELASTOS_PLAYWRIGHT_MODULE=$GITHUB_WORKSPACE/{engine}/node_modules/playwright/index.mjs"', block)
            for name in ("V3_ENGINE_ARCHIVE=", "V3_ENGINE_MODEL="):
                self.assertLess(block.index(name), block.index("ci-journeys.sh"))
            for step in steps(job):
                self.assertNotIn("actions/cache", step)
        self.assertIn("${{ env.CI_PLAYWRIGHT_APT_PACKAGES }}", linux)
        # A skipped journey fails the run even on a lane PR or outside the self-hosted queue.
        queue = event_context("merge_group", STUDIO_QUEUE_PREFIX + "2-abc")
        other = dict(queue, **{"github.repository": "elastos/elastos-runtime"})
        pr = event_context("pull_request", "refs/pull/9/merge")
        lane = event_context("pull_request", "refs/pull/9/merge", head_ref="spark/lane")
        rest = {"source-home-macos": "skipped", "release-upstream-assets": "skipped"}
        skips = {**rest, "pr-substance": "skipped", "engine-box-static": "skipped"}
        for context, others in ((pr, rest), (lane, dict.fromkeys(FULL_PROOF_JOBS, "skipped")), (queue, skips), (other, skips)):
            self.assertEqual(self.run_required(context, others), 0)
            for job in (*makers, "v3-journeys-linux", "v3-journeys-macos"):
                self.assertTrue(job_runs(job, context), job)
                for result in ("failure", "cancelled", "skipped"):
                    self.assertEqual(self.run_required(context, {**others, job: result}), 1, (job, result))
                self.assertEqual(self.run_required(context, {**others, job: "skipped"}, installed="false"), 1, job)
        for ref in STUDIO_REFUSED_QUEUE_REFS:
            for job in (makers[1], "v3-journeys-macos"):
                self.assertTrue(job_runs(job, event_context("merge_group", ref)), ref)

    def test_archive_parser_skips_only_on_exact_run_false_for_a_pull_request_or_after_merge(self):
        pr = event_context("pull_request", "refs/pull/9/merge")
        push = event_context("push", "refs/heads/spike/agent-host")
        merge = event_context("merge_group", "refs/heads/gh-readonly-queue/develop/pr-1")
        manual = event_context("workflow_dispatch", "refs/heads/main")
        mac, assets = {job: "skipped" for job in POST_MERGE_JOBS}, {"release-upstream-assets": "skipped"}
        skipped = {"archive-viewer-parser": "skipped"}
        after = {**assets, "pr-substance": "skipped"}
        # The exact answer run=false may skip on a pull request and after the merge.
        self.assertEqual(self.run_required(pr, {**mac, **assets, **skipped}, archive="false"), 0)
        self.assertEqual(self.run_required(push, {**after, **skipped}, archive="false"), 0)
        # An empty answer and a missing answer do not allow the skip.
        self.assertEqual(self.run_required(pr, {**mac, **assets, **skipped}, archive=""), 1)
        self.assertEqual(self.run_required(pr, {**mac, **assets, **skipped}, archive=None), 1)
        self.assertEqual(self.run_required(push, {**after, **skipped}, archive=""), 1)
        self.assertEqual(self.run_required(push, {**after, **skipped}, archive=None), 1)
        # A merge queue does not skip, including when the answer is run=false.
        self.assertEqual(self.run_required(merge, {**after, **skipped}, archive="false"), 1)
        self.assertEqual(self.run_required(merge, {**after, **skipped}, archive=""), 1)
        self.assertEqual(self.run_required(merge, {**after, **skipped}, archive=None), 1)
        # A manual run does not skip either. The word true still means the parser ran.
        self.assertEqual(self.run_required(manual, {**after, **skipped}, archive="false"), 1)
        self.assertEqual(self.run_required(pr, {**mac, **assets, **skipped}, archive="true"), 1)
        self.assertEqual(self.run_required(pr, {**mac, **assets, **skipped}, archive="False"), 1)
        self.assertEqual(self.run_required(pr, {**mac, **assets}, archive="true"), 0)
        self.assertEqual(self.run_required(merge, {**after, **skipped}, archive="true"), 1)

    def test_source_gate_shows_trusted_code_output_when_it_fails(self):
        start = SOURCE_GATE.index("trusted() {\n")
        end = SOURCE_GATE.index("\n}\n", start)
        function = SOURCE_GATE[start:end] + "\n}\n"
        script = "set -euo pipefail\n" + function + "\ntrusted\n"
        stub = textwrap.dedent("""\
            #!/bin/bash
            printf '%s\\n' "$*" >> "$CALLS"
            case "$*" in
              *trusted-code-test.py*) exit 0 ;;
              *trusted-code.py*)
                if [ "$TRUSTED_MODE" = fail ]; then
                  printf '%s\\n' "missing file: planted.rs"
                  exit 1
                fi
                printf '%s\\n' "trusted-code report"
                exit 0
                ;;
              *) exit 9 ;;
            esac
            """)

        def run(mode):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                bindir = root / "bin"
                bindir.mkdir()
                python = bindir / "python3"
                python.write_text(stub)
                python.chmod(0o755)
                calls = root / "calls"
                result = subprocess.run(
                    ["bash", "-c", script], cwd=root, capture_output=True, text=True, timeout=10,
                    env={**os.environ, "PATH": f"{bindir}{os.pathsep}{os.environ['PATH']}",
                         "CALLS": str(calls), "TRUSTED_MODE": mode})
                return result, calls.read_text()

        failed, calls = run("fail")
        self.assertEqual(failed.returncode, 1, failed.stdout + failed.stderr)
        self.assertIn("missing file: planted.rs", failed.stderr)
        self.assertNotIn("missing file: planted.rs", failed.stdout)
        self.assertIn("-I scripts/trusted-code.py", calls)
        self.assertIn("-I scripts/trusted-code-test.py", calls)
        passed, calls = run("pass")
        self.assertEqual(passed.returncode, 0, passed.stderr)
        self.assertNotIn("trusted-code report", passed.stdout)
        self.assertNotIn("trusted-code report", passed.stderr)
        self.assertIn("-I scripts/trusted-code.py", calls)

    def test_installed_app_jobs_skip_only_on_a_notes_only_pull_request(self):
        paths_job = JOBS["installed-app-paths"]
        self.assertEqual(paths_job.split("    permissions:\n", 1)[1].split("    outputs:\n", 1)[0], "      contents: read\n")
        self.assertEqual(field(paths_job.split("    outputs:\n", 1)[1], "run"),
                         "${{ github.event_name != 'pull_request' || steps.decide.outputs.run != 'false' }}")
        self.assertNotRegex(paths_job, r"(?m)continue-on-error|^    needs:")
        checkout, decide = steps("installed-app-paths")
        # The repository's script reads the change list; no other action does.
        self.assertRegex(checkout, r"\Auses: actions/checkout@[0-9a-f]{40} # v5\n")
        self.assertEqual(field(checkout, "fetch-depth"), "0")
        self.assertEqual(field(checkout, "persist-credentials"), "false")
        self.assertNotIn("uses:", decide)
        self.assertIn("        id: decide\n", decide)
        # The step runs the rule held by the event's base commit, from outside the checkout. No
        # expression is pasted into its shell and no branch name, which moves, picks the rule.
        script = self.decide_script(SOURCE)
        self.assertNotIn("${{", script)
        self.assertNotIn("BASE_REF", script)
        self.assertEqual(script.count("ci-installed-app-paths"), 1)
        self.assertIn('if [[ "$BASE_SHA" =~ ^[0-9a-f]{40,64}$ ]] \\\n    && git show "${BASE_SHA}:' + RULE + '" > "$rule" \\\n', script)
        # The answer is compared byte for byte.
        self.assertIn("    && printf 'run=false\\n' | cmp -s - \"$answer\"; then\n", script)
        self.assertEqual(field(decide, "BASE_SHA"), "${{ github.event.pull_request.base.sha }}")
        self.assertEqual(re.findall(r"(?m)^rule=.*$", script), ['rule="$RUNNER_TEMP/installed-app-paths-rule.py"'])
        self.assertEqual(re.findall(r"python3[^\n]*", script), ['python3 -I "$rule" \\'])
        # The rule imports nothing a pull request's tree could supply.
        self.assertEqual(re.findall(r"(?m)^\s*(?:import|from)\s+([\w.]+)", (REPO / RULE).read_text()), ["os", "subprocess", "sys"])
        self.assertEqual(field(decide, "BASE_REF"), "${{ github.base_ref }}")
        self.assertEqual(field(decide, "HEAD_SHA"), "${{ github.event.pull_request.head.sha }}")
        for step in (checkout, decide):
            self.assertEqual(field(step, "if"), "github.event_name == 'pull_request'")
        self.assertIn("python3 scripts/ci-installed-app-paths-test.py", SOURCE_GATE)
        for event, ref, ref_type, override, _ in [*CASES, *NON_WRITER_CASES]:
            for head_ref in (("feature", "batch/20261108", "spark", "sparked/lane", "spark/lane")
                             if event == "pull_request" else ("",)):
                context = event_context(event, ref, ref_type, override, head_ref)
                lane = head_ref.startswith("spark/")
                self.assertEqual(job_runs("installed-app-paths", context), not lane)
                for decided in ("true", "false", "", "False", "skip"):
                    # Only a pull request can skip, and only on the decision step's exact answer.
                    expected = not lane and not (event == "pull_request" and decided == "false")
                    for job in PATH_FILTERED_JOBS:
                        with self.subTest(event=event, ref=ref, head_ref=head_ref, decided=decided, job=job):
                            self.assertEqual(installed_app_runs(SOURCE, job, context, decided), expected)
        # Each job waits for the answer, and the check above sees a guard that ignores it.
        ordinary = event_context("pull_request", "refs/pull/9/merge")
        for job in PATH_FILTERED_JOBS:
            self.assertEqual(field(JOBS[job], "needs").strip("[]").split(", ")[0], "installed-app-paths", job)
            unguarded = SOURCE.replace(field(JOBS[job], "if"), "${{ " + SPARK_SKIP + " }}")
            self.assertTrue(installed_app_runs(unguarded, job, ordinary, "false"), job)

    def decide_script(self, source):
        decide = steps("installed-app-paths", jobs(source))[1]
        # The run block is its 10-space lines; the next job's leading comment follows it.
        return textwrap.dedent(re.match(r"(?:(?: {10}[^\n]*)?\n)*", decide.split("        run: |\n", 1)[1])[0])

    def run_decide(self, base_rule, changes, source=SOURCE, later_rule=None, base_sha=None):
        """The decide step's output for a pull request that writes changes, in a throwaway
        repository whose base commit holds base_rule as the rule script (None: holds none).
        later_rule is the rule the base branch gains after the event; base_sha replaces the
        base commit the event names."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            repo, temp, output = root / "repo", root / "temp", root / "output"
            repo.mkdir()
            temp.mkdir()
            env = fixture_git.fixture_git_env(root, {key: "fixture" for key in fixture_git.IDENTITY})

            def commit(files):
                for name, text in files.items():
                    (repo / name).parent.mkdir(parents=True, exist_ok=True)
                    (repo / name).write_text(text)
                for args in (("add", "-A"), ("commit", "-q", "-m", "fixture")):
                    subprocess.run(["git", "-C", str(repo), *args], env=env, check=True, capture_output=True)

            subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], env=env, check=True, capture_output=True)
            commit({"lab/note.md": "note\n", **({} if base_rule is None else {RULE: base_rule})})

            def git(*args):
                return subprocess.run(["git", "-C", str(repo), *args], env=env, check=True, capture_output=True, text=True).stdout.strip()

            base = git("rev-parse", "HEAD")
            git("checkout", "-q", "-b", "work")
            commit(changes)
            head = git("rev-parse", "HEAD")
            if later_rule is not None:
                git("checkout", "-q", "main")
                commit({RULE: later_rule})
                git("checkout", "-q", "work")
            git("update-ref", "refs/remotes/origin/main", "main")
            result = subprocess.run(["bash", "-e", "-c", self.decide_script(source)], cwd=repo, capture_output=True, text=True,
                                    timeout=60, env={**env, "BASE_REF": "main", "BASE_SHA": base if base_sha is None else base_sha,
                                                     "HEAD_SHA": head, "RUNNER_TEMP": str(temp), "GITHUB_OUTPUT": str(output)})
            self.assertEqual(result.returncode, 0, result.stderr)
            return output.read_text()

    def test_the_base_branch_copy_of_the_rule_decides_and_any_doubt_runs(self):
        honest = (REPO / RULE).read_text()
        notes, code = {"lab/note.md": "changed\n"}, {"lab/note.md": "changed\n", "capsules/a/src/main.rs": "fn main() {}\n"}

        def writes(answer, status=0):
            return f'import os\nopen(os.environ["GITHUB_OUTPUT"], "a").write({answer!r})\nraise SystemExit({status})\n'

        always_skip = writes("run=false\n")
        self.assertEqual(self.run_decide(honest, notes), "run=false\n")
        self.assertEqual(self.run_decide(honest, code), "run=true\n")
        # A pull request that rewrites the rule is judged by the base's rule, which runs the jobs
        # for the rule's own path. The pull request's copy never runs.
        self.assertEqual(self.run_decide(honest, {**notes, RULE: always_skip}), "run=true\n")
        self.assertEqual(self.run_decide(always_skip, code), "run=false\n")
        self.assertEqual(self.run_decide(writes("run=true\n"), {**notes, RULE: always_skip}), "run=true\n")
        # A base branch without the rule runs the jobs, as on the pull request that adds the rule.
        self.assertEqual(self.run_decide(None, notes), "run=true\n")
        self.assertEqual(self.run_decide(None, {**notes, RULE: always_skip}), "run=true\n")
        # The rule is the one in the event's base commit, whatever the base branch holds later.
        self.assertEqual(self.run_decide(honest, code, later_rule=always_skip), "run=true\n")
        self.assertEqual(self.run_decide(always_skip, code, later_rule=honest), "run=false\n")
        self.assertEqual(self.run_decide(None, notes, later_rule=always_skip), "run=true\n")
        # A base commit that is not in the checkout, or a name where a commit belongs, runs the jobs.
        for base_sha in ("0" * 40, "", "main", "origin/main", "HEAD", "work^", "-h", "0" * 39, "0" * 65):
            with self.subTest(base_sha=base_sha):
                self.assertEqual(self.run_decide(honest, notes, base_sha=base_sha), "run=true\n")
        # So does a rule that fails, says nothing, or says anything but the one line, byte for byte.
        for name, rule in {"exits 1": "raise SystemExit(1)\n", "skip, then exits 1": writes("run=false\n", 1),
                           "no answer": "pass\n", "not Python": "(\n", "empty": "", "another word": writes("run=maybe\n"),
                           "two answers": writes("run=false\nrun=true\n"), "skip twice": writes("run=false\nrun=false\n"),
                           "a longer line": writes("run=false \n"), "a second output": writes("run=false\nother=1\n"),
                           "capitals": writes("run=False\n"), "skip, then a blank line": writes("run=false\n\n"),
                           "skip, then blank lines": writes("run=false\n\n\n"), "a blank line first": writes("\nrun=false\n"),
                           "no line end": writes("run=false"), "a carriage return": writes("run=false\r\n")}.items():
            with self.subTest(base_rule=name):
                self.assertEqual(self.run_decide(rule, notes), "run=true\n")

    def test_notes_rule_skips_no_input_the_installed_app_jobs_call(self):
        spec = importlib.util.spec_from_file_location("installed_app_paths", REPO / "scripts/ci-installed-app-paths.py")
        rule = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(rule)
        for job in sorted(INSTALLED_APP_JOBS):
            inputs = job_inputs(WORKFLOW, SOURCE, job)
            if job in MUSL_CHECK_JOBS:
                # The musl check reads the release crates and packaging scripts,
                # not the source-home installer.
                self.assertIn("scripts/check-release-musl.sh", inputs, job)
                self.assertNotIn("scripts/setup-source-home.sh", inputs, job)
            elif job == "v3-journeys-programs-linux":
                # It builds the programs of the journeys and installs no Home.
                self.assertIn("scripts/ci-journeys.sh", inputs, job)
                self.assertNotIn("scripts/setup-source-home.sh", inputs, job)
            else:
                self.assertIn("scripts/setup-source-home.sh", inputs, job)
                self.assertIn("capsules/model-provider/Cargo.toml", inputs, job)
            if job.startswith("source-home-"):
                self.assertIn("lab/agent-conformance/Cargo.toml", inputs, job)
            self.assertNotIn("lab/agent-conformance/standin-runtime/provider_launcher.rs", inputs, job)
            self.assertEqual(sorted(path for path in inputs if rule.is_notes_or_lab(path)), [], job)
        # Capsule folders are inputs whole, so a README.md inside one is no notes path.
        self.assertIn("capsules/home/README.md", job_inputs(WORKFLOW, SOURCE, "v3-journeys-linux"))
        # A step that builds a lab crate or reads a notes file by path is seen.
        call = "          scripts/setup-source-home.sh 2>&1 | tee"
        # The jobs that install no source Home: one builds the programs of the journeys, the other walks.
        walk = '          scripts/ci-journeys.sh "$RUNNER_TEMP/v3-journeys" \\\n'
        make = '          scripts/ci-journeys.sh --programs "$RUNNER_TEMP/v3-journeys-programs/programs.tar"\n'
        for planted, path in (("cargo build --locked --manifest-path lab/redteam/Cargo.toml", "lab/redteam/Cargo.toml"),
                              ('cp "$ROOT/docs/INSTALL.md" "$HOME"', "docs/INSTALL.md"),
                              ('cat "${REPO_ROOT}/PRINCIPLES.md"', "PRINCIPLES.md")):
            self.assertTrue(all(line in SOURCE for line in (call, walk, make)))
            changed = SOURCE
            for line in (call, walk, make):
                changed = changed.replace(line, f"          {planted}\n{line}")
            for job in sorted(INSTALLED_APP_JOBS - MUSL_CHECK_JOBS):
                found = {name for name in job_inputs(WORKFLOW, changed, job) if rule.is_notes_or_lab(name)}
                self.assertIn(path, found, (job, planted))
        # Line by line: the jobs' steps and every script they reach name no notes path but in three
        # messages, and build three test targets, in the elastos workspace, which name no lab crate.
        # The fence script compiles under the remaining wall clock, then starts that one test under timeout.
        messages = {("scripts/check-versioning.sh", "docs/VERSIONING.md"), ("scripts/publish-release.sh", "docs/VERSIONING.md"),
                    ("scripts/v3-acceptance/run.py", "docs/developers/commands.md.")}
        test_targets = {("scripts/pinned-model-consumer-proof.sh",
                         'env "${PROOF_ENV[@]}" "$CARGO_BIN" test --locked -p elastos-server --lib -- --ignored --nocapture '
                         '--exact "$test_id"'),
                        ("scripts/musl-helper-fence.sh",
                         'run_with_budget "$host_compile_limit" "host test compile for $target" '
                         'cargo test --locked -p elastos-server --lib "$@" --no-run || compile_status=$?'),
                        ("scripts/musl-helper-fence.sh",
                         "run_with_budget 39m \"host test compile and run for $target\" "
                         "bash -c \"$start_under\" 600 "
                         'cargo test --locked -p elastos-server --lib "$@" -- --exact --nocapture '
                         "confine_helper_tests::musl_release_helpers_start_under_the_fence"),
                        ("scripts/plain-provider-fence-tests.sh",
                         "cargo test --locked -p elastos-provider-fence --features test-hooks webspace_"),
                        ("scripts/plain-provider-fence-tests.sh",
                         "cargo test --locked -p elastos-runtime --lib -- "
                         "stdio_provider_plans_confine_the_native_child "
                         "webspace_provider_plan_confines_the_native_child "
                         "exit_plan_refusal_creates_no_child "
                         "ipfs_plan_refusal_creates_no_child "
                         "browser_engine_plan_refusal_creates_no_child "
                         "exit_provider_plan_confines_the_native_child "
                         "ipfs_provider_plan_confines_the_native_child "
                         "browser_engine_plan_confines_the_native_child "
                         "content_block_graph_plan_refusal_creates_no_child "
                         "media_plan_refusal_creates_no_child "
                         "availability_plan_refusal_creates_no_child "
                         "custody_plan_refusal_creates_no_child "
                         "protect_plan_refusal_creates_no_child "
                         "tunnel_plan_refusal_creates_no_child "
                         "site_plan_refusal_creates_no_child "
                         "content_block_graph_plan_confines_the_native_child "
                         "media_plan_confines_the_native_child "
                         "availability_plan_confines_the_native_child "
                         "custody_plan_confines_the_native_child "
                         "protect_plan_confines_the_native_child "
                         "tunnel_plan_confines_the_native_child "
                         "site_plan_confines_the_native_child "
                         "a_tunnel_stops_in_its_box "
                         "real_stdio_and_webspace_provider_journeys | tee \"$fixture/journeys.log\""),
                        # No call of Cargo: the runner of the journeys has an option of its own by this name.
                        ("scripts/v3-acceptance/run.py",
                         'parser.add_argument("--tests", type=Path, default=HERE, help=argparse.SUPPRESS)')}

        def seen(source=SOURCE, texts=None):
            lines = installed_app_lines(source, texts)
            return notes_named(lines, rule), {(name, line) for name, line in lines if TEST_TARGET.search(line)}

        self.assertEqual(seen(), (messages, test_targets))
        # `test-behaviour.sh inputs` reaches only the inputs block; the bare call reaches the suite.
        journeys = "scripts/ci-installed-journeys.sh"
        whole = (REPO / journeys).read_text().replace("scripts/test-behaviour.sh inputs", "scripts/test-behaviour.sh")
        self.assertIn(("scripts/home-fixture-contracts-smoke.mjs", "docs"), seen(texts={journeys: whole})[0])
        # Lines above the mode test run on every call, so a plant there is still seen.
        behaviour = "scripts/test-behaviour.sh"
        opening = SCRIPT_MODES[(behaviour, "inputs")]
        for planted, found in (("cat docs/INSTALL.md", 0), ("cargo test --locked", 1)):
            text = (REPO / behaviour).read_text().replace(opening, planted + "\n" + opening, 1)
            self.assertIn((behaviour, "docs/INSTALL.md" if found == 0 else planted), seen(texts={behaviour: text})[found])
        reached = {name for name, _ in installed_app_lines(SOURCE)}
        self.assertLessEqual({"ci.yml", "scripts/setup-source-home.sh", "scripts/update-hop-compare.py", "scripts/check-release-musl.sh",
                              "scripts/ci-installed-journeys.py", "scripts/install-source-home-runtime.py"}, reached)
        # A reached script that reads a bare docs/ path, and a step or script that builds the
        # model-provider capsule's test targets with no lab/ on its command line, are both seen.
        installer = "scripts/install-source-home-runtime.py"
        for planted in ("    text = open('docs/INSTALL.md').read()", "cat docs/INSTALL.md", 'cp -R "${ROOT}/lab" "$HOME"',
                        'head -1 "$REPO_ROOT/PRINCIPLES.md"', "ls docs/*.md", '    text = (Path("docs") / "INSTALL.md").read_text()',
                        "    text = open(os.path.join(ROOT, 'lab', 'x')).read()"):
            notes, _ = seen(texts={installer: (REPO / installer).read_text() + planted + "\n"})
            self.assertEqual({name for name, _ in notes - messages}, {installer}, planted)
            notes, _ = seen(SOURCE.replace(call, f"          {planted.strip()}\n{call}"))
            self.assertEqual({name for name, _ in notes - messages}, {"ci.yml"}, planted)
        # A command split across lines with a backslash is read as the one line it is.
        split = '"$CARGO_BIN" \\\n              test \\\n              --locked'
        for planted, line in (("(cd capsules/model-provider && cargo test --locked)", None),
                              ('"$CARGO_BIN" test --locked --manifest-path "${ROOT}/capsules/model-provider/Cargo.toml"', None),
                              ("cargo build --locked --release --all-targets", None), ("cargo clippy --tests", None),
                              (split, '"$CARGO_BIN" test --locked'), ("cargo \\\ntest", "cargo test")):
            _, built = seen(SOURCE.replace(call, f"          {planted}\n{call}"))
            self.assertEqual(built - test_targets, {("ci.yml", line or planted)})
            _, built = seen(texts={"scripts/setup-source-home.sh": (REPO / "scripts/setup-source-home.sh").read_text() + planted + "\n"})
            self.assertEqual(built - test_targets, {("scripts/setup-source-home.sh", line or planted)})

    def test_pull_request_runs_cancel_only_when_the_source_gate_fails(self):
        watcher = JOBS["cancel-on-failure"]
        self.assertNotIn("actions/checkout@", watcher)
        self.assertEqual(watcher.split("    permissions:\n", 1)[1].split("    steps:\n", 1)[0], "      actions: write\n")
        for event, ref, ref_type, override, _ in CASES:
            for head in ("elastos/elastos-runtime", "someone/fork"):
                context = event_context(
                    event, ref, ref_type, override,
                    **{"github.repository": "elastos/elastos-runtime",
                       "github.event.pull_request.head.repo.full_name": head})
                self.assertEqual(job_runs("cancel-on-failure", context),
                                 event == "pull_request" and head == "elastos/elastos-runtime", (event, head))
        cancelled = ["repos/elastos/elastos-runtime/actions/runs/7/cancel"]
        watch = ("cancel-on-failure", "in_progress", None)
        lint = ("lint", "in_progress", None)
        journey = ("source-home-linux (ubuntu-24.04)", "in_progress", None)

        def gates(state, one=None, its=None):
            """The three gate jobs in one state, but for the job named one."""
            return [(name, *(its if name == one else state)) for name in GATES]

        running, passed = ("in_progress", None), ("completed", "success")
        # A red source-gate, or a red part of it, cancels at the poll that shows it, whatever the
        # two others do. A watcher that ignored it would read on and cancel nothing.
        for name in GATES:
            for conclusion in ("failure", "timed_out"):
                for rest in (running, passed):
                    red = gates(rest, name, ("completed", conclusion))
                    settled = [watch, *gates(passed, name, ("completed", conclusion)), ("lint", *passed)]
                    self.assertEqual(
                        self.run_cancel_watcher([[watch, *gates(running), lint, journey],
                                                 [watch, *red, lint, journey], settled, settled]),
                        (0, cancelled, 2), f"a {name} {conclusion} must cancel the pull request run")
        # Every other job may be red while the gate still runs and after it has passed: nothing is
        # cancelled, and the watch ends with the gate while the other jobs run on.
        later = sorted(set(JOBS) - {*GATES, "cancel-on-failure"})
        self.assertEqual(len(later), len(REQUIRED_NEEDS) - len(GATES) + 1)  # and required itself
        verdict = "core size against elastos/CORE-BUDGET"
        for conclusion in ("failure", "timed_out"):
            reds = [(name, "completed", conclusion) for name in later]
            reds += [("core-size", "completed", conclusion, [(step, "failure")])
                     for step in ("core-size tests", "measure the core", verdict)]
            self.assertEqual(
                self.run_cancel_watcher([[watch, *gates(running), *reds, journey],
                                         [watch, *gates(passed), *reds, journey],
                                         [watch, *gates(passed), *reds]]),
                (0, [], 2), f"a later {conclusion} must let the other jobs finish")
            # A red job before it does not hide a red gate.
            for name in GATES:
                red = gates(running, name, ("completed", conclusion))
                self.assertEqual(self.run_cancel_watcher([[watch, *gates(running), *reds, journey],
                                                          [watch, *red, *reds, journey]]),
                                 (0, cancelled, 2), name)
        # Two ended gate jobs are not the whole gate: the watch goes on until the third has ended.
        for name in GATES:
            waiting = [watch, *gates(passed, name, running), lint]
            red = [watch, *gates(passed, name, ("completed", "failure")), lint]
            self.assertEqual(self.run_cancel_watcher([waiting, waiting, red]), (0, cancelled, 3), name)
            self.assertEqual(self.run_cancel_watcher([waiting, waiting, [watch, *gates(passed), lint]]),
                             (0, [], 3), name)
        # A listing without the whole gate ends after two polls in a row with no unfinished job; a
        # completed job before dependent jobs appear is not the end of the run.
        part = ("source-gate", *passed)
        done = [watch, part, ("source-home-macos", *passed), ("lint", "completed", "cancelled")]
        self.assertEqual(self.run_cancel_watcher([[watch, part], [watch, part, lint], done, done]), (0, [], 4))
        # No matrix stops its other rows at the first red one, and no job but the watcher can cancel the run.
        self.assertEqual({job: field(block, "fail-fast") for job, block in JOBS.items() if "\n    strategy:\n" in block},
                         dict.fromkeys(("test-behaviour", "page-layouts", "release-upstream-assets", "source-home-linux", "source-home-linux-arm64",
                                        "engine-box-static", "v3-journeys-programs-linux", "v3-journeys-programs-macos", "v3-journeys-linux"), "false"))
        self.assertEqual([job for job, block in JOBS.items() if "actions: write" in block], ["cancel-on-failure"])
        # The budget mode is the job's: enforce, so a failed verdict is a red job.
        # Refusals and an unknown mode fail the measure step in both modes.
        self.assertIn("    env:\n      # A budget overrun fails the job.\n"
                      "      CORE_BUDGET_MODE: enforce\n", JOBS["core-size"])
        self.assertNotRegex(JOBS["core-size"], r"(?m)^\s+(?:if|continue-on-error):")
        self.assertNotRegex("".join(steps("core-size")), r"CORE_BUDGET_MODE\s*[:=]")  # no step overrides it
        # The verdict is the last step. On a pull request that step passes --base into --check.
        names = [step.splitlines()[0] for step in steps("core-size")]
        self.assertEqual(names[-2:], ["name: measure the core", f"name: {verdict}"])
        verdict_run = (
            'base=(); [[ "$GITHUB_EVENT_NAME" != pull_request ]] || base=(--base "origin/$BASE_REF"); '
            'python3 -I scripts/core-size.py --check ${base[@]+"${base[@]}"}'
        )
        self.assertEqual(field(steps("core-size")[-1], "run"), verdict_run)
        planted = SOURCE.replace(verdict_run, verdict_run + " || true")
        self.assertNotEqual(field(steps("core-size", jobs(planted))[-1], "run"), verdict_run)

    def test_upg1_requires_all_three_native_update_results(self):
        arm = "update-hop-linux-arm64"
        self.assertIn(arm, set(JOBS))
        self.assertEqual(field(JOBS[arm], "runs-on"), "ubuntu-22.04-arm")
        required = field(JOBS["required"], "needs").strip("[]").split(", ")
        command = 'python3 scripts/update-hop-compare.py check-result "$CI_HOP_ROOT/package/results/result.json"'
        for job in ("source-home-macos", "update-hop-linux", arm):
            with self.subTest(job=job):
                self.assertIn(job, required)
                header = JOBS[job].split("    steps:", 1)[0]
                self.assertNotIn("continue-on-error:", header)
                self.assertEqual(field(header, "ELASTOS_UPDATE_HOP_TARGET_VERSION"), '"3.0.0"')
                verdicts = [step for step in steps(job) if command in step]
                self.assertEqual(len(verdicts), 1)
                verdict = verdicts[0]
                self.assertNotRegex(verdict, r"(?m)^        (if|continue-on-error):")
                if job == "source-home-macos":
                    self.assertEqual(field(verdict, "run"), command)
                else:
                    self.assertEqual(textwrap.dedent(verdict.partition("        run: |\n")[2]).strip(),
                                     'set -euo pipefail\n' + command + ' | tee -a "$GITHUB_STEP_SUMMARY"')
        pr = event_context("pull_request", "refs/pull/9/merge")
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result=result):
                self.assertEqual(self.run_required(pr, {arm: result}), 1)

    def test_macos_budgets_both_hops_and_caches_the_stable_pin(self):
        mac = steps("source-home-macos")
        with self.subTest("job budget"):
            self.assertEqual(field(JOBS["source-home-macos"], "timeout-minutes"), "360")
        fetch = next(i for i, step in enumerate(mac) if "--from-stable fetch-previous-release" in step)
        for step, action in ((mac[fetch - 1], "restore"), (mac[fetch + 1], "save")):
            self.assertIn(f"actions/cache/{action}@", step)
            self.assertEqual(field(step, "key"), "stable-release-${{ hashFiles('scripts/update-hop-stable-release.json') }}")
            self.assertEqual(field(step, "path"), "${{ runner.temp }}/stable-release-cache")
        self.assertIn('"$RUNNER_TEMP/stable-release-cache" "$RUNNER_TEMP/stable-release"', mac[fetch])
        self.assertEqual(field(mac[fetch - 1], "id"), "stable-release-cache")
        self.assertIn("steps.stable-release-cache.outputs.cache-hit != 'true'", field(mac[fetch + 1], "if"))

    def test_macos_reclaims_first_hop_only_after_both_cleanup_receipts(self):
        mac = steps("source-home-macos")
        index = next(i for i, step in enumerate(mac) if "name: macos-cli-update-hop-receipt" in step)
        cleanup = mac[index + 1]
        self.assertTrue(cleanup.startswith("name: reclaim the regular hop before UPG-1\n"))
        self.assertIn("restore the stable release", mac[index + 2])
        self.assertIn("root / 'regular-build.json'", next(step for step in mac if "--from-stable build-ci-hop" in step))
        for missing, passed in ((None, True), ("package", False), ("build-inputs", False), ("package", None), ("build-inputs", None)):
            with self.subTest(missing=missing, passed=passed), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                for name in ("package/results/result.json", "build-inputs/build.json"):
                    path = root / name
                    path.parent.mkdir(parents=True)
                    value = passed if name.split("/")[0] == missing else True
                    if value is not None:
                        path.write_text(json.dumps({"cleanup": {"passed": value}, "source": name}))
                done = subprocess.run(["bash", "-ec", run_script(cleanup)], env={**os.environ, "CI_HOP_ROOT": directory},
                                      capture_output=True, text=True, timeout=10)
                self.assertEqual(done.returncode == 0, missing is None, done.stderr)
                for name in ("package", "build-inputs"):
                    self.assertEqual((root / name).exists(), missing is not None)
                if missing is None:
                    self.assertEqual(json.loads((root / "regular-build.json").read_text())["source"], "build-inputs/build.json")

    def test_macos_also_runs_the_stable_upgrade_and_keeps_its_result(self):
        mac = steps("source-home-macos")
        pin = "scripts/update-hop-stable-release.json"
        self.assertEqual(json.loads((WORKFLOW.parents[2] / pin).read_text())["version"], "2.0.2")
        stable = [step for step in mac if "--from-stable" in step]
        self.assertEqual(len(stable), 4)
        for step in stable:
            self.assertEqual(step.count("--from-stable"), step.count("python3 scripts/update-hop-compare.py "))
            self.assertNotRegex(step, r"(?m)^        (if|continue-on-error):")
            self.assertIn("set -euo pipefail", step)
        fetch, build, generate, run = stable
        self.assertIn("fetch-previous-release", fetch)
        self.assertIn('"$RUNNER_TEMP/stable-release"', fetch)
        for step in (build, generate):
            self.assertIn('--previous "$RUNNER_TEMP/stable-release"', step)
        self.assertIn('build-ci-hop "$CI_HOP_ROOT/stable/build-inputs"', build)
        self.assertIn("--never-ready", build)
        self.assertIn('generate-ci-hop "$CI_HOP_ROOT/stable/package"', generate)
        self.assertIn('--never-ready-runtime "$CI_HOP_ROOT/stable/build-inputs/elastos-never-ready"', generate)
        self.assertIn('ELASTOS_CI_REQUIRE_REAL_RUNTIME: "1"', run)
        self.assertIn("ELASTOS_CI_FIXTURE_MANIFEST_SHA256", run)
        self.assertIn('inspect "$package/fixture.json"', run)
        self.assertIn('run "$package/fixture.json" "$package/results"', run)
        self.assertIn('check-result "$package/results/result.json"', run)
        upload = mac[mac.index(run) + 1]
        self.assertIn("name: macos-stable-update-hop-receipt", upload)
        self.assertIn("${{ env.CI_HOP_ROOT }}/stable/package/results/result.json", upload)
        self.assertEqual(field(upload, "if-no-files-found"), "error")
        self.assertIn("if: always()", upload)
        self.assertEqual(field(run, "id"), "stable-upgrade")
        self.assertEqual(field(upload, "if"), "always() && env.CI_HOP_ROOT != '' && "
                         "(steps.stable-upgrade.outcome == 'success' || steps.stable-upgrade.outcome == 'failure')")
        for path in ("home-system/*.png", "diagnostics/"):
            self.assertIn("${{ env.CI_HOP_ROOT }}/stable/package/results/" + path, upload)
        self.assertIn("root / 'stable'", mac[mac.index(upload) + 1])

    def test_live_update_jobs_bind_the_v3_target_across_steps(self):
        for job in ("source-home-macos", "update-hop-linux"):
            with self.subTest(job=job):
                self.assertEqual(field(JOBS[job].split("    steps:", 1)[0], "ELASTOS_UPDATE_HOP_TARGET_VERSION"), '"3.0.0"')

    def test_disposable_refusals_run_on_mac_build_without_operator_inputs(self):
        mac_steps = steps("source-home-macos")
        names = [step.splitlines()[0] for step in mac_steps]
        generate = names.index("name: generate disposable signed install and update fixture")
        prove = names.index("name: prove installed Home account and System update with Carrier hop and refusals")
        build = names.index("name: build two actual Runtime versions")
        capacity = names.index("name: reserve hosted Mac build and fixture capacity")
        self.assertLess(capacity, names.index("name: source-home into isolated MAC_TEST_HOME"))
        self.assertIn("prepare-ci-disk", mac_steps[capacity])
        self.assertEqual(build + 1, generate)
        self.assertIn("build-ci-hop", mac_steps[build])
        self.assertIn("assert os.environ['CI_MAC_BUILD_DIR_FRESH'] == 'true'", mac_steps[build])
        self.assertIn("'initially_absent': True", mac_steps[build])
        self.assertIn("assert directory == pathlib.Path(os.environ['RUNNER_TEMP']) / 'source-home-macos-build'", mac_steps[build])
        self.assertIn("assert target == pathlib.Path(os.environ['RUNNER_TEMP']) / 'source-home-macos-target'", mac_steps[build])
        self.assertIn("'target_directory': str(target)", mac_steps[build])
        self.assertIn('--runtime "$CARGO_TARGET_DIR/release/elastos" --previous "$RUNNER_TEMP/previous-release"', mac_steps[build])
        setup = mac_steps[names.index("name: source-home into isolated MAC_TEST_HOME")]
        self.assertIn('echo "ELASTOS_RELEASE_VERSION=$ELASTOS_RELEASE_VERSION" >> "$GITHUB_ENV"', setup)
        # The old side is the pinned published release; the cache serves it and a miss reads the seed.
        restore = names.index("name: restore the pinned published release")
        fetch = names.index("name: fetch the pinned published release")
        save = names.index("name: save the pinned published release")
        self.assertEqual((fetch, save, build), (restore + 1, restore + 2, restore + 3))
        key = "previous-release-${{ hashFiles('scripts/update-hop-previous-release.json') }}"
        self.assertEqual(field(mac_steps[restore], "key"), key)
        self.assertEqual(field(mac_steps[save], "key"), key)
        for step in (mac_steps[restore], mac_steps[save]):
            self.assertRegex(field(step, "uses"), r"^actions/cache/(?:restore|save)@[0-9a-f]{40} # v")
        self.assertIn('fetch-previous-release \\\n            "$RUNNER_TEMP/previous-release-cache" "$RUNNER_TEMP/previous-release"', mac_steps[fetch])
        self.assertNotIn("if:", mac_steps[fetch])
        self.assertIn('--previous "$RUNNER_TEMP/previous-release"', mac_steps[generate])
        self.assertLess(names.index("name: source-home into isolated MAC_TEST_HOME"), generate)
        self.assertEqual(prove, generate + 1)
        self.assertNotIn("if:", mac_steps[generate])
        self.assertNotIn("if:", mac_steps[prove])
        self.assertIn("generate-ci-hop", mac_steps[generate])
        self.assertIn('--runtime "$CI_HOP_ROOT/build-inputs/elastos-old"', mac_steps[generate])
        self.assertIn('--next-runtime "$CI_HOP_ROOT/build-inputs/elastos-new"', mac_steps[generate])
        self.assertIn('--system-runtime "$CI_HOP_ROOT/build-inputs/elastos-system"', mac_steps[generate])
        self.assertIn('--build-receipt "$CI_HOP_ROOT/build-inputs/build.json"', mac_steps[generate])
        self.assertIn('--support-home "$RUNNER_TEMP/elastos-mac-test-home/Library/Application Support/elastos"', mac_steps[generate])
        self.assertIn("ELASTOS_CI_FIXTURE_SCOPE: ci-rehearsal", mac_steps[prove])
        self.assertIn('ELASTOS_CI_REQUIRE_REAL_RUNTIME: "1"', mac_steps[prove])
        self.assertIn('python3 scripts/update-hop-compare.py run "$CI_HOP_ROOT/package/fixture.json"', mac_steps[prove])
        verdict = mac_steps[prove + 1]
        self.assertIn('update-hop-compare.py check-result "$CI_HOP_ROOT/package/results/result.json"', verdict)
        self.assertNotIn("if:", verdict)
        for step in mac_steps[generate:prove + 1]:
            self.assertNotIn("FIXTURE_ARTIFACT_ID", step)
            self.assertNotIn("GH_TOKEN", step)
            self.assertNotIn("inputs.", step)
        upload = mac_steps[names.index("name: retain the safe CI hop receipt")]
        self.assertIn("${{ env.CI_HOP_ROOT }}/package/results/result.json", upload)
        self.assertEqual(field(upload, "name"), "retain the safe CI hop receipt")
        self.assertIn("name: macos-cli-update-hop-receipt", upload)
        self.assertIn("if: always()", upload)
        cleanup = mac_steps[names.index("name: remove stopped CI hop fixture files")]
        self.assertIn("get('cleanup', {}).get('passed')", cleanup)
        self.assertIn("shutil.rmtree(root)", cleanup)

    def test_linux_hop_installs_the_pinned_release_and_proves_update_refusals_and_undo(self):
        for job, arch in (("update-hop-linux", "amd64"), ("update-hop-linux-arm64", "arm64")):
            with self.subTest(job=job):
                self.check_linux_hop(job, arch)

    def check_linux_hop(self, job, arch):
        linux_steps = steps(job)
        self.assertIn(f'ci-kubo-cache.py key linux-{arch} ', JOBS[job])
        self.assertIn(f'ci-kubo-cache.py fetch linux-{arch} ', JOBS[job])
        self.assertIn(f'name: {job}-logs', JOBS[job])
        names = [step.splitlines()[0] for step in linux_steps]
        order = [names.index("name: " + name) for name in (
            "source-home into isolated HOME", "prepare installed Home browser", "install the pinned published release",
            "build two actual Runtime versions", "generate disposable signed install and update fixture",
            "prove installed Home account and System update with Carrier hop and refusals",
            "require the update from the published release, no new provider warnings, signed Undo and legacy refusal")]
        self.assertEqual(order, sorted(order))
        self.assertEqual(order[2:], list(range(order[2], order[2] + 5)))
        source_home, _, install, build, generate, prove, verdict = (linux_steps[index] for index in order)
        for step, command in ((install, "install-previous-release"), (build, "build-ci-hop"),
                              (generate, "generate-ci-hop"), (prove, "inspect"), (prove, "run")):
            self.assertIn(f"\n          python3 scripts/update-hop-compare.py {command} ", step)
            self.assertNotIn("continue-on-error:", step)
        # The seed's HTTP route does not serve the Linux Runtime; a Home installs the pin over Carrier.
        self.assertIn('install-previous-release \\\n            "$RUNNER_TEMP/previous-release-home" "$RUNNER_TEMP/previous-release"', install)
        self.assertIn('export XDG_DATA_HOME="${SOURCE_HOME}/.local/share"', source_home)
        # The source Home is stamped as the release that the hop builds first, so that build is
        # already there: the job compiles this source under two versions, not under three.
        export, = re.findall(r"(?m)^ *(export ELASTOS_RELEASE_VERSION=.*)$", source_home)
        target = field(JOBS[job], "ELASTOS_UPDATE_HOP_TARGET_VERSION").strip('"')
        stamp = subprocess.run(["bash", "-euc", export + '; printf %s "$ELASTOS_RELEASE_VERSION"'], capture_output=True, text=True,
                               check=True, env={"PATH": os.environ["PATH"], "ELASTOS_UPDATE_HOP_TARGET_VERSION": target}).stdout
        hop = runpy.run_path(str(REPO / "scripts/update-hop-compare.py"))
        with mock.patch.dict(os.environ, {"ELASTOS_UPDATE_HOP_TARGET_VERSION": target}):
            first = hop["cli_next_version"](hop["cli_previous_pin"]()["version"])
        self.assertEqual(sorted({stamp, first, hop["cli_advance_version"](first)}), [target, hop["cli_advance_version"](target)])
        # Nothing between the two may change what Cargo compares: directories, profile, version.
        between = "".join(linux_steps[order[0] + 1:order[3]])
        self.assertNotRegex(between, r"ELASTOS_RELEASE_VERSION|CARGO_|RUSTFLAGS|cargo clean")
        self.assertIn('--runtime "$CARGO_TARGET_DIR/release/elastos" --previous "$RUNNER_TEMP/previous-release"', build)
        self.assertIn('--support-home "$RUNNER_TEMP/elastos-source-home/.local/share/elastos"', generate)
        self.assertIn("ELASTOS_CI_FIXTURE_SCOPE: ci-rehearsal", prove)
        self.assertIn('ELASTOS_CI_REQUIRE_REAL_RUNTIME: "1"', prove)
        self.assertIn('update-hop-compare.py check-result "$CI_HOP_ROOT/package/results/result.json"', verdict)
        for step in (install, build, generate, prove, verdict):
            self.assertNotIn("if:", step)
            self.assertNotRegex(step, r"FIXTURE_ARTIFACT_ID|GH_TOKEN|inputs\.")
        upload = linux_steps[names.index("name: retain the safe CI hop receipt")]
        self.assertIn("if: always()", upload)
        platform = "linux" if arch == "amd64" else "linux-arm64"
        self.assertIn(f"name: {platform}-cli-update-hop-receipt", upload)

    def test_a_job_says_how_near_its_compiles_came_to_the_end_of_the_swap(self):
        """Run 51729383651 lost musl-check-linux to a full swap; two days before it had passed at 85 %, and nobody was told."""
        def room(peak, total):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                if peak is not None:
                    (root / "memory.swap.peak").write_text(f"{peak}\n")
                if total is not None:
                    (root / "meminfo").write_text(f"MemTotal: 16366592 kB\nSwapTotal:  {total} kB\nSwapFree: 1 kB\n")
                result = subprocess.run(["bash", str(REPO / "scripts/ci-swap-room.sh"), str(root), str(root / "meminfo")],
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual((result.returncode, result.stderr), (0, ""))
                return result.stdout
        gib = 1024 ** 2
        # The run of 23 December, the same need with today's swap file, and the edge of the warning.
        self.assertIn("::warning::the Rust compiles needed 84 % of the swap", room(10025164800, 11 * gib + 256))
        self.assertEqual(room(10025164800, 27 * gib), "Rust compiles needed 9560 of 27648 MiB of swap at most (34 %)\n")
        self.assertNotIn("::warning::", room(74 * 1024 ** 2, 100 * 1024))
        self.assertIn("::warning::the Rust compiles needed 75 %", room(75 * 1024 ** 2, 100 * 1024))
        self.assertNotIn("::warning::", room(0, 27 * gib))
        # What could not be read is said, and is not taken for room.
        for peak, total in ((None, 27 * gib), ("n/a", 27 * gib), (5, None), (5, 0)):
            self.assertIn("::warning::could not read how much swap", room(peak, total), (peak, total))
        # Every compile report asks, and every job that caps its compiles makes the same swap file.
        self.assertEqual(SOURCE.count('for f in memory.peak memory.swap.peak;'), SOURCE.count('bash scripts/ci-swap-room.sh "$cg"\n'))
        self.assertEqual(set(re.findall(r"fallocate -l (\S+) /ci-swapfile", SOURCE)), {"24G"})

    def run_free_disk(self, *arguments, free=("100",)):
        """Run ci-free-disk.sh with a df that reports these GiB in turn and a sudo that only
        writes down what it was asked; return (status, sudo calls, output)."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "sizes").write_text("".join(f"{int(float(size) * 1024 * 1024) if size else 'n/a'}\n" for size in free))
            (root / "df").write_text(
                '#!/bin/sh\n[ "$*" = "-Pk /" ] || exit 9\nsize="$(sed -n 1p "$FAKE/sizes")"\n'
                'sed 1d "$FAKE/sizes" > "$FAKE/rest" && [ ! -s "$FAKE/rest" ] || mv "$FAKE/rest" "$FAKE/sizes"\n'
                'printf "Filesystem 1024-blocks Used Available Capacity Mounted\\n/dev/root 1 1 %s 1%% /\\n" "$size"\n')
            (root / "sudo").write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$FAKE/calls"\n')
            for name in ("df", "sudo"):
                (root / name).chmod(0o700)
            result = subprocess.run(["bash", str(REPO / "scripts/ci-free-disk.sh"), *arguments], capture_output=True, text=True,
                                    timeout=30, env={"PATH": f"{root}{os.pathsep}/usr/bin{os.pathsep}/bin", "FAKE": str(root)})
            calls = root / "calls"
            return result.returncode, calls.read_text().splitlines() if calls.exists() else [], result.stdout + result.stderr

    def test_hosted_disks_are_cleaned_only_when_room_is_short(self):
        cleaned = ["rm -rf /usr/share/dotnet /usr/local/lib/android /opt/ghc /usr/local/.ghcup /opt/hostedtoolcache/CodeQL",
                   "docker image prune --all --force"]
        # Room enough: not one file is deleted, and the job goes on at once.
        for free in ("60", "60.9", "95"):
            self.assertEqual(self.run_free_disk("60", free=(free,))[:2], (0, []), free)
        # Short, or not readable: everything that was deleted before is deleted, once.
        for free in ("59.9", "16", "0", ""):
            self.assertEqual(self.run_free_disk("60", free=(free, "80"))[:2], (0, cleaned), free)
        for wrong in ((), ("",), ("0",), ("many",), ("6O",)):
            status, calls, _ = self.run_free_disk(*wrong)
            self.assertNotEqual(status, 0, wrong)
            self.assertEqual(calls, [], wrong)
        # The workflow deletes no SDK by itself, and no job asks twice. The ARM64 journey shares its steps.
        self.assertNotRegex(SOURCE, r"rm -rf /(?:usr|opt)")
        asking = {job: block.count("ci-free-disk.sh") for job, block in JOBS.items() if "ci-free-disk.sh" in block}
        self.assertEqual(asking, dict.fromkeys(("lint", "unsupported-os", "scaffold-journey", "test-elastos", "test-elastos-agents", "test-elastos-programs", "test-elastos-linked", "test-capsules", "source-home-linux",
                                                "update-hop-linux", "update-hop-linux-arm64", "musl-check-linux",
                                                "musl-check-linux-arm64"), 1))
        self.assertEqual(set(re.findall(r"(\S+ \S+ci-free-disk\.sh[^\n]*)", SOURCE)), {"bash scripts/ci-free-disk.sh 60"})

    def test_engine_cache_has_exact_recipe_key_and_trusted_writers_only(self):
        restore, = [step for step in steps("engine-llama-arm64")
                    if step.startswith("name: restore pinned ARM64 engine\n")]
        save, = [step for step in steps("engine-llama-arm64")
                 if step.startswith("name: save pinned ARM64 engine\n")]
        self.assertIn("actions/cache/restore@", restore)
        self.assertIn("actions/cache/save@", save)
        self.assertEqual(field(restore, "key"), "${{ steps.engine-recipe.outputs.cache-key }}")
        self.assertEqual(field(save, "key"), "${{ steps.engine-cache.outputs.cache-primary-key }}")
        self.assertNotIn("restore-keys:", restore)
        for event, ref, ref_type, override, cached in CASES:
            for hit in ("true", "false"):
                context = event_context(
                    event, ref, ref_type, override,
                    **{"env.CI_USE_CACHE": str(cached).lower(),
                       "steps.engine-cache.outputs.cache-hit": hit})
                self.assertEqual(evaluate(field(save, "if"), context),
                                 cached and (event, ref) in CACHE_WRITERS and hit == "false")
        self.assertEqual(field(JOBS["engine-llama-arm64"], "image"),
                         field(JOBS["engine-llama-arm64"], "BUILD_CONTAINER_IMAGE"))
        prerequisite, = [step for step in steps("engine-llama-arm64")
                         if step.startswith("name: install engine build tools\n")]
        self.assertIn("run: bash scripts/ci-apt-prerequisites.sh", prerequisite)
        self.assertIn('ENGINE_BUILD_TOOLS: build-essential cmake git ca-certificates curl binutils file python3',
                      JOBS["engine-llama-arm64"])

    def test_apt_restore_verifier_checks_signed_indexes_and_archive_hashes(self):
        helper = (WORKFLOW.parents[2] / "scripts/ci-apt-prerequisites.sh").read_text()
        lists = helper.split("verify_cached_lists() {", 1)[1].split("\narchive_manifest() {", 1)[0]
        archives = helper.split("verify_archives() {", 1)[1].split("\nverify_cached_lists() {", 1)[0]
        self.assertIn("gpgv --keyring /usr/share/keyrings/ubuntu-archive-keyring.gpg", lists)
        self.assertIn('--output "$verified_file" "$inrelease"', lists)
        self.assertIn("digest=$(awk", lists)
        self.assertIn('"$verified_file")', lists)
        self.assertIn('apt-helper cat-file "$package_file" | sha256sum', lists)
        self.assertIn('[[ "$actual" == "$digest" ]] || return 1', lists)
        self.assertIn('digest=$(as_root sha256sum "$archive")', archives)
        self.assertIn('$1 == "SHA256:" && $2 == hash', archives)
        self.assertLess(helper.index("if verify_cached_lists; then"), helper.index("install_offline \"$cached_sources\""))
        self.assertLess(helper.index("verify_archives restore \"${cached_options[@]}\""),
                        helper.index("install_offline \"$cached_sources\""))

    def test_engine_apt_caches_bind_all_inputs_to_the_verifier(self):
        cache_paths = ("/var/cache/apt/archives/*.deb", "/var/cache/apt/ci-lists",
                       "/var/cache/apt/ci-mirror", "/var/cache/apt/ci-packages")
        for job in ("engine-llama-amd64", "engine-llama-arm64"):
            with self.subTest(job=job):
                job_steps = steps(job)
                restore, = [step for step in job_steps if step.startswith("name: restore engine build-tool archives\n")]
                install, = [step for step in job_steps if step.startswith("name: install engine build tools\n")]
                save, = [step for step in job_steps if step.startswith("name: save engine build-tool archives\n")]
                self.assertIn("actions/cache/restore@", restore)
                self.assertIn("actions/cache/save@", save)
                self.assertLess(job_steps.index(restore), job_steps.index(install))
                self.assertLess(job_steps.index(install), job_steps.index(save))
                self.assertEqual(field(install, "run"), RESTORE_VERIFIERS["restore engine build-tool archives"])
                self.assertNotIn("        if:", install)
                for cache_step in (restore, save):
                    paths = re.search(r"(?m)^          path: \|\n((?:            .*\n)+)", cache_step)
                    self.assertIsNotNone(paths)
                    self.assertEqual(tuple(paths[1].split()), cache_paths)
                    self.assertEqual(field(cache_step, "key"), field(restore, "key"))
                key = field(restore, "key")
                for input_name in ("runner.arch", "env.BUILD_CONTAINER_IMAGE", "env.ENGINE_BUILD_TOOLS",
                                   "hashFiles('scripts/ci-apt-prerequisites.sh')", "github.run_id"):
                    self.assertIn(input_name, key)
                self.assertEqual(field(restore, "restore-keys"), key.removesuffix("${{ github.run_id }}"))
                self.assertIn("steps.apt-prerequisites.outputs.changed == 'true'", field(save, "if"))

    def test_engine_recipe_key_changes_with_source_container_or_tools(self):
        for arch in ("amd64", "arm64"):
            with self.subTest(arch=arch):
                self.assert_engine_recipe_inputs(arch)

    def assert_engine_recipe_inputs(self, arch):
        recipe, = [step for step in steps("engine-llama-" + arch) if "id: engine-recipe" in step]
        script = run_script(recipe).replace("/var/cache/apt/ci-packages", "ci-packages")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "scripts/build/build-llama-server-bundle.sh"
            source.parent.mkdir(parents=True)
            source.write_text("original flags")
            helper = root / "scripts/verify-linux-engine.py"
            helper.write_text("original verifier")
            output = root / "output"
            env = {**os.environ, "GITHUB_OUTPUT": str(output),
                   "BUILD_CONTAINER_IMAGE": "pinned-image", "ENGINE_BUILD_TOOLS": "pinned-tools"}
            if arch == "amd64":
                manifest = root / "ci-packages"
                manifest.write_text("gcc:amd64=11.1\n")

            def key():
                output.write_text("")
                subprocess.run(["bash", "-euo", "pipefail", "-c", script],
                               cwd=root, env=env, check=True, capture_output=True, text=True)
                return output.read_text()

            original = key()
            if arch == "amd64":
                manifest.write_text("gcc:amd64=11.2\n")
                self.assertNotEqual(original, key())
                manifest.unlink()
                with self.assertRaises(subprocess.CalledProcessError) as failed:
                    key()
                self.assertIn("ci-packages", failed.exception.stderr)
                self.assertEqual(output.read_text(), "")
                manifest.write_text("gcc:amd64=11.1\n")
            helper.write_text("changed verifier")
            self.assertNotEqual(original, key())
            helper.write_text("original verifier")
            self.assertRegex(original, rf"^cache-key=develop-llama-{arch}-[0-9a-f]{{64}}\n$")
            source.write_text("changed flags")
            self.assertNotEqual(original, key())
            source.write_text("original flags")
            for name in ("BUILD_CONTAINER_IMAGE", "ENGINE_BUILD_TOOLS"):
                previous = env[name]
                env[name] += " changed"
                self.assertNotEqual(original, key())
                env[name] = previous
            env["RECIPE_COMMIT"] = "changed checkout"
            self.assertEqual(original, key())

    def test_amd64_engine_diagnostics_use_the_verified_archive(self):
        verify, = [step for step in steps("engine-llama-amd64") if "--verify-archive" in step]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bundle = root / "llama-amd64-bundle"
            bundle.mkdir()
            # Stand in for the pinned verifier and Ubuntu tools. Use real tar and sha256sum.
            verifier = root / "scripts/build/build-llama-server-bundle.sh"
            verifier.parent.mkdir(parents=True)
            verifier.write_text('exit "$VERIFY_STATUS"\n')
            for tool in ("gcc", "g++", "ld", "cmake", "dpkg-query"):
                shim = root / tool
                shim.write_text("#!/bin/sh\necho fixture-version\n")
                shim.chmod(0o700)

            def diagnose(status=0):
                env = {**os.environ, "RUNNER_TEMP": directory, "VERIFY_STATUS": str(status),
                       "PATH": directory + os.pathsep + os.environ["PATH"]}
                return subprocess.run(["bash", "-eo", "pipefail", "-c", run_script(verify)],
                                      cwd=root, env=env, capture_output=True, text=True)

            payload = b"fixture llama-server"
            archive = bundle / "llama-b12345-bin-ubuntu22.04-amd64-cpu.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                # Hashing the entire archive stream must differ from hashing the server.
                for name, data in (("libllama.so", b"fixture library"), ("llama-server", payload)):
                    member = tarfile.TarInfo("llama-b12345/" + name)
                    member.size = len(data)
                    tar.addfile(member, io.BytesIO(data))
            result = diagnose()
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("llama-server sha256: " + hashlib.sha256(payload).hexdigest(), result.stdout.splitlines())
            self.assertIn("Toolchain (this job):", result.stdout.splitlines())
            rejected = diagnose(status=7)
            self.assertEqual(rejected.returncode, 7)
            self.assertNotIn("llama-server sha256:", rejected.stdout)

            other = bundle / "llama-b67890-bin-ubuntu22.04-amd64-cpu.tar.gz"
            shutil.copyfile(archive, other)
            for count in (2, 0):
                with self.subTest(count=count):
                    if count == 0:
                        archive.unlink()
                        other.unlink()
                    # The production verifier also fails when its pinned archive is absent.
                    result = diagnose(status=1 if count == 0 else 0)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(f"expected one AMD64 engine archive, found {count}", result.stderr.splitlines())
                    self.assertNotIn("llama-server sha256:", result.stdout)

    def test_engine_build_receipt_uses_the_checked_out_recipe_commit(self):
        build, = [step for step in steps("engine-llama-arm64") if "id: engine-build" in step]
        self.assertIn('RECIPE_COMMIT="$(git -c safe.directory="$GITHUB_WORKSPACE" rev-parse HEAD)"', build)
        self.assertIn('export RECIPE_COMMIT\n', build)
        self.assertNotIn("RECIPE_COMMIT: ${{ github.sha }}", JOBS["engine-llama-arm64"])

    def test_engine_consumers_gate_the_current_run_input_with_shared_pin(self):
        self.assertEqual(field(JOBS["source-home-linux"], "needs"), "[installed-app-paths, engine-llama-amd64]")
        self.assertEqual(field(JOBS["source-home-linux-arm64"], "needs"), "[installed-app-paths, engine-llama-arm64]")
        download, = [step for step in steps("source-home-linux-arm64") if "actions/download-artifact@" in step and "name: llama-arm64-bundle" in step]
        self.assertIn("name: llama-arm64-bundle", download)
        self.assertEqual(field(download, "if"), "matrix.os == 'ubuntu-22.04-arm'")
        self.assertNotIn("run-id:", download)
        self.assertNotIn("36501810782", SOURCE)
        verify = 'bash scripts/build/build-llama-server-bundle.sh --verify-archive "$RUNNER_TEMP/llama-arm64-bundle"'
        for job in ("engine-llama-arm64", "source-home-linux-arm64"):
            self.assertIn(verify, "\n".join(steps(job)))
        consumer_gate, = [step for step in steps("source-home-linux-arm64") if verify in step]
        self.assertEqual(field(consumer_gate, "if"), "matrix.os == 'ubuntu-22.04-arm'")
        producer = steps("engine-llama-arm64")
        gate = next(i for i, step in enumerate(producer) if verify in step)
        saving = next(i for i, step in enumerate(producer)
                      if step.startswith("name: save pinned ARM64 engine\n"))
        self.assertIn("actions/cache/save@", producer[saving])
        self.assertLess(gate, saving)
        self.assertNotIn("always()", producer[saving])
        pin = field(SOURCE, "CI_LLAMA_ARM64_SHA256")
        self.assertRegex(pin, r"^[0-9a-f]{64}$")
        manifest = json.loads((WORKFLOW.parents[2] / "components.json").read_text())
        component = manifest["external"]["llama-server"]["platforms"]["linux-arm64"]
        if "checksum" in component:
            self.assertEqual(component["checksum"], "sha256:" + pin)

    def test_the_shared_engine_job_is_read_as_a_part_of_ci(self):
        source, called = WORKFLOW.read_text(), ENGINE_WORKFLOW.read_text()
        self.assertNotIn("\n    uses:", JOBS["engine-llama-amd64"])
        pins = {field(text, "CI_LLAMA_AMD64_SHA256") for text in (source, called)}
        recipes = json.loads((WORKFLOW.parents[2] / "scripts/release-upstream-recipes.json").read_text())["recipes"]
        pins |= {row["source"]["checksum"].removeprefix("sha256:") for row in recipes
                 if (row["component"], row["platform"]) == ("llama-server", "linux-amd64")}
        self.assertEqual(len(pins), 1)
        job = called.split("\njobs:\n", 1)[1]
        for name, changed_source, changed_called in (
                ("no call", source.replace(ENGINE_CALL, "", 1), called),
                ("another cache rule", source.replace("      use-cache: ${{ github.ref_type != 'tag'", "      use-cache: ${{ true", 1), called),
                ("a trigger of its own", source, called.replace("  workflow_call:\n", "  push:\n  workflow_call:\n", 1)),
                ("a second job", source, called + job.replace("  engine-llama-amd64:\n", "  other:\n", 1))):
            with self.subTest(name=name):
                self.assertNotEqual((changed_source, changed_called), (source, called))
                with self.assertRaises(AssertionError):
                    with_called_engine(changed_source, changed_called)
        # A save in the shared file is held to the same writer rule as one in ci.yml.
        widened = called.replace("github.event_name == 'push' && (github.ref", "(github.ref", 1)
        self.assertNotEqual(widened, called)
        with self.assertRaises(AssertionError):
            validate_cache_writers(with_called_engine(source, widened))

    def test_path_14_gets_its_engine_and_model_together_or_not_at_all(self):
        source = (WORKFLOW.parent / "v3-installed-paths.yml").read_text()
        workflow_jobs = jobs(source)
        self.assertEqual(source.count("uses: ./.github/workflows/engine-llama-amd64.yml\n"), 1)
        # A failed engine job must not take the other rows of the table with it.
        self.assertEqual(field(workflow_jobs["v3-installed-paths"], "needs"), "[engine-llama-amd64, engine-llama-arm64, v3-programs]")
        # The ARM64 engine: the machine, the container and the recipe of ci.yml, whose cache this job reads but never writes.
        def recipe(source_jobs):
            job = source_jobs["engine-llama-arm64"]
            named = {step.splitlines()[0]: step for step in steps("engine-llama-arm64", source_jobs)}
            restore = named["name: restore pinned ARM64 engine"]
            return ([field(job, name) for name in ("runs-on", "image", "BUILD_CONTAINER_IMAGE", "ENGINE_BUILD_TOOLS")],
                    [run_script(named[f"name: {name}"]) for name in (
                        "install engine build tools", "bind engine cache to build recipe",
                        "build and validate pinned ARM64 engine")],
                    [field(restore, name) for name in ("uses", "path", "key")])
        self.assertEqual(recipe(workflow_jobs), recipe(JOBS))
        self.assertNotIn("actions/cache/save@", source)
        self.assertEqual(field(workflow_jobs["v3-installed-paths"], "if"), "${{ !cancelled() }}")
        all_steps = steps("v3-installed-paths", workflow_jobs)
        download, = [step for step in all_steps if "actions/download-artifact@" in step and "name: llama-" in step]
        check, = [step for step in all_steps if "V3_ENGINE_ARCHIVE=" in step]
        install, = [step for step in all_steps if "scripts/v3-installed-binary-acceptance.sh --out" in step]
        self.assertLess(all_steps.index(download), all_steps.index(check))
        self.assertLess(all_steps.index(check), all_steps.index(install))
        for step in (download, check):
            self.assertEqual(field(step, "continue-on-error"), "true")
        self.assertNotIn("V3_ENGINE", install)
        script, repo = run_script(check), WORKFLOW.parents[2]
        for arch, engine, model, given in ((arch, *case) for arch in ("amd64", "arm64")
                                           for case in ((0, 0, True), (1, 0, False), (0, 1, False))):
            with self.subTest(arch=arch, engine=engine, model=model), tempfile.TemporaryDirectory() as directory:
                root, env_file = Path(directory), Path(directory) / "env"
                (root / "scripts/build").mkdir(parents=True)
                shutil.copy2(repo / "scripts/release-upstream-recipes.json", root / "scripts")
                (root / "scripts/build/build-llama-server-bundle.sh").write_text(
                    f'[[ "$CI_LLAMA_{arch.upper()}_SHA256" =~ ^[0-9a-f]{{64}}$ && "$*" == '
                    f'"--platform linux-{arch} --verify-archive $RUNNER_TEMP/llama-{arch}-bundle" ]] || exit 9\nexit {engine}\n')
                for path, status in ((root / "scripts/pinned-model-consumer-proof.sh", model), (root / "sudo", 0)):
                    path.write_text(f"#!/bin/sh\nexit {status}\n")
                    path.chmod(0o700)
                env_file.write_text("")
                done = subprocess.run(["bash", "-c", script], cwd=root, capture_output=True, text=True, timeout=30, env={
                    **os.environ, "PATH": directory + os.pathsep + os.environ["PATH"], "RUNNER_TEMP": directory,
                    "GITHUB_ENV": str(env_file), "ENGINE_ARCH": arch})
                self.assertEqual(done.returncode == 0, given, done.stderr)
                self.assertEqual(f"ubuntu22.04-{arch}-cpu" in env_file.read_text(), given)
                names = [line.split("=")[0] for line in env_file.read_text().splitlines()]
                self.assertEqual(names, ["V3_ENGINE_ARCHIVE", "V3_ENGINE_MODEL"] if given else [])

    def test_engine_archive_rejects_missing_malformed_and_wrong_ci_pins(self):
        builder = WORKFLOW.parents[2] / "scripts/build/build-llama-server-bundle.sh"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive_path = root / "llama-b10516-bin-ubuntu22.04-arm64-cpu.tar.gz"
            with tarfile.open(archive_path, "w:gz", format=tarfile.GNU_FORMAT) as archive:
                for name in ("llama-server", "libllama.so"):
                    member = tarfile.TarInfo("llama-b10516/" + name)
                    data = b"\x7fELFinert fixture"
                    member.size = len(data)
                    member.mode = 0o755
                    archive.addfile(member, io.BytesIO(data))
            tools = root / "tools"
            tools.mkdir()
            (tools / "readelf").write_text('#!/bin/sh\ncase "$1" in -h) printf "Class: ELF64\\nMachine: AArch64\\n" ;; -d) echo \'(RUNPATH) [$ORIGIN]\'; echo "(NEEDED) [libc.so.6]" ;; *) echo GLIBC_2.35 ;; esac\n')
            (tools / "ldd").write_text('#!/bin/sh\necho "resolved dependencies"\n')
            for path in tools.iterdir():
                path.chmod(0o755)
            correct = hashlib.sha256(archive_path.read_bytes()).hexdigest()
            for checksum in (correct, "0" * 64, "", "untrusted", "md5:" + "0" * 64):
                result = subprocess.run(["bash", str(builder), "--verify-archive", directory],
                                        env={**os.environ, "CI_LLAMA_ARM64_SHA256": checksum,
                                             "PATH": str(tools) + os.pathsep + os.environ["PATH"]},
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, checksum == correct, result.stderr)

    def test_linux_engine_producers_share_pins_and_verify_every_archive_member(self):
        recipes = json.loads((WORKFLOW.parents[2] / "scripts/release-upstream-recipes.json").read_text())["recipes"]
        release_jobs = jobs((WORKFLOW.parent / "release-package.yml").read_text())
        for arch in ("amd64", "arm64"):
            recipe = next(row for row in recipes if row["component"] == "llama-server" and row["platform"] == "linux-" + arch)
            self.assertEqual(recipe["source"]["path"], "@llama-" + arch + "-bundle")
            self.assertEqual("sha256:" + field(SOURCE, "CI_LLAMA_" + arch.upper() + "_SHA256"), recipe["source"]["checksum"])
            job = "engine-llama-" + arch
            for workflow_jobs in (JOBS, release_jobs):
                producer = steps(job, workflow_jobs)
                build, = [step for step in producer if "id: engine-build\n" in step]
                verify, = [step for step in producer if "--verify-archive" in step]
                self.assertLess(producer.index(build), producer.index(verify))
                self.assertNotIn("if:", verify)
                self.assertIn("--verify-archive", verify)
                self.assertIn("cat scripts/verify-linux-engine.py", workflow_jobs[job])
                if arch == "amd64":
                    self.assertIn("--platform linux-amd64", build)
                    self.assertIn("--platform linux-amd64", verify)
        builder = (WORKFLOW.parents[2] / "scripts/build/build-llama-server-bundle.sh").read_text()
        self.assertIn("-DGGML_OPENMP=OFF", builder)
        self.assertIn('--archive "$2/llama-b10516-bin-ubuntu22.04-$architecture-cpu.tar.gz"', builder)
        prepare = (WORKFLOW.parents[2] / "scripts/prepare-release-platform.sh").read_text()
        self.assertIn('--archive "$STAGING/artifacts/llama-server-$SETUP_PLATFORM.tar.gz"', prepare)

    def test_engine_elf_validator_refuses_wrong_architecture_libraries_and_symbols(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location("engine_validator", WORKFLOW.parents[2] / "scripts/verify-linux-engine.py")
        validator = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(validator)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("llama-server", "libllama.so"):
                (root / name).write_bytes(b"\x7fELFfixture")
            cases = [("AArch64", "$ORIGIN", "libc.so.6", "GLIBC_2.35", True),
                     ("Advanced Micro Devices X86-64", "$ORIGIN", "libc.so.6", "GLIBC_2.35", False),
                     ("AArch64", "/host", "libc.so.6", "GLIBC_2.35", False),
                     ("AArch64", "$ORIGIN", "libmissing.so", "GLIBC_2.35", False),
                     ("AArch64", "$ORIGIN", "libc.so.6", "GLIBC_2.36", False)]
            for machine, runpath, library, version, accepted in cases:
                def inspect(args, **kwargs):
                    if args[0] == "ldd":
                        return "resolved dependencies"
                    if args[1] == "-h":
                        return f"Class: ELF64\nMachine: {machine}\n"
                    if args[1] == "-d":
                        return f"(RUNPATH) [{runpath}]\n(NEEDED) [{library}]\n"
                    return version
                with mock.patch("sys.argv", ["validator", directory]), \
                     mock.patch("subprocess.check_output", side_effect=inspect), \
                     mock.patch("builtins.print"):
                    if accepted:
                        validator.verify_bundle(root, "arm64")
                    else:
                        with self.assertRaises(ValueError):
                            validator.verify_bundle(root, "arm64")


class CustodyKuboDownloadTests(unittest.TestCase):
    """Execute the Dockerfile's download gate with local transport fixtures."""

    def setUp(self):
        self.source = (WORKFLOW.parents[2] / "deploy/custody-host/Dockerfile").read_text()
        self.version = re.search(r"(?m)^ARG KUBO_VERSION=(\S+)$", self.source)[1]
        self.script = self.source.split("ARG KUBO_VERSION=", 1)[1].split("<<'EOF'\n", 1)[1].split("\nEOF", 1)[0]
        self.pins = dict(re.findall(r'(amd64|arm64)\) kubo_sha256="([0-9a-f]{64})"', self.script))
        self.assertEqual(self.version, "v0.42.0")
        self.assertEqual(self.pins, {
            "amd64": "284145534168b51fe980f73c90f0ce84b55ca293034836b2ba8ea8f93435116e",
            "arm64": "edc6f485ab623f9327bf2ad7aa7a29d84c87c72f1e2584376a77240134a96e69"})

    def run_gate(self, arch="amd64", primary="valid", mirror="valid"):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "fixture.tar.gz"
            binary = b"local Kubo download fixture"
            with tarfile.open(archive, "w:gz") as tar:
                entry = tarfile.TarInfo("kubo/ipfs")
                entry.size = len(binary)
                tar.addfile(entry, io.BytesIO(binary))
            fixture_pin = hashlib.sha256(archive.read_bytes()).hexdigest()
            # Only this in-memory test copy uses the small fixture checksum.
            # setUp separately enforces both exact production pins above.
            script = self.script
            for pin in self.pins.values():
                script = script.replace(pin, fixture_pin)
            script = script.replace("/tmp", str(root))
            shims = root / "shims"
            shims.mkdir()
            curl = shims / "curl"
            curl.write_text("#!" + sys.executable + "\n" + textwrap.dedent('''\
                import json, os, pathlib, sys
                args = sys.argv[1:]
                out = pathlib.Path(args[args.index("-o") + 1])
                url = args[-1]
                route = "PRIMARY" if url.startswith("https://dist.ipfs.tech/") else "MIRROR"
                existed = out.exists()
                with open(os.environ["FIXTURE_EVENTS"], "a") as log:
                    log.write(json.dumps({"args": args, "route": route, "existing": existed}) + "\\n")
                response = os.environ["FIXTURE_" + route]
                out.write_bytes(pathlib.Path(os.environ["FIXTURE_ARCHIVE"]).read_bytes()
                                if response == "valid" else b"failed or corrupt transport bytes")
                sys.exit(22 if response == "failed" else 0)
                '''))
            curl.chmod(0o700)
            strip = shims / "strip"
            strip.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$FIXTURE_STRIP"\n')
            strip.chmod(0o700)
            tar = shims / "tar"
            tar.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$FIXTURE_TAR"\nexec /usr/bin/tar "$@"\n')
            tar.chmod(0o700)
            env = {**os.environ, "PATH": str(shims) + os.pathsep + os.environ["PATH"],
                   "KUBO_VERSION": self.version, "TARGETARCH": arch,
                   "FIXTURE_PRIMARY": primary, "FIXTURE_MIRROR": mirror,
                   "FIXTURE_EVENTS": str(root / "events"), "FIXTURE_STRIP": str(root / "strip-log"),
                   "FIXTURE_TAR": str(root / "tar-log"),
                   "FIXTURE_ARCHIVE": str(archive)}
            result = subprocess.run(["/bin/sh", "-c", script], env=env,
                                    capture_output=True, text=True, timeout=10)
            events = [json.loads(line) for line in (root / "events").read_text().splitlines()] if (root / "events").exists() else []
            installed = (root / "kubo-binary").read_bytes() if (root / "kubo-binary").exists() else None
            stripped = (root / "strip-log").exists()
            archive_left = (root / f"kubo_{self.version}_linux-{arch}.tar.gz").exists()
            mode = (root / "kubo-binary").stat().st_mode & 0o777 if installed else None
            self.assertEqual((root / "tar-log").exists(), result.returncode == 0,
                             "refused input must stop before archive extraction")
            return result, events, installed, stripped, archive_left, mode

    def test_primary_and_byte_identical_fallback_keep_platform_and_install_gate(self):
        for arch in ("amd64", "arm64"):
            for primary in ("valid", "failed"):
                with self.subTest(arch=arch, primary=primary):
                    result, events, installed, stripped, archive_left, mode = self.run_gate(arch, primary)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(installed, b"local Kubo download fixture")
                    self.assertTrue(stripped)
                    self.assertFalse(archive_left)
                    self.assertEqual(mode, 0o755)
                    routes = ["PRIMARY"] if primary == "valid" else ["PRIMARY", "MIRROR"]
                    self.assertEqual([event["route"] for event in events], routes)
                    tarball = f"kubo_{self.version}_linux-{arch}.tar.gz"
                    urls = [f"https://dist.ipfs.tech/kubo/{self.version}/{tarball}",
                            f"https://github.com/ipfs/kubo/releases/download/{self.version}/{tarball}"]
                    self.assertEqual([event["args"][-1] for event in events], urls[:len(events)])
                    for event in events:
                        self.assertEqual(event["args"][:-2], ["-fsSL", "--connect-timeout", "20", "--max-time", "120",
                            "--retry", "8", "--retry-all-errors", "--retry-max-time", "300", "-o"])
                    if primary == "failed":
                        self.assertFalse(events[1]["existing"], "failed primary bytes must be removed before fallback")

    def test_bad_checksum_or_unreachable_routes_refuse_extraction_and_install(self):
        for arch in ("amd64", "arm64"):
            for primary, mirror, routes in (("corrupt", "valid", ["PRIMARY"]),
                                             ("failed", "corrupt", ["PRIMARY", "MIRROR"]),
                                             ("failed", "failed", ["PRIMARY", "MIRROR"])):
                with self.subTest(arch=arch, primary=primary, mirror=mirror):
                    result, events, installed, stripped, _, _ = self.run_gate(arch, primary, mirror)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual([event["route"] for event in events], routes)
                    self.assertIsNone(installed)
                    self.assertFalse(stripped)
                    if mirror != "failed":
                        self.assertIn("FAILED", result.stdout)

    def test_unsupported_architecture_refuses_every_download(self):
        result, events, installed, stripped, _, _ = self.run_gate("riscv64")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unsupported TARGETARCH", result.stderr)
        self.assertEqual(events, [])
        self.assertIsNone(installed)
        self.assertFalse(stripped)


class InstalledJourneyTests(unittest.TestCase):
    def test_source_template_signing_preserves_receipt_and_documents_copy_is_signed(self):
        scripts = WORKFLOW.parents[2] / "scripts"
        signing = runpy.run_path(str(scripts / "holder-canary-fixture.py"))
        journey = runpy.run_path(str(scripts / "ci-installed-journeys.py"))
        platform = signing["component_platform"]()
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            home = root / "template"
            data = home / "share/elastos"
            folder = data / "capsules/documents"
            folder.mkdir(parents=True)
            (folder / "capsule.json").write_text('{"name":"documents"}')
            runtime = data / "bin/elastos"
            runtime.parent.mkdir()
            # Stub the Runtime commands only. Exercise the real signing CLI and copy.
            runtime.write_text(f"#!{sys.executable}\n" + textwrap.dedent("""\
                import hashlib, json, sys
                from pathlib import Path
                command, *args = sys.argv[1:]
                if command == "--version":
                    print("elastos 1.2.3")
                elif command == "sign":
                    path = Path(args[0]) / "capsule.json"
                    value = json.loads(path.read_text())
                    value["signature"] = "fixture-signature"
                    path.write_text(json.dumps(value))
                elif command in ("sign-payload", "stage-bundle"):
                    if command == "sign-payload":
                        key = Path(args[args.index("--key") + 1]).read_bytes()
                        tag = hashlib.sha256(key).hexdigest()[:44].replace("0", "Z")
                        signer = "did:key:z6Mk" + tag
                        print(json.dumps({"signer_did": signer, "signature": "fixture-signature"}))
                    else:
                        value = {"cid": "fixture-bundle"}
                        if "--signature" in args:
                            value.update(json.loads(Path(args[-1]).read_text()))
                            (Path(args[0]).parents[1] / "staged-fixture.json").write_text(json.dumps(value))
                        print(json.dumps(value))
                else:
                    raise SystemExit(command)
                """))
            runtime.chmod(0o700)
            catalogue = data / "components.json"
            catalogue.write_text(json.dumps({"external": {
                "documents": {"platforms": {platform: {
                    "install_path": "capsules/documents", "strategy": "source-build", "checksum": None}}},
                "llama-server": {"platforms": {platform: {"install_path": "libexec/engine"}}},
            }}))
            receipt = data / "receipts/source-home-installation.json"
            receipt.parent.mkdir()
            receipt.write_text(json.dumps({
                "platform": platform, "components_sha256": "sha256:" + signing["sha"](catalogue),
            }))
            original_receipt = receipt.read_bytes()

            subprocess.run([sys.executable, str(scripts / "holder-canary-fixture.py"),
                            "sign-install", str(home), str(data), str(runtime)], check=True)
            pinned = json.loads(original_receipt)["components_sha256"]
            self.assertEqual("sha256:" + signing["sha"](catalogue), pinned)
            self.assertEqual(receipt.read_bytes(), original_receipt)
            self.assertNotIn("signature", json.loads((folder / "capsule.json").read_text()))

            # Other journeys sign again with a fresh key after copying the source install.
            ordinary_home = root / "ordinary"
            ordinary = journey["fresh_fixture"](home, data, ordinary_home, include_engine=False)
            journey["sign_fixture_install"](ordinary_home, ordinary)
            self.assertNotIn("signature", json.loads((ordinary / "capsules/documents/capsule.json").read_text()))
            publisher_path = "ElastOS/SystemServices/Publisher/release.json"
            template_release = json.loads((data / publisher_path).read_text())
            ordinary_release = json.loads((ordinary / publisher_path).read_text())
            self.assertNotEqual(ordinary_release["signer_did"], template_release["signer_did"])
            # The disposable copy freezes its own capsules. The source receipt stays pinned.
            self.assertGreater(len(ordinary_release["payload"]["capsule_records"]), 0)
            self.assertEqual(len(ordinary_release["payload"]["capsule_records_v2"]),
                             len(ordinary_release["payload"]["capsule_records"]))
            self.assertEqual(template_release["payload"]["capsule_records"], [])

            copied = journey["prepare_documents_fixture"](home, data, root / "documents")
            capsule = copied / "capsules/documents"
            self.assertEqual(json.loads((capsule / "capsule.json").read_text())["signature"], "fixture-signature")
            staged = json.loads((copied / "staged-fixture.json").read_text())
            release = json.loads((copied / publisher_path).read_text())
            self.assertEqual(staged["signer_did"], release["signer_did"])
            self.assertEqual(release["payload"]["platforms"][signing["release_platform"]()]["components"],
                             signing["descriptor"](copied / "components.json"))
            self.assertEqual("sha256:" + signing["sha"](catalogue), pinned)

    def fixture(self, root, platform):
        root = root.resolve()
        home = root / "home"
        host = "darwin-arm64" if platform == "macos" else "linux-amd64"
        data = home / ("Library/Application Support/elastos" if platform == "macos"
                       else ".local/share/elastos")
        evidence = root / "evidence"
        (data / "bin").mkdir(parents=True)
        (data / "receipts").mkdir()
        (home / "model-inputs/inputs").mkdir(parents=True)
        evidence.mkdir()
        runtime = data / "bin/elastos"
        runtime.write_bytes(b"installed fixture Runtime")
        provider = data / "bin/model-provider"
        provider.write_bytes(b"installed fixture model provider")
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        recipe, = [row for row in json.loads((WORKFLOW.parents[2] / "scripts/release-upstream-recipes.json").read_text())["recipes"]
                   if row["component"] == "llama-server" and row["platform"] == host]
        engine_version = json.loads((WORKFLOW.parents[2] / "components.json").read_text())["external"]["llama-server"]["version"]
        bundle = data / recipe["install_path"]
        bundle.mkdir(parents=True)
        binary = bundle / recipe["binary_path"]
        binary.write_bytes(b"synthetic engine bytes; never executed")
        binary.chmod(0o700)
        provenance = {"recipe_sha256": hashlib.sha256(journey["UPSTREAM"]["canonical"](journey["UPSTREAM"]["public_recipe"](recipe))).hexdigest(),
                      "upstream": journey["UPSTREAM"]["source_record"](recipe["source"])}
        (bundle / "PROVENANCE.json").write_text(json.dumps(provenance))
        entries = [{"path": path.relative_to(bundle).as_posix(), "type": "file",
                    "sha256": "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()}
                   for path in (binary, bundle / "PROVENANCE.json")]
        archive = "sha256:" + "a" * 64
        (bundle / ".elastos-engine.json").write_text(json.dumps({
            "schema": "elastos.local-model-engine/v2", "platform": host, "version": engine_version,
            "archive_sha256": archive, "entries": entries}))
        (data / "bin/llama-server").symlink_to(binary)
        manifest = {"external": {
            "model-provider": {"platforms": {host: {"checksum": "sha256:" + hashlib.sha256(provider.read_bytes()).hexdigest()}}},
            "llama-server": {"version": engine_version, "platforms": {host: {
                "install_path": recipe["install_path"], "binary_path": recipe["binary_path"], "checksum": archive}}}}}
        (data / "components.json").write_text(json.dumps(manifest))
        runtime_sha = "sha256:" + hashlib.sha256(runtime.read_bytes()).hexdigest()
        receipt = {"platform": host, "source": {"commit": "c" * 40, "tree": "d" * 40, "clean": True},
                   "runtime": {"built_sha256": runtime_sha, "installed_sha256": runtime_sha, "parity": True},
                   "components_sha256": "sha256:" + hashlib.sha256((data / "components.json").read_bytes()).hexdigest()}
        (data / "receipts/source-home-installation.json").write_text(json.dumps(receipt))
        return home, data, evidence, receipt

    PACKAGE_MULTIHASH = b"\x12\x20" + hashlib.sha256(b"fixture package root").digest()
    PACKAGE_CID = "b" + base64.b32encode(b"\x01\x70" + PACKAGE_MULTIHASH).decode().lower().rstrip("=")

    def consumer_kubo(self, data, holds_root=False):
        # Kubo's flatfs layout: blocks/<next-to-last 2>/<base32 multihash>.data.
        blocks = data / "ipfs-repo/blocks"
        blocks.mkdir(parents=True)
        (blocks / "SHARDING").write_text("/repo/flatfs/shard/v1/next-to-last/2\n")
        if holds_root:
            key = base64.b32encode(self.PACKAGE_MULTIHASH).decode().rstrip("=")
            (blocks / key[-3:-1]).mkdir()
            (blocks / key[-3:-1] / f"{key}.data").write_bytes(b"package root")

    def execute(self, home, data, evidence, available=20 * 1024 ** 3, carrier=False, consumer_holds_root=False, memory_gib=0,
                finite=None, box="passed", cleared=True, exited=None, repair=None, holder_cleanup=None):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        child = mock.Mock(pid=12345)
        child.failure = None
        child.poll.return_value = exited
        response = mock.MagicMock()
        response.__enter__.return_value.status = 200
        self.holder = mock.Mock(return_value=(mock.Mock(pid=23456), {"holder_did": "did:key:holder"}))
        self.finite = finite or mock.Mock()
        self.sign = mock.Mock()
        self.box = mock.MagicMock()
        self.box.return_value.result.return_value = {"status": box, **({} if box == "passed" else {"reason": "open box"})}
        self.box.return_value.cleared.return_value = cleared

        def node_journey(*args, **kwargs):
            if args[0][1] == "scripts/ci-model-package.mjs":
                (evidence / "package.json").write_text(json.dumps({"cid": self.PACKAGE_CID}))
                return
            self.consumer_kubo(data, consumer_holds_root)
            stages = [("run_started", 2), ("engine_ready", 400), ("generation_started", 500),
                      ("first_delta", 600), ("stream_completed", 1000),
                      ("generation_completed", 1020), ("terminal_applied", 1030)]
            (home / "journey-runtime.private.log").write_text("".join(
                f"[model-provider] local timing stage={name} elapsed_ms={value}\n" for name, value in stages)
                + "[model-provider] local acknowledgement kind=delta outcome=applied elapsed_ms=1020 duration_ms=20\n"
                + "[model-provider] local acknowledgement kind=terminal outcome=applied elapsed_ms=1030 duration_ms=10\n")
            (evidence / "home-journey.json").write_text(json.dumps({"results": {
                "home_screenshots": "passed", "model_package_admission": "passed",
                "installed_runtime_reply": "passed"}}))

        node, self.helper_check = mock.Mock(side_effect=node_journey), mock.Mock()

        def started(command, **options):
            """The check of the running helpers is a program of its own, not the Node journey."""
            helpers = "scripts/helper-box-acceptance.py" in command
            return (self.helper_check if helpers else node)(command, **options)

        with mock.patch.dict(os.environ, {"PATH": "/fixture-tools"}, clear=True), \
                mock.patch.object(subprocess, "check_output", side_effect=lambda args, **_: (
                    ("c" if args[-1] == "HEAD" else "d") * 40 + "\n" if args[0] == "git" else "")), \
                mock.patch.object(subprocess, "Popen", return_value=child) as gateway, \
                mock.patch.object(subprocess, "run", side_effect=started), \
                mock.patch("urllib.request.urlopen", return_value=response), \
                mock.patch.object(os, "killpg") as stop, \
                mock.patch.dict(journey["run"].__globals__, {"disk_observation": lambda _: {
                    "capacity_bytes": 100 * 1024 ** 3, "available_bytes": available},
                    "process_rows": lambda: {},
                    "cleanup_runtime": lambda owned, *_, **__: {"status": "passed", "before": {}, "after": {}} | (
                        (holder_cleanup or {}) if owned is not child else {}),
                    "start_holder": self.holder, "FiniteRuntime": self.finite, "RepairRuntime": repair,
                    "BOX": {**journey["BOX"], "BoxObserver": self.box},
                    "sign_fixture_install": self.sign, "free_port": lambda *_: 14321}):
            try:
                journey["run"](home, data, evidence, carrier=carrier, memory_gib=memory_gib, repair=repair is not None)
            finally:
                self.gateway, self.node, self.stop = gateway, node, stop
        return child

    def test_stale_ui_receipt_is_refused_before_fixture_or_runtime_start(self):
        for kind in ("receipt", "dangling_link"):
            for memory_gib in (0, 1, 4):
                with self.subTest(kind=kind, memory_gib=memory_gib), tempfile.TemporaryDirectory() as temp:
                    home, data, evidence, _ = self.fixture(Path(temp), "linux")
                    old = json.dumps({"results": {"installed_runtime_reply": "passed"}})
                    path = evidence / "home-journey.json"
                    if kind == "receipt":
                        path.write_text(old)
                    else:
                        path.symlink_to("never-created.json")
                    with self.assertRaisesRegex(RuntimeError, "requires fresh UI evidence"):
                        self.execute(home, data, evidence, memory_gib=memory_gib)
                    self.gateway.assert_not_called()
                    self.node.assert_not_called()
                    self.finite.assert_not_called()
                    if kind == "receipt":
                        self.assertEqual(path.read_text(), old)
                    else:
                        self.assertTrue(path.is_symlink())
                        self.assertFalse(path.exists())

    def test_the_package_holder_starts_as_a_seed(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        with tempfile.TemporaryDirectory() as temp:
            home, data = Path(temp) / "holder", Path(temp) / "holder/.local/share/elastos"
            data.mkdir(parents=True)
            started = []

            def refuse_start(*args, **kwargs):
                publisher = data / "ElastOS/SystemServices/Publisher"
                started.append((publisher / "artifacts").is_dir() and (publisher / "install.sh").is_file())
                raise RuntimeError("fixture stops at start")

            with mock.patch.object(journey["subprocess"], "Popen", side_effect=refuse_start):
                with self.assertRaisesRegex(RuntimeError, "fixture stops at start"):
                    journey["start_holder"](home, data, Path(temp) / "consumer", {})
            self.assertEqual(started, [True], "the holder is a seed before its Runtime starts")
            artifacts = data / "ElastOS/SystemServices/Publisher/artifacts"
            self.assertEqual(artifacts.stat().st_mode & 0o777, 0o700)

    def test_the_canary_holder_and_gateway_start_as_seeds(self):
        # Since 2.0 an ordinary Home's Carrier serves a publication only to the publisher's
        # contacts, and its raw CID routes need an authorized session (1002b205, 9baee260),
        # so the canary's Carrier and /content reads need seeds.
        canary = CANARY.read_text()
        setup = canary.index("for role in ('holder', 'consumer', 'gateway', 'bounded'):")
        seed = canary.index("if role in ('holder', 'gateway'):", setup)
        self.assertLess(seed, canary.index("processes.spawn(", setup))
        # Run the workflow's own seed block for each role and look at what it made.
        lines = canary[canary.rindex("\n", 0, seed) + 1:].splitlines()
        indent = len(lines[0]) - len(lines[0].lstrip())
        block = [lines[0]]
        for line in lines[1:]:
            if line.strip() and len(line) - len(line.lstrip()) <= indent:
                break
            block.append(line)
        code = textwrap.dedent("\n".join(block))
        for role in ("holder", "consumer", "gateway", "bounded"):
            with self.subTest(role=role), tempfile.TemporaryDirectory() as temp:
                data = Path(temp) / "data"
                data.mkdir()
                exec(code, {"role": role, "data": data})
                artifacts = data / "ElastOS/SystemServices/Publisher/artifacts"
                if role in ("holder", "gateway"):
                    self.assertTrue(artifacts.is_dir(), f"{role} is not started as a seed")
                    self.assertTrue((artifacts.parent / "install.sh").is_file(), f"{role} is no seed for the Runtime")
                    self.assertEqual(artifacts.stat().st_mode & 0o777, 0o700)
                else:
                    self.assertFalse((data / "ElastOS").exists(), f"{role} must stay an ordinary Home")

    def test_gateway_and_node_share_the_installed_fixture_root(self):
        for platform in ("macos", "linux"):
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, _ = self.fixture(Path(temp), platform)
                child = self.execute(home, data, evidence)
                self.sign.assert_called_once_with(home, data, package_documents=True)
                self.assertEqual(self.gateway.call_args.args[0][:2],
                                 [str(data / "bin/elastos"), "gateway"])
                self.assertEqual(self.node.call_args.args[0][:2],
                                 ["node", "scripts/ci-installed-home-journey.mjs"])
                for process in (self.gateway, self.node):
                    env = process.call_args.kwargs["env"]
                    self.assertEqual(env["HOME"], str(home))
                    self.assertEqual(Path(env["XDG_DATA_HOME"]) / "elastos", data)
                    self.assertEqual(env["PATH"], "/fixture-tools")
                    self.assertEqual(env["ELASTOS_MODEL_TIMING_DIAGNOSTICS"], "1")
                self.helper_check.assert_called_once_with(
                    [sys.executable, "-I", "scripts/helper-box-acceptance.py", "--running", str(child.pid), str(data)],
                    check=True)
                self.assertEqual(self.node.call_count, 2)
                package = self.node.call_args_list[0].args[0]
                self.assertEqual(package[1], "scripts/ci-model-package.mjs")
                self.assertEqual(package[2:4], [str(data), str(data)])
                self.holder.assert_not_called()
                record = json.loads((evidence / "installed-journeys.json").read_text())
                self.assertEqual(record["installed_model_provider_sha256"],
                                 hashlib.sha256((data / "bin/model-provider").read_bytes()).hexdigest())
                self.assertNotIn("carrier_get", record["results"])

    def test_journey_fails_without_a_closed_engine_box_or_a_clean_stop(self):
        for box, cleared, reason in (("failed", True, "open box"), ("failed", False, "open box"),
                                     ("passed", False, "Home left an engine folder or private copy after it stopped")):
            with self.subTest(box=box, cleared=cleared), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, _ = self.fixture(Path(temp), "linux")
                with self.assertRaisesRegex(RuntimeError, "engine box proof is incomplete"):
                    self.execute(home, data, evidence, box=box, cleared=cleared)
                record = json.loads((evidence / "installed-journeys.json").read_text())
                self.assertEqual((record["results"]["engine_box"], record["engine_box"]["reason"]), ("failed", reason))

    def test_every_journey_with_an_engine_is_told_to_send_longer_prompts(self):
        for kind in ("ordinary", "1 GiB", "4 GiB", "repair"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, _ = self.fixture(Path(temp), "linux")
                (home / "journey-runtime.private.log").write_text("")
                (home / "model-inputs/qwen-inputs").mkdir()
                memory_gib = {"1 GiB": 1, "4 GiB": 4}.get(kind, 0)
                owner = mock.Mock(outside=[], error=None, failure=None, known={}, record={}, control=home / "finite-control",
                                  ended_for_memory=mock.Mock(return_value=None))

                def start():
                    # The browser of this unit is a stand-in too, so its receipt is written here.
                    (evidence / "home-journey.json").write_text(json.dumps({"results": {}, "crash_rounds": 2}))
                    return mock.Mock(pid=12345, failure=None, poll=mock.Mock(return_value=None))

                owner.start.side_effect = start
                owner.poll.return_value = None
                owner.finish.return_value = {"status": "passed"}
                factory = mock.Mock(return_value=owner)
                # The finite unit and its browser are stand-ins. That browser has already
                # ended: the journey waits for it for as long as it runs. Repair stops at
                # its evidence of the second model, which this fixture has not.
                with contextlib.suppress(RuntimeError, *([KeyError] if kind == "repair" else [])):
                    self.execute(home, data, evidence, memory_gib=memory_gib, finite=factory if memory_gib else None,
                                 repair=factory if kind == "repair" else None,
                                 exited={"1 GiB": 1, "4 GiB": 0}.get(kind))
                record = json.loads((evidence / "installed-journeys.json").read_text())
                # Only the 4 GiB journey crashes an engine and says how many turns that took.
                self.assertEqual(record.get("crash_rounds"), 2 if memory_gib == 4 else None)
                if memory_gib == 1:
                    # No engine may start there, so a missing box is not a failure.
                    self.box.assert_not_called()
                    self.assertEqual(record["engine_box"]["status"], "not_applicable")
                    self.assertNotIn("engine_box", record["results"])
                    self.assertNotIn("CI_ENGINE_BOX_DONE", self.gateway.call_args.kwargs["env"])
                    continue
                done = str(self.box.call_args.kwargs["done"])
                browser = self.gateway if memory_gib else self.node
                self.assertEqual(browser.call_args.args[0][1], "scripts/ci-installed-home-journey.mjs")
                self.assertEqual(browser.call_args.kwargs["env"]["CI_ENGINE_BOX_DONE"], done)
                runtime = self.gateway.call_args.kwargs["env"] if kind == "ordinary" else factory.call_args.args[3]
                self.assertNotIn("CI_ENGINE_BOX_DONE", runtime)

    def test_timing_evidence_is_the_greetings_alone(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        line = "[model-provider] local timing stage={} elapsed_ms={}\n"
        first = line.format("run_started", 1) + "other\n" + line.format("terminal_applied", 9)
        with tempfile.TemporaryDirectory() as temp:
            log, copy = Path(temp) / "log", Path(temp) / "copy"
            for more in ("", line.format("run_started", 2) + line.format("terminal_applied", 8)):
                log.write_text(first + more)
                self.assertEqual(journey["greeting_log"](log, copy).read_text(), first)
                self.assertEqual(copy.stat().st_mode & 0o777, 0o600)

    def test_a_runtime_that_never_starts_keeps_its_own_error(self):
        with tempfile.TemporaryDirectory() as temp:
            home, data, evidence, _ = self.fixture(Path(temp), "linux")
            with self.assertRaisesRegex(AssertionError, "did not become healthy"):
                self.execute(home, data, evidence, exited=1)
            self.box.assert_not_called()

    def test_carrier_get_places_the_package_only_on_a_separate_holder_home(self):
        with tempfile.TemporaryDirectory() as temp:
            home, data, evidence, _ = self.fixture(Path(temp), "linux")
            self.execute(home, data, evidence, carrier=True)
            package = self.node.call_args_list[0].args[0]
            # The package goes only to the separate holder Home; the consumer gets the catalogue.
            holder_home = home.parent / "home-holder"
            holder_data = holder_home / data.relative_to(home)
            self.assertEqual(package[2:4], [str(holder_data), str(data)])
            self.assertEqual(self.holder.call_args.args[:3], (holder_home, holder_data, data))
            self.assertEqual(self.gateway.call_args.args[0][:2], [str(data / "bin/elastos"), "gateway"])
            record = json.loads((evidence / "installed-journeys.json").read_text())
            self.assertEqual(record["results"]["carrier_get"], "passed")
            self.assertEqual(record["package_holder"], {"holder_did": "did:key:holder"})

    def test_a_holder_that_does_not_stop_names_its_own_reason(self):
        for held, said in (({"status": "failed", "forced": True, "reason": "Home did not end cleanly: exit code -9"},
                            "package holder: Home did not end cleanly: exit code -9"),
                           ({"status": "failed", "forced": False}, "installed journey left owned processes running")):
            with self.subTest(said=said), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, _ = self.fixture(Path(temp), "linux")
                with self.assertRaisesRegex(RuntimeError, "^" + re.escape(said) + "$"):
                    self.execute(home, data, evidence, carrier=True, holder_cleanup=held)
                record = json.loads((evidence / "installed-journeys.json").read_text())
                self.assertEqual(record["results"]["process_cleanup"], "failed")

    def test_get_refuses_a_package_present_in_the_consumer_kubo(self):
        with tempfile.TemporaryDirectory() as temp:
            home, data, evidence, _ = self.fixture(Path(temp), "linux")
            with self.assertRaisesRegex(RuntimeError, "Carrier-only package delivery"):
                self.execute(home, data, evidence, carrier=True, consumer_holds_root=True)
            record = json.loads((evidence / "installed-journeys.json").read_text())
            self.assertEqual(record["consumer_package_root_block"], "present")
            self.assertEqual(record["results"]["carrier_get"], "failed")

    def test_get_refuses_a_consumer_that_already_holds_a_kubo_repository(self):
        with tempfile.TemporaryDirectory() as temp:
            home, data, evidence, _ = self.fixture(Path(temp), "linux")
            (data / "ipfs-repo").mkdir()
            with self.assertRaisesRegex(AssertionError, "starts without the package"):
                self.execute(home, data, evidence, carrier=True)
            self.holder.assert_not_called()
            self.gateway.assert_not_called()

    def test_receipt_hash_and_disk_refuse_launch(self):
        for failure in ("receipt", "tree", "dirty", "parity", "built", "components", "hash", "provider", "disk"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, receipt = self.fixture(Path(temp), "macos")
                if failure == "receipt":
                    receipt["source"]["commit"] = "d" * 40
                elif failure == "tree":
                    receipt["source"]["tree"] = "e" * 40
                elif failure == "dirty":
                    receipt["source"]["clean"] = False
                elif failure == "parity":
                    receipt["runtime"]["parity"] = False
                elif failure == "built":
                    receipt["runtime"]["built_sha256"] = "sha256:" + "e" * 64
                elif failure == "components":
                    (data / "components.json").write_text("{}")
                elif failure == "hash":
                    (data / "bin/elastos").write_bytes(b"changed fixture Runtime")
                elif failure == "provider":
                    (data / "bin/model-provider").unlink()
                (data / "receipts/source-home-installation.json").write_text(json.dumps(receipt))
                expected = (RuntimeError if failure == "disk" else
                            FileNotFoundError if failure == "provider" else AssertionError)
                with self.assertRaises(expected):
                    self.execute(home, data, evidence, available=(1 if failure == "disk" else 20) * 1024 ** 3)
                self.gateway.assert_not_called()
                self.node.assert_not_called()
                self.stop.assert_not_called()

    def test_fresh_fixture_preserves_artifacts_and_refuses_existing_home(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        with tempfile.TemporaryDirectory() as temp:
            home, data, _, _ = self.fixture(Path(temp), "macos")
            (data / "passkeys.json").write_text("private fixture identity")
            (data / "model-provider").mkdir()
            (data / "model-provider/journal").write_text("old run")
            target_home = Path(temp) / "fresh"
            target = journey["fresh_fixture"](home, data, target_home)
            self.assertEqual((target / "bin/model-provider").read_bytes(), (data / "bin/model-provider").read_bytes())
            self.assertEqual((target / "receipts/source-home-installation.json").read_bytes(),
                             (data / "receipts/source-home-installation.json").read_bytes())
            self.assertFalse((target / "passkeys.json").exists())
            self.assertFalse((target / "model-provider").exists())
            _, _, info, source_bundle = journey["engine_paths"](data)
            self.assertEqual((target / "bin/llama-server").resolve(),
                             (target / info["install_path"] / info["binary_path"]).resolve())
            absent = journey["fresh_fixture"](home, data, Path(temp) / "absent", include_engine=False)
            for path in (absent / "bin/llama-server", absent / info["install_path"], absent / "capsules/llama-server"):
                self.assertFalse(path.exists() or path.is_symlink())
            self.assertTrue(source_bundle.exists())
            with self.assertRaises(FileExistsError):
                journey["fresh_fixture"](home, data, target_home)
            with mock.patch.dict(journey["fresh_fixture"].__globals__, {"disk_observation": lambda _: {
                    "capacity_bytes": 100 * 1024 ** 3, "available_bytes": 1024 ** 3}}):
                low_disk_home = Path(temp) / "low-disk"
                with self.assertRaisesRegex(RuntimeError, "2 GiB free disk reserve"):
                    journey["fresh_fixture"](home, data, low_disk_home)
                self.assertFalse(low_disk_home.exists())

    def test_mac_two_home_keeps_the_installed_chat_component(self):
        journey = runpy.run_path(str(REPO / "scripts/ci-installed-journeys.py"))
        step, = [s for s in steps("source-home-macos") if "ci-installed-journeys.sh two-home-messages" in s]
        with tempfile.TemporaryDirectory() as temp:
            home, data, _, _ = self.fixture(Path(temp), "macos")
            chat = data / "capsules/chat-room"
            chat.mkdir(parents=True)
            shutil.copy2(REPO / "capsules/chat-room/app/capsule.json", chat)
            (chat / "chat-room.component.wasm").write_bytes(b"fixture component")
            shutil.copytree(REPO / "capsules/chat-room/app/guest", chat / "guest")
            original = (data / "components.json").read_bytes()
            build = journey["InstalledBuild"]("candidate", home, data, REPO, {})

            self.assertNotIn("CI_TWO_HOME_CHAT_PAGE", step)

            def check_chat(destination, copied, **kwargs):
                installed = copied / "capsules/chat-room"
                self.assertEqual((installed / "chat-room.component.wasm").read_bytes(), b"fixture component")
                self.assertEqual((installed / "capsule.json").read_bytes(), (chat / "capsule.json").read_bytes())
                card = json.loads((installed / "capsule.json").read_text())
                self.assertEqual(card["execution"], "component")
                self.assertEqual(card["entrypoint"], "chat-room.component.wasm")
                for asset in (chat / "guest").iterdir():
                    self.assertEqual(journey["digest"](installed / "guest" / asset.name), journey["digest"](asset))
                self.assertEqual((copied / "components.json").read_bytes(), original)
                self.assertFalse((installed / "browser").exists())
                raise RuntimeError("stop at signing")

            with mock.patch.dict(journey["fresh_fixture"].__globals__, {
                        "installed_message_identity": lambda *_: {}, "sign_fixture_install": check_chat,
                        "finish_message_fixture": lambda *_: None}):
                with self.assertRaisesRegex(RuntimeError, "stop at signing"):
                    journey["two_home_messages"](build, home.parent / "messages")
            self.assertEqual((data / "components.json").read_bytes(), original)
            self.assertEqual((chat / "chat-room.component.wasm").read_bytes(), b"fixture component")

    def test_engine_absence_receipt_preserves_post_ui_filesystem_failure(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        for appeared in (None, "alias", "bundle", "capsule", "ui_missing", "reason", "refusal", "engine_process"):
            with self.subTest(appeared=appeared), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, _ = self.fixture(Path(temp), "linux")
                target_home = Path(temp) / "absent"
                target = journey["fresh_fixture"](home, data, target_home, include_engine=False)
                _, _, _, bundle = journey["engine_paths"](target)
                (target_home / "model-inputs/inputs").mkdir(parents=True)
                child = mock.Mock(pid=12345)
                child.poll.return_value = None
                response = mock.MagicMock()
                response.__enter__.return_value.status = 200

                def node_journey(command, **_):
                    if command[1] == "scripts/ci-model-package.mjs":
                        (evidence / "package.json").write_text(json.dumps({"cid": self.PACKAGE_CID}))
                        return
                    if "scripts/helper-box-acceptance.py" in command:
                        return
                    self.assertEqual(command[-1], "--home-only")
                    if appeared == "ui_missing":
                        raise subprocess.CalledProcessError(1, command)
                    (evidence / "home-journey.json").write_text(json.dumps({
                        "dispatch_unavailable_reason": "unknown_reason" if appeared == "reason" else "source_engine_required", "results": {
                        "home_screenshots": "passed", "engine_absent_home": "passed",
                        "engine_absent_refusal": "failed" if appeared == "refusal" else "passed"}}))
                    if appeared == "alias":
                        (target / "bin/llama-server").write_text("engine appeared during UI")
                    elif appeared == "bundle":
                        bundle.mkdir(parents=True)
                    elif appeared == "capsule":
                        (target / "capsules/llama-server").mkdir(parents=True)

                with mock.patch.object(subprocess, "check_output", side_effect=lambda args, **_: (
                        ("c" if args[-1] == "HEAD" else "d") * 40 + "\n")), \
                        mock.patch.object(subprocess, "Popen", return_value=child), \
                        mock.patch.object(subprocess, "run", side_effect=node_journey), \
                        mock.patch("urllib.request.urlopen", return_value=response), \
                        mock.patch.dict(journey["run"].__globals__, {"disk_observation": lambda _: {
                            "capacity_bytes": 100 * 1024 ** 3, "available_bytes": 20 * 1024 ** 3},
                            "process_rows": lambda: {},
                            "cleanup_runtime": lambda *_, **__: {"status": "passed", "before": {"llama_server": 1 if appeared == "engine_process" else 0}, "after": {"llama_server": 0}},
                            "sign_fixture_install": mock.Mock(), "free_port": lambda *_: 14321}):
                    if appeared:
                        with self.assertRaises((AssertionError, RuntimeError, subprocess.CalledProcessError)):
                            journey["run"](target_home, target, evidence, model=False)
                    else:
                        journey["run"](target_home, target, evidence, model=False)
                record = json.loads((evidence / "installed-journeys.json").read_text())
                self.assertTrue(record["engine_absent"])
                self.assertEqual(record["engine_absent_after_ui"], appeared in (None, "engine_process"))
                self.assertEqual(record["results"]["engine_absent_home"], "passed" if appeared in (None, "engine_process") else "failed")
                self.assertEqual(record["results"]["engine_absent_refusal"], "failed" if appeared else "passed")
                self.assertNotIn("unknown_reason", json.dumps(record))
                self.assertEqual(record["results"]["process_cleanup"], "passed")

    def test_engine_receipt_refuses_changed_bytes_and_build_provenance(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        for fault in ("bytes", "recipe", "duplicate"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                _, data, _, _ = self.fixture(Path(temp), "macos")
                self.assertEqual(journey["engine_receipt"](data)["platform"], "darwin-arm64")
                _, _, info, bundle = journey["engine_paths"](data)
                if fault == "bytes":
                    (bundle / info["binary_path"]).write_bytes(b"changed executable")
                elif fault == "recipe":
                    path = bundle / "PROVENANCE.json"
                    value = json.loads(path.read_text())
                    value["recipe_sha256"] = "f" * 64
                    path.write_text(json.dumps(value))
                    # Even a matching local file record cannot change the pinned recipe.
                    receipt_path = bundle / ".elastos-engine.json"
                    receipt = json.loads(receipt_path.read_text())
                    next(row for row in receipt["entries"] if row["path"] == "PROVENANCE.json")["sha256"] = "sha256:" + journey["digest"](path)
                    receipt_path.write_text(json.dumps(receipt))
                else:
                    path = bundle / ".elastos-engine.json"
                    value = json.loads(path.read_text())
                    value["entries"].append(value["entries"][0])
                    path.write_text(json.dumps(value))
                with self.assertRaises(AssertionError):
                    journey["engine_receipt"](data)

    def test_cleanup_reaps_detached_engine_and_preserves_reused_or_foreign_pids(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        data = Path("/isolated/owned/data")
        row = lambda parent, command, start="original": {"ppid": parent, "command": command, "start": start}
        initial = {10: row(1, str(data / "bin/elastos") + " gateway"),
                   11: row(10, str(data / "bin/model-provider")),
                   12: row(11, str(data / "libexec/llama-server") + " -m model"),
                   13: row(1, "/foreign/engine")}
        detached = {12: row(1, initial[12]["command"]), 13: initial[13]}
        gone = {13: initial[13]}
        child = mock.Mock(pid=10)
        child.poll.return_value = None
        child.wait.return_value = 0
        with mock.patch.dict(journey["cleanup_runtime"].__globals__, {
                "process_rows": mock.Mock(side_effect=[initial, initial, detached, detached, gone])}), \
                mock.patch.object(os, "killpg") as groups, mock.patch.object(os, "kill") as kill:
            result = journey["cleanup_runtime"](child, data)
        self.assertEqual(result["status"], "passed")
        groups.assert_called_once_with(10, signal.SIGTERM)
        kill.assert_called_once_with(12, signal.SIGTERM)
        # ps start time has one-second precision; command identity also protects reuse.
        reused = {12: row(1, "/foreign/new-process", start="original")}
        child.poll.return_value = 0
        with mock.patch.dict(journey["cleanup_runtime"].__globals__, {
                "process_rows": mock.Mock(side_effect=[initial, reused])}), \
                mock.patch.object(os, "killpg") as groups, mock.patch.object(os, "kill") as kill:
            self.assertEqual(journey["cleanup_runtime"](child, data)["status"], "passed")
            groups.assert_not_called()
            kill.assert_not_called()
        child.poll.return_value = None
        replacement = {10: row(1, "/foreign/replacement-runtime-group")}
        with mock.patch.dict(journey["cleanup_runtime"].__globals__, {
                "process_rows": mock.Mock(side_effect=[initial, replacement, replacement])}), \
                mock.patch.object(os, "killpg") as groups, mock.patch.object(os, "kill") as kill:
            self.assertEqual(journey["cleanup_runtime"](child, data)["status"], "passed")
            groups.assert_not_called()
            kill.assert_not_called()

    def test_cleanup_fails_a_home_that_only_ends_by_force(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        data = Path("/isolated/owned/data")
        running = {10: {"ppid": 1, "command": str(data / "bin/elastos") + " gateway", "start": "original"}}
        for obeys in (True, False):
            child = mock.Mock(pid=10)
            child.poll.return_value = None
            late = [] if obeys else [subprocess.TimeoutExpired("elastos", 15)]
            child.wait.side_effect = [*late, 0]
            with mock.patch.dict(journey["cleanup_runtime"].__globals__, {
                    "process_rows": mock.Mock(side_effect=[running, *[running] * (2 - obeys), {}])}), \
                    mock.patch.object(os, "killpg") as groups:
                result = journey["cleanup_runtime"](child, data)
            asked = [mock.call(10, signal.SIGTERM)] + [mock.call(10, signal.SIGKILL)] * (not obeys)
            self.assertEqual(groups.call_args_list, asked)
            self.assertEqual(child.wait.call_args_list[0], mock.call(timeout=15))
            self.assertEqual(sum(result["after"].values()), 0)
            self.assertEqual((result["status"], result["forced"]),
                             ("passed", False) if obeys else ("failed", True))
            self.assertEqual(result.get("reason"),
                             None if obeys else "Home did not end by itself within 15 seconds")

    def test_cleanup_reads_how_a_home_ended(self):
        # Home's own limit is 15 seconds too, and then it kills its group. The wait
        # here ends first or last by chance, so only the exit code is certain.
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        data = Path("/isolated/owned/data")
        running = {10: {"ppid": 1, "command": str(data / "bin/elastos") + " gateway", "start": "original"}}
        killed = -signal.SIGKILL
        for code, ended, passed, forced in ((0, 0, True, False), (killed, 0, False, True), (-signal.SIGABRT, 0, False, False),
                                            (1, 0, False, False), (killed, killed, True, False), (0, killed, False, False)):
            for gone_before in (False, True):
                with self.subTest(code=code, ended=ended, gone_before=gone_before):
                    child = mock.Mock(pid=10)
                    child.poll.return_value = code if gone_before else None
                    child.wait.return_value = code
                    with mock.patch.dict(journey["cleanup_runtime"].__globals__, {
                            "process_rows": mock.Mock(side_effect=[running, *[running] * (not gone_before), {}])}), \
                            mock.patch.object(os, "killpg"):
                        result = journey["cleanup_runtime"](child, data, ended=ended)
                    self.assertEqual((result["status"], result["forced"]), ("passed" if passed else "failed", forced))
                    self.assertEqual(result.get("reason"), None if passed else f"Home did not end cleanly: exit code {code}")

    def owned_with_proc_exe(self, journey, data, rows, executables, runtime_pid, seen=None):
        """Census rows whose /proc/<pid>/exe the test supplies. Other readlinks stay real."""
        real_readlink = os.readlink

        def readlink(path, *args, **kwargs):
            proc = Path(os.fspath(path))
            if len(proc.parts) == 4 and proc.parts[:2] == ("/", "proc") and proc.name == "exe":
                pid = int(proc.parts[2])
                if seen is not None:
                    seen.append(pid)
                result = executables.get(pid, OSError(errno.ENOENT, "gone"))
                if isinstance(result, BaseException):
                    raise result
                return result
            return real_readlink(path, *args, **kwargs)

        with mock.patch.object(os, "readlink", side_effect=readlink):
            return journey["owned_processes"](rows, runtime_pid, data)

    def test_census_counts_checked_fd_model_provider_by_executable(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            data = root / "data"
            (data / "bin").mkdir(parents=True)
            (data / "libexec").mkdir()
            (data / "links").mkdir()
            runtime = data / "bin/elastos"
            provider = data / "bin/model-provider"
            runtime.write_bytes(b"runtime")
            provider.write_bytes(b"model-provider")
            checked = data / "links/checked-provider"
            checked.symlink_to(provider)
            engine = data / "libexec/llama-server"
            engine.write_bytes(b"engine")
            outside = root / "outside-tool"
            outside.write_bytes(b"outside")
            self.assertEqual(os.path.realpath(checked), os.path.realpath(provider))
            self.assertNotEqual(str(checked), str(provider))

            def row(parent, command):
                return {"ppid": parent, "command": command, "start": "original"}

            rows = {
                100: row(1, str(runtime) + " gateway"),
                101: row(100, "/proc/self/fd/9 --model"),
                104: row(100, "/proc/self/fd/10 --model"),
                108: row(100, str(provider) + " --serve"),
                102: row(101, str(provider) + " --internal-local-llama-guard"),
                105: row(101, "/proc/self/fd/12 --internal-local-llama-guard"),
                103: row(102, str(engine) + " -m model"),
            }
            executables = {100: str(runtime), 101: str(provider), 104: str(checked),
                           103: str(engine), 105: str(provider), 108: str(outside)}
            seen = []
            owned = self.owned_with_proc_exe(journey, data, rows, executables, 100, seen)
            prior = self.owned_with_proc_exe(journey, data, rows, executables, -1)
            with self.subTest("checked descriptor"):
                self.assertEqual(owned[101]["role"], "model_provider")
            with self.subTest("symlink descriptor"):
                self.assertEqual(owned[104]["role"], "model_provider")
            with self.subTest("argv path"):
                self.assertEqual(owned[108]["role"], "model_provider")
            with self.subTest("guard stays guard"):
                self.assertEqual(owned[102]["role"], "guard")
                self.assertEqual(owned[105]["role"], "guard")
            with self.subTest("engine"):
                self.assertEqual(owned[100]["role"], "runtime")
                self.assertEqual(owned[103]["role"], "llama_server")
            with self.subTest("counts"):
                self.assertEqual(journey["process_counts"](owned), {
                    "runtime": 1, "model_provider": 3, "guard": 2, "llama_server": 1, "other": 0})
            with self.subTest("prelaunch ownership"):
                self.assertEqual(prior.get(101, {}).get("role"), "model_provider")
                self.assertEqual(prior.get(104, {}).get("role"), "model_provider")
                self.assertEqual(prior[108]["role"], "model_provider")
                self.assertEqual(prior[105]["role"], "guard")
                self.assertEqual(journey["process_counts"](prior)["model_provider"], 3)
            self.assertIn(101, seen)
            self.assertIn(104, seen)
            self.assertNotIn(108, seen)

    def test_census_does_not_count_executable_that_resolves_elsewhere(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            data = root / "data"
            (data / "bin").mkdir(parents=True)
            runtime = data / "bin/elastos"
            provider = data / "bin/model-provider"
            decoy = data / "bin/model-provider-extra"
            runtime.write_bytes(b"runtime")
            provider.write_bytes(b"model-provider")
            decoy.write_bytes(b"not the provider")
            outside = root / "outside-tool"
            outside.write_bytes(b"outside")
            self.assertTrue(str(decoy).startswith(str(provider)))
            self.assertNotEqual(os.path.realpath(decoy), os.path.realpath(provider))

            def row(parent, command):
                return {"ppid": parent, "command": command, "start": "original"}

            rows = {
                100: row(1, str(runtime) + " gateway"),
                101: row(100, str(provider) + " --serve"),
                102: row(100, "/proc/self/fd/9 --model"),
                103: row(100, "/proc/self/fd/8"),
                104: row(1, "/proc/self/fd/7"),
            }
            executables = {102: str(decoy), 103: str(outside), 104: str(outside)}
            seen = []
            owned = self.owned_with_proc_exe(journey, data, rows, executables, 100, seen)
            prior = self.owned_with_proc_exe(journey, data, rows, executables, -1)
            self.assertEqual(owned[101]["role"], "model_provider")
            self.assertEqual(owned[102]["role"], "other")
            self.assertEqual(owned[103]["role"], "other")
            self.assertNotIn(104, owned)
            self.assertEqual(journey["process_counts"](owned)["model_provider"], 1)
            self.assertNotIn(102, prior)
            self.assertNotIn(103, prior)
            self.assertNotIn(104, prior)
            self.assertEqual(prior[101]["role"], "model_provider")
            self.assertIn(102, seen)
            self.assertIn(103, seen)
            self.assertIn(104, seen)

    def test_census_vanished_pid_does_not_raise(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        data = Path("/isolated/census/data")
        provider = str(data / "bin/model-provider")

        def row(parent, command):
            return {"ppid": parent, "command": command, "start": "original"}

        rows = {
            100: row(1, str(data / "bin/elastos") + " gateway"),
            101: row(100, "/proc/self/fd/9 --model"),
            106: row(100, provider + " --serve"),
        }
        for number in (errno.ENOENT, errno.ESRCH):
            with self.subTest(errno=number):
                gone = OSError(number, "gone")
                executables = {100: gone, 101: gone}
                seen = []
                owned = self.owned_with_proc_exe(journey, data, rows, executables, 100, seen)
                self.assertEqual(owned[101]["role"], "other")
                self.assertEqual(owned[106]["role"], "model_provider")
                self.assertEqual(journey["process_counts"](owned)["model_provider"], 1)
                prior = self.owned_with_proc_exe(journey, data, rows, executables, -1)
                self.assertNotIn(101, prior)
                self.assertEqual(prior[106]["role"], "model_provider")
                self.assertIn(101, seen)

    def test_census_unreadable_proc_is_not_the_provider(self):
        # Other users' processes (root on a CI runner) answer EACCES/EPERM; they are never ours.
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        data = Path("/isolated/census/data")
        provider = str(data / "bin/model-provider")

        def row(parent, command):
            return {"ppid": parent, "command": command, "start": "original"}

        rows = {100: row(1, str(data / "bin/elastos") + " gateway"),
                101: row(100, "/proc/self/fd/9 --model"),
                106: row(100, provider + " --serve"),
                300: row(1, "/usr/sbin/rootd")}
        for number in (errno.EACCES, errno.EPERM):
            with self.subTest(errno=number):
                denied = OSError(number, "denied")
                executables = {100: denied, 101: denied, 300: denied}
                owned = self.owned_with_proc_exe(journey, data, rows, executables, 100)
                self.assertEqual(owned[101]["role"], "other")
                self.assertEqual(owned[106]["role"], "model_provider")
                self.assertNotIn(300, owned)
                self.assertEqual(journey["process_counts"](owned)["model_provider"], 1)

    def test_census_other_proc_oserror_is_raised(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        data = Path("/isolated/census/data")

        def row(parent, command):
            return {"ppid": parent, "command": command, "start": "original"}

        rows = {100: row(1, str(data / "bin/elastos") + " gateway"),
                101: row(100, "/proc/self/fd/9 --model")}
        for number in (errno.EIO, errno.ELOOP):
            with self.subTest(errno=number):
                failed = OSError(number, "failed")
                with self.assertRaises(OSError) as raised:
                    self.owned_with_proc_exe(journey, data, rows, {100: failed, 101: failed}, 100)
                self.assertEqual(raised.exception.errno, number)

    def test_early_exit_reports_its_status_and_evidence_path(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        with tempfile.TemporaryDirectory() as temp:
            evidence = Path(temp) / "installed-journeys.json"
            with (Path(temp) / "journey-runtime.private.log").open("wb") as output:
                child = subprocess.Popen([sys.executable, "-c",
                                          "print('gateway refused its provider config', flush=True)\nraise SystemExit(3)"],
                                         stdout=output, stderr=output)
            self.assertEqual(child.wait(timeout=60), 3)
            with self.assertRaises(AssertionError) as raised:
                journey["wait_healthy"](child, "127.0.0.1:1", "Runtime", evidence=evidence)
            # The whole line is the allowed set: status and evidence path.
            # Runtime output stays in its private log, even when it explains the exit.
            self.assertEqual(str(raised.exception),
                             f"installed Runtime did not become healthy (exit 3); evidence: {evidence}")

    def test_signal_exit_reports_the_signal(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, "-c",
                                      "import os, signal; os.kill(os.getpid(), signal.SIGKILL)"],
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            self.assertEqual(child.wait(timeout=60), -signal.SIGKILL)
            with self.assertRaises(AssertionError) as raised:
                journey["wait_healthy"](child, "127.0.0.1:1", "Runtime",
                                        evidence=Path(temp) / "installed-journeys.json")
            self.assertIn("installed Runtime did not become healthy (signal 9)", str(raised.exception))

    def test_three_runs_use_distinct_fresh_state_and_continue_after_one_failed_run(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        for first_fails in (False, True):
            with self.subTest(first_fails=first_fails), tempfile.TemporaryDirectory() as temp:
                home, data, evidence, _ = self.fixture(Path(temp), "macos")
                calls = []
                def one_run(run_home, run_data, run_evidence):
                    calls.append((run_home, run_data, run_evidence))
                    (run_data / "passkeys.json").write_text("owned run state")
                    if first_fails and len(calls) == 1:
                        raise RuntimeError("fixture reply failed")
                with mock.patch.dict(journey["repeat"].__globals__, {"run": one_run}), \
                        mock.patch.object(subprocess, "run") as prepare:
                    if first_fails:
                        with self.assertRaisesRegex(RuntimeError, "1 installed Mac timing journeys failed"):
                            journey["repeat"](home, data, evidence, 3)
                    else:
                        journey["repeat"](home, data, evidence, 3)
                self.assertEqual(len(calls), 3)
                self.assertEqual(len({row[0] for row in calls}), 3)
                self.assertEqual(len({row[1] for row in calls}), 3)
                self.assertEqual(len({row[2] for row in calls}), 3)
                prepare.assert_not_called()
                self.assertFalse((data / "passkeys.json").exists())

    def test_mac_workflow_runs_three_fresh_journeys_and_uploads_their_receipts(self):
        mac_steps = steps("source-home-macos")
        journey, = [step for step in mac_steps
                    if step.startswith("name: installed Marketplace Get and Assistant reply\n")]
        self.assertEqual(field(journey, "run"), "scripts/ci-installed-journeys.sh home-repeat")
        upload, = [step for step in mac_steps if step.startswith("name: upload installed model journey\n")]
        self.assertIn("source-home-journeys/**/*.json", upload)
        self.assertIn("source-home-journeys/**/*.png", upload)


class ModelRepairJourneyTests(unittest.TestCase):
    def test_linux_workflow_prepares_runs_and_requires_model_repair_journey(self):
        workflow = steps("source-home-linux")
        prepare, = [step for step in workflow if step.startswith("name: prepare signed SmolLM2 fixture\n")]
        home, = [step for step in workflow if step.startswith("name: installed Marketplace Get and Assistant reply\n")]
        repair, = [step for step in workflow if "run: scripts/ci-installed-journeys.sh model-repair\n" in step]
        summary, = [step for step in workflow if step.startswith("name: summarize installed model journey\n")]
        browser, = [step for step in workflow if step.startswith("name: prepare installed Home browser\n")]
        self.assertIn("npm ci --ignore-scripts --prefix elastos/tools/browser-playwright-engine", browser)
        self.assertIn("playwright install chromium --with-deps --only-shell", browser)
        before_browser = workflow[workflow.index(browser) - 1]
        after_browser = workflow[workflow.index(browser) + 1]
        self.assertEqual(field(before_browser, "node-version"), "'24'")
        self.assertEqual(field(after_browser, "node-version"), "'26'")
        self.assertEqual(field(prepare, "CI_MODEL_REPAIR_JOURNEY"), "${{ matrix.os == 'ubuntu-24.04' }}")
        # The x86 job is sharded; model repair runs in, and is required by, the core shard.
        self.assertEqual(field(repair, "if"), "matrix.os == 'ubuntu-24.04' && matrix.shard == 'core'")
        self.assertEqual(field(prepare, "if"), "matrix.shard == 'all' || matrix.shard == 'core'")
        self.assertEqual(field(repair, "CI_MODEL_REPAIR_JOURNEY"), "'true'")
        self.assertEqual(field(repair, "CI_SOURCE_HOME"), field(prepare, "CI_SOURCE_HOME"))
        self.assertEqual(field(summary, "CI_SOURCE_HOME"), field(repair, "CI_SOURCE_HOME"))
        self.assertEqual(field(summary, "CI_MODEL_REPAIR_JOURNEY"),
                         "${{ matrix.os == 'ubuntu-24.04' && matrix.shard == 'core' }}")
        self.assertEqual(field(summary, "if"), "always() && matrix.shard != 'mixed-version'")
        for step in (prepare, repair, summary):
            self.assertNotIn("continue-on-error:", step)
        self.assertLess(workflow.index(browser), workflow.index(prepare))
        self.assertLess(workflow.index(prepare), workflow.index(home))
        self.assertLess(workflow.index(home), workflow.index(repair))
        self.assertLess(workflow.index(repair), workflow.index(summary))
        shell = (WORKFLOW.parents[2] / "scripts/ci-installed-journeys.sh").read_text()
        self.assertIn('CI_MODEL_REPAIR_JOURNEY:-false', shell)
        self.assertIn('ci-model-package.mjs repair-inputs "${CI_HOME}/model-inputs/qwen-inputs"', shell)
        self.assertIn('"$EVIDENCE/model-repair" --model-repair', shell)

    def test_model_repair_summary_requires_current_receipt_and_every_journey_result(self):
        names = ("model_stop_get_different", "model_interrupted_get_retry", "model_remaining_fetch")
        core = ("home_screenshots", "model_package_admission", "carrier_get", "installed_runtime_reply",
                "engine_box", "model_timing_observer", "process_cleanup", "disk_reserve")
        failures = (None, "missing", "failed_result", "candidate", "source_tree", "installed_runtime_sha256",
                    "installed_model_provider_sha256", "source_components_sha256", "installed_engine", *names, *core)
        for failure in failures:
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                platform = "macos" if sys.platform == "darwin" else "linux"
                home, data, _, _ = InstalledJourneyTests().fixture(root, platform)
                evidence = root / "source-home-journeys"
                evidence.mkdir()
                journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
                identities = {"candidate": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                              "source_tree": subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True).strip(),
                              "installed_runtime_sha256": journey["digest"](data / "bin/elastos"),
                              "installed_model_provider_sha256": journey["digest"](data / "bin/model-provider"),
                              "source_components_sha256": journey["digest"](data / "components.json")}
                row = {**identities, "installed_engine": journey["engine_receipt"](data),
                       "elapsed_seconds": 5, "fixture_preparation_seconds": 2,
                       "results": {name: "passed" for name in core}}
                if platform == "macos":
                    timing = InstalledModelTimingTests()
                    timing.setUp()
                    row["model_timing"] = {"durations": timing.timing["run_metrics"](*timing.timing_fixture())}
                for index in range(1, 4 if platform == "macos" else 2):
                    run = evidence / ("run-" + str(index))
                    run.mkdir()
                    (run / "installed-journeys.json").write_text(json.dumps(row))
                absent = evidence / "engine-absent-home"
                absent.mkdir()
                (absent / "installed-journeys.json").write_text(json.dumps({
                    **identities, "engine_absent": True, "dispatch_unavailable_reason": "source_engine_required",
                    "process_cleanup": {"before": {"llama_server": 0}},
                    "results": {name: "passed" for name in ("engine_absent_home", "engine_absent_refusal",
                                                            "home_screenshots", "process_cleanup", "disk_reserve")}}))
                repair = {**row, "results": {name: "passed" for name in (*core, *names)}}
                if failure in identities:
                    repair[failure] = "stale"
                elif failure == "failed_result":
                    repair["results"][names[0]] = "failed"
                elif failure == "installed_engine":
                    repair["installed_engine"] = {}
                elif failure in (*names, *core):
                    repair["results"].pop(failure)
                if failure != "missing":
                    (evidence / "model-repair").mkdir()
                    (evidence / "model-repair/installed-journeys.json").write_text(json.dumps(repair))
                environment = {**os.environ, "CI_SOURCE_HOME": str(home), "RUNNER_TEMP": str(root),
                               "GITHUB_STEP_SUMMARY": str(root / "summary.md"), "CI_MODEL_REPAIR_JOURNEY": "true",
                               "CI_CARRIER_GET": "false", "CI_FINITE_MEMORY": "false", "PYTHONDONTWRITEBYTECODE": "1"}
                result = subprocess.run(["/bin/bash", str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.sh"), "summary"],
                                        env=environment, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode == 0, failure is None, result.stderr)
                receipt = json.loads((evidence / "core-summary.json").read_text())
                for name in names:
                    failed_name = names[0] if failure == "failed_result" else failure
                    expected = "failed or not run" if failure and (failed_name not in names or failed_name == name) else "passed"
                    self.assertEqual(receipt["results"][name], expected)
                self.assertIn("interrupted Get survives Home restart", (root / "summary.md").read_text())

    def test_repair_binds_only_the_runtime_owned_engine_pidfd(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        for fault, message in (
            (None, None), ("guard", "retired guard"), ("provider_engine", "owns a child"),
            ("provider_child", "owns a child"), ("parent", "engine parent"),
            ("provider_parent", "model-provider parent"), ("digest", "artifact binding"),
            ("provider_digest", "artifact binding"), ("path", "artifact binding"), ("uid", "process ownership"), ("second", "second local engine"),
        ):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
                owner = journey["RepairRuntime"].__new__(journey["RepairRuntime"])
                owner.data, owner.child, owner.stop = data, mock.Mock(pid=100), journey["threading"].Event()
                owner.engine_fds, owner.record = {}, {}
                engine, expected = journey["installed_engine_artifact"](data)
                paths = {103: engine, 101: data / "bin/model-provider"}
                owner.provider_sha = journey["digest"](paths[101])
                if fault == "provider_digest":
                    paths[101].write_bytes(b"changed after verification")
                rows = {103: {"role": "llama_server", "ppid": 100},
                        101: {"role": "model_provider", "ppid": 100}}
                identities = {pid: dict(pid=pid, parent=100, uid=os.getuid(), start_ticks=pid + 700,
                                        executable=str(path), device=1, inode=pid) for pid, path in paths.items()}
                if fault == "guard":
                    rows[102] = {"role": "guard", "ppid": 101}
                    rows[103]["ppid"] = 102
                elif fault == "provider_engine":
                    rows[103]["ppid"] = 101
                elif fault == "provider_child":
                    rows[104] = {"role": "other", "ppid": 101}
                elif fault == "parent":
                    rows[103]["ppid"] = 99
                elif fault == "provider_parent":
                    rows[101]["ppid"] = 99
                elif fault == "uid":
                    identities[103]["uid"] += 1
                elif fault == "path":
                    identities[103]["executable"] = "/foreign/llama-server"
                elif fault == "second":
                    rows[104] = dict(rows[103])
                with mock.patch.dict(owner.engine_running.__globals__, {
                        "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                        "linux_process_identity": identities.__getitem__, "pidfd_exited": lambda _: False,
                        "installed_engine_artifact": lambda _: (engine, "0" * 64 if fault == "digest" else expected),
                }), mock.patch.object(os, "pidfd_open", return_value=77, create=True) as opened, \
                        mock.patch.object(os, "close") as closed:
                    if message:
                        with self.assertRaisesRegex(RuntimeError, message):
                            owner.engine_running()
                        self.assertEqual(owner.engine_fds, {})
                        if opened.called:
                            closed.assert_called_once_with(77)
                    else:
                        self.assertEqual(owner.engine_running(), {"engine_pid": 103, "engine_start_ticks": 803,
                                                                 "runtime_owned_engine": True})
                        opened.assert_called_once_with(103, 0)
                        self.assertEqual(owner.engine_fds, {103: 77})
                        self.assertEqual([row["role"] for row in owner.record["native_processes"]],
                                         ["llama_server", "model_provider"])
                        closed.assert_not_called()

    def test_a_new_turn_binds_its_own_engine_and_leaves_the_earlier_one(self):
        with tempfile.TemporaryDirectory() as temp:
            _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
            journey, owner, engine, expected, rows, identities = self.repair_engine_owner(data)
            with mock.patch.dict(owner.engine_running.__globals__, {
                    "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                    "linux_process_identity": identities.__getitem__, "pidfd_exited": lambda _: False,
                    "installed_engine_artifact": lambda _: (engine, expected),
            }), mock.patch.object(os, "pidfd_open", side_effect=[77, 78], create=True), \
                    mock.patch.object(os, "close") as closed:
                self.assertEqual(owner.engine_running()["engine_pid"], 103)
                rows[104], identities[104] = rows.pop(103), dict(identities[103], pid=104, start_ticks=804)
                self.assertEqual(owner.engine_running()["engine_pid"], 104)
                closed.assert_called_once_with(77)
                self.assertEqual(owner.engine_fds, {104: 78})
                # An engine that is gone cannot stand for the one that Stop must close.
                rows.pop(104)
                with mock.patch.object(journey["time"], "monotonic", side_effect=[0, 0, 21]), \
                        mock.patch.object(journey["time"], "sleep"), \
                        self.assertRaisesRegex(RuntimeError, "engine deadline"):
                    owner.engine_running()
                self.assertEqual(owner.engine_fds, {})

    def test_repair_control_repeats_only_the_engine_lookup_before_stop(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        bind, stop, get = "engine_running", "engine_stopped", "restart_get"
        for actions, refused in (
            ([bind, stop, get], None), ([bind, bind, stop, get], None), ([bind, bind, bind, stop, get], None),
            ([bind, bind, bind, bind], 4), ([bind, stop, bind], 3), ([bind, stop, stop], 3),
            ([bind, bind, stop, bind], 4), ([bind, stop, get, get], 4), ([bind, bind, bind, stop, get, get], 6),
        ):
            with self.subTest(actions=actions), tempfile.TemporaryDirectory() as temp:
                owner = journey["RepairRuntime"].__new__(journey["RepairRuntime"])
                owner.control = owner.home = owner.data = Path(temp)
                owner.record, owner.stop, owner.error = {"actions": []}, mock.Mock(), None
                for name in (bind, stop, get):
                    setattr(owner, name, mock.Mock(return_value={}))
                waiting = list(enumerate(actions, 1))

                def ask(_):
                    if owner.error or not waiting:
                        return True
                    number, action = waiting.pop(0)
                    journey["private_json"](owner.control / "request.json", {"id": number, "action": action})
                    return False

                owner.stop.wait.side_effect = ask
                owner.observe()
                taken = actions if refused is None else actions[:refused - 1]
                self.assertEqual(owner.record["actions"], taken)
                self.assertEqual(owner.error, None if refused is None else "installed_model_repair_control_failed")
                self.assertEqual(sum(getattr(owner, name).call_count for name in (bind, stop, get)), len(taken))

    def test_engine_pidfd_binding_rejects_process_reuse_and_closes_descriptor(self):
        with tempfile.TemporaryDirectory() as temp:
            _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
            journey, owner, engine, expected, rows, identities = self.repair_engine_owner(data)
            reads = {"engine": 0}

            def identity(pid):
                row = dict(identities[pid])
                if pid == 103:
                    reads["engine"] += 1
                    if reads["engine"] <= 2:
                        row["start_ticks"] = 70 + reads["engine"]
                return row

            with mock.patch.dict(owner.engine_running.__globals__, {
                    "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                    "linux_process_identity": identity, "pidfd_exited": lambda _: False,
                    "installed_engine_artifact": lambda _: (engine, expected),
            }), mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                    mock.patch.object(os, "close") as closed:
                self.assertEqual(owner.engine_running()["engine_pid"], 103)
            closed.assert_called_with(77)
            self.assertEqual(owner.engine_fds, {103: 77})

    def repair_engine_owner(self, data):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        owner = journey["RepairRuntime"].__new__(journey["RepairRuntime"])
        owner.data, owner.child, owner.stop = data, mock.Mock(pid=100), journey["threading"].Event()
        owner.engine_fds, owner.record = {}, {}
        engine, expected = journey["installed_engine_artifact"](data)
        paths = {103: engine, 101: data / "bin/model-provider"}
        owner.provider_sha = journey["digest"](paths[101])
        rows = {103: {"role": "llama_server", "ppid": 100},
                101: {"role": "model_provider", "ppid": 100}}
        identities = {pid: dict(pid=pid, parent=100, uid=os.getuid(), start_ticks=pid + 700,
                                executable=str(path), device=1, inode=pid) for pid, path in paths.items()}
        return journey, owner, engine, expected, rows, identities

    def test_engine_running_retries_when_the_inspected_process_goes_away(self):
        with tempfile.TemporaryDirectory() as temp:
            _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
            journey, owner, engine, expected, rows, identities = self.repair_engine_owner(data)
            reads = {"engine": 0}

            def identity(pid):
                if pid == 103:
                    reads["engine"] += 1
                    if reads["engine"] == 1:
                        raise FileNotFoundError("/proc/103/stat")
                return identities[pid]

            with mock.patch.dict(owner.engine_running.__globals__, {
                    "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                    "linux_process_identity": identity, "pidfd_exited": lambda _: False,
                    "installed_engine_artifact": lambda _: (engine, expected),
            }), mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                    mock.patch.object(os, "close"):
                self.assertEqual(owner.engine_running(), {"engine_pid": 103, "engine_start_ticks": 803,
                                                         "runtime_owned_engine": True})
            self.assertGreater(reads["engine"], 1)
            self.assertEqual(owner.engine_fds, {103: 77})

    def test_engine_running_retries_when_the_inspected_process_changes(self):
        with tempfile.TemporaryDirectory() as temp:
            _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
            journey, owner, engine, expected, rows, identities = self.repair_engine_owner(data)
            reads = {"engine": 0}

            def identity(pid):
                row = dict(identities[pid])
                if pid == 103:
                    reads["engine"] += 1
                    if reads["engine"] == 2:
                        row["start_ticks"] = 804
                return row

            with mock.patch.dict(owner.engine_running.__globals__, {
                    "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                    "linux_process_identity": identity, "pidfd_exited": lambda _: False,
                    "installed_engine_artifact": lambda _: (engine, expected),
            }), mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                    mock.patch.object(os, "close") as closed:
                self.assertEqual(owner.engine_running(), {"engine_pid": 103, "engine_start_ticks": 803,
                                                         "runtime_owned_engine": True})
            closed.assert_called_with(77)
            self.assertEqual(owner.engine_fds, {103: 77})

    def test_engine_running_wrong_owner_file_or_digest_fails_at_once(self):
        for fault, message in (("uid", "process ownership"), ("path", "artifact binding"),
                               ("digest", "artifact binding")):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
                journey, owner, engine, expected, rows, identities = self.repair_engine_owner(data)
                if fault == "uid":
                    identities[103]["uid"] += 1
                elif fault == "path":
                    identities[103]["executable"] = "/foreign/llama-server"
                with mock.patch.dict(owner.engine_running.__globals__, {
                        "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                        "linux_process_identity": identities.__getitem__, "pidfd_exited": lambda _: False,
                        "installed_engine_artifact": lambda _: (engine, "0" * 64 if fault == "digest" else expected),
                }), mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                        mock.patch.object(os, "close"), \
                        mock.patch.object(journey["time"], "sleep", side_effect=AssertionError("retried a binding fault")):
                    with self.assertRaisesRegex(RuntimeError, message):
                        owner.engine_running()
                self.assertEqual(owner.engine_fds, {})

    def test_engine_running_changed_process_uses_the_existing_deadline(self):
        with tempfile.TemporaryDirectory() as temp:
            _, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
            journey, owner, engine, expected, rows, identities = self.repair_engine_owner(data)
            clock, reads = {"now": 0.0}, {"engine": 0}

            def identity(pid):
                row = dict(identities[pid])
                if pid == 103:
                    reads["engine"] += 1
                    row["start_ticks"] = 71 if reads["engine"] % 2 else 72
                return row

            def monotonic():
                return clock["now"]

            def sleep(seconds):
                clock["now"] += seconds

            with mock.patch.dict(owner.engine_running.__globals__, {
                    "process_rows": lambda: {}, "owned_processes": lambda *_: rows,
                    "linux_process_identity": identity, "pidfd_exited": lambda _: False,
                    "installed_engine_artifact": lambda _: (engine, expected),
            }), mock.patch.object(journey["time"], "monotonic", side_effect=monotonic), \
                    mock.patch.object(journey["time"], "sleep", side_effect=sleep), \
                    mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                    mock.patch.object(os, "close"):
                with self.assertRaisesRegex(RuntimeError, "engine changed"):
                    owner.engine_running()
            self.assertGreaterEqual(clock["now"], 20)
            self.assertLess(clock["now"], 20.1)
            self.assertEqual(owner.engine_fds, {})

    def test_stopped_owner_cannot_launch_a_runtime_after_cleanup(self):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        owner = journey["RepairRuntime"].__new__(journey["RepairRuntime"])
        owner.stop, owner.launch_lock = journey["threading"].Event(), journey["threading"].Lock()
        owner.stop.set()
        with mock.patch.object(subprocess, "Popen") as launched:
            with self.assertRaisesRegex(RuntimeError, "owner is stopping"):
                owner.launch()
        launched.assert_not_called()

    def fixture(self, root):
        journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        owner = journey["RepairRuntime"].__new__(journey["RepairRuntime"])
        owner.home, owner.data = root / "home", root / "home/data"
        operation = "a" * 64
        admitted = owner.data / ("model-preparation/admitted-" + operation)
        admitted.mkdir(parents=True)
        weights = b"GGUF" + b"pinned-fixture" * 20000
        (admitted / "weights.gguf").write_bytes(weights)
        whole = 2 * 65536
        owner.kept = {"weights_bytes": whole, "weights_prefix_sha256": hashlib.sha256(weights[:whole]).hexdigest(),
                      "interrupted_process_cleanup": {"status": "passed"}}
        (owner.data / "model-preparation/state.json").write_text(json.dumps({"records": [{
            "operation_id": operation, "admission_id": operation, "state": "admitted"}]}))
        log = owner.home / "journey-runtime.private.log"
        log.write_text(f"timestamp target: private model preparation resumed operation_id={operation} completed_bytes={whole + 100}\n"
                       f"timestamp target: private model preparation remaining weights read operation_id={operation} completed_bytes={whole + 100} weights_offset={whole}\n")
        return owner, {"model_repair": {"retry_operation_id": operation}}, hashlib.sha256(weights).hexdigest(), log

    def test_retry_receipt_binds_retained_prefix_and_first_actual_remaining_read(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, ui, digest, log = self.fixture(Path(temp))
            log.write_text("\x1b[32m" + log.read_text() + "\x1b[0m")
            result = owner.retry_receipt(ui, digest)
            self.assertEqual(result["first_remaining_weights_offset"], owner.kept["weights_bytes"])
            self.assertGreater(result["remaining_weights_bytes"], 0)
            self.assertTrue(result["retained_prefix_matches_admitted"])

    def test_retry_receipt_refuses_missing_duplicate_wrong_binding_and_zero_offset(self):
        for fault in ("missing", "duplicate", "foreign", "zero", "count", "field", "prefix", "final"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, ui, digest, log = self.fixture(Path(temp))
                text = log.read_text()
                if fault == "missing": text = text.splitlines()[0] + "\n"
                elif fault == "duplicate": text += text
                elif fault == "foreign": text = text.replace("operation_id=" + "a" * 64, "operation_id=" + "b" * 64)
                elif fault == "zero": text = text.replace("weights_offset=131072", "weights_offset=0")
                elif fault == "count": text = text.replace("completed_bytes=131172", "completed_bytes=0", 1)
                elif fault == "field": text = text.replace("weights_offset=131072", "weights_offset=unknown")
                elif fault == "prefix": owner.kept["weights_prefix_sha256"] = "0" * 64
                elif fault == "final": digest = "0" * 64
                log.write_text(text)
                with self.assertRaises(RuntimeError): owner.retry_receipt(ui, digest)


def request_file_snapshot(path):
    info = path.lstat()
    # Reads can update atime without changing the file.
    metadata = (
        info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_uid,
        info.st_gid, info.st_size, info.st_mtime_ns, info.st_ctime_ns,
    )
    if stat.S_ISLNK(info.st_mode):
        content = os.readlink(os.fsencode(path))
    else:
        content = path.read_bytes()
    return metadata, content


class FiniteInstalledJourneyTests(unittest.TestCase):
    """Exercise the actual finite owner with explicit kernel/service observations."""
    def setUp(self):
        self.journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
        self.globals = self.journey["FiniteRuntime"].observe_once.__globals__

    def proc_process(self, proc, pid=100, ticks=71, state="S", parent=99, executable=None):
        directory = proc / str(pid)
        directory.mkdir(parents=True, exist_ok=True)
        fields = [state, str(parent), str(pid)] + ["0"] * 17
        fields[19] = str(ticks)
        (directory / "stat").write_text(f"{pid} (fixture with spaces) " + " ".join(fields))
        (directory / "status").write_text("Uid:\t1001\t1001\t1001\t1001\n")
        link = directory / "exe"
        if link.is_symlink():
            link.unlink()
        if executable is not None:
            link.symlink_to(executable)
        return directory

    def finite_owner(self, root):
        home, data, _, _ = InstalledJourneyTests().fixture(root, "linux")
        owner = self.journey["FiniteRuntime"].__new__(self.journey["FiniteRuntime"])
        owner.home, owner.data, owner.gib, owner.budget = home, data, 4, 4 * 1024 ** 3
        owner.unit = "elastos-ci-model-fixture.service"
        owner.control = home / "finite-control"
        owner.control.mkdir(mode=0o700)
        owner.binding = {"InvocationID": "a" * 32, "ControlGroup": "/system.slice/" + owner.unit,
                         "MainPID": "99", "ActiveState": "active"}
        owner.group = Path("/sys/fs/cgroup") / owner.binding["ControlGroup"].lstrip("/")
        owner.pid = 100
        owner.known, owner.fds, owner.metric_fds, owner.actions = {}, {}, {}, []
        owner.outside, owner.last_action, owner.last_seen = [900], 0, set()
        owner.own_need_highest_look = 0
        owner.engine, owner.engine_members = None, set()
        owner.stop = mock.Mock()
        owner.stop.is_set.return_value = False
        owner.thread, owner.error, owner.failure, owner.launch_requested = None, None, None, True
        owner.census_gap = None
        owner.baseline_events = {"oom": 0, "oom_kill": 0}
        owner.show = mock.Mock(return_value=dict(owner.binding))
        owner.command = mock.Mock()
        values = {"memory.max": str(owner.budget), "memory.swap.max": "0", "pids.max": "512",
                  "memory.current": "100", "memory.peak": "200", "memory.events": "max 0\noom 0\noom_kill 0",
                  "memory.stat": "anon 60\nfile 25\nkernel 15\nsock 2\nshmem 3", "cgroup.events": "populated 0"}
        owner.metric = mock.Mock(side_effect=lambda name: values[name])
        return owner, values

    def process_rows(self, owner):
        _, _, info, bundle = self.journey["engine_paths"](owner.data)
        paths = {99: str(Path(sys.executable).resolve()), 100: str(owner.data / "bin/elastos"),
                 101: str(owner.data / "bin/model-provider"), 102: str(owner.data / "bin/elastos"),
                 103: str((bundle / info["binary_path"]).resolve())}
        return {pid: {"pid": pid, "uid": 1001, "start_ticks": pid + 700, "parent": parent,
                      "group": 103 if pid == 103 else pid, "state": "S", "executable": paths[pid],
                      "device": Path(paths[pid]).stat().st_dev, "inode": Path(paths[pid]).stat().st_ino,
                      "exe_sha256": self.journey["digest"](Path(paths[pid])),
                      "role": {99: "helper", 100: "runtime", 101: "model_provider", 102: "other", 103: "llama_server"}[pid]}
                for pid, parent in ((99, 900), (100, 99), (101, 100), (102, 100), (103, 100))}

    def observations(self, owner, rows):
        return mock.patch.dict(self.globals, {
            "bounded_text": lambda path, *_: ("--internal-local-llama-guard\0" if rows.get(int(Path(path).parent.name), {}).get("role") == "guard" else "fixture\0")
                            if Path(path).name == "cmdline" else " ".join(map(str, rows)),
            "linux_process_identity": lambda pid, **_: dict(rows[pid]),
            "cgroup_membership": lambda pid, *_: "/outside" if pid in owner.outside else owner.binding["ControlGroup"],
            "pidfd_exited": lambda _, timeout=0: False,
        })

    def test_request_observers_consume_once_across_idle_polls(self):
        for kind in ("FiniteRuntime", "RepairRuntime"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                finite = kind == "FiniteRuntime"
                if not finite:
                    owner = self.journey[kind].__new__(self.journey[kind])
                    owner.control, owner.home, owner.data = Path(temp), Path(temp), Path(temp)
                    owner.record, owner.stop, owner.error = {"actions": []}, mock.Mock(), None
                path, response = owner.control / "request.json", owner.control / "response.json"
                writer = self.journey["private_json"]
                writer(path, {"id": 1, "action": "engine_running"})
                held = [os.open(path, os.O_RDONLY)]
                reads, turns, polls = [], [], []
                fstat = os.fstat
                request_inodes = {fstat(held[0]).st_ino}

                def race_on_reread(fd):
                    inode = fstat(fd).st_ino
                    if inode not in request_inodes:
                        return fstat(fd)
                    if inode in reads:
                        writer(path, {"id": 2, "action": "engine_stopped"})
                    reads.append(inode)
                    return fstat(fd)

                def stage():
                    # Save the boundary for assertion outside observe's exception handler.
                    turns.append((path.exists(), response.exists()))
                    return {}

                if finite:
                    owner.started = time.monotonic()
                    owner.observe_once = mock.Mock(return_value={})
                    owner.engines = mock.Mock(return_value=[103])
                    owner.known = {103: {"start_ticks": 803}}
                    owner.engine, owner.engine_members, owner.fds = 103, {103}, {103: 1103}
                    # Keep the production action and its ID validation; supply engine observations.
                    original = owner.action
                    def action(request):
                        stage()
                        owner.observe_once = mock.Mock(return_value={103: {"group": 103}})
                        owner.engines.return_value = [103] if request["id"] == 1 else []
                        original(request)
                    owner.action = action
                    owner.stop.is_set.side_effect = lambda: len(polls) >= 6
                else:
                    owner.engine_running = stage
                    owner.engine_stopped = stage

                def wait(_):
                    polls.append(1)
                    if len(polls) == 4:
                        self.assertEqual(writer(response)["id"], 1)
                        response.unlink()
                        writer(path, {"id": 2, "action": "engine_stopped"})
                        held.append(os.open(path, os.O_RDONLY))
                        request_inodes.add(fstat(held[-1]).st_ino)
                    return len(polls) >= 6

                owner.stop.wait.side_effect = wait
                try:
                    with mock.patch.object(os, "fstat", side_effect=race_on_reread), \
                            mock.patch.dict(self.globals, {"pidfd_exited": lambda _: True}):
                        owner.observe()
                    self.assertIsNone(owner.error, getattr(owner, "failure", None))
                    self.assertEqual(len(reads), 2)
                    self.assertEqual(turns, [(False, False), (False, False)])
                    self.assertEqual(writer(response)["id"], 2)
                    self.assertEqual(writer(response)["status"], "passed")
                finally:
                    for fd in held:
                        os.close(fd)

    def test_request_observers_reject_replay_and_keep_failed_action_id(self):
        for kind in ("FiniteRuntime", "RepairRuntime"):
            for fault in ("replay", "failure", "bool", "null", "list", "number", "string", "true"):
                with self.subTest(kind=kind, fault=fault), tempfile.TemporaryDirectory() as temp:
                    finite = kind == "FiniteRuntime"
                    owner, _ = self.finite_owner(Path(temp))
                    if finite:
                        owner.started = time.monotonic()
                        rows = self.process_rows(owner)
                        # Stub the census, not the SEC-CON-1 engine checks.
                        owner.observe_once = mock.Mock(return_value=rows)
                        owner.known = rows
                    else:
                        owner = self.journey[kind].__new__(self.journey[kind])
                        owner.control, owner.home, owner.data = Path(temp), Path(temp), Path(temp)
                        owner.record, owner.stop, owner.error = {"actions": []}, mock.Mock(), None
                    path = owner.control / "request.json"
                    response = owner.control / "response.json"
                    writer = self.journey["private_json"]
                    non_objects = {"null": None, "list": [], "number": 1, "string": "x", "true": True}
                    value = (non_objects[fault] if fault in non_objects else
                             {"id": True if fault == "bool" else 1, "action": "engine_running"})
                    path.write_text(json.dumps(value))
                    path.chmod(0o600)
                    before = request_file_snapshot(path)
                    calls = []

                    def stage():
                        calls.append((path.exists(), response.exists()))
                        if fault == "failure":
                            raise RuntimeError("finite journey engine stage deadline")
                        return {}

                    if finite:
                        original = owner.action
                        def action(request):
                            stage()
                            original(request)
                        owner.action = action
                    else:
                        owner.engine_running = stage
                    polls = []

                    def wait(_):
                        polls.append(1)
                        if len(polls) == (1 if finite else 2):
                            self.assertEqual(writer(response)["status"], "passed")
                            writer(path, value)
                        if len(polls) > 4:
                            raise AssertionError("replayed request was silently skipped")
                        return False

                    owner.stop.wait.side_effect = wait
                    owner.observe()
                    saved = writer(response)
                    expected = {"id": 2 if fault == "replay" else 1, "status": "failed"}
                    if not finite:
                        expected["reason"] = "control_failed"
                    self.assertEqual(saved, expected)
                    self.assertIsNotNone(owner.error)
                    self.assertEqual(owner.failure["type"], "RuntimeError")
                    if fault in non_objects:
                        self.assertEqual(owner.failure["message"], "finite journey control must be an object")
                        self.assertEqual(request_file_snapshot(path), before)
                        self.assertEqual(path.read_bytes(), json.dumps(value).encode("utf-8"))
                        self.assertEqual(calls, [])
                    elif fault != "failure":
                        self.assertEqual(owner.failure["message"],
                                         "finite journey stage binding differs" if finite
                                         else "repair journey control binding differs")
                    if finite:
                        self.assertEqual(owner.last_action, 1 if fault == "replay" else 0)
                    else:
                        self.assertEqual(owner.record["actions"], ["engine_running"] if fault == "replay" else [])
                    self.assertEqual(path.exists(), fault in non_objects)
                    if fault == "failure":
                        self.assertEqual(calls, [(False, False)])

    def test_take_private_json_preserves_unsafe_files_and_unlink_failure(self):
        take = self.journey["take_private_json"]
        for fault in ("symlink", "mode", "hardlink", "json"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "request.json"
                if fault == "symlink":
                    path.symlink_to(Path(temp) / "absent")
                else:
                    self.journey["private_json"](path, {"id": 1})
                    if fault == "mode":
                        path.chmod(0o644)
                    elif fault == "hardlink":
                        os.link(path, Path(temp) / "other")
                    else:
                        path.write_text("invalid json")
                before = request_file_snapshot(path)
                with self.assertRaises((OSError, RuntimeError, ValueError)):
                    take(path)
                self.assertEqual(request_file_snapshot(path), before)
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "request.json"
            self.assertIs(take(path), self.journey["NO_PRIVATE_JSON"])
            self.journey["private_json"](path, {"id": 1})
            with mock.patch.object(os, "unlink", side_effect=FileNotFoundError("lost ownership")):
                with self.assertRaises(FileNotFoundError):
                    take(path)

    def test_take_private_json_refuses_non_objects_after_private_checks(self):
        take = self.journey["take_private_json"]
        for value in (None, [], 1, "x", True):
            with self.subTest(value=value), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "request.json"
                path.write_text(json.dumps(value))
                path.chmod(0o600)
                before = request_file_snapshot(path)
                with self.assertRaisesRegex(RuntimeError, "^finite journey control must be an object$"):
                    take(path)
                self.assertEqual(request_file_snapshot(path), before)
                self.assertEqual(path.read_bytes(), json.dumps(value).encode("utf-8"))
        for fault in ("mode", "hardlink", "symlink"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "request.json"
                path.write_text("null")
                path.chmod(0o600)
                if fault == "mode":
                    path.chmod(0o644)
                elif fault == "hardlink":
                    os.link(path, Path(temp) / "other")
                else:
                    target = Path(temp) / "target.json"
                    path.rename(target)
                    path.symlink_to(target)
                before = request_file_snapshot(path)
                if fault == "symlink":
                    with self.assertRaises(OSError) as caught:
                        take(path)
                    self.assertEqual(caught.exception.errno, errno.ELOOP)
                else:
                    with self.assertRaisesRegex(RuntimeError, "^finite journey control ownership differs$"):
                        take(path)
                self.assertEqual(request_file_snapshot(path), before)

    def test_finite_engine_ownership_and_artifact_binding(self):
        for fault, message in (
            (None, None), ("old_chain", "retired guard process"),
            ("guard", "retired guard process"), ("provider_engine", "model-provider owns a child process"),
            ("provider_child", "model-provider owns a child process"), ("parent", "engine parent differs"),
            ("digest", "engine artifact binding differs"), ("uid", "engine artifact binding differs"),
            ("path", "engine artifact binding differs"), ("second", "second local engine"),
        ):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                if fault in ("old_chain", "guard"):
                    rows[102] = dict(rows[101], pid=102, parent=101 if fault == "old_chain" else 100, role="guard")
                    if fault == "old_chain":
                        rows[103]["parent"] = 102
                elif fault == "provider_engine":
                    rows[103]["parent"] = 101
                elif fault == "provider_child":
                    rows[104] = dict(rows[100], pid=104, parent=101, role="other")
                elif fault == "parent":
                    rows[103]["parent"] = 99
                elif fault == "digest":
                    rows[103]["exe_sha256"] = "0" * 64
                elif fault == "uid":
                    rows[103]["uid"] += 1
                elif fault == "path":
                    rows[103]["executable"] = "/foreign/llama-server"
                elif fault == "second":
                    rows[104] = dict(rows[103], pid=104)
                if message:
                    with self.assertRaisesRegex(RuntimeError, message):
                        owner.engines(rows)
                else:
                    self.assertEqual(owner.engines(rows), [103])

    def test_background_census_checks_live_ancestry_and_caches_engine_receipt(self):
        for fault, message in (("guard", "retired guard process"),
                               ("provider", "model-provider owns a child process"),
                               ("parent", "engine parent differs")):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True), \
                        mock.patch.dict(self.globals, {"engine_receipt": mock.Mock(wraps=self.journey["engine_receipt"])}):
                    self.assertEqual(owner.engines(owner.observe_once()), [103])
                    owner.observe_once()
                    self.globals["engine_receipt"].assert_called_once_with(owner.data)
                    if fault == "guard":
                        rows[102].update(role="guard", parent=101)
                        rows[103]["parent"] = 102
                    else:
                        rows[103]["parent"] = 101 if fault == "provider" else 99
                    with self.assertRaisesRegex(RuntimeError, message):
                        owner.observe_once()

    def test_finite_control_read_reopens_after_atomic_replacement(self):
        private_json = self.journey["private_json"]
        real_fstat = os.fstat
        for replacements in (1, 2):
            with self.subTest(replacements=replacements), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "control.json"
                private_json(path, {"id": 0})
                links, descriptors = [], []

                def replace_before_fstat(fd):
                    descriptors.append(fd)
                    if len(links) < replacements:
                        private_json(path, {"id": len(links) + 1})
                    metadata = real_fstat(fd)
                    links.append(metadata.st_nlink)
                    return metadata

                with mock.patch.object(os, "fstat", side_effect=replace_before_fstat) as checked:
                    self.assertEqual(private_json(path), {"id": replacements})
                self.assertEqual(links, [0] * replacements + [1])
                self.assertEqual(checked.call_count, replacements + 1)
                for fd in descriptors:
                    with self.assertRaises(OSError) as closed:
                        real_fstat(fd)
                    self.assertEqual(closed.exception.errno, errno.EBADF)

    def test_finite_control_read_bounds_atomic_replacement_retries(self):
        private_json = self.journey["private_json"]
        real_fstat = os.fstat
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "control.json"
            private_json(path, {"id": 0})
            descriptors = []

            def replace_before_fstat(fd):
                descriptors.append(fd)
                private_json(path, {"id": len(descriptors)})
                metadata = real_fstat(fd)
                self.assertEqual(metadata.st_nlink, 0)
                return metadata

            with mock.patch.object(os, "fstat", side_effect=replace_before_fstat) as checked, \
                    self.assertRaisesRegex(RuntimeError, "^finite journey control ownership differs$"):
                private_json(path)
            self.assertEqual(checked.call_count, 4)
            self.assertEqual(private_json(path), {"id": 4})
            for fd in descriptors:
                with self.assertRaises(OSError) as closed:
                    real_fstat(fd)
                self.assertEqual(closed.exception.errno, errno.EBADF)

    def test_finite_control_read_unlink_without_replacement(self):
        private_json = self.journey["private_json"]
        real_fstat = os.fstat
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "control.json"
            private_json(path, {"id": 0})

            def unlink_before_fstat(fd):
                path.unlink()
                metadata = real_fstat(fd)
                self.assertEqual(metadata.st_nlink, 0)
                return metadata

            with mock.patch.object(os, "fstat", side_effect=unlink_before_fstat) as checked, \
                    self.assertRaises(FileNotFoundError):
                private_json(path)
            self.assertEqual(checked.call_count, 1)

    def test_finite_control_read_refuses_unsafe_files_without_retry(self):
        private_json = self.journey["private_json"]
        real_fstat = os.fstat
        for kind in ("hardlink", "mode", "owner", "unlinked_mode", "unlinked_owner", "fifo", "unlinked_fifo", "directory", "symlink"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                path = root / "control.json"
                private_json(path, {"id": 0})
                if kind == "hardlink":
                    os.link(path, root / "hardlink.json")
                elif kind in ("mode", "unlinked_mode"):
                    path.chmod(0o644)
                elif kind in ("fifo", "unlinked_fifo", "directory", "symlink"):
                    path.unlink()
                    if kind in ("fifo", "unlinked_fifo"):
                        os.mkfifo(path, 0o600)
                    elif kind == "directory":
                        path.mkdir(mode=0o600)
                    else:
                        target = root / "target.json"
                        private_json(target, {"id": 0})
                        path.symlink_to(target)

                def unsafe_fstat(fd):
                    if kind.startswith("unlinked_"):
                        private_json(path, {"id": 1})
                    metadata = real_fstat(fd)
                    if kind.startswith("unlinked_"):
                        self.assertEqual(metadata.st_nlink, 0)
                    if kind in ("owner", "unlinked_owner"):
                        foreign = list(metadata)
                        foreign[4] = os.getuid() + 1
                        metadata = os.stat_result(foreign)
                    return metadata

                expected = OSError if kind in ("directory", "symlink") else RuntimeError
                with mock.patch.object(os, "fstat", side_effect=unsafe_fstat) as checked, \
                        self.assertRaises(expected) as refused:
                    private_json(path)
                self.assertEqual(checked.call_count, 0 if expected is OSError else 1)
                if expected is RuntimeError:
                    self.assertEqual(str(refused.exception), "finite journey control ownership differs")
                if kind == "symlink":
                    self.assertTrue(path.is_symlink())

    def test_finite_readers_bound_control_data_and_preserve_unsafe_paths(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / "control.json"
            self.journey["private_json"](path, {"id": 1})
            self.assertEqual(self.journey["private_json"](path), {"id": 1})
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            path.chmod(0o644)
            with self.assertRaisesRegex(RuntimeError, "ownership"):
                self.journey["private_json"](path)
            path.chmod(0o600)
            foreign = list(path.stat())
            foreign[4] = os.getuid() + 1
            with mock.patch.object(os, "fstat", return_value=os.stat_result(foreign)), \
                    self.assertRaisesRegex(RuntimeError, "ownership"):
                self.journey["private_json"](path)
            hardlink = root / "hardlink.json"
            os.link(path, hardlink)
            with self.assertRaisesRegex(RuntimeError, "ownership"):
                self.journey["private_json"](path)
            hardlink.unlink()
            link = root / "link.json"
            link.symlink_to(path)
            with self.assertRaises(OSError):
                self.journey["private_json"](link)
            path.write_bytes(b"x" * 65537)
            with self.assertRaisesRegex(RuntimeError, "bound"):
                self.journey["private_json"](path)
            with self.assertRaisesRegex(RuntimeError, "bound"):
                self.journey["bounded_text"](path, 65536)
            with self.assertRaisesRegex(RuntimeError, "bound"):
                self.journey["private_json"](root / "new.json", {"private": "x" * 65537})
            self.assertFalse((root / "new.json").exists())
            self.assertTrue(link.is_symlink())

    def test_finite_z_leader_requires_retained_birth_and_whole_process_pidfd_exit(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            executable = root / "engine"
            executable.write_bytes(b"fixture; never executed")
            proc = root / "proc"
            self.proc_process(proc, executable=executable)
            identity = self.journey["linux_process_identity"](100, proc)
            self.proc_process(proc, state="Z")
            retained = self.journey["linux_process_identity"](100, proc, retained=identity)
            self.assertEqual(retained["state"], "Z")
            self.assertTrue(self.journey["same_process"](identity, retained))
            with self.assertRaises(FileNotFoundError):
                self.journey["linux_process_identity"](100, proc)
            self.proc_process(proc, ticks=72, state="Z")
            with self.assertRaises(FileNotFoundError):
                self.journey["linux_process_identity"](100, proc, retained=identity)
            selector = mock.Mock(POLLIN=1, POLLERR=8, POLLHUP=16, POLLNVAL=32)
            for events, exited in (([], False), ([(45, selector.POLLIN)], True),
                                   ([(45, selector.POLLIN | selector.POLLHUP)], True)):
                poll = mock.Mock()
                poll.poll.return_value = events
                selector.poll.return_value = poll
                with mock.patch.dict(self.globals, {"select": selector}):
                    self.assertEqual(self.journey["pidfd_exited"](45), exited)
                poll.register.assert_called_once_with(45, selector.POLLIN)
                poll.poll.assert_called_once_with(0)
            poll = mock.Mock()
            poll.poll.return_value = [(45, selector.POLLIN)]
            selector.poll.return_value = poll
            with mock.patch.dict(self.globals, {"select": selector}):
                self.assertTrue(self.journey["pidfd_exited"](45, timeout=250))
            poll.poll.assert_called_once_with(250)
            for timeout in (251, -1, True):
                with mock.patch.dict(self.globals, {"select": selector}), \
                        self.assertRaisesRegex(RuntimeError, "process wait is unavailable"):
                    self.journey["pidfd_exited"](45, timeout=timeout)
            for events in ([(45, selector.POLLHUP)], [(45, selector.POLLERR)], [(45, selector.POLLNVAL)],
                           [(45, 2)], [(45, selector.POLLIN | selector.POLLERR)],
                           [(45, selector.POLLIN | selector.POLLHUP | selector.POLLERR)],
                           [(46, selector.POLLIN)], [(45, selector.POLLIN), (45, selector.POLLIN)]):
                poll = mock.Mock()
                poll.poll.return_value = events
                selector.poll.return_value = poll
                with mock.patch.dict(self.globals, {"select": selector}), \
                        self.assertRaisesRegex(RuntimeError, "exit is unavailable"):
                    self.journey["pidfd_exited"](45)

    def test_finite_preflight_requires_global_v2_visibility_and_explicit_platform(self):
        for fault in (None, "platform", "hidden_root", "subtree_type", "root_max", "root_current", "v1",
                      "controller", "overmount", "hidden_parent", "ancestor_overmount", "membership",
                      "unreadable_type", "mount_changed", "membership_changed"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                root = Path(temp) / "cgroup"
                proc = Path(temp) / "proc"
                root.mkdir()
                (proc / "self").mkdir(parents=True)
                mount_root = "/private-subtree" if fault == "hidden_root" else "/"
                kind = "cgroup" if fault == "v1" else "cgroup2"
                mount = "1 0 0:0 / / rw - rootfs rootfs rw\n"
                mount += f"2 {900 if fault == 'hidden_parent' else 1} 0:1 {mount_root} {root} rw - {kind} cgroup rw\n"
                if fault == "overmount":
                    mount += f"3 2 0:2 / {root}/covered rw - tmpfs tmpfs rw\n"
                if fault == "ancestor_overmount":
                    mount += f"3 1 0:2 / {root.parent} rw - tmpfs tmpfs rw\n"
                (proc / "self/mountinfo").write_text(mount)
                (proc / "self/cgroup").write_text("0::/outside\n" if fault != "membership" else "1:memory:/hidden\n")
                (root / "cgroup.controllers").write_text("cpu pids" if fault == "controller" else "cpu memory pids")
                if fault == "subtree_type":
                    (root / "cgroup.type").write_text("domain\n")
                if fault in ("root_max", "root_current"):
                    (root / ("memory.max" if fault == "root_max" else "memory.current")).write_text("max\n")
                reads = {}
                reader = self.journey["bounded_text"]

                def observation(path, limit):
                    path = Path(path)
                    reads[path] = reads.get(path, 0) + 1
                    if fault == "unreadable_type" and path.name == "cgroup.type":
                        raise PermissionError("fixture observation refused")
                    value = reader(path, limit)
                    if fault == "mount_changed" and path.name == "mountinfo" and reads[path] > 1:
                        return value + "\n"
                    if fault == "membership_changed" and path.name == "cgroup" and reads[path] > 1:
                        return "0::/changed\n"
                    return value

                with mock.patch.dict(self.globals, {"bounded_text": observation}), \
                        mock.patch.object(os, "pidfd_open", create=True), \
                        mock.patch.object(signal, "pidfd_send_signal", create=True):
                    if fault:
                        with self.assertRaises((RuntimeError, OSError)):
                            self.journey["finite_memory_preflight"]("darwin" if fault == "platform" else "linux", proc, root)
                    else:
                        self.assertEqual(self.journey["finite_memory_preflight"]("linux", proc, root), "/outside")

    def test_finite_census_binds_pidfds_and_rejects_reuse_escaped_children_and_oom(self):
        for fault in (None, "birth", "uid", "escaped", "observer_inside", "oom", "over_limit", "own_need", "own_unknown", "limit_changed", "swap_changed",
                      "duplicate", "census_bound", "omitted_live", "omitted_exited", "nested", "unknown_executable"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    self.assertEqual(set(owner.observe_once()), set(rows))
                    self.assertEqual(set(owner.fds), set(rows))
                    self.assertEqual(owner.engines(owner.known), [103])
                    if fault is None:
                        continue
                    if fault == "birth":
                        rows[103]["start_ticks"] += 1
                    elif fault == "uid":
                        rows[103]["uid"] = 9999
                    elif fault == "escaped":
                        self.globals["cgroup_membership"] = lambda *_: "/foreign"
                    elif fault == "nested":
                        self.globals["cgroup_membership"] = lambda pid, *_: ("/outside" if pid in owner.outside else
                                                                           owner.binding["ControlGroup"] + "/nested")
                    elif fault == "unknown_executable":
                        executable = Path(temp) / "foreign-child"
                        executable.write_bytes(b"unowned fixture")
                        rows[103].update(executable=str(executable), device=executable.stat().st_dev, inode=executable.stat().st_ino)
                    elif fault == "observer_inside":
                        self.globals["cgroup_membership"] = lambda *_: owner.binding["ControlGroup"]
                    elif fault == "oom":
                        values["memory.events"] = "oom 1\noom_kill 0"
                    elif fault == "over_limit":
                        # The kernel counted more than the limit, but Home itself needs no more than before.
                        values["memory.current"] = values["memory.peak"] = str(owner.budget + 4096)
                        self.assertEqual(set(owner.observe_once()), set(rows))
                        self.assertEqual(owner.own_need_highest_look, 80)
                        continue
                    elif fault == "own_need":
                        # Each part counts, up to the last byte of the budget.
                        for index in (1, 5, 7, 9):
                            parts = "anon 60 file 25 kernel 15 sock 2 shmem 3".split()
                            others = 80 - int(parts[index])
                            for over in (0, 1):
                                parts[index] = str(owner.budget - others + over)
                                values["memory.stat"] = "\n".join(map(" ".join, zip(parts[::2], parts[1::2])))
                                if over:
                                    with self.assertRaisesRegex(RuntimeError, rf"own memory exceeded its budget \(own {owner.budget + 1}\): limit .* oom_kill 0$"):
                                        owner.observe_once()
                                else:
                                    owner.observe_once()
                        continue
                    elif fault == "own_unknown":
                        values["memory.stat"] = "anon 60\nfile 25\nsock 2\nshmem 3"
                    elif fault == "limit_changed":
                        values["memory.max"] = "max"
                    elif fault == "swap_changed":
                        values["memory.swap.max"] = "max"
                    elif fault == "duplicate":
                        self.globals["bounded_text"] = lambda *_: "100 100"
                    elif fault == "census_bound":
                        self.globals["bounded_text"] = lambda *_: " ".join(map(str, range(513)))
                    else:
                        rows.pop(103)
                        if fault == "omitted_exited":
                            self.globals["pidfd_exited"] = lambda fd, timeout=0: fd == owner.fds[103]
                            self.assertNotIn(103, owner.observe_once())
                            self.assertIn(103, owner.fds)
                            continue
                    with self.assertRaises(RuntimeError):
                        owner.observe_once()

    def test_finite_census_accepts_a_private_copy_only_in_its_place_with_installed_bytes(self):
        # The second Runtime, which runs the apps, keeps its private copies in its own data folder.
        second = "managed-runtimes/home/home/.local/share/elastos"
        rules = {"bytes": "its bytes are not those of the installed program", "gone": "its file or the installed one is gone",
                 "folder": "in another place or under another name", "name": "in another place or under another name",
                 "program": "in another place or under another name", "runtime": "in another place or under another name"}
        cases = [*itertools.product((("ipfs-provider", "provider"), ("kubo", "kubo")), ("", second), (None, "ended", *rules)),
                 *itertools.product((("tunnel-provider", "provider"), ("cloudflared", "cloudflared"), ("media-provider", "provider")),
                                    ("", second), (None,))]
        for (name, copy), runtime, fault in cases:
            with self.subTest(name=name, runtime=runtime, fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                if fault == "runtime":
                    runtime = "managed-runtimes/other/home/.local/share/elastos"
                # Three of them share the file name of their copy, so all are installed.
                for program in self.journey["COPIED_PROGRAMS"]:
                    (owner.data / "bin" / program).write_bytes(program.encode())
                installed = owner.data / "bin" / ("unlisted-tool" if fault == "program" else name)
                installed.write_bytes(name.encode())
                folder = owner.data / runtime / "provider-copies" / ("elastos-other-aB3dE6" if fault == "folder" else "elastos-provider-aB3dE6")
                folder.mkdir(parents=True)
                executable = folder / ("other" if fault == "name" else installed.name if fault == "program" else copy)
                executable.write_bytes(b"changed" if fault == "bytes" else name.encode())
                rows = self.process_rows(owner)
                rows[104] = dict(rows[102], pid=104, start_ticks=804, executable=str(executable),
                                 device=executable.stat().st_dev, inode=executable.stat().st_ino)
                if fault in ("ended", "gone"):
                    executable.unlink()
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    if fault == "ended":
                        # Quiet when it is bound, gone within the wait that follows.
                        self.globals["pidfd_exited"] = lambda fd, timeout=0: fd == 1104 and timeout == 250
                        with mock.patch.object(owner, "exiting_outside_census", return_value=True):
                            self.assertNotIn(104, owner.observe_once())
                        self.assertNotIn(104, owner.known)
                    elif fault:
                        with self.assertRaisesRegex(RuntimeError, "outside installed artifacts: .*, started by bin/elastos: .*" + rules[fault]):
                            owner.observe_once()
                    else:
                        self.assertEqual(owner.observe_once()[104]["role"], "other")
                        self.assertEqual(owner.known[104]["exe_sha256"], hashlib.sha256(name.encode()).hexdigest())

    def test_finite_census_refuses_other_programs_in_the_second_runtimes_folder(self):
        for place in ("bin/localhost-provider", "bin/stranger", "libexec/engine/llama-server"):
            with self.subTest(place=place), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                executable = owner.data / "managed-runtimes/home/home/.local/share/elastos" / place
                executable.parent.mkdir(parents=True)
                # The bytes are installed ones: the place alone refuses it.
                executable.write_bytes((owner.data / "bin/elastos").read_bytes())
                rows = self.process_rows(owner)
                rows[104] = dict(rows[102], pid=104, start_ticks=804, executable=str(executable),
                                 device=executable.stat().st_dev, inode=executable.stat().st_ino)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    with self.assertRaisesRegex(RuntimeError, re.escape(place) + ", started by bin/elastos: not a place Home starts programs from"):
                        owner.observe_once()

    def test_finite_census_checks_every_program_it_saw_before_it_leaves_an_ended_process_out(self):
        # Each way out: the process ends before its handle, at it, at the second look,
        # after an earlier census, before its command line, or with its copy.
        ways = ("no_handle", "ended_at_handle", "ended_at_second_look", "known", "command", "first_copy_gone")
        for way, stranger in itertools.product(ways, (False, True)):
            with self.subTest(way=way, stranger=stranger), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                copy = owner.data / "provider-copies/elastos-provider-aB3dE6/provider"
                copy.parent.mkdir(parents=True)
                for path in (owner.data / "bin/ipfs-provider", owner.data / "stranger", copy):
                    path.write_bytes(b"fixture provider")
                rows = self.process_rows(owner)

                def program(path):
                    return dict(rows[102], pid=104, start_ticks=804, executable=str(path),
                                device=path.stat().st_dev, inode=path.stat().st_ino)

                seen = program(owner.data / ("stranger" if stranger else "bin/ipfs-provider"))
                looks = [seen]
                if way == "first_copy_gone":
                    looks = [program(copy), seen]
                    copy.unlink()
                elif way == "ended_at_second_look":
                    looks = [seen, None]
                elif way == "known":
                    owner.known[104] = dict(program(copy), exe_sha256="earlier", role="other")
                    owner.fds[104] = 1104

                def identity(pid, **_):
                    if pid != 104:
                        return dict(rows[pid])
                    look = looks.pop(0) if len(looks) > 1 else looks[0]
                    if look is None:
                        raise FileNotFoundError("fixture process ended")
                    return dict(look)

                def handle(pid, flags):
                    if pid == 104 and way == "no_handle":
                        raise ProcessLookupError("fixture process ended")
                    return pid + 1000

                asked = []

                def exited(fd, timeout=0):
                    if fd != 1104:
                        return False
                    asked.append(timeout)
                    # In these ways it still runs when its handle is opened.
                    return len(asked) > 1 or way in ("ended_at_handle", "known")

                with self.observations(owner, {**rows, 104: seen}):
                    read = self.globals["bounded_text"]

                    def text(path, *limits):
                        if way == "command" and Path(path) == Path("/proc/104/cmdline"):
                            raise FileNotFoundError("fixture process ended")
                        return read(path, *limits)

                    with mock.patch.dict(self.globals, {"linux_process_identity": identity, "pidfd_exited": exited, "bounded_text": text}), \
                            mock.patch.object(os, "getuid", return_value=1001), mock.patch.object(os, "close"), \
                            mock.patch.object(os, "pidfd_open", side_effect=handle, create=True):
                        if stranger:
                            with self.assertRaisesRegex(RuntimeError, "outside installed artifacts: stranger, started by bin/elastos: not a place"):
                                owner.observe_once()
                        else:
                            self.assertNotIn(104, owner.observe_once())

    def test_finite_census_names_the_program_it_refuses_and_nothing_private(self):
        fixed = "finite journey child executable is outside installed artifacts"
        key = "Ab1" * 12
        with tempfile.TemporaryDirectory() as temp:
            data = Path(temp).resolve() / "ci-person/elastos"
            for program, parent, seen in (
                    (data / "managed-runtimes/home/home/.local/share/elastos/provider-copies/elastos-provider-aB3dE6/provider", data / "bin/elastos",
                     "managed-runtimes/home/home/.local/share/elastos/provider-copies/elastos-provider-*/provider, started by bin/elastos"),
                    ("/usr/bin/hostname", None, "outside Home: hostname, started by an unknown program"),
                    (f"{data}/bin/kubo (deleted)", data / "bin/kubo", "bin/kubo (deleted), started by bin/kubo"),
                    (data.parent / "tool", f"/home/ci-person/{key}", "outside Home: tool, started by outside Home: <name>"),
                    (data / key / "did:key:z6MkPrivate/tool", data / "a\nb", "<name>/<name>/tool, started by <name>")):
                with self.subTest(seen=seen):
                    error = self.journey["UnknownProgram"](data, program, parent, "a rule")
                    failure = self.journey["finite_observer_failure"]("census", error, (data.parent, data))
                    self.assertEqual(failure, {"phase": "census", "type": "RuntimeError", "message": f"{fixed}: {seen}: a rule"})
                    self.assertEqual(self.globals["failure_suffix"](failure), f" (census: RuntimeError: {fixed}: {seen}: a rule)")
                    for private in ("ci-person", key, "z6Mk", str(data)):
                        self.assertNotIn(private, str(error))
        # The same words from anywhere else are still redacted.
        other = self.journey["finite_observer_failure"]("census", RuntimeError(f"{fixed}: /home/ci-person/tool"))
        self.assertEqual(other["message"], "observer detail redacted")

    def test_finite_census_asks_root_which_program_hides_and_accepts_only_the_app_worker(self):
        second = "managed-runtimes/home/home/.local/share/elastos"
        for runtime, fault in itertools.product(("", second, "managed-runtimes/other/home/.local/share/elastos"), (
                None, "path", "file", "checksum", "ended", "gone", "path_then_ended", "refused", "missing", "sudo", "uid", "replaced", "replaced_binding")):
            if "other" in runtime and fault:
                continue
            with self.subTest(runtime=runtime, fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                worker = owner.data / runtime / "bin/elastos-component-worker"
                worker.parent.mkdir(parents=True, exist_ok=True)
                worker.write_bytes(b"fixture app worker")
                checksum = "sha256:" + hashlib.sha256(b"other" if fault == "checksum" else worker.read_bytes()).hexdigest()
                manifest = json.loads((owner.data / "components.json").read_text())
                manifest["external"][worker.name] = {"platforms": {"linux-amd64": {"checksum": checksum}}}
                (owner.data / "components.json").write_text(json.dumps(manifest))
                file = worker.stat()

                def command(*arguments):
                    asked.append(arguments)
                    self.assertEqual(arguments, (sys.executable, "-I", "-c", self.journey["ROOT_LOOK"], "/proc/104/exe"))
                    if fault == "sudo":
                        raise subprocess.CalledProcessError(1, "sudo")
                    # The first sighting asks twice: once before and once after the pidfd.
                    replaced = len(asked) > {"replaced": 2, "replaced_binding": 1}.get(fault, 99)
                    other = replaced or fault in ("path", "path_then_ended")
                    seen = {"path": "/usr/bin/other" if other else str(worker), "file": [file.st_dev, file.st_ino + (fault == "file")]}
                    if fault == "path_then_ended":
                        seen = {"path": seen["path"], "errno": errno.ENOENT}
                    elif fault in ("ended", "gone", "refused"):
                        seen = {"errno": {"ended": errno.ENOENT, "gone": errno.ESRCH, "refused": errno.EACCES}[fault]}
                    return json.dumps(seen) + "\n"

                asked = []
                owner.command = mock.Mock(side_effect=command)
                rows = self.process_rows(owner)
                if fault == "missing":
                    worker.unlink()
                hidden = {key: value for key, value in dict(rows[102], pid=104, start_ticks=804).items()
                          if key not in ("executable", "device", "inode")}
                if fault == "uid":
                    hidden["uid"] = 9999

                def identity(pid, protected=None, **_):
                    return dict(hidden, **protected(hidden)) if pid == 104 else dict(rows[pid])

                with self.observations(owner, {**rows, 104: hidden}), \
                        mock.patch.dict(self.globals, {"linux_process_identity": identity}), \
                        mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "close"), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    if fault in ("ended", "gone", "path_then_ended", "refused", "sudo"):
                        self.globals["pidfd_exited"] = lambda fd, timeout=0: fd == 1104
                    if fault in ("ended", "gone"):
                        self.assertNotIn(104, owner.observe_once())
                    elif fault in ("refused", "sudo"):
                        # The process ends meanwhile, but a failed look is no answer.
                        with self.assertRaises(PermissionError if fault == "refused" else subprocess.CalledProcessError):
                            owner.observe_once()
                    elif fault == "uid":
                        with self.assertRaisesRegex(RuntimeError, "UID differs"):
                            owner.observe_once()
                        self.assertEqual(asked, [])
                    elif fault == "replaced":
                        # Same PID, UID and start tick, another program: a later look sees it.
                        self.assertIn(104, owner.observe_once())
                        with self.assertRaisesRegex(RuntimeError, "outside installed artifacts"):
                            owner.observe_once()
                    elif fault or "other" in runtime:
                        rule = {"file": "it is not the app worker's installed file", "missing": "the app worker is not installed there",
                                "checksum": "its bytes are not those of the installed program"}.get(fault, "it hides its file and is not the app worker")
                        with self.assertRaisesRegex(RuntimeError, "outside installed artifacts: .*, started by bin/elastos: " + rule):
                            owner.observe_once()
                    else:
                        self.assertEqual(owner.observe_once()[104]["executable"], str(worker.resolve()))
                        self.assertIn(104, owner.observe_once())
                        self.assertEqual(len(asked), 3)

    def test_the_look_as_root_says_what_it_saw_or_the_system_error(self):
        with tempfile.TemporaryDirectory() as temp:
            program, link = Path(temp) / "program", Path(temp) / "exe"
            program.write_bytes(b"fixture; never executed")
            link.symlink_to(program)
            look = lambda: json.loads(subprocess.run([sys.executable, "-I", "-c", self.journey["ROOT_LOOK"], str(link)],
                                                     capture_output=True, text=True, check=True, timeout=20).stdout)
            self.assertEqual(look(), {"path": str(program), "file": [program.stat().st_dev, program.stat().st_ino]})
            program.unlink()
            self.assertEqual(look(), {"path": str(program), "errno": errno.ENOENT})
            link.unlink()
            self.assertEqual(look(), {"errno": errno.ENOENT})

    def test_finite_census_checks_both_programs_when_one_starts_during_binding(self):
        for before, after in (("bin/elastos", "bin/ipfs-provider"), ("bin/elastos", "stranger"), ("stranger", "bin/ipfs-provider")):
            with self.subTest(before=before, after=after), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                (owner.data / "bin/ipfs-provider").write_bytes(b"fixture provider")
                (owner.data / "stranger").write_bytes(b"unowned fixture")
                rows = self.process_rows(owner)

                def program(name):
                    path = owner.data / name
                    return dict(rows[102], pid=104, start_ticks=804, executable=str(path),
                                device=path.stat().st_dev, inode=path.stat().st_ino)

                looks = [program(before), program(after)]
                with self.observations(owner, {**rows, 104: looks[1]}), \
                        mock.patch.dict(self.globals, {"linux_process_identity": lambda pid, **_: dict(
                            rows[pid] if pid != 104 else looks.pop(0) if len(looks) > 1 else looks[0])}), \
                        mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "close"), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    if "stranger" in (before, after):
                        with self.assertRaisesRegex(RuntimeError, "outside installed artifacts"):
                            owner.observe_once()
                        self.assertNotIn(104, owner.known)
                    else:
                        self.assertEqual(owner.observe_once()[104]["executable"], str(owner.data / after))
                        self.assertEqual(owner.known[104]["exe_sha256"], hashlib.sha256(b"fixture provider").hexdigest())

    def test_finite_identity_keeps_a_removed_copy_and_needs_a_name_for_a_hidden_one(self):
        with tempfile.TemporaryDirectory() as temp:
            proc, executable = Path(temp) / "proc", Path(temp) / "copy"
            executable.write_bytes(b"fixture; never executed")
            self.proc_process(proc, executable=executable)
            read = self.journey["linux_process_identity"]
            identity = read(100, proc)
            with mock.patch.object(Path, "resolve", side_effect=FileNotFoundError("removed")):
                self.assertTrue(self.journey["same_process"](identity, read(100, proc, retained=identity)))
                for retained in (None, dict(identity, inode=identity["inode"] + 1), dict(identity, start_ticks=1)):
                    with self.assertRaises(FileNotFoundError):
                        read(100, proc, retained=retained)
            with mock.patch.object(Path, "resolve", side_effect=PermissionError("hidden")):
                with self.assertRaises(PermissionError):
                    read(100, proc, retained=identity)
                named = {"executable": "/fixture/worker", "device": 1, "inode": 2}
                hidden = read(100, proc, protected=lambda row: named)
                self.assertEqual({key: hidden[key] for key in named}, named)

    def test_finite_census_omitted_child_accepts_only_same_birth_zombie(self):
        for state, ticks in (("Z", 803), ("S", 803), ("Z", 804)):
            with self.subTest(state=state, ticks=ticks), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                for row in rows.values():
                    row["uid"] = os.getuid()
                proc = Path(temp) / "proc"
                child = self.proc_process(proc, pid=103, ticks=ticks, state=state, parent=100)
                (child / "cmdline").write_text("" if state == "Z" else "llama-server\0")
                (child / "cgroup").write_text("0::" + (owner.binding["ControlGroup"] if state == "Z" else "/outside") + "\n")
                read = self.journey["bounded_text"]
                with self.observations(owner, rows), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe_once()
                    retained = owner.known[103]
                    fd = owner.fds[103]
                    rows.pop(103)
                    observe = self.globals["bounded_text"]
                    stat_reads = []

                    def observation(path, limit):
                        path = Path(path)
                        if path.parent == Path("/proc/103"):
                            if path.name == "stat":
                                stat_reads.append(path)
                                # A later read sees a reused PID. State and birth
                                # must come from the same bounded stat sample.
                                if len(stat_reads) > 1:
                                    self.proc_process(proc, pid=103, ticks=804, state="Z", parent=100)
                            return read(child / path.name, limit)
                        return observe(path, limit)

                    self.globals["bounded_text"] = observation
                    if state != "Z" or ticks != 803:
                        with self.assertRaisesRegex(RuntimeError, "live child left its unit census"):
                            owner.observe_once()
                        self.assertIsNotNone(owner.census_gap)
                        continue
                    self.assertNotIn(103, owner.observe_once())
                    self.assertIsNone(owner.census_gap)
                    self.assertEqual(len(stat_reads), 1)
                    self.assertIs(owner.known[103], retained)
                    self.assertEqual(owner.fds[103], fd)

                    # The census exception does not waive whole-unit exit.
                    self.globals["bounded_text"] = lambda path, limit: (
                        read(child / Path(path).name, limit) if Path(path).parent == Path("/proc/103")
                        else observe(path, limit))
                    rows.clear()
                    rows[99] = owner.known[99]
                    owner.metric_fds = {name: index + 2000 for index, name in enumerate(values)}
                    self.journey["private_json"](owner.control / "runtime-stopped.json", {"reaped": True})
                    self.globals["pidfd_exited"] = lambda descriptor, timeout=0: descriptor not in (1099, fd)
                    with mock.patch.object(os, "close"):
                        receipt = owner.finish()
                    self.assertEqual(receipt["status"], "failed")
                    self.assertEqual(receipt["failure_phase"], "native_cleanup")
                    self.assertIsNone(owner.census_gap)
                    owner.command.assert_called_once_with("systemctl", "stop", owner.unit)

    def test_finite_census_waits_for_a_dying_child_before_calling_it_a_gap(self):
        # CI 24 Nov: llama-server had left cgroup.procs while /proc still
        # showed state R. Only an exit inside the bounded pidfd wait excuses
        # it; a child whose pidfd stays quiet is still a census gap.
        for exits in (True, False):
            with self.subTest(exits=exits), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                for row in rows.values():
                    row["uid"] = os.getuid()
                proc = Path(temp) / "proc"
                child = self.proc_process(proc, pid=103, ticks=803, state="R", parent=100)
                (child / "cmdline").write_text("")
                (child / "cgroup").write_text("0::" + owner.binding["ControlGroup"] + "\n")
                read = self.journey["bounded_text"]
                with self.observations(owner, rows), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe_once()
                    fd = owner.fds[103]
                    rows.pop(103)
                    observe = self.globals["bounded_text"]
                    self.globals["bounded_text"] = lambda path, limit: (
                        read(child / Path(path).name, limit) if Path(path).parent == Path("/proc/103")
                        else observe(path, limit))
                    waits = []

                    def exited(descriptor, timeout=0):
                        if descriptor == fd and timeout:
                            waits.append(timeout)
                            return exits
                        return False

                    self.globals["pidfd_exited"] = exited
                    if exits:
                        self.assertNotIn(103, owner.observe_once())
                        self.assertIsNone(owner.census_gap)
                    else:
                        with self.assertRaisesRegex(RuntimeError, "live child left its unit census"):
                            owner.observe_once()
                        self.assertIsNotNone(owner.census_gap)
                    self.assertEqual(waits, [250])

    def test_finite_census_accepts_same_birth_exec_and_never_rebinds_an_exited_pidfd(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, _ = self.finite_owner(Path(temp))
            rows = self.process_rows(owner)
            engine = dict(rows[103])
            rows[103].update({key: rows[100][key] for key in ("executable", "device", "inode")})
            with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                    mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True) as opened:
                owner.observe_once()
                rows[103] = engine
                self.assertEqual(owner.engines(owner.observe_once()), [103])
                self.assertEqual(opened.call_count, len(rows))
                self.globals["pidfd_exited"] = lambda fd, timeout=0: fd == owner.fds[103]
                self.assertNotIn(103, owner.observe_once())
                self.assertEqual(opened.call_count, len(rows))

    def test_finite_census_waits_out_exit_race_and_still_refuses_a_quiet_pidfd(self):
        # The file link can go before the first look at a new child, or between that and the second one.
        for readable, look, gone in itertools.product((True, False), (1, 2), (FileNotFoundError, ProcessLookupError)):
            with self.subTest(readable=readable, look=look, gone=gone), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                row, reads, looks = self.process_rows(owner)[100], [], []
                outer = self.globals["bounded_text"]
                child = owner.binding["ControlGroup"]

                def census(path, *rest):
                    # The cgroup still lists the new pid after its exe vanished.
                    return ("100" if Path(path).name == "cgroup.procs" else
                            "0::" + (child if path.parent.name == "100" else "/outside"))

                def exited(fd, timeout=0):
                    # Its pidfd stays quiet until the bounded whole-group wait.
                    reads.append((fd, timeout))
                    return readable and timeout == 250

                def identity(pid, **_):
                    if pid == 100:
                        looks.append(pid)
                        if len(looks) == look:
                            raise gone("fixture child exited")
                    return dict(row)

                with mock.patch.dict(self.globals, {"bounded_text": census, "pidfd_exited": exited,
                                                    "linux_process_identity": identity}), \
                        mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", return_value=1100, create=True), \
                        mock.patch.object(os, "close") as closed:
                    if readable:
                        self.assertEqual(owner.observe_once(require_runtime=False), {})
                    else:
                        with self.assertRaisesRegex(RuntimeError, "live child identity is unavailable"):
                            owner.observe_once(require_runtime=False)
                self.assertEqual(reads, [(1100, 0)] * (look - 1) + [(1100, 250)])
                closed.assert_called_once_with(1100)
                self.assertEqual((owner.known, owner.fds), ({}, {}))

    def test_finite_census_gap_names_child_without_changing_failure(self):
        for observation in ("present", "gone", "reused", "denied"):
            with self.subTest(observation=observation), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe_once()
                    rows.pop(103)
                    reader = self.globals["bounded_text"]
                    def read(path, limit):
                        if Path(path).parent.name != "103":
                            return reader(path, limit)
                        if observation in ("gone", "denied"):
                            raise (FileNotFoundError if observation == "gone" else PermissionError)("private detail")
                        if Path(path).name == "stat":
                            fields = ["Z" if observation == "reused" else "S", "100", "103"] + ["0"] * 17
                            fields[19] = "999" if observation == "reused" else "803"
                            return "103 (private name) " + " ".join(fields)
                        if Path(path).name == "cmdline":
                            return "/private/operator/llama-server\0--token\0bare-secret\0init\0"
                        self.fail("unexpected diagnostic read")
                    self.globals["bounded_text"] = read
                    with self.assertRaisesRegex(RuntimeError, "live child left its unit census"):
                        owner.observe_once()
                    detail = owner.census_gap
                    self.assertEqual(detail["retained"]["pid"], 103)
                    self.assertEqual(detail["retained"]["ppid"], 100)
                    self.assertEqual(detail["retained"]["start_ticks"], 803)
                    self.assertEqual(detail["retained"]["role"], "llama_server")
                    self.assertEqual(detail["retained"]["cgroup"], owner.binding["ControlGroup"])
                    self.assertFalse(detail["pidfd_exited"])
                    self.assertEqual(detail["expected_cgroup"], owner.binding["ControlGroup"])
                    if observation in ("present", "reused"):
                        self.assertEqual(detail["observed"]["ppid"], 100)
                        self.assertEqual(detail["observed"]["state"], "Z" if observation == "reused" else "S")
                        self.assertEqual(detail["same_start_ticks"], observation == "present")
                        self.assertEqual(detail["observed"]["cmdline"],
                                         ["llama-server", "<redacted>", "<redacted>", "init"])
                    else:
                        self.assertEqual(detail["observed"]["stat_error"],
                                         "FileNotFoundError" if observation == "gone" else "PermissionError")
                    encoded = json.dumps(detail)
                    for secret in ("bare-secret", "--token", "/private/operator", "private name", "private detail"):
                        self.assertNotIn(secret, encoded)
                    private = owner.control / "census-gap.private.log"
                    self.assertEqual(private.stat().st_mode & 0o777, 0o600)
                    self.assertEqual(json.loads(private.read_text())["same_start_ticks"],
                                     detail["same_start_ticks"])
                    with mock.patch.dict(self.globals, {"private_json": mock.Mock()}) as globals_:
                        owner.record_census_gap(103, 1103)
                        globals_["private_json"].assert_not_called()
                    self.assertIs(owner.census_gap, detail)
                    owner.launch_requested = False
                    with mock.patch.object(os, "close"):
                        self.assertEqual(owner.finish()["census_gap"], detail)

    def test_finite_census_diagnostics_keep_exit_and_capture_errors_separate(self):
        for fault in ("exited", "pidfd", "private_write"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe_once()
                    rows.pop(103)
                    # The census check polls once, then waits once (250 ms) for an exit
                    # before it records a gap; the gap diagnostics poll last.
                    polls = iter((False, False, True))
                    def exited(fd, timeout=0):
                        if fd != 1103:
                            return False
                        value = next(polls)
                        if value and fault == "pidfd":
                            raise RuntimeError("private pidfd detail")
                        return value
                    self.globals["pidfd_exited"] = exited
                    self.globals["cgroup_membership"] = lambda pid: ("/foreign/operator/session.key" if pid == 103 else
                        "/outside" if pid in owner.outside else owner.binding["ControlGroup"])
                    # Force bounded stat/argv reads to fail; cgroup still reports
                    # the foreign path independently of those observations.
                    reader = self.globals["bounded_text"]
                    self.globals["bounded_text"] = lambda path, limit: (
                        "" if Path(path).parent.name == "103" else reader(path, limit))
                    writer = self.globals["private_json"]
                    if fault == "private_write":
                        self.globals["private_json"] = mock.Mock(side_effect=PermissionError("private write detail"))
                    with self.assertRaisesRegex(RuntimeError, "live child left its unit census"):
                        owner.observe_once()
                    detail = owner.census_gap
                    self.assertNotIn("operator", json.dumps(detail))
                    self.assertNotIn("private", json.dumps(detail).replace("private_capture", ""))
                    self.assertEqual(detail["observed"]["cgroup"], "/<name>/<name>/<name>")
                    self.assertEqual(len(detail["observed"]["cgroup_sha256"]), 64)
                    self.assertEqual(detail["observed"]["cmdline"], [])
                    self.assertEqual(detail.get("pidfd_error"), "RuntimeError" if fault == "pidfd" else None)
                    self.assertEqual(detail.get("pidfd_exited"), None if fault == "pidfd" else True)
                    self.assertEqual(detail["private_capture"], "PermissionError" if fault == "private_write" else "saved")
                    self.globals["private_json"] = writer

    def test_finite_census_gap_keeps_unit_names_in_public_receipt(self):
        paths = {
            "/init.scope": "/init.scope",
            "/user.slice/user-1001.slice/user@1001.service/init.scope":
                "/user.slice/user-1001.slice/user@1001.service/init.scope",
            "/system.slice/cron.service": "/system.slice/cron.service",
            "/private-operator/system.slice/cron.service": "/<name>/system.slice/cron.service",
            "/a.mount/a.socket/" + "b" * 64 + ".scope/" + "c" * 65 + ".service":
                "/a.mount/a.socket/" + "b" * 64 + ".scope/<name>",
            "/bad!.service/cron.service.extra": "/<name>/<name>",
        }
        for path, public in paths.items():
            with self.subTest(path=path), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe_once()
                    rows.pop(103)
                    membership = self.globals["cgroup_membership"]
                    self.globals["cgroup_membership"] = lambda pid: path if pid in (100, 103) else membership(pid)
                    owner.record_census_gap(103, 1103)
                    # Use the same JSON serialization as the uploaded receipt.
                    detail = json.loads(json.dumps(owner.census_gap))
                    for sample in ("observed", "parent"):
                        self.assertEqual(detail[sample]["cgroup"], public)
                        self.assertEqual(detail[sample]["cgroup_sha256"], hashlib.sha256(path.encode()).hexdigest())
                    self.assertNotIn("private-operator", json.dumps(detail))

    def test_finite_census_gap_rereads_unit_and_parent_despite_missing_retained_keys(self):
        for fault in ("none", "known", "sample", "parent_exited", "parent_gone", "parent_denied", "unit_gone"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                with self.observations(owner, rows), mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe_once()
                    rows.pop(103)
                    if fault == "known":
                        del owner.known[103]
                    elif fault == "sample":
                        del owner.known[103]["census_sample"]
                    reader = self.globals["bounded_text"]
                    reads = []
                    def read(path, limit):
                        if Path(path).name == "cgroup.procs":
                            reads.append(path)
                            if fault == "unit_gone" and len(reads) == 2:
                                raise FileNotFoundError("private unit detail")
                            return "99 100 101 102" if len(reads) == 1 else "99 100 101 102 103"
                        if Path(path) == Path("/proc/103/stat"):
                            fields = ["S", "100", "103"] + ["0"] * 17
                            fields[19] = "803"
                            return "103 (private child) " + " ".join(fields)
                        return reader(path, limit)
                    def membership(pid):
                        if pid == 100 and len(reads) == 2 and fault in ("parent_gone", "parent_denied"):
                            raise (FileNotFoundError if fault == "parent_gone" else PermissionError)("private parent")
                        return "/outside" if pid == 900 else owner.binding["ControlGroup"]
                    def exited(fd, timeout=0):
                        if len(reads) != 2:
                            return False
                        if fd == 1100 and fault in ("parent_gone", "parent_denied"):
                            raise (ProcessLookupError if fault == "parent_gone" else PermissionError)("private parent")
                        return fd == 1100 and fault == "parent_exited"
                    self.globals.update(bounded_text=read, cgroup_membership=membership, pidfd_exited=exited)
                    with self.assertRaisesRegex(RuntimeError, "live child left its unit census"):
                        owner.observe_once()
                    detail = owner.census_gap
                    self.assertEqual(len(reads), 2)
                    self.assertEqual(detail["parent"]["pid"], 100)
                    if fault in ("parent_gone", "parent_denied"):
                        self.assertIn("pidfd_error", detail["parent"])
                        self.assertIn("cgroup_error", detail["parent"])
                    else:
                        self.assertEqual(detail["parent"]["pidfd_exited"], fault == "parent_exited")
                        self.assertEqual(detail["parent"]["cgroup"], owner.binding["ControlGroup"])
                    if fault == "unit_gone":
                        self.assertEqual(detail["expected_cgroup_procs_error"], "FileNotFoundError")
                    else:
                        self.assertEqual(detail["expected_cgroup_procs"], [99, 100, 101, 102, 103])
                    self.assertNotIn("private parent", json.dumps(detail))

    def test_finite_pidfd_binding_closes_on_identity_race_or_unreadable_child(self):
        for fault in ("reused", "disappeared", "denied"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                row = self.process_rows(owner)[100]
                second = (dict(row, start_ticks=row["start_ticks"] + 1) if fault == "reused" else
                          FileNotFoundError("fixture child exited") if fault == "disappeared" else
                          PermissionError("fixture identity unavailable"))
                with self.observations(owner, {100: row}), \
                        mock.patch.dict(self.globals, {"linux_process_identity": mock.Mock(side_effect=[row, second])}), \
                        mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "pidfd_open", return_value=1100, create=True), \
                        mock.patch.object(os, "close") as closed:
                    with self.assertRaises((RuntimeError, OSError)):
                        owner.observe_once()
                closed.assert_called_once_with(1100)
                self.assertEqual(owner.fds, {})
                self.assertEqual(owner.known, {})

    def test_finite_helper_rejects_changed_owner_or_runtime_and_closes_failed_launch_pidfd(self):
        for fault in ("owner", "runtime", "launch"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                runtime = root / "elastos"
                runtime.write_bytes(b"exact installed Runtime fixture")
                identity = {"pid": 900, "uid": 1001, "start_ticks": 71, "executable": "/fixture/python",
                            "device": 1, "inode": 2}
                payload = {"owner": identity, "runtime": str(runtime), "runtime_sha256": self.journey["digest"](runtime),
                           "environment": {}, "address": "127.0.0.1:1", "log": str(root / "private.log")}
                if fault == "runtime":
                    payload["runtime_sha256"] = "f" * 64
                self.journey["private_json"](root / "launch.json", payload)
                observed = dict(identity, start_ticks=72) if fault == "owner" else identity
                with mock.patch.dict(self.globals, {"linux_process_identity": lambda *_: observed,
                                                    "pidfd_exited": lambda _, timeout=0: False}), \
                        mock.patch.object(os, "pidfd_open", return_value=77, create=True) as opened, \
                        mock.patch.object(os, "close") as closed, \
                        mock.patch.object(signal, "signal"), \
                        mock.patch.object(subprocess, "Popen", side_effect=RuntimeError("fixture launch failed")) as launch:
                    with self.assertRaises(RuntimeError):
                        self.journey["runtime_unit_helper"](root)
                if fault == "owner":
                    opened.assert_not_called()
                    closed.assert_not_called()
                else:
                    opened.assert_called_once_with(900, 0)
                    closed.assert_called_once_with(77)
                self.assertEqual(launch.call_count, int(fault == "launch"))
                self.assertFalse((root / "runtime.json").exists())
                self.assertFalse((root / "runtime-stopped.json").exists())

    def test_finite_owner_refuses_existing_control_root_and_invalid_budget_before_launch(self):
        for fault in ("directory", "symlink", "root_uid", "budget"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                home, data, _, _ = InstalledJourneyTests().fixture(Path(temp), "linux")
                control = home / "finite-control"
                if fault == "directory":
                    control.mkdir(mode=0o700)
                    (control / "retained").write_text("owned earlier evidence")
                elif fault == "symlink":
                    control.symlink_to(home / "missing")
                with mock.patch.dict(self.globals, {"finite_memory_preflight": lambda *_: "/outside"}), \
                        mock.patch.object(os, "getuid", return_value=0 if fault == "root_uid" else 1001), \
                        mock.patch.object(subprocess, "run") as command:
                    with self.assertRaises((RuntimeError, FileExistsError)):
                        self.journey["FiniteRuntime"](home, data, "127.0.0.1:1", {}, 2 if fault == "budget" else 4,
                                                      platform="linux")
                command.assert_not_called()
                if fault == "directory":
                    self.assertEqual((control / "retained").read_text(), "owned earlier evidence")
                elif fault == "symlink":
                    self.assertTrue(control.is_symlink())
                else:
                    self.assertFalse(control.exists())

    def test_finite_helper_reaps_its_actual_child_on_owner_exit_and_escalates_wait_timeout(self):
        for wait_timeout in (False, True):
            with self.subTest(wait_timeout=wait_timeout), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                runtime = owner.data / "bin/elastos"
                identity = {"pid": 900, "uid": 1001, "start_ticks": 71, "executable": "/fixture/python",
                            "device": 1, "inode": 2}
                runtime_identity = self.process_rows(owner)[100]
                environment = {"HOME": str(owner.home)}
                self.journey["private_json"](owner.control / "launch.json", {
                    "owner": identity, "runtime": str(runtime), "runtime_sha256": self.journey["digest"](runtime),
                    "environment": environment, "address": "127.0.0.1:1", "log": str(owner.home / "private.log")})
                child = mock.Mock(pid=100)
                child.poll.return_value = None
                child.wait.side_effect = [subprocess.TimeoutExpired("fixture Runtime", 15), 0] if wait_timeout else [0]
                with mock.patch.dict(self.globals, {
                        "linux_process_identity": mock.Mock(side_effect=[identity, identity, runtime_identity]),
                        "pidfd_exited": mock.Mock(side_effect=[False, True, True])}), \
                        mock.patch.object(os, "pidfd_open", return_value=77, create=True) as opened, \
                        mock.patch.object(os, "close") as closed, mock.patch.object(signal, "signal"), \
                        mock.patch.object(subprocess, "Popen", return_value=child) as launch:
                    self.journey["runtime_unit_helper"](owner.control)
                opened.assert_called_once_with(900, 0)
                closed.assert_called_once_with(77)
                self.assertEqual(launch.call_args.args[0], [str(runtime), "gateway", "--addr", "127.0.0.1:1"])
                self.assertEqual(launch.call_args.kwargs["env"], environment)
                self.assertTrue(launch.call_args.kwargs["start_new_session"])
                child.terminate.assert_called_once()
                self.assertEqual(child.kill.call_count, int(wait_timeout))
                self.assertEqual(child.wait.call_args_list, [mock.call(timeout=15)] + ([mock.call(timeout=5)] if wait_timeout else []))
                self.assertEqual(self.journey["private_json"](owner.control / "runtime.json"), runtime_identity)
                self.assertEqual(self.journey["private_json"](owner.control / "runtime-stopped.json"), {"reaped": True})

    def test_finite_engine_crash_uses_only_the_selected_pidfd_and_checks_group_exit(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, _ = self.finite_owner(Path(temp))
            rows = self.process_rows(owner)
            rows[104] = dict(rows[102], pid=104, start_ticks=804, parent=103, group=103)
            owner.known = rows
            owner.fds = {pid: pid + 1000 for pid in rows}
            owner.observe_once = mock.Mock(return_value=rows)
            with mock.patch.dict(self.globals, {"pidfd_exited": lambda _, timeout=0: False}), \
                    mock.patch.object(signal, "pidfd_send_signal", create=True) as kill, \
                    mock.patch.object(os, "kill") as numeric_kill:
                owner.action({"id": 1, "action": "engine_running"})
                owner.action({"id": 2, "action": "crash_engine"})
                kill.assert_called_once_with(owner.fds[103], signal.SIGKILL)
                numeric_kill.assert_not_called()
                # A vanished executable/leader is not proof that its whole group exited.
                owner.observe_once.return_value = {pid: row for pid, row in rows.items() if pid != 103}
                clock = mock.Mock()
                clock.monotonic.side_effect = [0, 0, 0, 20]
                with mock.patch.dict(self.globals, {"time": clock}), \
                        self.assertRaisesRegex(RuntimeError, "group exit is unconfirmed"):
                    owner.action({"id": 3, "action": "engine_stopped"})
                self.assertEqual(owner.last_action, 2)
            with mock.patch.dict(self.globals, {"pidfd_exited": lambda _, timeout=0: True}):
                owner.action({"id": 3, "action": "engine_stopped"})
            self.assertEqual([row["action"] for row in owner.actions], ["engine_running", "crash_engine", "engine_stopped"])

    def test_finite_engine_group_exit_waits_for_every_retained_pidfd(self):
        for action in ("engine_stopped", "idle_stopped"):
            with self.subTest(action=action), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                rows[102]["group"] = rows[103]["group"]
                owner.known, owner.fds = rows, {pid: pid + 1000 for pid in rows}
                owner.observe_once = mock.Mock(return_value=rows)
                owner.action({"id": 1, "action": "engine_running"})
                self.assertEqual(owner.engine_members, {102, 103})
                now, samples = [0], []
                clock = mock.Mock()
                clock.monotonic.side_effect = lambda: now[0]

                def observe():
                    samples.append(len(samples) + 1)
                    if action == "idle_stopped":
                        now[0] = max(now[0], 51)
                    return {pid: row for pid, row in rows.items() if pid != 103}

                def wait(seconds):
                    self.assertEqual(owner.last_action, 1)
                    self.assertEqual(len(owner.actions), 1)
                    self.assertEqual(self.journey["private_json"](owner.control / "response.json")["id"], 1)
                    now[0] += seconds

                owner.observe_once.side_effect = observe
                owner.stop.wait.side_effect = wait
                with mock.patch.dict(self.globals, {"time": clock,
                        "pidfd_exited": lambda fd, timeout=0: fd != owner.fds[102] or len(samples) >= 2}):
                    owner.action({"id": 2, "action": action})
                self.assertEqual(samples, [1, 2])
                owner.stop.wait.assert_called_once_with(.1)
                self.assertEqual(owner.engine_members, {102, 103})
                self.assertEqual(owner.last_action, 2)
                self.assertEqual(owner.actions[-1]["action"], action)
                self.assertEqual(self.journey["private_json"](owner.control / "response.json")["status"], "passed")

    def test_finite_idle_checks_engine_exit_before_waiting_for_its_group(self):
        for engine_exited_early in (True, False):
            with self.subTest(engine_exited_early=engine_exited_early), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                rows[102]["group"] = rows[103]["group"]
                owner.known, owner.fds = rows, {pid: pid + 1000 for pid in rows}
                owner.observe_once = mock.Mock(return_value=rows)
                owner.action({"id": 1, "action": "engine_running"})
                now, samples, clock = [0], [], mock.Mock()
                clock.monotonic.side_effect = lambda: now[0]

                def observe():
                    samples.append(len(samples) + 1)
                    now[0] = 49 if len(samples) == 1 else 51
                    # The engine can be absent from the census while its
                    # retained pidfd or another group member is still live.
                    return {pid: row for pid, row in rows.items() if pid != 103}

                def exited(fd, timeout=0):
                    if len(samples) >= 2:
                        return True
                    return engine_exited_early and fd == owner.fds[103]

                owner.observe_once.side_effect = observe
                with mock.patch.dict(self.globals, {"time": clock, "pidfd_exited": exited}):
                    if engine_exited_early:
                        with self.assertRaisesRegex(RuntimeError, "idle engine closed early"):
                            owner.action({"id": 2, "action": "idle_stopped"})
                        owner.stop.wait.assert_not_called()
                        self.assertEqual(owner.last_action, 1)
                    else:
                        owner.action({"id": 2, "action": "idle_stopped"})
                        owner.stop.wait.assert_called_once_with(.1)
                        self.assertEqual(samples, [1, 2])
                        self.assertEqual(owner.last_action, 2)

    def test_finite_engine_group_exit_uses_the_original_deadline(self):
        for action, limit in (("engine_stopped", 20), ("idle_stopped", 95)):
            with self.subTest(action=action), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                owner.engine, owner.engine_members, owner.fds = 103, {102, 103}, {102: 1102, 103: 1103}
                owner.observe_once = mock.Mock(return_value={})
                owner.engines = mock.Mock(return_value=[])
                now, clock = [0], mock.Mock()
                clock.monotonic.side_effect = lambda: now[0]
                owner.stop.wait.side_effect = lambda _: now.__setitem__(0, limit)
                with mock.patch.dict(self.globals, {"time": clock, "pidfd_exited": lambda _, timeout=0: False}), \
                        self.assertRaisesRegex(RuntimeError, "group exit is unconfirmed"):
                    owner.action({"id": 1, "action": action})
                owner.stop.wait.assert_called_once_with(.1)
                self.assertEqual(now[0], limit)
                self.assertEqual(owner.last_action, 0)
                self.assertEqual(owner.actions, [])
                self.assertFalse((owner.control / "response.json").exists())

    def test_finite_engine_group_wait_preserves_census_failure_and_interruption(self):
        for fault in ("census", "interrupted"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                owner.engine, owner.engine_members, owner.fds = 103, {103}, {103: 1103}
                owner.engines = mock.Mock(return_value=[])
                owner.observe_once = mock.Mock(side_effect=[{}, RuntimeError("finite journey child escaped its finite unit")])
                clock = mock.Mock()
                clock.monotonic.return_value = 0
                if fault == "interrupted":
                    owner.stop.wait.side_effect = lambda _: setattr(owner.stop.is_set, "return_value", True)
                expected = "child escaped" if fault == "census" else "stage interrupted"
                with mock.patch.dict(self.globals, {"time": clock, "pidfd_exited": lambda _, timeout=0: False}), \
                        self.assertRaisesRegex(RuntimeError, expected):
                    owner.action({"id": 1, "action": "engine_stopped"})
                owner.stop.wait.assert_called_once_with(.1)
                self.assertEqual(owner.observe_once.call_count, 2 if fault == "census" else 1)
                self.assertEqual(owner.actions, [])
                self.assertFalse((owner.control / "response.json").exists())

    def test_finite_engine_group_wait_preserves_missing_engine_and_early_idle_errors(self):
        for fault in ("missing", "empty_members", "missing_handle", "early_idle", "pidfd_error"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                owner.engine = None if fault == "missing" else 103
                owner.engine_members, owner.fds = {103}, {103: 1103}
                if fault == "empty_members":
                    owner.engine_members.clear()
                elif fault == "missing_handle":
                    owner.fds.clear()
                owner.observe_once = mock.Mock(return_value={})
                owner.engines = mock.Mock(return_value=[])
                clock = mock.Mock()
                clock.monotonic.return_value = 0
                exited = mock.Mock(return_value=True)
                if fault == "pidfd_error":
                    exited.side_effect = RuntimeError("finite journey process exit is unavailable")
                expected = ("closed early" if fault == "early_idle" else
                            "process exit is unavailable" if fault == "pidfd_error" else "group exit is unconfirmed")
                with mock.patch.dict(self.globals, {"time": clock, "pidfd_exited": exited}), \
                        self.assertRaisesRegex(RuntimeError, expected):
                    owner.action({"id": 1, "action": "idle_stopped"})
                owner.stop.wait.assert_not_called()
                self.assertEqual(owner.actions, [])

    def test_finite_observer_saves_phase_type_and_only_public_messages(self):
        secret = "Bearer PrivateToken1234567890 /private/operator/identity.key\n" + "x" * 600
        safe = "finite journey engine group exit is unconfirmed"
        detail = mock.Mock()
        detail.__str__ = mock.Mock(side_effect=AssertionError("private exception detail was formatted"))
        private_type = type("PrivateTypeToken1234567890", (Exception,), {"__str__": detail.__str__})
        errors = ((RuntimeError(safe), "RuntimeError", safe),
                  (RuntimeError(secret), "RuntimeError", "observer detail redacted"),
                  (OSError(2, secret), "FileNotFoundError", "observer detail redacted"),
                  (ValueError(secret), "ValueError", "observer detail redacted"),
                  (RuntimeError(detail), "RuntimeError", "observer detail redacted"),
                  (private_type(secret), "redacted", "observer detail redacted"))
        for index, (error, expected_type, expected_message) in enumerate(errors):
            with self.subTest(index=index), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                owner.started, owner.launch_requested = 0, False
                owner.observe_once = mock.Mock(side_effect=error)
                clock = mock.Mock()
                clock.monotonic.return_value = 1
                with mock.patch.dict(self.globals, {"time": clock}):
                    owner.observe()
                self.assertEqual(owner.error, "finite_resource_observation_failed")
                self.assertEqual(owner.failure["phase"], "census")
                self.assertEqual(owner.failure["type"], expected_type)
                self.assertEqual(owner.failure["message"], expected_message)
                receipt = owner.finish()
                encoded = json.dumps(receipt) + self.globals["failure_suffix"](owner.failure)
                self.assertEqual(receipt["observer_failure"], owner.failure)
                self.assertEqual(receipt["status"], "failed")
                self.assertLessEqual(len(owner.failure["message"]), 480)
                self.assertNotIn("\n", owner.failure["message"])
                for private in ("PrivateToken", "PrivateTypeToken", "/private/operator", "identity.key", "x" * 50):
                    self.assertNotIn(private, encoded)
                self.assertEqual(self.journey["private_json"](owner.control / "response.json")["status"], "failed")
                self.assertEqual(self.journey["private_json"](owner.control / "stop.json"), {"stop": True})
        detail.__str__.assert_not_called()

    def test_finite_observer_fixed_messages_and_phase_still_pass_redaction(self):
        failure_of = self.journey["finite_observer_failure"]
        # Every fixed message is readable after redact(), so it is saved as written.
        for message in sorted(self.globals["FINITE_OBSERVER_MESSAGES"]):
            with self.subTest(message=message):
                self.assertEqual(failure_of("census", RuntimeError(message))["message"], message)
        # A message or phase added later with a secret value or a path is still redacted.
        added = 'finite journey control said {"token":"tq-41"} at /home/ci-person/x'
        with mock.patch.dict(self.globals, {"FINITE_OBSERVER_MESSAGES": frozenset({added})}), \
                mock.patch.dict(os.environ, {"HOME": "/home/ci-person"}):
            failure = failure_of('stage_{"token":"pq-17"}', RuntimeError(added))
        self.assertEqual(failure["message"], 'finite journey control said {"token":"<redacted>"} at <path>')
        self.assertEqual(failure["phase"], 'stage_{"token":"<redacted>"}')
        self.assertEqual(failure["type"], "RuntimeError")
        for private in ("tq-41", "pq-17", "ci-person"):
            self.assertNotIn(private, json.dumps(failure))

    def test_finite_observer_stage_phase_uses_only_validated_action_text(self):
        for action in ("engine_stopped", "private-action-Token1234567890"):
            with self.subTest(action=action), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                owner.started, owner.launch_requested = 0, False
                owner.observe_once = mock.Mock(return_value={})
                owner.action = mock.Mock(side_effect=RuntimeError("finite journey stage is unsupported"))
                self.journey["private_json"](owner.control / "request.json", {"id": 1, "action": action})
                clock = mock.Mock()
                clock.monotonic.return_value = 1
                with mock.patch.dict(self.globals, {"time": clock}):
                    owner.observe()
                expected = "stage_engine_stopped" if action == "engine_stopped" else "stage_request"
                self.assertEqual(owner.failure["phase"], expected)
                self.assertNotIn("Token123", json.dumps(owner.finish()))

    def test_finite_engine_stage_refuses_wrong_binding_interruption_and_deadline(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, _ = self.finite_owner(Path(temp))
            owner.observe_once = mock.Mock(return_value={})
            owner.engines = mock.Mock(return_value=[])
            for request in ({"id": 2, "action": "engine_running"}, {"id": True, "action": "engine_running"},
                            {"id": 1, "action": "foreign"}, {"id": 1, "action": "engine_running", "pid": 123}):
                with self.subTest(request=request), self.assertRaises(RuntimeError):
                    owner.action(request)
            owner.observe_once.assert_not_called()
            owner.stop.is_set.return_value = True
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                owner.action({"id": 1, "action": "engine_running"})
            owner.stop.is_set.return_value = False
            clock = mock.Mock()
            clock.monotonic.side_effect = [0, 0, 21]
            with mock.patch.dict(self.globals, {"time": clock}), self.assertRaisesRegex(RuntimeError, "deadline"):
                owner.action({"id": 1, "action": "engine_running"})
            self.assertEqual(owner.actions, [])
            self.assertFalse((owner.control / "response.json").exists())

    def test_finite_observer_failure_names_its_phase_type_message_and_runtime_exit(self):
        cases = (("census", RuntimeError("finite journey Runtime left its unit"), True),
                 ("census", RuntimeError("finite journey child escaped its finite unit"), False),
                 ("stage_engine_running", RuntimeError("finite journey engine stage deadline"), False))
        for phase, error, exited in cases:
            with self.subTest(phase=phase, error=str(error)), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                owner.started, owner.fds = time.monotonic(), {100: 1100}
                owner.observe_once = mock.Mock(side_effect=None if phase.startswith("stage") else error)
                owner.action = mock.Mock(side_effect=error)
                if phase.startswith("stage"):
                    self.journey["private_json"](owner.control / "request.json", {"id": 1, "action": "engine_running"})
                self.journey["private_json"](owner.control / "runtime-stopped.json", {"reaped": True})
                with mock.patch.dict(self.globals, {"pidfd_exited": lambda fd, timeout=0: exited and fd == 1100}), \
                        mock.patch.object(os, "close"):
                    owner.observe()
                    expected = {"phase": phase, "type": "RuntimeError", "message": str(error), "runtime_exited": exited}
                    self.assertEqual(owner.failure, expected)
                    self.assertEqual(owner.poll(), self.journey["EXIT_STATUS_UNKNOWN"])
                    # The same cause reaches the CI log line that used to end the job without it.
                    with self.assertRaisesRegex(AssertionError, re.escape(f"did not become healthy ({phase}: RuntimeError: {error})")):
                        self.journey["wait_healthy"](owner, "127.0.0.1:1", "Runtime")
                    receipt = owner.finish()
                self.assertEqual(receipt["status"], "failed")
                self.assertEqual(receipt["observer_failure"], expected)
                self.assertEqual(receipt.get("runtime_exited_before_cleanup"), True if exited else None)

    OOM_NUMBERS = {"limit": 4 * 1024 ** 3, "current": 100, "peak": 200, "anon": 60, "kernel": 15, "shmem": 3, "sock": 2,
                   "file": 25, "max": 7, "oom": 1, "oom_kill": 1}
    OOM_TEXT = ("finite journey lost a program that was ended for memory (first look: oom 1, oom_kill 1; "
                "second look: oom 1, oom_kill 1; ended since the last look: {}): "
                "limit 4294967296, current 100, peak 200, anon 60, kernel 15, shmem 3, sock 2, file 25, max 7, oom 1, oom_kill 1")

    def test_finite_observer_names_a_program_ended_for_memory_before_what_follows_from_it(self):
        # What the same look finds when the kernel ended a program, and what it says when nothing was ended.
        symptoms = {
            "runtime": "finite journey Runtime left its unit",
            "provider": "finite journey live child left its unit census",
            "stage": "finite journey engine stage deadline",
            "limit": "finite journey kernel limits changed",
            "own": f"finite journey Home's own memory exceeded its budget (own {4 * 1024 ** 3 + 20})",
            "none": None,
        }
        gone = {"runtime": ("bin/elastos", 100), "provider": ("bin/model-provider", 101)}
        for (symptom, words), killed in itertools.product(symptoms.items(), (False, True)):
            if words is None and not killed:
                continue
            with self.subTest(symptom=symptom, killed=killed), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                owner.started, polls = time.monotonic(), []

                def fault(_):
                    # The first look is good. The fault comes between two looks.
                    polls.append(1)
                    self.assertEqual(len(polls), 1)
                    if killed:
                        values["memory.events"] = "max 7\noom 1\noom_kill 1"
                    if symptom in gone:
                        rows.pop(gone[symptom][1])
                        ended = symptom == "runtime" or killed
                        self.globals["pidfd_exited"] = lambda fd, timeout=0: ended and fd == gone[symptom][1] + 1000
                    elif symptom == "stage":
                        self.journey["private_json"](owner.control / "request.json", {"id": 1, "action": "engine_running"})
                        owner.action = mock.Mock(side_effect=RuntimeError(words))
                        if killed:  # after the look, before the stage gives up
                            values["memory.events"] = "max 0\noom 0\noom_kill 0"
                            def ends(_):
                                values["memory.events"] = "max 7\noom 1\noom_kill 1"
                                raise RuntimeError(words)
                            owner.action.side_effect = ends
                    elif symptom == "limit":
                        values["memory.max"] = "max"
                    elif symptom == "own":
                        values["memory.stat"] = values["memory.stat"].replace("anon 60", f"anon {owner.budget}")

                owner.stop.wait.side_effect = fault
                for row in rows.values():
                    row["uid"] = os.getuid()
                with self.observations(owner, rows), \
                        mock.patch.object(os, "pidfd_open", side_effect=lambda pid, flags: pid + 1000, create=True):
                    owner.observe()
                    if killed:
                        # The clean-up takes the same look without the observer around it.
                        with self.assertRaisesRegex(self.globals["MemoryRefusal"], "lost a program"):
                            owner.observe_once(require_runtime=False)
                message = owner.failure["message"]
                if killed:
                    expected = self.OOM_TEXT.format(gone.get(symptom, ("none that was seen",))[0])
                    numbers = dict(self.OOM_NUMBERS)
                    if symptom == "limit":
                        expected, numbers["limit"] = expected.replace("4294967296", "unknown"), None
                    if symptom == "own":
                        expected, numbers["anon"] = expected.replace("anon 60", "anon 4294967296"), 4294967296
                    self.assertEqual((message, owner.failure["memory"]), (expected, numbers))
                else:
                    self.assertEqual(message.split(": ")[0], words)
                self.assertEqual(self.globals["failure_suffix"](owner.failure),
                                 f" ({owner.failure['phase']}: RuntimeError: {message})")

    def test_finite_observer_prints_both_counters_of_both_looks_and_names_no_cause(self):
        # oom counts the unit's own limit and oom_kill also the OOM killer of the whole computer, each
        # by itself: no order of the two tells which event ended the program, so the text names none.
        lost, event = "lost a program that was ended for memory", "observed an OOM event"
        for first, second, words in (((1, 1), (1, 1), lost), ((0, 1), (0, 1), lost),
                                     # The other counter, or the kill itself, came between the two looks.
                                     ((0, 1), (1, 1), lost), ((1, 0), (1, 1), lost), ((1, 0), (2, 1), lost),
                                     ((0, 1), None, lost), ((1, 1), None, lost),
                                     ((1, 0), (1, 0), event), ((1, 0), None, event)):
            with self.subTest(first=first, second=second), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                looks = iter(["" if look is None else "oom {}\noom_kill {}".format(*look) for look in (first, second)])
                owner.metric.side_effect = lambda name: next(looks) if name == "memory.events" else values[name]
                with self.assertRaises(self.globals["MemoryRefusal"]) as refused:
                    owner.refuse_oom()
                counters = "first look: oom {}, oom_kill {}; second look: oom {}, oom_kill {}".format(
                    *first, *(second or ("unknown", "unknown")))
                ended = "; ended since the last look: none that was seen" if words is lost else ""
                self.assertEqual(str(refused.exception).split(": limit ")[0], f"finite journey {words} ({counters}{ended})")

    def test_finite_green_line_does_not_call_the_highest_look_a_maximum(self):
        line = self.journey["memory_line"](1, {"own_need_highest_look_bytes": 80, "memory": {"peak": 200, "file": None}})
        self.assertEqual(line, "Memory of the 1 GiB unit: Home's own 80 bytes at the highest look "
                               "(more between two looks is possible), peak 200, file unknown")

    def test_finite_memory_numbers_are_unknown_and_never_zero_when_the_kernel_does_not_answer(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, values = self.finite_owner(Path(temp))
            values["memory.current"] = "x"
            values["memory.stat"] = "anon 60\nkernel"
            owner.metric.side_effect = lambda name: values[name] if name != "memory.peak" else (_ for _ in ()).throw(OSError(19, "gone"))
            self.assertEqual(owner.memory_numbers(), {**dict.fromkeys(self.OOM_NUMBERS), "limit": owner.budget, "anon": 60,
                                                      "max": 0, "oom": 0, "oom_kill": 0})
            # A unit that is gone hides nothing that was found before, and invents no reason.
            owner.metric.side_effect = OSError(19, "gone")
            self.assertEqual(set(owner.memory_numbers().values()), {None})
            first = RuntimeError("finite journey Runtime left its unit")
            self.assertIs(owner.named_first(first), first)
            self.assertIsNone(owner.ended_for_memory())

    def test_finite_journey_reports_a_program_ended_for_memory_that_no_look_has_seen(self):
        for moment in ("start", "health", "browser", "cleanup"):
            with self.subTest(moment=moment), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp) / "observer")
                owner.known = self.process_rows(owner)
                owner.fds = {pid: pid + 1000 for pid in owner.known}
                owner.last_seen = set(owner.known)
                self.journey["private_json"](owner.control / "runtime-stopped.json", {"reaped": True})
                case = InstalledJourneyTests()
                home, data, evidence, _ = case.fixture(Path(temp) / "journey", "linux")
                (home / "journey-runtime.private.log").write_text("")

                def oom():
                    values["memory.events"] = "max 7\noom 1\noom_kill 1"

                def start():
                    (evidence / "home-journey.json").write_text(json.dumps({"results": {}}))
                    if moment in ("start", "health"):
                        oom()
                    if moment == "start":
                        raise FileNotFoundError("the Runtime is gone")
                    return owner

                def show():
                    if moment == "cleanup":
                        oom()
                    return dict(owner.binding)

                owner.start, owner.show = start, show
                if moment == "browser":
                    owner.poll = oom
                elif moment == "cleanup":
                    owner.poll = lambda: None
                with mock.patch.dict(self.globals, {"pidfd_exited": lambda fd, timeout=0: fd == 1100}), \
                        mock.patch.object(os, "close"), self.assertRaises((RuntimeError, AssertionError)) as raised:
                    case.execute(home, data, evidence, memory_gib=1, finite=mock.Mock(return_value=owner),
                                 exited=0 if moment == "cleanup" else 1)
                self.assertIn(self.OOM_TEXT.format("bin/elastos"), str(raised.exception))
                saved = json.loads((evidence / "installed-journeys.json").read_text())["finite_memory"]
                self.assertEqual((saved["status"], saved["memory_refusal"]["memory"]), ("failed", self.OOM_NUMBERS))

    def test_finite_poll_reports_no_status_it_cannot_observe(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, _ = self.finite_owner(Path(temp))
            owner.started, owner.fds = time.monotonic(), {100: 1100}
            with mock.patch.dict(self.globals, {"pidfd_exited": lambda fd, timeout=0: False}), mock.patch.object(os, "close"):
                self.assertIsNone(owner.poll())
                owner.error = "finite_resource_observation_failed"
                self.assertIs(owner.poll(), self.journey["EXIT_STATUS_UNKNOWN"])
                self.assertFalse(isinstance(owner.poll(), int))
                owner.error = None
                self.assertIsNone(owner.poll())
            with mock.patch.dict(self.globals, {"pidfd_exited": lambda fd, timeout=0: fd == 1100}), mock.patch.object(os, "close"):
                self.assertIs(owner.poll(), self.journey["EXIT_STATUS_UNKNOWN"])
                self.assertFalse(isinstance(owner.poll(), int))

    def test_observer_failure_text_is_bounded_and_single_line(self):
        cause = self.journey["observer_failure"]("census", OSError("first line\nsecond " + "x" * 2000))
        self.assertEqual(cause["type"], "OSError")
        self.assertNotIn("\n", cause["message"])
        self.assertTrue(cause["message"].startswith("first line second x"))
        self.assertLessEqual(len(cause["message"]), 483)

    def test_finite_observer_failure_reaches_the_uploaded_installed_journey_receipt(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, _ = self.finite_owner(Path(temp) / "observer")
            owner.started, owner.fds, owner.launch_requested = time.monotonic(), {}, False
            owner.observe_once = mock.Mock(side_effect=RuntimeError("finite journey Runtime left its unit"))
            owner.observe()
            owner.start = mock.Mock(return_value=owner)
            case = InstalledJourneyTests()
            home, data, evidence, _ = case.fixture(Path(temp) / "journey", "linux")
            # The unit helper creates the private log before start() returns.
            (home / "journey-runtime.private.log").write_text("private Runtime log line\n")
            factory = mock.Mock(return_value=owner)
            with self.assertRaisesRegex(AssertionError, re.escape(
                    "installed Runtime did not become healthy (census: RuntimeError: finite journey Runtime left its unit)")) as raised:
                case.execute(home, data, evidence, memory_gib=4, finite=factory)
            factory.assert_called_once()
            self.assertEqual(str(raised.exception),
                             "installed Runtime did not become healthy "
                             "(census: RuntimeError: finite journey Runtime left its unit)"
                             f"; evidence: {evidence / 'installed-journeys.json'}")
            record = json.loads((evidence / "installed-journeys.json").read_text())
            self.assertEqual(record["finite_memory"]["observer_failure"]["message"], "finite journey Runtime left its unit")
            self.assertEqual(record["finite_memory"]["observer_failure"]["phase"], "census")
            self.assertEqual(record["results"]["finite_memory_boundary"], "failed")
            self.assertNotIn("private Runtime log line", (evidence / "installed-journeys.json").read_text())

    def test_observer_failure_redacts_home_paths_and_tokens_before_the_record_is_saved(self):
        hexdigest = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        did = "z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"
        private = ["/home/ci-person", "ci-person", "observer root", "Application Support", "/opt/build-cache",
                   "eyJhbGciOiJFZERTQSJ9.payload-77", "s3cr3t-value", "hunter2pass", hexdigest, did,
                   "QWxhZGRpbjpvcGVuIHNlc2FtZQ9xYz", "q-secret-9"]

        def message(home, data):
            return (f"[Errno 2] No such file or directory: '{data / 'finite-control/request.json'}' "
                    f"after {home}/model-inputs and /home/ci-person/.config/elastos/keys and "
                    f"/opt/build-cache/run-41/llama.bin and file:///home/ci-person/x; "
                    "Authorization: Bearer eyJhbGciOiJFZERTQSJ9.payload-77 token=s3cr3t-value "
                    f"password: hunter2pass digest {hexdigest} holder did:key:{did} "
                    "blob QWxhZGRpbjpvcGVuIHNlc2FtZQ9xYz body {\"token\": \"q-secret-9\"}")

        def assert_redacted(text, failure, finite=False):
            for value in private:
                self.assertNotIn(value, text)
            if finite:
                # The finite observer saves only its fixed harness messages.
                self.assertEqual(failure["message"], "observer detail redacted")
                return
            self.assertIn("No such file or directory: '<path>/request.json'", failure["message"])
            self.assertIn("did:key:<redacted>", failure["message"])
            self.assertIn("Bearer <redacted>", failure["message"])

        with tempfile.TemporaryDirectory() as temp, mock.patch.dict(os.environ, {"HOME": "/home/ci-person"}):
            owner, _ = self.finite_owner(Path(temp) / "observer root")
            owner.data = owner.home / "Library/Application Support/elastos"
            owner.started, owner.fds, owner.launch_requested = time.monotonic(), {}, False
            owner.observe_once = mock.Mock(side_effect=FileNotFoundError(message(owner.home, owner.data)))
            owner.observe()
            owner.start = mock.Mock(return_value=owner)
            case = InstalledJourneyTests()
            home, data, evidence, _ = case.fixture(Path(temp) / "journey", "linux")
            (home / "journey-runtime.private.log").write_text("")
            with self.assertRaisesRegex(AssertionError, "installed Runtime did not become healthy") as raised:
                case.execute(home, data, evidence, memory_gib=4, finite=mock.Mock(return_value=owner))
            saved = (evidence / "installed-journeys.json").read_text()
            failure = json.loads(saved)["finite_memory"]["observer_failure"]
            self.assertEqual((failure["phase"], failure["type"], failure["runtime_exited"]),
                             ("census", "FileNotFoundError", False))
            assert_redacted(saved, failure, finite=True)
            # The CI log line carries the same redacted cause.
            assert_redacted(str(raised.exception), failure, finite=True)

            repair = self.journey["RepairRuntime"].__new__(self.journey["RepairRuntime"])
            repair.home = owner.home
            repair.data = owner.data
            repair.control, repair.record = Path(temp) / "repair-control", {"actions": []}
            repair.control.mkdir(mode=0o700)
            repair.stop = mock.Mock()
            repair.stop.wait.return_value = False
            self.journey["private_json"](repair.control / "request.json", {"id": 1, "action": "engine_running"})
            repair.engine_running = mock.Mock(side_effect=OSError(message(repair.home, repair.data)))
            repair.observe()
            self.assertEqual(repair.record["control_failure"]["phase"], "stage_engine_running")
            assert_redacted(json.dumps(repair.record), repair.record["control_failure"])

    def test_observer_failure_redacts_url_user_info_windows_network_paths_and_paths_with_spaces(self):
        # Each case: the error text, the values that must not survive, and the
        # cause that is saved. No case is under a known root, so only the
        # general rules can catch it.
        cases = (
            ("GET http://ci-user:hunter9@127.0.0.1:8090/api failed", ("ci-user", "hunter9"),
             "GET http://<redacted>@127.0.0.1:8090/api failed"),
            ("proxy https://alice@proxy.corp.example:3128 refused", ("alice",),
             "proxy https://<redacted>@proxy.corp.example:3128 refused"),
            ("fetch ftp://bob:pw-77@files.example/x (timeout)", ("bob", "pw-77"),
             "fetch ftp://<redacted>@files.example/x (timeout)"),
            ("via socks5h://carol:p@ss@10.0.0.1:1080/", ("carol", "p@ss", "ss@"),
             "via socks5h://<redacted>@10.0.0.1:1080/"),
            (r"open \\fileserver\share$\ci person\keys.json: denied", ("fileserver", "share$", "person"),
             "open <path>/keys.json: denied"),
            ("open //fileserver/share/ci person/keys failed", ("fileserver", "share", "person"), "open <path>"),
            (r"\\?\C:\Users\ci person\AppData\x.json missing", ("Users", "person", "AppData"), "<path>"),
            (r"pipe \\.\pipe\elastos-ci-person busy", ("ci-person",), "pipe <path>"),
            (r"C:\Program Files\ElastOS Person\bin\elastos.exe: not found", ("Program", "Person"),
             "<path>: not found"),
            ("C:/Users/ci person/AppData/Local/elastos/data failed", ("Users", "person"), "<path>"),
            ("cannot read /srv/ci person/Shared Keys/vault: Permission denied", ("srv", "person", "Shared", "Keys"),
             "cannot read <path>: Permission denied"),
            ("No such file or directory: '/var/my folder/secret stuff/key.pem'", ("folder", "secret", "stuff"),
             "No such file or directory: '<path>'"),
            ("error at /Volumes/Backup Disk/ci-person (exit 2)", ("Volumes", "Backup", "Disk", "ci-person"),
             "error at <path> (exit 2)"),
        )
        with mock.patch.dict(os.environ, {"HOME": "/home/runner"}):
            for text, private, saved in cases:
                with self.subTest(text=text):
                    failure = self.journey["observer_failure"]("census", OSError(text))
                    for value in private:
                        self.assertNotIn(value, failure["message"])
                    self.assertEqual(failure["message"], saved)
            # The rules keep what carries no person: a plain URL, a quoted
            # command's options and a cause with no path.
            for text in ("GET http://127.0.0.1:8090/api/health returned 503", "Expecting value: line 1 column 1 (char 0)",
                         "3/4 samples and/or a // b"):
                with self.subTest(text=text):
                    self.assertEqual(self.journey["observer_failure"]("census", OSError(text))["message"], text)

    def test_observer_failure_redacts_secret_values_under_quoted_and_escaped_keys(self):
        # Each case: the error text, the secret that must not survive, and the
        # saved cause. The key and the names around it stay readable.
        cases = (
            # One letter differs, so only the exact saved text proves it.
            ('{"token":"x"}', None, '{"token":"<redacted>"}'),
            ('{"api_key": "abc9"}', "abc9", '{"api_key": "<redacted>"}'),
            ("{'password': 'p4ss'}", "p4ss", "{'password': '<redacted>'}"),
            ('cause "secret" :  "s-9 9" in census', "s-9", 'cause "secret" : "<redacted>" in census'),
            (r'body {\"token\":\"xq7\"}', "xq7", r'body {\"token\":\"<redacted>\"}'),
            ('{"access_token":"at1","phase":"stage_engine_running"}', "at1",
             '{"access_token":"<redacted>","phase":"stage_engine_running"}'),
            (r'{"token":"a\"b c","stage":"census"}', "b c", '{"token":"<redacted>","stage":"census"}'),
            (r'{\"token\":\"a1\\\"b2\",\"phase\":\"census\"}', "b2",
             r'{\"token\":\"<redacted>\",\"phase\":\"census\"}'),
            ('"client_secret" = \'c c\' tail', "c c", '"client_secret" = \'<redacted>\' tail'),
            ('token: "no closing quote', "closing", 'token: "<redacted>"'),
            ("token = x9 then", "x9", "token = <redacted> then"),
            ("{token:k5}", "k5", "{token:<redacted>}"),
        )
        with mock.patch.dict(os.environ, {"HOME": "/home/runner"}):
            for text, secret, saved in cases:
                with self.subTest(text=text):
                    failure = self.journey["observer_failure"]("stage_engine_running", OSError(text))
                    self.assertEqual(failure["message"], saved)
                    if secret:
                        self.assertNotIn(secret, failure["message"])

    def test_repair_control_failure_reaches_its_record(self):
        owner = self.journey["RepairRuntime"].__new__(self.journey["RepairRuntime"])
        with tempfile.TemporaryDirectory() as temp:
            owner.control, owner.record = Path(temp), {"actions": []}
            owner.home, owner.data = Path(temp), Path(temp) / "data"
            owner.control.chmod(0o700)
            owner.stop = mock.Mock()
            owner.stop.wait.return_value = False
            self.journey["private_json"](owner.control / "request.json", {"id": 1, "action": "engine_running"})
            owner.engine_running = mock.Mock(side_effect=RuntimeError("repair journey engine deadline"))
            owner.observe()
            saved = self.journey["private_json"](owner.control / "response.json")
        self.assertEqual(owner.error, "installed_model_repair_control_failed")
        self.assertEqual(owner.record["control_failure"], {"phase": "stage_engine_running", "type": "RuntimeError",
                                                           "message": "repair journey engine deadline"})
        self.assertEqual(saved, {"id": 1, "status": "failed", "reason": "no_engine"})
        self.assertNotIn("/", json.dumps(saved))
        self.assertNotIn("pid", json.dumps(saved))

    def test_repair_control_failure_names_engine_changed_wrong_file_and_wrong_owner(self):
        cases = (
            (RuntimeError("repair journey engine changed"), "engine_changed"),
            (RuntimeError("repair journey native artifact binding differs"), "wrong_file"),
            (RuntimeError("repair journey native process ownership differs"), "wrong_owner"),
            (RuntimeError("repair journey engine parent differs"), "wrong_owner"),
            (FileNotFoundError("/proc/103/stat"), "engine_changed"),
            (RuntimeError("repair journey Stop closure deadline"), "engine_open"),
        )
        for error, reason in cases:
            with self.subTest(reason=reason, error=type(error).__name__), tempfile.TemporaryDirectory() as temp:
                owner = self.journey["RepairRuntime"].__new__(self.journey["RepairRuntime"])
                owner.control, owner.record = Path(temp), {"actions": []}
                owner.home, owner.data = Path(temp), Path(temp) / "data"
                owner.control.chmod(0o700)
                owner.stop = mock.Mock()
                owner.stop.wait.return_value = False
                action = "engine_stopped" if reason == "engine_open" else "engine_running"
                self.journey["private_json"](owner.control / "request.json", {"id": 1, "action": action})
                setattr(owner, action, mock.Mock(side_effect=error))
                owner.observe()
                saved = self.journey["private_json"](owner.control / "response.json")
                self.assertEqual(saved, {"id": 1, "status": "failed", "reason": reason})
                text = json.dumps(saved)
                self.assertNotIn("/proc", text)
                self.assertNotIn("103", text)
                self.assertNotIn(str(Path(temp)), text)

    def test_finite_start_requires_actual_runtime_and_every_kernel_limit(self):
        for fault in (None, "launcher_pid", "wrong_parent", "unit_max", "swap", "tasks", "tighter_parent",
                      "missing_max", "missing_current", "malformed_current", "oom"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                rows = self.process_rows(owner)
                runtime = rows[99] if fault == "launcher_pid" else dict(rows[100])
                if fault == "wrong_parent":
                    runtime["parent"] = 900
                self.journey["private_json"](owner.control / "runtime.json", runtime)
                owner.observe_once = mock.Mock(return_value=rows)
                if fault == "unit_max":
                    values["memory.max"] = "max"
                if fault == "swap":
                    values["memory.swap.max"] = "max"
                if fault == "tasks":
                    values["pids.max"] = "max"
                if fault == "oom":
                    looks = iter(("oom 0\noom_kill 1", "oom 1\noom_kill 1"))
                    owner.metric.side_effect = lambda name: next(looks) if name == "memory.events" else values[name]

                def ancestor(path, *_):
                    if Path(path).name == "memory.max":
                        if fault == "missing_max":
                            raise FileNotFoundError(path)
                        if Path(path).parent == owner.group:
                            return str(owner.budget)
                        return str(owner.budget - 1) if fault == "tighter_parent" else "max"
                    if fault == "missing_current":
                        raise FileNotFoundError(path)
                    return "bad" if fault == "malformed_current" else "100"

                with mock.patch.dict(self.globals, {"private_json": lambda _: runtime,
                                                    "linux_process_identity": lambda pid, **_: runtime,
                                                    "bounded_text": ancestor}), \
                        mock.patch.object(os, "getuid", return_value=1001), \
                        mock.patch.object(os, "open", side_effect=range(700, 708)), \
                        mock.patch.object(self.globals["threading"], "Thread") as observer:
                    if fault:
                        with self.assertRaises((RuntimeError, FileNotFoundError)) as refused:
                            owner.start()
                        if fault == "oom":
                            self.assertIn("starts with an OOM event (first look: oom 0, oom_kill 1; second look: oom 1, oom_kill 1): ",
                                          str(refused.exception))
                        observer.assert_not_called()
                        owner.observe_once.assert_not_called()
                    else:
                        self.assertIs(owner.start(), owner)
                        self.assertEqual(owner.pid, 100)
                        owner.observe_once.assert_called_once()
                        observer.return_value.start.assert_called_once()
                self.assertEqual(owner.command.call_args.args[0], "systemd-run")
                self.assertIn("--property=MemoryMax=" + str(owner.budget), owner.command.call_args.args)
                self.assertIn("--property=MemorySwapMax=0", owner.command.call_args.args)
                # Else systemd removes the unit and its counters before a look can name the ended program.
                self.assertIn("--property=OOMPolicy=continue", owner.command.call_args.args)

    def test_finite_cleanup_needs_whole_exit_reap_empty_unit_and_finished_observer(self):
        for fault in (None, "live_sibling", "populated", "oom", "own_need", "unreaped", "observer", "unit_reused", "unit_replaced_late",
                      "partial_start", "stop_failure", "reap_timeout", "helper_release_timeout", "unknown_child"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                owner.known = self.process_rows(owner)
                owner.fds = {pid: pid + 1000 for pid in owner.known}
                owner.metric_fds = {name: index + 2000 for index, name in enumerate(values)}
                owner.group = Path(temp) / "retained-cgroup"
                owner.group.mkdir()
                owner.observe_once = mock.Mock(return_value={99: owner.known[99]})
                if fault == "unknown_child":
                    owner.observe_once.side_effect = RuntimeError("fixture child executable is outside installed artifacts")
                if fault != "reap_timeout":
                    self.journey["private_json"](owner.control / "runtime-stopped.json", {"reaped": fault != "unreaped"})
                if fault == "populated":
                    values["cgroup.events"] = "populated 1"
                if fault == "oom":
                    values["memory.events"] = "oom 0\noom_kill 1"
                if fault is None:
                    # The kernel may count a moment above the limit; the receipt keeps the number.
                    values["memory.peak"] = str(owner.budget + 4096)
                if fault == "own_need":
                    values["memory.stat"] = values["memory.stat"].replace("anon 60", f"anon {owner.budget}")
                if fault == "observer":
                    owner.thread = mock.Mock()
                    owner.thread.is_alive.return_value = True
                if fault == "unit_reused":
                    owner.show.return_value["InvocationID"] = "b" * 32
                if fault == "unit_replaced_late":
                    owner.show.side_effect = [dict(owner.binding), dict(owner.binding), dict(owner.binding, InvocationID="b" * 32)]
                if fault == "partial_start":
                    owner.binding = None
                    owner.baseline_events = None
                    owner.metric_fds.pop("memory.max")
                if fault == "stop_failure":
                    owner.command.side_effect = subprocess.TimeoutExpired("systemctl", 40)
                clock = mock.Mock()
                clock.monotonic.side_effect = [0, 26]
                released = False
                write_control = self.journey["private_json"]

                def control(path, value=None):
                    nonlocal released
                    result = write_control(path, value)
                    if Path(path).name == "release.json" and value == {"release": True} and fault != "helper_release_timeout":
                        released = True
                    return result

                patches = {"private_json": control,
                           "pidfd_exited": lambda fd, timeout=0: (fd != owner.fds[99] or released)
                                           and (fault != "live_sibling" or fd != owner.fds[103])}
                if fault in ("reap_timeout", "helper_release_timeout"):
                    if fault == "helper_release_timeout":
                        clock.monotonic.side_effect = [0, 1, 7]
                    patches["time"] = clock
                descriptors = set(owner.fds.values()) | set(owner.metric_fds.values())
                with mock.patch.dict(self.globals, patches), mock.patch.object(os, "close") as closed, \
                        mock.patch.object(signal, "pidfd_send_signal", create=True) as kill:
                    receipt = owner.finish()
                self.assertEqual(receipt["status"], "failed" if fault else "passed", receipt)
                self.assertEqual({call.args[0] for call in closed.call_args_list}, descriptors)
                kill.assert_not_called()
                if fault == "observer":
                    owner.observe_once.assert_not_called()
                    self.assertEqual(receipt["failure_phase"], "observer_stop")
                if fault in ("unit_reused", "unit_replaced_late"):
                    owner.command.assert_not_called()
                else:
                    owner.command.assert_called_once_with("systemctl", "stop", owner.unit)
                if fault == "own_need":
                    self.assertIn("own memory exceeded its budget", receipt["memory_refusal"]["message"])
                if fault == "oom":
                    self.assertIn("lost a program that was ended for memory (first look: oom 0, oom_kill 1; "
                                  "second look: oom 0, oom_kill 1; ended since", receipt["memory_refusal"]["message"])
                if fault is None:
                    self.assertEqual((receipt["memory_peak_bytes"], receipt["own_need_highest_look_bytes"]), (owner.budget + 4096, 80))
                    self.assertTrue(receipt["whole_process_exit"])
                    self.assertTrue(receipt["runtime_reaped"])
                    self.assertNotEqual(receipt["actual_runtime_pid"], receipt["helper_main_pid"])

    def test_finite_cleanup_reads_kernel_counters_before_helper_exit_prunes_the_unit(self):
        self.check_finite_cleanup_after_runtime_reap(101)

    def test_finite_cleanup_binds_and_signals_reparented_engine(self):
        self.check_finite_cleanup_after_runtime_reap(103)

    def test_finite_cleanup_rejects_engine_with_wrong_digest(self):
        self.check_finite_cleanup_after_runtime_reap(103, wrong_digest=True)

    def check_finite_cleanup_after_runtime_reap(self, native_pid, wrong_digest=False):
        with tempfile.TemporaryDirectory() as temp:
            owner, values = self.finite_owner(Path(temp))
            owner.known = self.process_rows(owner)
            for row in owner.known.values():
                row["uid"] = os.getuid()
            owner.fds = {pid: pid + 1000 for pid in owner.known}
            owner.metric_fds = {name: index + 2000 for index, name in enumerate(values)}
            native = owner.known.pop(native_pid)
            owner.fds.pop(native_pid)
            native["parent"] = 1
            live = {99, native_pid}
            if wrong_digest:
                owner.engine_artifact = self.journey["installed_engine_artifact"](owner.data)
                Path(native["executable"]).write_bytes(b"changed engine")
            self.journey["private_json"](owner.control / "runtime-stopped.json", {"reaped": True})
            captured = []
            write_control = self.journey["private_json"]

            def control(path, value=None):
                result = write_control(path, value)
                if Path(path).name == "release.json" and value == {"release": True}:
                    self.assertIn("memory.peak", captured)
                    self.assertIn("memory.events", captured)
                    self.assertEqual(live, {99})
                    live.remove(99)
                return result

            def metric(name):
                if 99 not in live:
                    raise OSError(19, "fixture cgroup was pruned")
                captured.append(name)
                return "populated 1" if name == "cgroup.events" else values[name]

            def command(*args):
                if args[:2] == ("systemctl", "kill"):
                    live.clear()

            owner.metric.side_effect = metric
            owner.show.side_effect = lambda: dict(owner.binding, ControlGroup=owner.binding["ControlGroup"] if live else "")
            owner.command.side_effect = command
            rows = {99: owner.known[99], native_pid: native}
            with self.observations(owner, rows), mock.patch.dict(self.globals, {
                    "private_json": control,
                    "bounded_text": lambda path, *_: "fixture\0" if Path(path).name == "cmdline" else " ".join(map(str, live)),
                    "pidfd_exited": lambda fd, timeout=0: fd - 1000 not in live,
                    "linux_process_identity": lambda pid, **_: dict(rows[pid])}), \
                    mock.patch.object(os, "close"), \
                    mock.patch.object(os, "pidfd_open", return_value=native_pid + 1000, create=True) as opened, \
                    mock.patch.object(signal, "pidfd_send_signal", side_effect=lambda fd, _: live.discard(fd - 1000), create=True) as kill:
                receipt = owner.finish()
            opened.assert_called_once_with(native_pid, 0)
            owner.command.assert_called_once_with("systemctl", "stop", owner.unit)
            if wrong_digest:
                self.assertEqual(receipt["status"], "failed", receipt)
                self.assertEqual(receipt["failure_phase"], "native_cleanup")
                kill.assert_not_called()
                return
            self.assertEqual(receipt["status"], "passed", receipt)
            self.assertTrue(receipt["cgroup_empty"])
            self.assertTrue(receipt["whole_process_exit"])
            self.assertEqual(live, set())
            self.assertEqual(kill.call_args_list, [mock.call(owner.fds[native_pid], signal.SIGTERM)])

    def test_finite_cleanup_escalates_only_bound_native_pidfds_before_releasing_helper(self):
        for exit_during_signal in (False, True):
            with self.subTest(exit_during_signal=exit_during_signal), tempfile.TemporaryDirectory() as temp:
                owner, values = self.finite_owner(Path(temp))
                owner.known = self.process_rows(owner)
                owner.fds = {pid: pid + 1000 for pid in owner.known}
                owner.metric_fds = {name: index + 2000 for index, name in enumerate(values)}
                self.journey["private_json"](owner.control / "runtime-stopped.json", {"reaped": True})
                live = {99, 101}
                owner.observe_once = mock.Mock(side_effect=lambda **_: {pid: owner.known[pid] for pid in live})
                write_control = self.journey["private_json"]

                def control(path, value=None):
                    result = write_control(path, value)
                    if Path(path).name == "release.json" and value == {"release": True}:
                        self.assertEqual(live, {99})
                        live.remove(99)
                    return result

                def terminate(fd, action):
                    if action == signal.SIGKILL or exit_during_signal:
                        live.remove(fd - 1000)
                    if exit_during_signal:
                        raise ProcessLookupError("fixture native child exited during signal")

                clock = mock.Mock()
                clock.monotonic.side_effect = [0, 1, 2, 3] if exit_during_signal else [0, 1, 17, 18, 19, 20]
                with mock.patch.dict(self.globals, {"private_json": control, "time": clock,
                                                   "pidfd_exited": lambda fd, timeout=0: fd - 1000 not in live}), \
                        mock.patch.object(os, "close"), \
                        mock.patch.object(signal, "pidfd_send_signal", side_effect=terminate, create=True) as kill:
                    receipt = owner.finish()
                self.assertEqual(receipt["status"], "passed", receipt)
                actions = (signal.SIGTERM,) if exit_during_signal else (signal.SIGTERM, signal.SIGKILL)
                self.assertEqual(kill.call_args_list, [mock.call(owner.fds[101], action) for action in actions])
                owner.command.assert_called_once_with("systemctl", "stop", owner.unit)

    def test_finite_helper_holds_reaped_runtime_counters_until_owner_release(self):
        with tempfile.TemporaryDirectory() as temp:
            owner, _ = self.finite_owner(Path(temp))
            runtime = owner.data / "bin/elastos"
            identity = {"pid": 900, "uid": 1001, "start_ticks": 71, "executable": "/fixture/python",
                        "device": 1, "inode": 2}
            self.journey["private_json"](owner.control / "launch.json", {
                "owner": identity, "runtime": str(runtime), "runtime_sha256": self.journey["digest"](runtime),
                "environment": {}, "address": "127.0.0.1:1", "log": str(owner.home / "private.log")})
            self.journey["private_json"](owner.control / "stop.json", {"stop": True})
            child = mock.Mock(pid=100)
            child.poll.return_value = None
            stopping, releasing = mock.Mock(), mock.Mock()
            stopping.is_set.return_value = releasing.is_set.return_value = False

            def release(_):
                child.wait.assert_called_once_with(timeout=15)
                self.assertEqual(self.journey["private_json"](owner.control / "runtime-stopped.json"), {"reaped": True})
                self.journey["private_json"](owner.control / "release.json", {"release": True})

            releasing.wait.side_effect = release
            with mock.patch.dict(self.globals, {"linux_process_identity": lambda pid: identity,
                                               "pidfd_exited": lambda _, timeout=0: False}), \
                    mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                    mock.patch.object(os, "close") as closed, mock.patch.object(signal, "signal"), \
                    mock.patch.object(self.globals["threading"], "Event", side_effect=[stopping, releasing]), \
                    mock.patch.object(subprocess, "Popen", return_value=child):
                self.journey["runtime_unit_helper"](owner.control)
            releasing.wait.assert_called_once_with(.1)
            closed.assert_called_once_with(77)

    def test_finite_helper_bounds_release_wait_and_rejects_invalid_release(self):
        for fault in ("timeout", "invalid", "owner_exit"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temp:
                owner, _ = self.finite_owner(Path(temp))
                runtime = owner.data / "bin/elastos"
                identity = {"pid": 900, "uid": 1001, "start_ticks": 71, "executable": "/fixture/python",
                            "device": 1, "inode": 2}
                self.journey["private_json"](owner.control / "launch.json", {
                    "owner": identity, "runtime": str(runtime), "runtime_sha256": self.journey["digest"](runtime),
                    "environment": {}, "address": "127.0.0.1:1", "log": str(owner.home / "private.log")})
                self.journey["private_json"](owner.control / "stop.json", {"stop": True})
                if fault == "invalid":
                    self.journey["private_json"](owner.control / "release.json", {"release": False})
                child = mock.Mock(pid=100)
                child.poll.return_value = None
                clock = mock.Mock()
                clock.monotonic.side_effect = [0, 1, 2, 63 if fault == "timeout" else 3]
                with mock.patch.dict(self.globals, {"linux_process_identity": lambda pid: identity, "time": clock,
                                                    "pidfd_exited": mock.Mock(side_effect=[False, fault == "owner_exit"])}), \
                        mock.patch.object(os, "pidfd_open", return_value=77, create=True), \
                        mock.patch.object(os, "close") as closed, mock.patch.object(signal, "signal"), \
                        mock.patch.object(subprocess, "Popen", return_value=child):
                    if fault == "invalid":
                        with self.assertRaisesRegex(RuntimeError, "helper release differs"):
                            self.journey["runtime_unit_helper"](owner.control)
                    else:
                        self.journey["runtime_unit_helper"](owner.control)
                child.wait.assert_called_once_with(timeout=15)
                closed.assert_called_once_with(77)
                self.assertEqual(self.journey["private_json"](owner.control / "runtime-stopped.json"), {"reaped": True})

    def finite_receipt(self, gib):
        flags = ("memory_refusal", "finite_home_recovery") if gib == 1 else (
            "model_busy", "model_stop", "model_stop_recovery", "model_idle_release", "model_idle_recovery",
            "model_engine_crash", "model_crash_recovery", "finite_home_recovery")
        actions = [] if gib == 1 else ["engine_running", "engine_stopped", "engine_running", "idle_stopped",
                                      "engine_running", "engine_running", "crash_engine", "engine_stopped", "engine_running"]
        processes = [{"pid": pid, "uid": os.getuid(), "start_ticks": pid + 700, "exe_sha256": "e" * 64, "role": role}
                     for pid, role in ((99, "helper"), (100, "runtime"), (101, "model_provider"))]
        if gib == 4:
            processes.append({"pid": 103, "uid": os.getuid(), "start_ticks": 803,
                              "exe_sha256": "f" * 64, "role": "llama_server"})
        return {"installed_runtime_sha256": "e" * 64, "installed_model_provider_sha256": "e" * 64,
                "installed_engine": {"executable_sha256": "f" * 64}, "results": {name: "passed" for name in flags},
                **({"crash_rounds": 1} if gib == 4 else {}),
                "finite_memory": {"status": "passed", "limit_bytes": gib * 1024 ** 3, "swap_limit_bytes": 0,
                                  "tasks_limit": 512, "memory_peak_bytes": 512 * 1024 ** 2, "own_need_highest_look_bytes": 256 * 1024 ** 2,
                                  "memory_events_before": {"oom": 0, "oom_kill": 0},
                                  "memory_events_after": {"oom": 0, "oom_kill": 0},
                                  "cgroup_empty": True, "whole_process_exit": True, "runtime_reaped": True,
                                  "observer_complete": True, "outside_runtime_unit": True, "browser_closed": True,
                                  "control_group": "/system.slice/elastos-ci-model-fixture.service",
                                  "native_membership_verified": True,
                                  "actual_runtime_pid": 100, "helper_main_pid": 99, "processes": processes,
                                  "actions": [{"action": action, "elapsed_seconds": 60 if action == "idle_stopped" else 1,
                                               "engine_pid": 103, "engine_start_ticks": 803} for action in actions]}}

    def test_finite_receipt_counts_every_turn_of_the_crash_check(self):
        valid = self.journey["finite_receipt_valid"]
        before = ["engine_running", "engine_stopped", "engine_running", "idle_stopped", "engine_running"]
        ended, crash, after = ["engine_running"], ["engine_running", "crash_engine", "engine_stopped"], ["engine_running"]

        def row(actions, rounds):
            receipt = self.finite_receipt(4)
            stage = receipt["finite_memory"]["actions"][0]
            receipt["finite_memory"]["actions"] = [dict(stage, action=action) for action in actions]
            receipt["crash_rounds"] = rounds
            return receipt

        for rounds in ([crash], [ended, crash], [crash, crash], [ended, ended, crash], [ended, crash, crash],
                       [crash, ended, crash], [crash, crash, crash]):
            actions = before + sum(rounds, []) + after
            for said in (1, 2, 3, 4, 0, None, True, "1"):
                with self.subTest(rounds=rounds, said=said):
                    self.assertIs(valid(row(actions, said), 4), said is not True and said == len(rounds))
        for name, middle, said in (
            ("no crash", ended, 1), ("the last turn was not crashed", crash + ended, 2),
            ("the crashed engine was not seen to end", ["engine_running", "crash_engine"], 1),
            ("a crash without a look at the engine", ["crash_engine", "engine_stopped"], 1),
            ("two crashes of one turn", ["engine_running", "crash_engine", "crash_engine", "engine_stopped"], 1),
            ("a fourth turn", ended * 3 + crash, 4), ("a fourth turn that is not counted", ended + crash * 3, 3),
        ):
            with self.subTest(name=name):
                self.assertIs(valid(row(before + middle + after, said), 4), False)
        with self.subTest(name="no engine after the crash"):
            self.assertIs(valid(row(before + crash, 1), 4), False)
        # The observer takes no more stages than the longest order has.
        self.assertLessEqual(len(before + crash * 3 + after), 16)

    def test_finite_receipt_rejects_retired_guard_in_both_budgets(self):
        for gib in (1, 4):
            with self.subTest(gib=gib):
                row = self.finite_receipt(gib)
                processes = row["finite_memory"]["processes"]
                processes.append(dict(processes[-1], pid=102, role="guard", exe_sha256="e" * 64))
                self.assertFalse(self.journey["finite_receipt_valid"](row, gib))

    def test_finite_summary_refuses_missing_false_malformed_or_wrong_process_evidence(self):
        for gib in (1, 4):
            original = self.finite_receipt(gib)
            self.assertTrue(self.journey["finite_receipt_valid"](original, gib))
            for field, value in (("status", "failed"), ("limit_bytes", 0), ("swap_limit_bytes", "max"),
                                 ("tasks_limit", 0), ("memory_peak_bytes", 0), ("memory_peak_bytes", True),
                                 ("memory_peak_bytes", "100"), ("actual_runtime_pid", None),
                                 *(("own_need_highest_look_bytes", value) for value in (None, 0, True, "100", gib * 1024 ** 3 + 1)),
                                 ("helper_main_pid", 100), ("processes", []),
                                 ("control_group", None), ("control_group", True),
                                 ("control_group", "/foreign/elastos-ci-model-fixture.service"),
                                 ("control_group", "/system.slice/elastos-ci-model-fixture .service"),
                                 ("control_group", "/system.slice/elastos-ci-model-../fixture.service"),
                                 ("native_membership_verified", 1), ("native_membership_verified", "true"),
                                 ("browser_closed", 1), ("browser_closed", "true"),
                                 *((key, False) for key in ("cgroup_empty", "whole_process_exit", "runtime_reaped",
                                                           "observer_complete", "outside_runtime_unit", "browser_closed",
                                                           "native_membership_verified"))):
                with self.subTest(gib=gib, field=field, value=value):
                    row = json.loads(json.dumps(original))
                    row["finite_memory"][field] = value
                    self.assertFalse(self.journey["finite_receipt_valid"](row, gib))
            # The kernel's own sum is kept as a number. It is not the measure of what Home needs.
            row = json.loads(json.dumps(original))
            row["finite_memory"].update(memory_peak_bytes=gib * 1024 ** 3 + 4096, own_need_highest_look_bytes=gib * 1024 ** 3)
            self.assertTrue(self.journey["finite_receipt_valid"](row, gib))
            for field in ("control_group", "native_membership_verified", "browser_closed", "own_need_highest_look_bytes"):
                with self.subTest(gib=gib, missing=field):
                    row = json.loads(json.dumps(original))
                    row["finite_memory"].pop(field)
                    self.assertFalse(self.journey["finite_receipt_valid"](row, gib))
            for fault in ("oom", "missing_flag", "wrong_role", "missing_birth", "wrong_runtime_hash", "engine_or_action"):
                with self.subTest(gib=gib, fault=fault):
                    row = json.loads(json.dumps(original))
                    finite = row["finite_memory"]
                    if fault == "oom":
                        finite["memory_events_after"]["oom_kill"] = 1
                    elif fault == "missing_flag":
                        row["results"].pop("finite_home_recovery")
                    elif fault == "wrong_role":
                        finite["processes"][1]["role"] = "helper"
                    elif fault == "missing_birth":
                        finite["processes"][1].pop("start_ticks")
                    elif fault == "wrong_runtime_hash":
                        finite["processes"][1]["exe_sha256"] = "a" * 64
                    elif gib == 1:
                        finite["processes"].append({"pid": 103, "role": "llama_server"})
                    else:
                        finite["actions"].pop()
                    self.assertFalse(self.journey["finite_receipt_valid"](row, gib))


class InstalledModelTimingTests(unittest.TestCase):
    def setUp(self):
        self.timing = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-model-timing.py"))

    def test_public_receipt_refuses_private_text_unknown_stages_and_invalid_times(self):
        with tempfile.TemporaryDirectory() as temp:
            log = Path(temp) / "private.log"
            log.write_text("\n".join([
                "[model-provider] local timing stage=engine_ready elapsed_ms=123",
                "[model-provider] local timing stage=run_timeout elapsed_ms=120000",
                "[model-provider] local timing stage=operator_secret elapsed_ms=1",
                "[model-provider] local timing stage=engine_ready elapsed_ms=1 private=/operator/key",
                "[model-provider] local timing stage=engine_ready elapsed_ms=3600001",
                "[model-provider] local timing stage=engine_ready elapsed_ms=-1",
                "private model text and credentials",
            ]))
            self.assertEqual(self.timing["stage_timings"](log), [
                {"stage": "engine_ready", "elapsed_ms": 123},
                {"stage": "run_timeout", "elapsed_ms": 120000},
            ])

    def timing_fixture(self):
        stages = [{"stage": name, "elapsed_ms": value} for name, value in [
            ("run_started", 2), ("engine_ready", 400), ("generation_started", 500),
            ("first_delta", 600), ("stream_completed", 1000),
            ("generation_completed", 1020), ("terminal_applied", 1030)]]
        acknowledgements = [
            {"kind": "delta", "outcome": "applied", "elapsed_ms": 800, "duration_ms": 50},
            {"kind": "delta", "outcome": "applied", "elapsed_ms": 1020, "duration_ms": 20},
            {"kind": "terminal", "outcome": "applied", "elapsed_ms": 1030, "duration_ms": 10}]
        return stages, acknowledgements

    def test_generation_excludes_only_delta_waits_before_stream_terminal(self):
        result = self.timing["run_metrics"](*self.timing_fixture())
        self.assertEqual(result["status"], "complete")
        self.assertEqual(result["generation_wall_ms"], 500)
        self.assertEqual(result["generation_excluding_acknowledgement_ms"], 450)
        self.assertEqual(result["delta_acknowledgement_count"], 2)
        self.assertEqual(result["delta_acknowledgement_ms"], 70)
        self.assertEqual(result["delta_acknowledgement_max_ms"], 50)
        self.assertEqual(result["terminal_acknowledgement_ms"], 10)
        self.assertEqual(result["acknowledgement_total_ms"], 80)

    def test_incomplete_rejected_duplicate_reversed_and_timeout_timings_are_refused(self):
        for failure in ("missing", "rejected", "duplicate", "reversed", "timeout", "terminal", "overlap"):
            stages, ack = self.timing_fixture()
            if failure == "missing":
                stages.pop()
            elif failure == "rejected":
                ack[0]["outcome"] = "rejected"
            elif failure == "duplicate":
                stages.append(stages[0])
            elif failure == "reversed":
                stages[3]["elapsed_ms"] = 1100
            elif failure == "timeout":
                stages.append({"stage": "run_timeout", "elapsed_ms": 120000})
            elif failure == "terminal":
                ack.pop()
            else:
                ack[-1]["duration_ms"] = 100
            with self.subTest(failure=failure):
                self.assertEqual(self.timing["run_metrics"](stages, ack)["status"], "incomplete")

    def test_ack_receipt_refuses_private_fields_unknown_outcomes_and_invalid_durations(self):
        with tempfile.TemporaryDirectory() as temp:
            log = Path(temp) / "private.log"
            valid = "[model-provider] local acknowledgement kind=delta outcome=applied elapsed_ms=800 duration_ms=50"
            log.write_text("\n".join([valid, valid + " private=/operator/key",
                valid.replace("applied", "private_outcome"), valid.replace("duration_ms=50", "duration_ms=801"),
                valid.replace("elapsed_ms=800", "elapsed_ms=3600001"),
                valid.replace("duration_ms=50", "duration_ms=-1")]))
            self.assertEqual(self.timing["acknowledgement_timings"](log), [
                {"kind": "delta", "outcome": "applied", "elapsed_ms": 800, "duration_ms": 50}])

    def test_acknowledgements_outside_generation_or_in_wrong_order_are_refused(self):
        for failure in ("after_terminal", "before_generation", "overlap", "reversed", "across_stream"):
            stages, ack = self.timing_fixture()
            if failure == "after_terminal":
                ack.insert(2, {"kind": "delta", "outcome": "applied",
                               "elapsed_ms": 300000, "duration_ms": 200000})
            elif failure == "before_generation":
                ack[0].update(elapsed_ms=100, duration_ms=50)
            elif failure == "overlap":
                ack[1].update(elapsed_ms=1010, duration_ms=250)
            elif failure == "reversed":
                ack[0], ack[1] = ack[1], ack[0]
            else:
                ack[1].update(elapsed_ms=1020, duration_ms=30)
            with self.subTest(failure=failure):
                self.assertEqual(self.timing["run_metrics"](stages, ack)["status"], "incomplete")

    def test_spread_requires_three_same_candidate_installed_passes(self):
        row = {"candidate": "c" * 40, "source_tree": "d" * 40,
               "installed_runtime_sha256": "a" * 64, "installed_model_provider_sha256": "b" * 64,
               "results": {"installed_runtime_reply": "passed"},
               "model_timing": {"durations": self.timing["run_metrics"](*self.timing_fixture())}}
        rows = [json.loads(json.dumps(row)) for _ in range(3)]
        rows[1]["model_timing"]["durations"]["engine_ready_ms"] = 300
        rows[2]["model_timing"]["durations"]["engine_ready_ms"] = 450
        spread = self.timing["timing_spread"](rows, 3)
        self.assertEqual(spread["durations_ms"]["engine_ready_ms"],
                         {"values": [400, 300, 450], "min": 300, "max": 450, "spread": 150})
        self.assertEqual(self.timing["timing_spread"](rows[:2], 3)["status"], "incomplete")
        for failure in ("candidate", "reply", "timing"):
            altered = json.loads(json.dumps(rows))
            if failure == "candidate":
                altered[1]["installed_model_provider_sha256"] = "different"
            elif failure == "reply":
                altered[1]["results"]["installed_runtime_reply"] = "failed"
            else:
                altered[1]["model_timing"]["durations"]["status"] = "incomplete"
            with self.subTest(failure=failure):
                self.assertEqual(self.timing["timing_spread"](altered, 3)["status"], "incomplete")

        for field in ("candidate", "source_tree", "installed_runtime_sha256", "installed_model_provider_sha256"):
            for value in (None, "", "not-a-digest"):
                altered = json.loads(json.dumps(rows))
                for record in altered:
                    record[field] = value
                with self.subTest(field=field, value=value):
                    self.assertEqual(self.timing["timing_spread"](altered, 3)["status"], "incomplete")
        for value in (None, -1, "500", True, 3600001):
            altered = json.loads(json.dumps(rows))
            altered[1]["model_timing"]["durations"]["generation_wall_ms"] = value
            with self.subTest(value=value):
                self.assertEqual(self.timing["timing_spread"](altered, 3)["status"], "incomplete")

    def test_summary_requires_three_current_candidate_passes_and_preserves_failure(self):
        shell = (WORKFLOW.parents[2] / "scripts/ci-installed-journeys.sh").read_text()
        source = shell.split('python3 - "$EVIDENCE" "$DATA" <<\'PY\'\n', 1)[1].split('\nPY\n', 1)[0]
        for failure in (None, "missing", "candidate", "reply", "absence", "refusal", "refusal_reason", "engine_process"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                _, data, _, _ = InstalledJourneyTests().fixture(root, "macos")
                runtime = data / "bin/elastos"
                journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
                identities = {"installed_model_provider_sha256": journey["digest"](data / "bin/model-provider"),
                              "source_components_sha256": journey["digest"](data / "components.json")}
                row = {**identities, "candidate": "c" * 40, "source_tree": "d" * 40, "installed_engine": journey["engine_receipt"](data),
                       "installed_runtime_sha256": hashlib.sha256(runtime.read_bytes()).hexdigest(),
                       "results": {name: "passed" for name in ["home_screenshots", "model_package_admission", "installed_runtime_reply", "engine_box", "model_timing_observer", "process_cleanup", "disk_reserve"]},
                       "model_timing": {"durations": self.timing["run_metrics"](*self.timing_fixture())}}
                for index in range(1, 4):
                    if failure == "missing" and index == 3:
                        continue
                    value = json.loads(json.dumps(row))
                    if failure == "candidate":
                        value["candidate"] = "a" * 40
                    if failure == "reply" and index == 1:
                        value["results"]["installed_runtime_reply"] = "failed"
                    evidence = root / f"run-{index}"
                    evidence.mkdir()
                    (evidence / "installed-journeys.json").write_text(json.dumps(value))
                absent = root / "engine-absent-home"
                absent.mkdir()
                (absent / "installed-journeys.json").write_text(json.dumps({
                    **identities, "candidate": "c" * 40, "source_tree": "d" * 40, "engine_absent": True,
                    "installed_runtime_sha256": hashlib.sha256(runtime.read_bytes()).hexdigest(),
                    "dispatch_unavailable_reason": None if failure == "refusal_reason" else "source_engine_required",
                    "process_cleanup": {"before": {"llama_server": 1 if failure == "engine_process" else 0}},
                    "results": {name: "failed" if (failure == "absence" and name == "engine_absent_home") or (failure == "refusal" and name == "engine_absent_refusal") else "passed"
                                for name in ("engine_absent_home", "engine_absent_refusal", "home_screenshots", "process_cleanup", "disk_reserve")}}))
                with mock.patch.object(sys, "argv", ["summary", str(root), str(data)]), \
                        mock.patch.object(sys, "platform", "darwin"), \
                        mock.patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(root / "summary.md")}), \
                        mock.patch.object(subprocess, "check_output", side_effect=["c" * 40 + "\n", "d" * 40 + "\n"]):
                    if failure:
                        with self.assertRaises(SystemExit):
                            exec(compile(source, "installed-summary", "exec"), {})
                    else:
                        exec(compile(source, "installed-summary", "exec"), {})
                result = json.loads((root / "core-summary.json").read_text())
                self.assertEqual(result["model_timing_spread"]["status"],
                                 "incomplete" if failure in ("missing", "candidate", "reply") else "complete")
                if failure == "reply":
                    self.assertEqual(result["results"]["installed_runtime_reply"], "failed or not run")
                if failure in ("absence", "refusal", "refusal_reason", "engine_process"):
                    self.assertEqual(result["results"]["engine_absent_home"], "failed or not run")
                summary = (root / "summary.md").read_text()
                self.assertIn(f"Source tree: `{'d' * 40}`", summary)
                self.assertIn("OS file cache can warm", summary)
                if not failure:
                    self.assertIn("acknowledgement_total_ms", summary)
                    self.assertIn("Delta Applied count", summary)

    def test_linux_summary_requires_carrier_get_only_where_the_workflow_names_it(self):
        shell = (WORKFLOW.parents[2] / "scripts/ci-installed-journeys.sh").read_text()
        source = shell.split('python3 - "$EVIDENCE" "$DATA" <<\'PY\'\n', 1)[1].split('\nPY\n', 1)[0]
        for carrier, carrier_get in (("true", "passed"), ("true", None), ("false", None)):
            with self.subTest(carrier=carrier, carrier_get=carrier_get), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                _, data, _, _ = InstalledJourneyTests().fixture(root, "linux")
                journey = runpy.run_path(str(WORKFLOW.parents[2] / "scripts/ci-installed-journeys.py"))
                identities = {"candidate": "c" * 40, "source_tree": "d" * 40,
                              "installed_runtime_sha256": journey["digest"](data / "bin/elastos"),
                              "installed_model_provider_sha256": journey["digest"](data / "bin/model-provider"),
                              "source_components_sha256": journey["digest"](data / "components.json")}
                results = {name: "passed" for name in ("home_screenshots", "model_package_admission", "installed_runtime_reply",
                                                       "engine_box", "model_timing_observer", "process_cleanup", "disk_reserve")}
                if carrier_get:
                    results["carrier_get"] = carrier_get
                (root / "installed-journeys.json").write_text(json.dumps({
                    **identities, "installed_engine": journey["engine_receipt"](data), "results": results}))
                (root / "engine-absent-home").mkdir()
                (root / "engine-absent-home/installed-journeys.json").write_text(json.dumps({
                    **identities, "engine_absent": True, "dispatch_unavailable_reason": "source_engine_required",
                    "process_cleanup": {"before": {"llama_server": 0}},
                    "results": {name: "passed" for name in ("engine_absent_home", "engine_absent_refusal", "home_screenshots",
                                                            "process_cleanup", "disk_reserve")}}))
                with mock.patch.object(sys, "argv", ["summary", str(root), str(data)]), \
                        mock.patch.object(sys, "platform", "linux"), \
                        mock.patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(root / "summary.md"), "CI_CARRIER_GET": carrier}), \
                        mock.patch.object(subprocess, "check_output", side_effect=["c" * 40 + "\n", "d" * 40 + "\n"]):
                    if carrier == "true" and not carrier_get:
                        with self.assertRaises(SystemExit):
                            exec(compile(source, "installed-summary", "exec"), {})
                    else:
                        exec(compile(source, "installed-summary", "exec"), {})
                summary = json.loads((root / "core-summary.json").read_text())["results"]
                if carrier == "true":
                    self.assertEqual(summary["carrier_get"], "passed" if carrier_get else "failed or not run")
                else:
                    self.assertNotIn("carrier_get", summary)

    def test_only_the_linux_x86_job_gets_the_reply_package_from_a_holder(self):
        for job in ("source-home-linux", "source-home-macos"):
            for name in ("installed Marketplace Get and Assistant reply", "summarize installed model journey"):
                step, = [step for step in steps(job) if step.startswith(f"name: {name}\n")]
                if job == "source-home-linux":
                    # The summary of the sharded x86 job requires them in the core shard that runs them.
                    shard = " && matrix.shard == 'core'" if name.startswith("summarize") else ""
                    self.assertEqual(field(step, "CI_CARRIER_GET"), "${{ matrix.os == 'ubuntu-24.04'" + shard + " }}")
                    self.assertEqual(field(step, "CI_FINITE_MEMORY"), "${{ matrix.os == 'ubuntu-24.04'" + shard + " }}")
                else:
                    self.assertNotIn("CI_CARRIER_GET", step)
                    self.assertNotIn("CI_FINITE_MEMORY", step)
        self.assertEqual(re.search(r"(?m)^        os: \[([^\]]+)\]$", JOBS["source-home-linux"])[1], "ubuntu-24.04")

    def test_probe_refuses_wrong_alias_malformed_and_oversize_responses(self):
        alias = "a" * 32
        cases = [(json.dumps({"data": [{"id": alias}]}).encode(), "matching_alias"),
                 (json.dumps({"data": [{"id": "b" * 32}]}).encode(), "wrong_alias"),
                 (b"private malformed response", "unavailable"),
                 (b"x" * 16385, "oversize")]
        for body, expected in cases:
            with self.subTest(expected=expected), mock.patch("socket.socket") as connect:
                wire = b"HTTP/1.1 200 OK\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body
                connect.return_value.__enter__.return_value.recv.side_effect = [wire, b""]
                self.assertEqual(self.timing["matching_alias"]("/owned.engine.sock", alias), expected)

    def test_observer_binds_the_macos_watcher_copy_and_socket(self):
        observe = self.timing["owned_engine"]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            real, data = root / "real", root / "linked"
            real.mkdir()
            data.symlink_to(real)
            alias = "engine-12345678-1234-4abc-8def-123456789abc"
            for base in (real.resolve(), data):
                watcher = str(base / "provider-copies/elastos-provider-A1b2C3/provider")
                copy = str(base / "provider-copies/elastos-provider-Z9y8X7/provider")
                engine = f"{copy} -m /model --host /owned/engine.sock --ctx-size 4096 --alias {alias}"
                rows = {2: (1, watcher), 4: (2, engine)}
                self.assertEqual(list(observe(rows, 1, data)), [(4, "/owned/engine.sock", alias)])
                for wrong in (
                    {2: (9, watcher), 4: (2, engine)},
                    {2: (1, watcher + " extra"), 4: (2, engine)},
                    {2: (1, watcher), 4: (2, engine.replace("Z9y8X7", "Z9y8X"))},
                    {2: (1, str(base / "bin/model-provider")), 4: (2, engine)},
                    {2: (1, watcher), 4: (2, engine.replace(str(base), "/foreign"))},
                    {2: (1, watcher), 4: (2, engine.replace("/owned/engine.sock", "/owned.engine.sock"))},
                    {2: (1, watcher), 4: (2, engine.replace(alias, "a" * 32))},
                    {2: (1, str(base / "bin/model-provider")),
                     3: (2, str(base / "bin/model-provider") + " --internal-local-llama-guard"),
                     4: (3, f"{base}/libexec/llama-server -m /model --host /owned.engine.sock "
                            f"--ctx-size 4096 --alias {'a' * 32}")},
                ):
                    with self.subTest(rows=wrong):
                        self.assertEqual(list(observe(wrong, 1, data)), [])


class PinnedModelProofLicenseTests(unittest.TestCase):
    """The proof copies the vendored license text only after its pin matches; it never downloads it."""
    def proof(self, root, change=None):
        tree = root / "tree"
        (tree / "scripts/fixtures/licenses").mkdir(parents=True)
        for name in ("pinned-model-consumer-proof.sh", "pinned-smollm2-fixture.json", "fixtures/licenses/Apache-2.0.txt"):
            shutil.copy2(REPO / "scripts" / name, tree / "scripts" / name)
        vendored = tree / "scripts/fixtures/licenses/Apache-2.0.txt"
        if change:
            vendored.write_bytes(change(vendored.read_bytes()))
        tools = root / "tools"
        tools.mkdir()
        (tools / "curl").write_text("#!/bin/sh\ntouch \"$0.called\"\nexit 22\n")
        (tools / "curl").chmod(0o700)
        (root / "model.gguf").write_bytes(b"not the pinned model")
        environment = {"PATH": f"{tools}:/usr/bin:/bin", "HOME": str(root),
                       "ELASTOS_PROOF_MODEL_PATH": str(root / "model.gguf")}
        result = subprocess.run(["bash", str(tree / "scripts/pinned-model-consumer-proof.sh"), str(root / "proof"),
                                 "--fetch", "--check-inputs"], env=environment, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
        self.assertFalse((tools / "curl.called").exists(), "the license has no network source")
        return result, root / "proof/inputs/LICENSE"

    def test_vendored_license_matches_its_pin_and_is_copied_before_model_checks(self):
        with tempfile.TemporaryDirectory() as temp:
            result, copied = self.proof(Path(temp))
            fixture = json.loads((REPO / "scripts/pinned-smollm2-fixture.json").read_text())["license"]
            self.assertNotIn("url", fixture)
            self.assertIn(f"vendored license verified: {fixture['size']} bytes sha256 {fixture['sha256']}", result.stdout)
            self.assertEqual(hashlib.sha256(copied.read_bytes()).hexdigest(), fixture["sha256"])
            # The dummy model is refused after the license step; nothing else runs.
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertIn("model size", result.stdout)

    def test_tampered_vendored_license_is_refused_before_copy_or_download(self):
        for name, change in (("same size", lambda text: text.replace(b"Apache License", b"Apache Licanse", 1)),
                             ("appended", lambda text: text + b"extra grant\n"), ("empty", lambda text: b"")):
            with self.subTest(change=name), tempfile.TemporaryDirectory() as temp:
                result, copied = self.proof(Path(temp), change)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertRegex(result.stdout, r"vendored license (sha256|size) .* differs from pinned")
                self.assertFalse(copied.exists() or copied.is_symlink())


# Every journey step of the unsharded x86 source-home-linux job (main at 6773ef49c),
# with the shard of the sharded job that now runs it. The shared setup steps repeat in
# every shard; each of these runs in exactly one.
SOURCE_HOME_JOURNEY_SHARDS = {
    "installed Documents typed frame and removed web paths": "core",
    "installed app worker": "core",
    "local-carrier setup smoke": "core",
    "prepare signed SmolLM2 fixture": "core",
    "local AI engine box on an installed Home": "core",
    "installed Marketplace Get and Assistant reply": "core",
    "installed model Stop, switch and interrupted Get recovery": "core",
    "installed two-Home Community and direct messages": "two-home",
    "check out the released tag beside the candidate": "mixed-version",
    "install the released Runtime beside the candidate": "mixed-version",
    "mixed-version Community and direct messages": "mixed-version",
}
SOURCE_HOME_SUMMARY = "summarize installed model journey"
SOURCE_HOME_INSTALL = "source-home into isolated HOME"
# The released-tag step's event guard from before sharding: the events that pair the
# candidate with the released Runtime. The mixed-version steps ran only on these.
MIXED_VERSION_EVENTS = ("github.event_name == 'merge_group' || github.event_name == 'workflow_dispatch' || "
                        "(github.event_name == 'push' && (github.ref == 'refs/heads/develop' || github.ref_type == 'tag'))")
# The ARM job shares the steps and ran all but the x86-only model repair and mixed-version ones.
ARM_JOURNEY_STEPS = {"installed Documents typed frame and removed web paths", "installed app worker",
                     "local-carrier setup smoke", "prepare signed SmolLM2 fixture",
                     "local AI engine box on an installed Home",
                     "installed Marketplace Get and Assistant reply", "installed two-Home Community and direct messages"}
SHARD_SUFFIX = "${{ matrix.shard != 'all' && format('-{0}', matrix.shard) || '' }}"
QUEUE = ("merge_group", "refs/heads/gh-readonly-queue/spike/agent-host/pr-2-abc", "branch", "")
SHARD_EVENTS = [case[:4] for case in [*CASES, *NON_WRITER_CASES]]


def step_name(step):
    return step.split("\n", 1)[0].removeprefix("name: ")


def step_guard(step):
    return field(step, "if") if re.search(r"(?m)^        if:", step) else ""


def source_home_runs(source, job, event, ref, ref_type="", override=""):
    """{shard: journey and summary steps that run} for one event, as Actions expands the
    matrix and evaluates each step guard on a run where every earlier step passed."""
    block = jobs(source)[job]
    runner = "ubuntu-24.04" if job == "source-home-linux" else "ubuntu-22.04-arm"
    if job == "source-home-linux":
        shards = evaluate(field(block, "shard"), event_context(event, ref, ref_type, override))
    else:
        shards = re.findall(r"(?m)^            shard: (\S+)$", block)
    runs = {}
    for shard in shards:
        context = event_context(event, ref, ref_type, override, **{
            "matrix.os": runner, "matrix.shard": shard, "steps.released-tag.outcome": "skipped"})
        ran = []
        for step in steps(job, jobs(source)):
            name = step_name(step)
            if name not in SOURCE_HOME_JOURNEY_SHARDS and name != SOURCE_HOME_SUMMARY:
                continue
            if evaluate((step_guard(step) or "true").replace("always()", "true"), context):
                ran.append(name)
                if "id: released-tag" in step:
                    context["steps.released-tag.outcome"] = "success"
        runs[shard] = ran
    return runs


def validate_source_home_shards(source):
    """Each x86 journey step runs exactly once across the shards, in its own shard, on every
    event where it ran before sharding; no shard repeats the setup without a journey."""
    for event, ref, ref_type, override in SHARD_EVENTS:
        mixed = evaluate(MIXED_VERSION_EVENTS, event_context(event, ref, ref_type, override))
        runs = source_home_runs(source, "source-home-linux", event, ref, ref_type, override)
        expected_shards = {"core", "two-home", *(["mixed-version"] if mixed else [])}
        if set(runs) != expected_shards or len(runs) != len(expected_shards):
            raise AssertionError(f"source-home-linux shards on {event} {ref}: {sorted(runs)}")
        for name, shard in SOURCE_HOME_JOURNEY_SHARDS.items():
            expected = 0 if shard == "mixed-version" and not mixed else 1
            count = sum(name in ran for ran in runs.values())
            if count != expected or (expected and name not in runs[shard]):
                raise AssertionError(f"{name} runs {count} times on {event} {ref}, expected {expected} in {shard}")
        for shard, ran in runs.items():
            if not set(ran) & set(SOURCE_HOME_JOURNEY_SHARDS):
                raise AssertionError(f"shard {shard} runs no journey on {event} {ref}")


def run_installed_summary(environment):
    """Run the summary over an empty evidence root; return (status, required result names, stderr)."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        env = {name: value for name, value in os.environ.items() if not name.startswith("CI_")}
        env.update(environment, RUNNER_TEMP=str(root), CI_SOURCE_HOME=str(root / "home"),
                   GITHUB_STEP_SUMMARY=str(root / "summary.md"))
        result = subprocess.run(["bash", "scripts/ci-installed-journeys.sh", "summary"], cwd=WORKFLOW.parents[2],
                                env=env, capture_output=True, text=True, timeout=60)
        written = root / "source-home-journeys/core-summary.json"
        names = set(json.loads(written.read_text())["results"]) if written.exists() else None
        return result.returncode, names, result.stderr


class SourceHomeShardTests(unittest.TestCase):
    """The x86 source-home journeys run as parallel shards; their union is the unsharded job."""

    def installed_capsule(self, job, shard, name):
        setup = (REPO / "scripts/setup-source-home.sh").read_text()
        resolver = re.search(r"(?ms)^app_source_dir\(\) \{.*?^\}", setup)[0]
        install, = [step for step in steps(job) if "scripts/setup-source-home.sh 2>&1" in step]
        choice = field(install, "ELASTOS_CHAT") if "ELASTOS_CHAT:" in install else ""
        if choice.startswith("${{"):
            choice = evaluate(choice, {"matrix.shard": shard})
        path = subprocess.check_output(["bash", "-c", resolver + '\napp_source_dir "$1"', "bash", name],
                                       env={"ROOT": str(REPO), "PATH": os.environ["PATH"], "ELASTOS_CHAT": choice},
                                       text=True).strip()
        return json.loads((Path(path) / "capsule.json").read_text())

    def test_update_hop_support_homes_install_sealed_apps(self):
        hop = runpy.run_path(str(REPO / "scripts/update-hop-compare.py"))
        jobs = {job for job, block in JOBS.items() if "generate-ci-hop" in block and "--support-home" in block}
        self.assertEqual(jobs, {"source-home-macos", "update-hop-linux", "update-hop-linux-arm64"})
        self.assertIn("chat-room", hop["CLI_SEALED_CAPSULES"])
        for job in jobs:
            for name in hop["CLI_SEALED_CAPSULES"]:
                with self.subTest(job=job, name=name):
                    capsule = self.installed_capsule(job, "", name)
                    self.assertEqual(capsule["entrypoint"], hop["cli_entrypoint"](name))
                    self.assertEqual(capsule["execution"], "component")

    def test_two_home_jobs_install_the_chat_component(self):
        for job, shard, expected in (
            ("source-home-linux", "core", "component"),
            ("source-home-linux", "mixed-version", "component"),
            ("source-home-linux-arm64", "all", "component"),
            ("source-home-macos", "", "component"),
        ):
            with self.subTest(job=job, shard=shard):
                self.assertEqual(self.installed_capsule(job, shard, "chat-room")["execution"], expected)

    def test_each_x86_journey_step_runs_in_exactly_one_shard(self):
        validate_source_home_shards(SOURCE)
        runs = source_home_runs(SOURCE, "source-home-linux", *QUEUE)
        self.assertEqual(sorted(name for ran in runs.values() for name in ran if name != SOURCE_HOME_SUMMARY),
                         sorted(SOURCE_HOME_JOURNEY_SHARDS))
        # The mixed-version step fails on its own receipt; the other shards summarize.
        self.assertEqual({shard for shard, ran in runs.items() if SOURCE_HOME_SUMMARY in ran}, {"core", "two-home"})
        for old, new in (("if: matrix.shard == 'all' || matrix.shard == 'two-home'",
                          "if: matrix.shard == 'all' || matrix.shard == 'core'"),
                         ("matrix.os == 'ubuntu-24.04' && matrix.shard == 'core'",
                          "matrix.os == 'ubuntu-24.04' && matrix.shard == 'two-home'"),
                         ("name: local-carrier setup smoke\n        if: matrix.shard == 'all' || matrix.shard == 'core'\n",
                          "name: local-carrier setup smoke\n"),
                         ("name: installed Documents typed frame and removed web paths\n        if: matrix.shard == 'all' || matrix.shard == 'core'\n",
                          "name: installed Documents typed frame and removed web paths\n"),
                         ("&& matrix.shard == 'mixed-version' &&", "&& matrix.shard == 'released' &&"),
                         ("&& '[\"core\", \"two-home\", \"mixed-version\"]' ||", "&& '[\"core\", \"two-home\"]' ||"),
                         ("|| '[\"core\", \"two-home\"]') }}", "|| '[\"core\", \"two-home\", \"mixed-version\"]') }}")):
            with self.subTest(new=new):
                self.assertIn(old, SOURCE)
                with self.assertRaises(AssertionError):
                    validate_source_home_shards(SOURCE.replace(old, new, 1))

    def test_arm_row_runs_every_journey_group_unsharded(self):
        block = JOBS["source-home-linux-arm64"]
        self.assertEqual(field(block, "name"), "source-home-linux (${{ matrix.check_name || matrix.os }})")
        self.assertIn("- os: ubuntu-22.04-arm\n            check_name: ubuntu-24.04-arm\n            shard: all\n", block)
        for event, ref, ref_type, override in SHARD_EVENTS:
            runs = source_home_runs(SOURCE, "source-home-linux-arm64", event, ref, ref_type, override)
            with self.subTest(event=event, ref=ref, override=override):
                self.assertEqual(list(runs), ["all"])
                self.assertEqual(set(runs["all"]), ARM_JOURNEY_STEPS | {SOURCE_HOME_SUMMARY})

    def test_no_step_gains_a_skip_or_continue_on_error(self):
        workflow = steps("source-home-linux")
        named = [step_name(step) for step in workflow if step.startswith("name: ")]
        self.assertEqual(len(named), len(set(named)))
        self.assertLessEqual(set(SOURCE_HOME_JOURNEY_SHARDS) | {SOURCE_HOME_SUMMARY}, set(named))
        for step in workflow:
            self.assertNotIn("continue-on-error", step, step_name(step))
            # Only journey steps and the summary choose a shard; every setup step runs in each,
            # but the two-home shard installs no source Home.
            if step_name(step) == SOURCE_HOME_INSTALL:
                self.assertEqual(step_guard(step), "matrix.shard != 'two-home'")
            elif "matrix.shard" in step_guard(step):
                self.assertIn(step_name(step), {*SOURCE_HOME_JOURNEY_SHARDS, SOURCE_HOME_SUMMARY})
        self.assertNotRegex(JOBS["source-home-linux"], r"(?m)^    continue-on-error:")
        # Shard artifacts get distinct names; the ARM row (all) keeps its established names.
        for name in ("source-home-journeys-${{ matrix.os }}" + SHARD_SUFFIX,
                     "source-home-linux-${{ matrix.os }}" + SHARD_SUFFIX + "-logs"):
            self.assertIn("name: " + name + "\n", JOBS["source-home-linux"])
        self.assertEqual(field(JOBS["source-home-linux"], "fail-fast"), "false")

    def test_the_two_home_shard_needs_no_source_home(self):
        """It installs none, so nothing that its one journey runs may read one. Every other row installs it."""
        for job, runner in (("source-home-linux", "ubuntu-24.04"), ("source-home-linux-arm64", "ubuntu-22.04-arm")):
            install, = [step for step in steps(job) if step_name(step) == SOURCE_HOME_INSTALL]
            for shard in ("core", "two-home", "mixed-version", "all"):
                with self.subTest(job=job, shard=shard):
                    context = event_context(*QUEUE, **{"matrix.os": runner, "matrix.shard": shard})
                    self.assertEqual(evaluate(step_guard(install), context), shard != "two-home")
        # Run the journey step's own command for the matrix, with programs that only write down what they are given.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            for name in ("scripts", "bin", "runner"):
                (root / name).mkdir()
            shutil.copy(REPO / "scripts/ci-installed-journeys.sh", root / "scripts")
            for path in ("scripts/ci-two-home-namespace-preflight.sh", "scripts/test-behaviour.sh", "bin/python3"):
                (root / path).write_text('#!/bin/bash\nprintf "%s\\n" "$0 $*" >> "$CALLS"\n')
                (root / path).chmod(0o700)
            result = subprocess.run(
                ["bash", "scripts/ci-installed-journeys.sh", "two-home-messages"], cwd=root, capture_output=True, text=True, timeout=30,
                env={"PATH": f"{root}/bin:{os.environ['PATH']}", "HOME": str(root), "RUNNER_TEMP": str(root / "runner"),
                     "CALLS": str(root / "calls"), "CI_SOURCE_HOME": str(root / "no-source-home"), "CI_TWO_HOME_NETWORK_MATRIX": "true"})
            self.assertEqual(result.returncode, 0, result.stderr)
            calls = (root / "calls").read_text()
            self.assertIn("--two-home-matrix --evidence-dir " + str(root / "runner/source-home-journeys/two-home-messages"), calls)
            self.assertNotIn("no-source-home", calls)
            self.assertFalse((root / "no-source-home").exists())
        # And the matrix itself builds, installs and reads a Home of its own.
        source = (REPO / "scripts/ci-installed-journeys.py").read_text()
        matrix = source.split("\ndef two_home_message_matrix(", 1)[1].split("\n\n\n", 1)[0]
        self.assertIn('home = work / "source"\n    data = home / ".local/share/elastos"\n', matrix)
        self.assertIn('["cargo", "build", "--locked", "--release", "-p", "elastos-server", "-p", "localhost-provider", "-p", APP_WORKER]', matrix)
        for name in ("CI_SOURCE_HOME", "elastos-source-home"):
            self.assertNotIn(name, source)

    def test_shard_summaries_require_exactly_the_unsharded_results(self):
        summary, = [step for step in steps("source-home-linux") if step_name(step) == SOURCE_HOME_SUMMARY]
        flags = ("CI_CORE_JOURNEYS", "CI_TWO_HOME_MESSAGES", "CI_CARRIER_GET", "CI_FINITE_MEMORY", "CI_MODEL_REPAIR_JOURNEY")

        def shard_environment(job, runner, shard):
            context = event_context(*QUEUE, **{"matrix.os": runner, "matrix.shard": shard})
            env = {name: str(evaluate(field(summary, name), context)).lower() for name in flags}
            env["CI_TWO_HOME_NETWORK_MATRIX"] = field(JOBS[job], "CI_TWO_HOME_NETWORK_MATRIX").strip("'")
            return env

        # The summaries before sharding: the x86 job required every group, the ARM job the same
        # without the x86-only carrier Get, finite memory and model repair.
        unsharded_x86 = {"CI_TWO_HOME_MESSAGES": "true", "CI_CARRIER_GET": "true", "CI_FINITE_MEMORY": "true",
                         "CI_MODEL_REPAIR_JOURNEY": "true", "CI_TWO_HOME_NETWORK_MATRIX": "true"}
        unsharded_arm = {"CI_TWO_HOME_MESSAGES": "true", "CI_CARRIER_GET": "false", "CI_FINITE_MEMORY": "false",
                         "CI_MODEL_REPAIR_JOURNEY": "false", "CI_TWO_HOME_NETWORK_MATRIX": "false"}
        status, before, _ = run_installed_summary(unsharded_x86)
        self.assertEqual(status, 1)
        self.assertLessEqual({"two_home_community_post", "model_stop_get_different", "carrier_get",
                              "finite_1gib_refusal", "engine_absent_home"}, before)
        shards = {}
        for shard in ("core", "two-home"):
            status, names, stderr = run_installed_summary(shard_environment("source-home-linux", "ubuntu-24.04", shard))
            # Empty evidence: every shard fails rather than passing vacuously.
            self.assertEqual(status, 1, stderr)
            self.assertIn("journeys did not run: setup failed", stderr)
            self.assertNotIn("acceptance is incomplete", stderr)
            shards[shard] = names
        self.assertEqual(shards["core"] | shards["two-home"], before)
        self.assertFalse(shards["core"] & shards["two-home"])
        self.assertEqual(shards["two-home"], {name for name in before if name.startswith("two_home_")})
        status, arm, _ = run_installed_summary(shard_environment("source-home-linux-arm64", "ubuntu-22.04-arm", "all"))
        self.assertEqual(status, 1)
        self.assertEqual(arm, run_installed_summary(unsharded_arm)[1])

    def test_summary_refuses_a_shard_that_requires_nothing_or_misplaces_core_results(self):
        for environment, message in (
                ({"CI_CORE_JOURNEYS": "false", "CI_TWO_HOME_MESSAGES": "false"}, "no journey to require"),
                ({"CI_CORE_JOURNEYS": "false", "CI_TWO_HOME_MESSAGES": "true", "CI_CARRIER_GET": "true"}, "belong to the core"),
                ({"CI_CORE_JOURNEYS": "false", "CI_TWO_HOME_MESSAGES": "true", "CI_FINITE_MEMORY": "true"}, "belong to the core"),
                ({"CI_CORE_JOURNEYS": "false", "CI_TWO_HOME_MESSAGES": "true", "CI_MODEL_REPAIR_JOURNEY": "true"}, "belong to the core")):
            with self.subTest(environment=environment):
                status, names, stderr = run_installed_summary(environment)
                self.assertEqual(status, 1)
                self.assertIn(message, stderr)
                self.assertIsNone(names)
        # Any value but the exact word false keeps the core journeys required.
        for value in ("", "False", "0", "no"):
            with self.subTest(value=value):
                status, names, _ = run_installed_summary({"CI_CORE_JOURNEYS": value})
                self.assertEqual(status, 1)
                self.assertIn("engine_absent_home", names)

    def test_required_fails_when_any_shard_fails_or_the_job_is_skipped(self):
        # needs.<job>.result of a matrix job is failure when any row fails, cancelled when one
        # is cancelled, and success only when every row succeeded.
        self.assertIn("source-home-linux", field(JOBS["required"], "needs").strip("[]").split(", "))
        checker = ReleasePolicyTests("test_every_job_is_in_required")
        queue = event_context(*QUEUE)
        self.assertEqual(checker.run_required(queue, {}), 0)
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result=result):
                self.assertEqual(checker.run_required(queue, {"source-home-linux": result}), 1)


if __name__ == "__main__":
    unittest.main()
