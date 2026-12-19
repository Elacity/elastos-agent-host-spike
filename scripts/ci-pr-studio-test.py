#!/usr/bin/env python3
"""Studio routing for same-repository claude/ pull requests.

Parses ci.yml runs-on expressions and runs the committed job-started hook.
Fork pull requests never reach self-hosted labels. Same-repository claude/
pull requests reach those labels only for test-elastos-shard and
musl-check-linux-arm64. Merge-queue routing stays as it was.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/ci.yml"
HOOK = ROOT / "ops/studio-runner/mq-only.sh"
FORK = "Elacity/elastos-agent-host-spike"
STUDIO_LINUX = ["self-hosted", "linux", "arm64", "elastos-mq"]
STUDIO_MACOS = ["self-hosted", "macOS", "ARM64", "studio-macos"]
QUEUE_REF = "refs/heads/gh-readonly-queue/spike/agent-host/pr-1-abc"
PR_JOBS = ("test-elastos-shard", "musl-check-linux-arm64")
LAB_MACOS_JOBS = ("lab-gates", "lab-operator-effects-macos", "lab-wasm-capsule")
MERGE_GROUP_SHARD = (
    "(github.event_name == 'merge_group' && github.repository == "
    "'Elacity/elastos-agent-host-spike' && startsWith(github.ref, "
    "'refs/heads/gh-readonly-queue/spike/agent-host/pr-'))"
)
MERGE_GROUP_MACOS = (
    "${{ (github.event_name == 'merge_group' && github.repository == "
    "'Elacity/elastos-agent-host-spike' && startsWith(github.ref, "
    "'refs/heads/gh-readonly-queue/spike/agent-host/pr-')) && "
    "fromJSON('[\"self-hosted\",\"macOS\",\"ARM64\",\"studio-macos\"]') "
    "|| 'macos-15' }}"
)


def jobs(source):
    return dict(re.findall(r"(?ms)^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)",
                           source.split("\njobs:\n", 1)[1]))


def field(block, name):
    match = re.search(rf"(?m)^\s*{re.escape(name)}: ([^\n]+)$", block)
    if not match:
        raise AssertionError(f"missing {name}")
    return match[1]


def evaluate(expression, context):
    expression = expression.removeprefix("${{").removesuffix("}}").strip()
    expression = expression.replace("&&", " and ").replace("||", " or ")
    expression = re.sub(r"!(?!=)", " not ", expression)
    expression = re.sub(r"(?:github|inputs|env|steps|matrix|needs)\.[\w.-]+",
                        lambda match: repr(context[match[0]]), expression)
    return eval(expression, {"__builtins__": {}},
                {"startsWith": str.startswith, "fromJSON": json.loads, "true": True,
                 "false": False})


def context(event, ref, repo=FORK, head_ref="", head_repo=None):
    if head_repo is None:
        head_repo = repo if event == "pull_request" else ""
    return {
        "github.event_name": event,
        "github.ref": ref,
        "github.repository": repo,
        "github.head_ref": head_ref,
        "github.event.pull_request.head.repo.full_name": head_repo,
    }


def pick(runs_on, event, ref, repo=FORK, head_ref="", head_repo=None):
    if not runs_on.startswith("${{"):
        return runs_on
    if "self-hosted" not in runs_on and "elastos-mq" not in runs_on and "studio-macos" not in runs_on:
        return runs_on
    return evaluate(runs_on, context(event, ref, repo, head_ref, head_repo))


def write_event(directory, head_repo, head_ref):
    safe = "".join(ch if ch.isalnum() else "_" for ch in f"{head_repo}_{head_ref}")
    path = Path(directory) / f"event_{safe}.json"
    path.write_text(json.dumps({
        "pull_request": {"head": {"ref": head_ref, "repo": {"full_name": head_repo}}},
    }), encoding="utf-8")
    return path


def run_hook(event, repo, ref, head_ref="", event_path=""):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "GITHUB_EVENT_NAME": event,
        "GITHUB_REPOSITORY": repo,
        "GITHUB_REF": ref,
        "GITHUB_HEAD_REF": head_ref,
    }
    if event_path:
        env["GITHUB_EVENT_PATH"] = str(event_path)
    return subprocess.run(["bash", str(HOOK)], env=env, capture_output=True, text=True, timeout=30)


class WorkflowRoutingTests(unittest.TestCase):
    def setUp(self):
        self.source = WORKFLOW.read_text(encoding="utf-8")
        self.jobs = jobs(self.source)

    def test_merge_group_shard_expression_keeps_the_queue_clause(self):
        runs_on = field(self.jobs["test-elastos-shard"], "runs-on")
        self.assertIn(MERGE_GROUP_SHARD, runs_on)
        self.assertEqual(
            pick(runs_on, "merge_group", QUEUE_REF),
            STUDIO_LINUX,
        )
        self.assertEqual(
            pick(runs_on, "merge_group", QUEUE_REF, repo="elastos/elastos-runtime"),
            "ubuntu-24.04",
        )
        self.assertEqual(
            pick(runs_on, "merge_group", "refs/heads/gh-readonly-queue/main/pr-1-abc"),
            "ubuntu-24.04",
        )

    def test_merge_group_macos_jobs_keep_their_exact_expression(self):
        for job in LAB_MACOS_JOBS:
            with self.subTest(job=job):
                self.assertEqual(field(self.jobs[job], "runs-on"), MERGE_GROUP_MACOS)
                self.assertEqual(pick(MERGE_GROUP_MACOS, "merge_group", QUEUE_REF), STUDIO_MACOS)
                self.assertEqual(
                    pick(MERGE_GROUP_MACOS, "pull_request", "refs/pull/1/merge",
                         head_ref="claude/example"),
                    "macos-15",
                )

    def test_merge_group_musl_arm64_stays_on_hosted_arm(self):
        runs_on = field(self.jobs["musl-check-linux-arm64"], "runs-on")
        self.assertEqual(pick(runs_on, "merge_group", QUEUE_REF), "ubuntu-22.04-arm")
        self.assertEqual(pick(runs_on, "push", "refs/heads/spike/agent-host"), "ubuntu-22.04-arm")
        self.assertEqual(pick(runs_on, "schedule", "refs/heads/spike/agent-host"), "ubuntu-22.04-arm")

    def test_fork_pull_requests_never_reach_self_hosted_labels(self):
        for job, block in self.jobs.items():
            runs_on = field(block, "runs-on")
            chosen = pick(runs_on, "pull_request", "refs/pull/9/merge",
                          head_ref="claude/example", head_repo="someone/elastos-agent-host-spike")
            with self.subTest(job=job):
                if isinstance(chosen, list):
                    self.fail(f"{job} sent a fork pull request to {chosen}")
                self.assertNotIn("self-hosted", str(chosen))
                self.assertNotIn("elastos-mq", str(chosen))
                self.assertNotIn("studio-macos", str(chosen))

    def test_same_repo_claude_prs_reach_studio_only_for_the_named_jobs(self):
        for job, block in self.jobs.items():
            runs_on = field(block, "runs-on")
            chosen = pick(runs_on, "pull_request", "refs/pull/9/merge", head_ref="claude/example")
            with self.subTest(job=job):
                if job in PR_JOBS:
                    self.assertEqual(chosen, STUDIO_LINUX)
                else:
                    if isinstance(chosen, list):
                        self.fail(f"{job} sent a claude/ pull request to {chosen}")
                    self.assertNotIn("self-hosted", str(chosen))

    def test_same_repo_other_branches_stay_off_studio_linux(self):
        for job in PR_JOBS:
            runs_on = field(self.jobs[job], "runs-on")
            fallback = "ubuntu-24.04" if job == "test-elastos-shard" else "ubuntu-22.04-arm"
            for head_ref in ("feature", "spark/lane", "batch/nightly", "claude", "Claude/example"):
                with self.subTest(job=job, head_ref=head_ref):
                    self.assertEqual(
                        pick(runs_on, "pull_request", "refs/pull/9/merge", head_ref=head_ref),
                        fallback,
                    )

    def test_other_events_keep_hosted_or_queue_routing(self):
        shard = field(self.jobs["test-elastos-shard"], "runs-on")
        musl = field(self.jobs["musl-check-linux-arm64"], "runs-on")
        for event in ("push", "schedule", "workflow_dispatch", "pull_request_target"):
            with self.subTest(event=event):
                self.assertEqual(pick(shard, event, "refs/heads/spike/agent-host"), "ubuntu-24.04")
                self.assertEqual(pick(musl, event, "refs/heads/spike/agent-host"), "ubuntu-22.04-arm")

    def test_falsifier_dropping_the_fork_head_repo_check_is_caught(self):
        mutated = self.source.replace(
            "github.event.pull_request.head.repo.full_name == github.repository && ",
            "",
        )
        self.assertNotEqual(mutated, self.source)
        shard = field(jobs(mutated)["test-elastos-shard"], "runs-on")
        chosen = pick(shard, "pull_request", "refs/pull/9/merge",
                      head_ref="claude/example", head_repo="someone/fork")
        with self.assertRaises(AssertionError):
            self.assertEqual(chosen, "ubuntu-24.04")


class HookTests(unittest.TestCase):
    def test_hook_accepts_the_queue_and_same_repo_claude_prs(self):
        accepted = run_hook("merge_group", FORK, QUEUE_REF)
        self.assertEqual(accepted.returncode, 0, accepted.stdout + accepted.stderr)
        self.assertEqual(accepted.stdout, "")
        with tempfile.TemporaryDirectory() as tmp:
            event = write_event(tmp, FORK, "claude/example")
            accepted = run_hook("pull_request", FORK, "refs/pull/9/merge",
                                head_ref="claude/example", event_path=event)
            self.assertEqual(accepted.returncode, 0, accepted.stdout + accepted.stderr)
            self.assertEqual(accepted.stdout, "")

    def test_hook_refuses_forks_other_refs_and_other_events(self):
        refused = []
        with tempfile.TemporaryDirectory() as tmp:
            same = write_event(tmp, FORK, "claude/example")
            fork = write_event(tmp, "someone/elastos-agent-host-spike", "claude/example")
            other_ref = write_event(tmp, FORK, "feature")
            cases = [
                ("pull_request", FORK, "refs/pull/9/merge", "claude/example", fork),
                ("pull_request", FORK, "refs/pull/9/merge", "feature", other_ref),
                ("pull_request", FORK, "refs/pull/9/merge", "claude/example", ""),
                ("pull_request", FORK, "refs/heads/claude/example", "claude/example", same),
                ("pull_request", "elastos/elastos-runtime", "refs/pull/9/merge",
                 "claude/example", same),
                ("pull_request_target", FORK, "refs/pull/9/merge", "claude/example", same),
                ("workflow_dispatch", FORK, "refs/heads/spike/agent-host", "", ""),
                ("schedule", FORK, "refs/heads/spike/agent-host", "", ""),
                ("push", FORK, "refs/heads/spike/agent-host", "", ""),
                ("merge_group", FORK, "refs/heads/spike/agent-host", "", ""),
                ("merge_group", "elastos/elastos-runtime", QUEUE_REF, "", ""),
            ]
            for event, repo, ref, head_ref, event_path in cases:
                with self.subTest(event=event, repo=repo, ref=ref, head_ref=head_ref):
                    result = run_hook(event, repo, ref, head_ref=head_ref, event_path=event_path)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn("::error::This runner takes only spike/agent-host merge-queue jobs",
                                  result.stdout)
                    refused.append(result.returncode)
        self.assertTrue(refused)

    def test_hook_refuses_when_head_ref_and_event_file_disagree(self):
        with tempfile.TemporaryDirectory() as tmp:
            event = write_event(tmp, FORK, "claude/example")
            result = run_hook("pull_request", FORK, "refs/pull/9/merge",
                              head_ref="claude/other", event_path=event)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)

    def test_falsifier_hook_without_head_repo_check_would_accept_a_fork(self):
        original = HOOK.read_text(encoding="utf-8")
        weakened = original.replace(
            '  if [ "$head_repo" != "$GITHUB_REPOSITORY" ]; then\n    refuse\n  fi\n',
            "",
        )
        self.assertNotEqual(weakened, original)
        with tempfile.TemporaryDirectory() as tmp:
            hook = Path(tmp) / "mq-only.sh"
            hook.write_text(weakened, encoding="utf-8")
            event = write_event(tmp, "someone/elastos-agent-host-spike", "claude/example")
            env = {
                "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                "GITHUB_EVENT_NAME": "pull_request",
                "GITHUB_REPOSITORY": FORK,
                "GITHUB_REF": "refs/pull/9/merge",
                "GITHUB_HEAD_REF": "claude/example",
                "GITHUB_EVENT_PATH": str(event),
            }
            result = subprocess.run(["bash", str(hook)], env=env, capture_output=True,
                                    text=True, timeout=30)
            with self.assertRaises(AssertionError):
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
