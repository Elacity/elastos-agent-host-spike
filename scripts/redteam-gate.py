#!/usr/bin/env python3
"""Run the red-team suite with CI's strict skip policy, or its source-only slice."""
import argparse
import os
import subprocess
from unittest import mock
from pathlib import Path
import sys
import unittest

PY = Path(__file__).resolve().parents[1] / "lab/redteam/py"

# Explicit class list: discovery of the whole directory also runs Rust builds
# and live macOS probes. These classes use fixtures/mocks, Python, git and tar,
# with no host-OS or checkout-history requirement. MachLookupRules needs macOS
# realpath semantics; AgentHostFalsifierHonesty needs merged path history. Both
# remain in hosted discovery on lab-gates (macos-15, fetch-depth: 0).
SOURCE_TESTS = (
    "test_agent_host_falsifier_dynamic.AgentHostDynamicChecks",
    "test_agent_host_falsifier_honesty.ProbeControls",
    "test_model_provider_falsifier_honesty.ModelProviderFalsifierHonesty",
    "test_sbx_platform.OuterSandboxClassification",
    "test_confine_dev_open.DevOpenRules",
    "test_confine_dev_read.DevReadRules",
    "test_confine_dev_write.DevWriteRules",
    "test_confine_extension.ExtensionRules",
    "test_confine_fork.ForkRules",
    "test_confine_iokit.IokitRules",
    "test_confine_iokit_set.PropRules",
    "test_confine_issue.IssueRules",
    "test_confine_network.NetworkConnectClassifier",
    "test_confine_pty.PtyRules",
    "test_confine_register.RegisterRules",
    "test_confine_sched.SchedRules",
    "test_confine_sem.SemRules",
    "test_confine_shm.ShmOpenClassifier",
    "test_confine_signal.SignalRules",
    "test_confine_system_socket.SystemSocketRules",
    "test_confine_task.TaskForPidRules",
    "test_confine_task_name.TaskNameRules",
    "test_wasm_capsule_receipt.SnapshotIsolationTest",
    "test_wasm_verify_swap.WasmVerifySwapFalsifiers",
)


# Device availability belongs to the physical lab lane, not the hosted VM.
HARDWARE_BOUND_TESTS = frozenset({
    "test_confine_iokit.IokitProbe",
    "test_confine_iokit.IokitNamedRight",
    "test_confine_iokit_set.PropProbe",
})


def filter_suite(suite):
    seen = set()
    def visit(node):
        if isinstance(node, unittest.TestSuite):
            return unittest.TestSuite(kept for test in node if (kept := visit(test)) is not None)
        name = type(node).__module__ + "." + type(node).__name__
        if name in HARDWARE_BOUND_TESTS:
            seen.add(name)
            return None
        # Import-error _FailedTest leaves are kept, just like other tests.
        return node
    filtered = visit(suite)
    if seen != HARDWARE_BOUND_TESTS:
        raise ValueError("redteam: missing hardware-bound classes: " +
                         ", ".join(sorted(HARDWARE_BOUND_TESTS - seen)))
    for name in sorted(seen):
        print(f"redteam: excluded {name}: requires physical lab IOKit devices; run full in lab", file=sys.stderr)
    return filtered


def run_source_suite(suite):
    real_popen = subprocess.Popen
    real_isfile = os.path.isfile
    def checked_popen(args, *positional, **kwargs):
        if (kwargs.get("shell") or not isinstance(args, (list, tuple)) or not args or
                (not os.fsdecode(args[0]).startswith("/nonexistent/") and
                 Path(os.fsdecode(args[0])).name not in ("git", "tar")) or
                kwargs.get("executable") is not None or positional):
            raise AssertionError(f"redteam: source mode refuses subprocess: {args!r}")
        return real_popen(args, *positional, **kwargs)
    with mock.patch.object(os.path, "isfile", side_effect=lambda path:
                           False if os.fsdecode(path) == "/usr/bin/sandbox-exec" else real_isfile(path)), \
            mock.patch.object(subprocess, "Popen", side_effect=checked_popen):
        return run_suite(suite)


def run_suite(suite):
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    # unittest alone returns success for skips, including an all-skipped run.
    # CI requires the platform and toolchains it promises to supply.
    if result.testsRun == 0 or result.skipped:
        print("redteam: tests must run with zero skips; see each reason above", file=sys.stderr)
        return False
    return result.wasSuccessful()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("source", "hosted", "full"))
    args = parser.parse_args()
    # -I isolates startup imports. unittest discovery normally adds this path;
    # named source classes need the same explicit path, never the current dir.
    sys.path.insert(0, str(PY))
    loader = unittest.TestLoader()
    suite = (loader.discover(str(PY), pattern="test_*.py") if args.mode != "source"
             else loader.loadTestsFromNames(SOURCE_TESTS))
    if args.mode == "source":
        return 0 if run_source_suite(suite) else 1
    if args.mode == "hosted":
        suite = filter_suite(suite)
    return 0 if run_suite(suite) else 1


if __name__ == "__main__":
    sys.exit(main())
