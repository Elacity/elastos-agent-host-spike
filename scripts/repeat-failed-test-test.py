#!/usr/bin/env python3
"""scripts/repeat-failed-test.py with small stand-ins for Cargo, libtest programs and the behaviour suite."""
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / "scripts/repeat-failed-test.py"
JOBS = ("test-behaviour", "lab-standin", "lab-operator-effects-macos", "test-elastos", "test-elastos-agents", "test-capsules")

# A libtest program. Its folder holds tests.json, {name: [what each run does]}; the last
# entry goes on for ever. Every start is written to starts.jsonl.
PROGRAM = r'''#!@PYTHON@
import json, os, signal, sys, time
here = os.path.dirname(os.path.abspath(__file__))
plan = json.load(open(here + "/tests.json"))
log = here + "/starts.jsonl"
args = sys.argv[1:]
exact = "--exact" in args
names = [a for a in args if not a.startswith("--")]
chosen = [t for t in sorted(plan) if not names or any(t == n if exact else n in t for n in names)]
earlier = [json.loads(line) for line in open(log)] if os.path.exists(log) else []
with open(log, "a") as out:
    out.write(json.dumps({"args": args, "ran": chosen, "cwd": os.getcwd(), "mark": os.environ.get("MARK")}) + "\n")
def say(text):
    sys.stdout.write(text + "\n")
    sys.stdout.flush()
say("\nrunning %d test%s" % (len(chosen), "" if len(chosen) == 1 else "s"))
failed = []
for name in chosen:
    before = sum(name in start["ran"] for start in earlier)
    does = plan[name][min(before, len(plan[name]) - 1)]
    if does == "crash":
        os.kill(os.getpid(), signal.SIGABRT)
    if does == "hang":
        time.sleep(60)
    if does == "leave":
        os._exit(101)
    say("test %s ... %s" % (name, "ok" if does == "ok" else "FAILED"))
    if does != "ok":
        failed.append(name)
if failed:
    say("\nfailures:\n")
    for name in failed:
        say("---- %s stdout ----\nthread '%s' panicked at <src> | \"x\":\n\nassertion failed\n" % (name, name))
    if os.environ.get("CUT"):
        os._exit(101)
    say("\nfailures:\n" + "\n".join("    " + name for name in failed))
hidden = len(plan) - len(chosen)
say("\ntest result: %s. %d passed; %d failed; 0 ignored; 0 measured; %d filtered out; finished in 0.01s\n"
    % ("FAILED" if failed else "ok", len(chosen) - len(failed), len(failed), hidden))
sys.exit(101 if failed else 0)
'''

# Cargo: every folder below programs/ is one test program, started in packages/<name>.
CARGO = r'''#!@PYTHON@
import json, os, signal, subprocess, sys
here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
with open(here + "/cargo.jsonl", "a") as out:
    out.write(json.dumps(args) + "\n")
def note(text):
    sys.stderr.write(text + "\n")
    sys.stderr.flush()
if os.environ.get("BUILD_FAILS"):
    note("error[E0425]: cannot find value `x`\nerror: could not compile `one` (lib test) due to 1 previous error")
    sys.exit(101)
runner = []
if "--config" in args:
    at = args.index("--config")
    key, value = args[at + 1].split("=", 1)
    assert key == "target.'cfg(all())'.runner", key
    runner = json.loads(value)
    del args[at:at + 2]
cut = args.index("--") if "--" in args else len(args)
values = ("-p", "--features", "--manifest-path", "--test")
filters = [a for i, a in enumerate(args[1:cut], 1) if not a.startswith("-") and args[i - 1] not in values]
own = filters + args[cut + 1:]
failed = []
for name in sorted(os.listdir(here + "/programs")):
    program = "%s/programs/%s/%s-0a1b" % (here, name, name)
    note("\x1b[1m\x1b[92m     Running\x1b[0m unittests src/lib.rs (%s)" % os.path.relpath(program))
    code = subprocess.call(runner + [program] + own, cwd="%s/packages/%s" % (here, name))
    if code:
        failed.append(name)
        note("\x1b[1m\x1b[91merror\x1b[0m\x1b[1m:\x1b[0m test failed, to rerun pass `-p %s --lib`" % name)
        if code != 101:
            note("\nCaused by:\n  process didn't exit successfully: `%s` (signal: 6, SIGABRT: process abort signal)" % program)
        if "--no-fail-fast" not in args:
            sys.exit(101 if code == 101 else 1)
if os.environ.get("DOCTEST_FAILS"):
    note("   Doc-tests one\nerror: doctest failed, to rerun pass `-p one --doc`")
    failed.append("doc")
if failed and not os.environ.get("NO_TOTAL"):
    note("\x1b[1m\x1b[91merror\x1b[0m: %d target%s failed:" % (len(failed), "" if len(failed) == 1 else "s"))
    for name in failed:
        note("    `-p %s --lib`" % name)
sys.exit(int(os.environ.get("CARGO_ENDS", 101)) if failed else 0)
'''
ALL = ("test", "--workspace", "--no-fail-fast")

# The behaviour suite: files.json is {file: {test: [what each run does]}}. "text" fails
# without a browser. The real supervisor is tested in scripts/run-node-tests.test.mjs.
SUITE = r'''#!@PYTHON@
import json, os, signal, sys, time
root = os.getcwd()
plan = json.load(open(root + "/files.json"))
args = sys.argv[1:]
assert not args or (args[0] == "file" and len(args) == 2), args
files = args[1:] or sorted(plan)
log = root + "/starts.jsonl"
earlier = [json.loads(line) for line in open(log)] if os.path.exists(log) else []
with open(log, "a") as out:
    out.write(json.dumps({"files": files, "mark": os.environ.get("MARK")}) + "\n")
tests, code, complete = [], 0, not os.environ.get("CUT")
kinds = {"fail": "testCodeFailure", "text": "testCodeFailure", "timeout": "testTimeoutFailure", "crash": "uncaughtException",
         "parent": "subtestsFailed"}
for file in files:
    before = sum(file in start["files"] for start in earlier)
    for name, runs in plan[file].items():
        does = runs[min(before, len(runs) - 1)]
        if does == "kill":
            os.kill(os.getpid(), signal.SIGKILL)
        if does == "hang":
            time.sleep(60)
        if does == "gone":
            continue
        outcome = {"ok": "passed", "skip": "skipped"}.get(does, "failed")
        print(name, outcome, flush=True)
        test = {"file": os.path.realpath(os.environ.get("OTHER_FILE") or file), "path": name.split(" > "), "line": 1, "column": 1,
                "outcome": outcome, "browser": does != "text"}
        if outcome == "failed":
            code = 1
            test.update(type=kinds[does], text="Error: <not> there\n    at x")
        tests.append(test)
report = os.environ.get("NODE_TEST_GUARD_REPORT")
if report and not os.environ.get("NO_LIST"):
    with open(report, "w") as out:
        out.write("{" if os.environ.get("BAD_LIST") else json.dumps(
            {"complete": complete, "files": [os.path.realpath(file) for file in files], "tests": tests}))
sys.exit(int(os.environ.get("SUITE_ENDS", code)))
'''


class RepeatFailedTestTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.temp = self.root / "temp"
        self.temp.mkdir()
        self.summary = self.root / "summary.md"
        self.put(self.root / "cargo", CARGO)
        self.env = {"PATH": f"{self.root}:{os.environ['PATH']}", "GITHUB_EVENT_NAME": "merge_group", "MARK": "kept",
                    "GITHUB_JOB": "a-job", "GITHUB_STEP_SUMMARY": str(self.summary), "RUNNER_TEMP": str(self.temp)}

    def put(self, path, text):
        path.write_text(text.replace("@PYTHON@", sys.executable))
        path.chmod(0o755)

    def program(self, name, tests):
        folder = self.root / "programs" / name
        folder.mkdir(parents=True)
        (self.root / "packages" / name).mkdir(parents=True)
        self.put(folder / f"{name}-0a1b", PROGRAM)
        (folder / "tests.json").write_text(json.dumps(tests))

    def starts(self, name):
        log = self.root / "programs" / name / "starts.jsonl"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def command(self, args):
        return [sys.executable, "-I", str(SCRIPT), "cargo", *args]

    def run_script(self, *args, cwd=None, **env):
        return subprocess.run(self.command(args), cwd=cwd or self.root, env={**self.env, **env},
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=50)

    def cargo_calls(self):
        return [json.loads(line) for line in (self.root / "cargo.jsonl").read_text().splitlines()]

    def report(self):
        path = self.temp / "repeated-tests/repeated-tests.json"
        return json.loads(path.read_text()) if path.exists() else None

    def assert_kept(self, done, why, result=101):
        """The first result, one Cargo call, a reason, and no report of a repeat."""
        self.assertEqual(done.returncode, result, done.stdout)
        self.assertEqual(len(self.cargo_calls()), 1)
        self.assertIn("the first result stays: ", done.stdout)
        self.assertIn(why, done.stdout)
        self.assertNotIn("::warning", done.stdout)
        self.assertFalse(self.summary.exists())
        self.assertIsNone(self.report())

    def test_a_run_without_a_failure_is_left_alone(self):
        self.program("one", {"a": ["ok"]})
        done = self.run_script(*ALL)
        self.assertEqual(done.returncode, 0)
        self.assertEqual(self.cargo_calls(), [list(ALL)])
        self.assertNotIn("repeat", done.stdout)
        self.assertEqual(list(self.temp.iterdir()), [])

    def test_one_failure_then_pass_goes_on_and_is_named(self):
        self.program("one", {"api::a": ["ok"], "api::b": ["fail", "ok"]})
        done = self.run_script("test", "--workspace", "--features", "x", "--no-fail-fast", "api", "--", "--test-threads=8")
        self.assertEqual(done.returncode, 0, done.stdout)
        first, second = self.starts("one")
        self.assertEqual(first["ran"], ["api::a", "api::b"])
        self.assertEqual(second["ran"], ["api::b"])
        self.assertEqual(second["args"], ["--test-threads", "8", "api::b", "--exact"])
        # The same folder and environment.
        self.assertEqual((second["cwd"], second["mark"]), (first["cwd"], first["mark"]))
        self.assertEqual(second["mark"], "kept")
        call = self.cargo_calls()[1]
        self.assertEqual(call[:2] + call[3:], ["test", "--config", "--workspace", "--features", "x", "--no-fail-fast",
                                             "--", "--test-threads", "8", "api::b", "--exact"])
        self.assertRegex(done.stdout, r"(?m)^::warning title=Repeated test::api::b failed in a-job ")
        self.assertLess(done.stdout.index("::warning"), done.stdout.rindex("running 1 test"))
        summary = self.summary.read_text()
        self.assertIn("<tr><td>a-job</td><td><code>api::b</code></td><td><pre>", summary)
        self.assertIn("&lt;src&gt; | &quot;x&quot;:&#10;&#10;assertion failed</pre>", summary)
        self.assertIn("the repeat passed", summary)
        self.assertEqual(self.report(), {"job": "a-job", "tests": [
            {"test": "api::b", "program": "one-0a1b", "repeat": "passed",
             "command": "cargo test --workspace --features x --no-fail-fast api -- --test-threads=8"}]})

    def test_a_second_failure_fails_and_is_still_named(self):
        self.program("one", {"b": ["fail"], "c": ["fail", "ok"]})
        done = self.run_script(*ALL)
        self.assertEqual(done.returncode, 101, done.stdout)
        # One repeat, and none after it.
        self.assertEqual([start["ran"] for start in self.starts("one")], [["b", "c"], ["b"]])
        self.assertEqual([test["repeat"] for test in self.report()["tests"]], ["failed", "not finished"])
        self.assertEqual(done.stdout.count("::warning"), 2)
        self.assertIn("the repeat failed", self.summary.read_text())

    def test_after_a_failure_that_counts_nothing_is_repeated(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assertEqual(self.run_script(*ALL, BUILD_FAILS="1").returncode, 101)
        done = self.run_script(*ALL)
        self.assertEqual(done.returncode, 101)
        self.assertIn("this job already has a failure that counts", done.stdout)
        self.assertEqual(len(self.starts("one")), 1)

    def test_two_failures_are_repeated_and_three_are_not(self):
        self.program("one", {"a": ["fail", "ok"], "b": ["fail", "ok"]})
        self.assertEqual(self.run_script(*ALL).returncode, 0)
        self.assertEqual([start["ran"] for start in self.starts("one")], [["a", "b"], ["a"], ["b"]])
        self.program("two", {"c": ["fail", "ok"]})
        # The third failure of the job, in a later command.
        done = self.run_script(*ALL)
        self.assertEqual(done.returncode, 101)
        self.assertIn("3 tests failed in this job", done.stdout)
        self.assertEqual(len(self.starts("two")), 1)

    def test_three_failures_in_one_command(self):
        self.program("one", {name: ["fail", "ok"] for name in "abc"})
        self.assert_kept(self.run_script(*ALL), "3 tests failed in this job")

    def test_compile_error(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, BUILD_FAILS="1"), "the build failed")
        self.assertEqual(self.starts("one"), [])

    def test_a_program_ended_by_a_signal(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.program("two", {"b": ["crash", "ok"]})
        self.assert_kept(self.run_script(*ALL), "without a normal test result")

    def test_cargo_ended_by_something_else(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, CARGO_ENDS="124"), "ended with 124", 124)

    def test_a_timeout_stops_the_command_and_repeats_nothing(self):
        self.program("one", {"a": ["fail", "ok"], "b": ["hang"]})
        process = subprocess.Popen(self.command(ALL), cwd=self.root, env=self.env,
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.addCleanup(process.stdout.close)
        deadline = time.monotonic() + 30
        while not self.starts("one") and time.monotonic() < deadline:
            time.sleep(0.05)
        time.sleep(0.2)
        process.send_signal(signal.SIGTERM)
        self.assertEqual(process.wait(30), 128 + signal.SIGTERM)
        self.assertEqual(len(self.cargo_calls()), 1)
        self.assertIsNone(self.report())

    def test_output_is_passed_on_while_the_command_runs(self):
        self.program("one", {"a": ["ok"], "b": ["hang"]})
        process = subprocess.Popen(self.command(ALL), cwd=self.root, env=self.env,
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.wait, 30)
        self.addCleanup(process.terminate)
        self.assertTrue(any(line == "test a ... ok\n" for line in iter(process.stdout.readline, "")))
        self.assertIsNone(process.poll())

    def test_any_other_event_only_starts_the_command(self):
        self.program("one", {"a": ["fail", "ok"]})
        plain = subprocess.run(["cargo", *ALL], cwd=self.root, env=self.env, capture_output=True, text=True)
        for event in ("pull_request", "push", "schedule", "workflow_dispatch", ""):
            with self.subTest(event=event):
                (self.root / "programs/one/starts.jsonl").unlink()
                (self.root / "cargo.jsonl").unlink()
                done = subprocess.run(self.command(ALL), cwd=self.root, env={**self.env, "GITHUB_EVENT_NAME": event},
                                      capture_output=True, text=True)
                self.assertEqual((done.returncode, done.stdout, done.stderr),
                                 (101, plain.stdout, plain.stderr))
                self.assertEqual(self.cargo_calls(), [list(ALL)])
                self.assertEqual(list(self.temp.iterdir()), [])
                self.assertFalse(self.summary.exists())

    def test_never_list(self):
        self.program("one", {"a": ["fail", "ok"], "x": ["fail", "ok"]})
        plan = self.root / "programs/one/tests.json"
        for name in ("loader_census_tests::every_row", "provider_install::startup_wiring_tests::a",
                     "redteam::a", "red_team_a", "tests::planted_key_is_caught", "falsify_a", "core_size_a", "cargo_audit::a"):
            with self.subTest(name=name):
                for left in ("cargo.jsonl", "programs/one/starts.jsonl", "temp/repeated-tests/state.json"):
                    (self.root / left).unlink(missing_ok=True)
                # Beside a test that could be repeated, nothing is.
                plan.write_text(json.dumps({"a": ["fail", "ok"], name: ["fail", "ok"]}))
                self.assert_kept(self.run_script(*ALL), f"{name} is never repeated (")

    def test_never_in_the_lab(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, cwd=REPO / "lab/redteam"), "never repeated (red team")
        for left in ("cargo.jsonl", "programs/one/starts.jsonl", "temp/repeated-tests/state.json"):
            (self.root / left).unlink()
        self.assert_kept(self.run_script(*ALL, "--manifest-path", str(REPO / "lab/plan-approval/Cargo.toml")),
                         "never repeated (red team")
        for left in ("cargo.jsonl", "programs/one/starts.jsonl", "temp/repeated-tests/state.json"):
            (self.root / left).unlink()
        # The folder that counts is the package's, not the one the command starts in.
        self.assert_kept(self.run_script(*ALL, "--manifest-path", str(REPO / "lab/redteam/Cargo.toml"),
                                         cwd=REPO / "lab/agent-conformance"), "never repeated (red team")

    def test_agent_conformance_is_not_the_planted_fault_lab(self):
        name = "two_instances_overlap_with_separate_grants"
        self.program("effects", {name: ["fail", "ok"]})
        folder = REPO / "lab/agent-conformance"
        command = ("test", "--locked", "--no-fail-fast", "--test", "effects", name, "--", "--exact")
        done = self.run_script(*command, cwd=folder)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual([start["ran"] for start in self.starts("effects")], [[name], [name]])
        self.assertEqual(self.report()["tests"][0]["repeat"], "passed")

    def test_planted_faults_stay_never_in_agent_conformance(self):
        folder = REPO / "lab/agent-conformance"
        self.program("effects", {"standin_a12_census_catches_planted_leftovers": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, cwd=folder), "is never repeated (red team")
        for left in ("cargo.jsonl", "programs/effects/starts.jsonl", "temp/repeated-tests/state.json"):
            (self.root / left).unlink()
        (self.root / "programs/effects/tests.json").write_text(json.dumps({"a": ["ok"]}))
        # A plain name in the program that checks the planted edits.
        self.program("falsifiers", {"refuses_an_absolute_edit_path": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, cwd=folder), "is never repeated (red team")

    def test_a_name_that_begins_another_name(self):
        self.program("one", {"m::reads": ["fail", "ok"], "m::reads_twice": ["ok", "fail"], "n::m::reads": ["ok", "fail"]})
        done = self.run_script(*ALL)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual([start["ran"] for start in self.starts("one")][1:], [["m::reads"]])

    def test_output_that_ends_in_the_middle(self):
        self.program("one", {"a": ["fail", "ok"]})
        for env, why in (({"CUT": "1"}, "no test summary"), ({"NO_TOTAL": "1"}, "Cargo's own count")):
            with self.subTest(env=env):
                (self.root / "programs/one/starts.jsonl").unlink(missing_ok=True)
                self.assert_kept(self.run_script(*ALL, **env), why)
                (self.root / "cargo.jsonl").unlink()
                (self.temp / "repeated-tests/state.json").unlink()

    def test_a_program_that_leaves_without_a_summary(self):
        self.program("one", {"a": ["ok"], "b": ["leave", "ok"]})
        self.assert_kept(self.run_script(*ALL), "no test summary")

    def test_a_failure_in_the_second_of_two_programs(self):
        # Both programs have a test of this name; only the one that failed runs again.
        self.program("one", {"tests::a": ["ok", "fail"]})
        self.program("two", {"tests::a": ["fail", "ok"], "tests::b": ["ok"]})
        done = self.run_script(*ALL)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(len(self.starts("one")), 1)
        self.assertEqual([start["ran"] for start in self.starts("two")], [["tests::a", "tests::b"], ["tests::a"]])
        self.assertEqual(self.report()["tests"][0]["program"], "two-0a1b")

    def test_programs_that_cargo_did_not_reach_keep_the_result(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.program("two", {"b": ["fail"]})
        self.assert_kept(self.run_script("test", "--workspace"), "others may not have run")
        self.assertEqual(self.starts("two"), [])

    def test_one_program_needs_no_flag(self):
        self.program("one", {"a": ["fail", "ok"], "ab": ["ok"]})
        done = self.run_script("test", "--locked", "-p", "one", "--lib", "a", "--", "--exact")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual([start["ran"] for start in self.starts("one")], [["a"], ["a"]])
        # What the workflow's own check of such a step reads.
        self.assertRegex(done.stdout, r"(?m)^test result: ok\. 1 passed; 0 failed;")

    def test_a_documentation_test_is_not_repeated(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, DOCTEST_FAILS="1"), "documentation test")

    def test_an_option_it_does_not_know(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, "--", "--shuffle"), "--shuffle is not known")

    def test_no_place_for_a_report_means_no_repeat(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script(*ALL, GITHUB_STEP_SUMMARY=""), "are needed to report a repeat")
        (self.root / "cargo.jsonl").unlink()
        (self.root / "programs/one/starts.jsonl").unlink()
        (self.temp / "repeated-tests").write_text("in the way")
        self.assert_kept(self.run_script(*ALL), "could not be reported")

    def test_only_cargo_test_is_accepted(self):
        for args in (["true"], ["cargo", "build"], ["cargo"], [],
                     ["./scripts/test-behaviour.sh", "inputs"], ["scripts/other.sh"]):
            done = subprocess.run([sys.executable, "-I", str(SCRIPT), *args], env=self.env, capture_output=True, text=True)
            self.assertEqual((done.returncode, done.stdout), (2, ""), args)


class PageTestsTest(unittest.TestCase):
    """The same rule for the behaviour suite: the file of a failed page test runs once more."""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        (self.root / "scripts").mkdir()
        (self.root / "temp").mkdir()
        self.summary = self.root / "summary.md"
        suite = self.root / "scripts/test-behaviour.sh"
        suite.write_text(SUITE.replace("@PYTHON@", sys.executable))
        suite.chmod(0o755)
        self.env = {"PATH": os.environ["PATH"], "GITHUB_EVENT_NAME": "merge_group", "GITHUB_JOB": "a-job", "MARK": "kept",
                    "GITHUB_STEP_SUMMARY": str(self.summary), "RUNNER_TEMP": str(self.root / "temp")}
        self.command = [sys.executable, "-I", str(SCRIPT), "./scripts/test-behaviour.sh"]

    def run_suite(self, plan, **env):
        for left in ("starts.jsonl", "temp/repeated-tests/state.json"):
            (self.root / left).unlink(missing_ok=True)
        (self.root / "files.json").write_text(json.dumps(plan))
        return subprocess.run(self.command, cwd=self.root, env={**self.env, **env},
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=50)

    def starts(self):
        return [json.loads(line)["files"] for line in (self.root / "starts.jsonl").read_text().splitlines()]

    def report(self):
        path = self.root / "temp/repeated-tests/repeated-tests.json"
        return json.loads(path.read_text()) if path.exists() else None

    def assert_kept(self, done, why, result=1):
        self.assertEqual(done.returncode, result, done.stdout)
        self.assertEqual(len(self.starts()), 1)
        self.assertIn("the first result stays: ", done.stdout)
        self.assertIn(why, done.stdout)
        self.assertNotIn("::warning", done.stdout)
        self.assertFalse(self.summary.exists())
        self.assertIsNone(self.report())

    def test_only_the_failed_file_runs_again_and_is_named(self):
        name = "a pre-send failure can be reviewed again without reconnecting in chromium"
        done = self.run_suite({"one.test.mjs": {"a": ["ok"]}, "two.test.mjs": {name: ["fail", "ok"], "b": ["ok"]}})
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(self.starts(), [["one.test.mjs", "two.test.mjs"], ["two.test.mjs"]])
        self.assertIn(f"::warning title=Repeated test::two.test.mjs: {name} failed in a-job ", done.stdout)
        self.assertLess(done.stdout.index("::warning"), done.stdout.rindex(f"{name} passed"))
        summary = self.summary.read_text()
        self.assertIn(f"<tr><td>a-job</td><td><code>two.test.mjs: {name}</code></td><td><pre>Error: &lt;not&gt; there&#10;", summary)
        self.assertIn("the repeat passed", summary)
        self.assertEqual(self.report(), {"job": "a-job", "tests": [
            {"test": f"two.test.mjs: {name}", "program": "two.test.mjs", "repeat": "passed", "command": "./scripts/test-behaviour.sh"}]})

    def test_a_second_failure_fails(self):
        done = self.run_suite({"one": {"a": ["fail"]}, "two": {"b": ["fail", "ok"]}})
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertEqual(self.starts(), [["one", "two"], ["one"]])
        self.assertEqual([test["repeat"] for test in self.report()["tests"]], ["failed", "not finished"])

    def test_the_repeat_must_pass_the_same_test(self):
        for again in ("skip", "gone"):
            with self.subTest(again=again):
                self.assertEqual(self.run_suite({"one": {"a": ["fail", again], "b": ["ok"]}}).returncode, 1)
                self.assertEqual(len(self.starts()), 2)
        # Another test that fails in the repeat is a failure too.
        self.assertEqual(self.run_suite({"one": {"a": ["fail", "ok"], "b": ["ok", "fail"]}}).returncode, 1)

    def test_two_failures_in_one_file_are_one_repeat(self):
        done = self.run_suite({"one": {"a": ["fail", "ok"], "p > b": ["fail", "ok"], "p": ["parent", "ok"]}})
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(self.starts(), [["one"], ["one"]])
        self.assertEqual([(test["test"], test["repeat"]) for test in self.report()["tests"]],
                         [("one: a", "passed"), ("one: p > b", "passed")])

    def test_three_failures(self):
        self.assert_kept(self.run_suite({"one": {"a": ["fail", "ok"], "b": ["fail", "ok"]}, "two": {"c": ["fail", "ok"]}}),
                         "3 tests failed in this job")

    def test_rules_about_the_text_and_planted_faults(self):
        page = {"one": {"a": ["fail", "ok"]}}
        self.assert_kept(self.run_suite({**page, "two": {"the shipped words are current": ["text", "ok"]}}), "is never repeated (not a page test")
        for name in ("each wired v3 row names a call on the cited source line", "the launch census is complete",
                     "R1: six layout breaks fail in chromium", "a real source mutation is seen"):
            with self.subTest(name=name):
                self.assert_kept(self.run_suite({**page, "two": {name: ["fail", "ok"]}}), f"two: {name} is never repeated (")

    def test_a_crash_or_a_timeout(self):
        for does in ("crash", "timeout"):
            with self.subTest(does=does):
                self.assert_kept(self.run_suite({"one": {"a": [does, "ok"]}}), "a crash or a timeout is not repeated")
        self.assert_kept(self.run_suite({"one": {"a": ["kill", "ok"]}}), "ended with 137", 137)
        self.assert_kept(self.run_suite({"one": {"a": ["fail", "ok"]}}, SUITE_ENDS="124"), "ended with 124", 124)

    def test_a_list_that_cannot_be_used(self):
        plan = {"one": {"a": ["fail", "ok"]}}
        for env, why in (({"NO_LIST": "1"}, "no readable list"), ({"BAD_LIST": "1"}, "no readable list"), ({"CUT": "1"}, "cut off"),
                         ({"OTHER_FILE": "helper"}, "not in one of the files"), ({"GITHUB_STEP_SUMMARY": ""}, "needed to report")):
            with self.subTest(env=env):
                self.assert_kept(self.run_suite(plan, **env), why)
        self.assert_kept(self.run_suite({"one": {"a": ["ok"]}}, SUITE_ENDS="1"), "no failed test was named")

    def test_a_stopped_run_repeats_nothing(self):
        (self.root / "files.json").write_text(json.dumps({"one": {"a": ["fail", "ok"], "b": ["hang"]}}))
        process = subprocess.Popen(self.command, cwd=self.root, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        deadline = time.monotonic() + 30
        while not (self.root / "starts.jsonl").exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        process.send_signal(signal.SIGTERM)
        self.assertEqual(process.wait(30), 128 + signal.SIGTERM)
        self.assertEqual(len(self.starts()), 1)
        self.assertIsNone(self.report())

    def test_any_other_event_only_starts_the_suite(self):
        for event in ("pull_request", "push", "schedule", "workflow_dispatch", ""):
            with self.subTest(event=event):
                done = self.run_suite({"one": {"a": ["fail", "ok"]}}, GITHUB_EVENT_NAME=event)
                self.assertEqual((done.returncode, done.stdout), (1, "a failed\n"))
                self.assertEqual(self.starts(), [["one"]])
                self.assertEqual(list((self.root / "temp").iterdir()), [])


class WorkflowTest(unittest.TestCase):
    """Where ci.yml uses the script, and that each of those jobs uploads its list."""

    def test_jobs_and_upload(self):
        source = (REPO / ".github/workflows/ci.yml").read_text()
        parts = re.split(r"(?m)^  ([a-z0-9-]+):\n", source.split("\njobs:\n", 1)[1])
        jobs = dict(zip(parts[1::2], parts[2::2]))
        self.assertEqual(tuple(job for job in jobs if "repeat-failed-test.py" in jobs[job]), JOBS)
        for job in JOBS:
            with self.subTest(job=job):
                upload, = [step for step in jobs[job].split("\n      - ") if step.startswith("name: save the list of repeated tests\n")]
                self.assertEqual(re.sub(r"(?m)^ *#.*\n", "", upload).strip().split("\n"), [
                    "name: save the list of repeated tests",
                    "        if: always() && github.event_name == 'merge_group'",
                    "        uses: actions/upload-artifact@330a01c490aca151604b8cf639adc76d48f6c5d4 # v5",
                    "        with:",
                    "          name: repeated-tests-${{ github.job }}",
                    "          path: ${{ runner.temp }}/repeated-tests/repeated-tests.json",
                    "          if-no-files-found: ignore"])
                self.assertLess(jobs[job].rindex("repeat-failed-test.py"), jobs[job].index(upload))
        # The rows that are about planted edits, and the job of the planted-fault lab, stay plain.
        rows, = [step for step in jobs["lab-standin"].split("\n      - ") if step.startswith("name: stand-in sibling rule falsifier rows\n")]
        self.assertNotIn("repeat-failed-test.py", rows)


if __name__ == "__main__":
    unittest.main()
