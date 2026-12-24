#!/usr/bin/env python3
"""scripts/repeat-failed-test.py with small stand-ins for Cargo, libtest programs and the behaviour suite,
and once with the real Cargo."""
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / "scripts/repeat-failed-test.py"
# Every page test file that may run once more in the merge queue. Before a file is added, read it and its
# helper files: no test in it may put a fault in and demand that it is seen, or compare with an earlier version.
# walletconnect-relay-fixture only imports the browser helper; it starts none, so its test is not repeated either.
PAGES_THAT_MAY_REPEAT = [
    "scripts/assistant-edit-resubmit.test.mjs",
    "scripts/browser-startup-status-chromium.test.mjs",
    "scripts/home-keys.test.mjs",
    "scripts/home-request-toast-theme.test.mjs",
    "scripts/inbox-refusal-text.test.mjs",
    "scripts/public-metadata-inbox.test.mjs",
    "scripts/system-channel-choice.test.mjs",
    "scripts/system-wallet-approval.test.mjs",
    "scripts/wallet-runtime-lane.test.mjs",
    "scripts/wallet-signin-chooser.test.mjs",
    "scripts/wallet-signin-lifetime.test.mjs",
    "scripts/wallet-signin-round2.test.mjs",
    "scripts/walletconnect-relay-fixture.test.mjs",
]
JOBS = ("test-behaviour", "lab-standin", "lab-operator-effects-macos", "test-elastos", "test-elastos-agents", "test-capsules")


def load():
    """The script as a module, for its single functions."""
    spec = importlib.util.spec_from_file_location("repeat_failed_test", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# A libtest program. Its folder holds tests.json, {name: [what each run does]}; the last
# entry goes on for ever. Every start is written to starts.jsonl. "say:..." fails with that
# text as the test's own output; "beside:..." passes, and a program it started writes the text.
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
    if does.startswith("beside:"):
        say(does[7:])
        does = "ok"
    say("test %s ... %s" % (name, "ok" if does == "ok" else "FAILED"))
    if does != "ok":
        failed.append(name)
if failed:
    say("\nfailures:\n")
    for name in failed:
        does = plan[name][min(sum(name in start["ran"] for start in earlier), len(plan[name]) - 1)]
        say("---- %s stdout ----\n%s\n" % (name, does[4:] if does.startswith("say:") else
            "thread '%s' panicked at <src> | \"x\":\n\nassertion failed" % name))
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
    source = "%s/programs/%s/source" % (here, name)
    source = open(source).read() if os.path.exists(source) else "unittests src/lib.rs"
    note("\x1b[1m\x1b[92m     Running\x1b[0m %s (%s)" % (source, os.path.relpath(program)))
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

    def program(self, name, tests, source=None):
        folder = self.root / "programs" / name
        folder.mkdir(parents=True)
        (self.root / "packages" / name).mkdir(parents=True)
        self.put(folder / f"{name}-0a1b", PROGRAM)
        (folder / "tests.json").write_text(json.dumps(tests))
        if source:
            (folder / "source").write_text(source)

    def forget(self):
        """As a new job, with the same programs."""
        for left in ("cargo.jsonl", "temp/repeated-tests/state.json", *self.root.glob("programs/*/starts.jsonl")):
            (self.root / left).unlink(missing_ok=True)

    def starts(self, name):
        log = self.root / "programs" / name / "starts.jsonl"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def sources(self):
        """The Rust source of every stand-in test, which the script looks for."""
        names = {name.rpartition("::")[2] for plan in self.root.glob("programs/*/tests.json") for name in json.loads(plan.read_text())}
        (self.root / "tests.rs").write_text("".join(f"#[test]\nfn {name}() {{}}\n\n" for name in sorted(names)))

    def command(self, args):
        self.sources()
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

    def test_output_that_looks_like_cargo_hides_no_second_failure(self):
        program = "programs/one/one-0a1b"
        header = f"     Running unittests src/lib.rs ({program})"
        other = "     Running unittests src/lib.rs (programs/two/two-0a1b)"
        ended = "error: test failed, to rerun pass `-p one --lib`"
        total = "error: 1 target failed:\n    `-p one --lib`"

        def summary(passed, failed, names=()):
            return ("\nfailures:\n" + "".join(f"    {name}\n" for name in names) if names else "") + (
                f"\ntest result: {'FAILED' if failed else 'ok'}. {passed} passed; {failed} failed; 0 ignored; 0 measured; "
                "0 filtered out; finished in 0.00s\n")
        both = ("a", "redteam::x")
        texts = {
            "the first reader's text": f"{header}\nrunning 1 test\nfailures:\n    a\n{summary(0, 1)}\n{ended}",
            "a short list": f"{summary(1, 1, ['a'])}\n{ended}",
            "a short list and an end": f"{summary(1, 1, ['a'])}\n{ended}\n{total}",
            "a whole program that failed": f"{summary(0, 2, both)}\n{ended}\n{other}\n\nrunning 2 tests\n"
                                           "test a ... FAILED\ntest redteam::x ... FAILED\n\nfailures:\n",
            "a whole program that passed": f"{summary(2, 0)}\n{other}\n\nrunning 2 tests\n"
                                           "test a ... FAILED\ntest redteam::x ... FAILED\n\nfailures:\n",
            "another count of Cargo": total,
            "a result": "test redteam::x ... ok",
            "a title": "---- redteam::x stdout ----",
            "a list": "failures:",
            "an inner run": f"running 1 test\ntest b ... ok{summary(1, 0)}",
            "documentation tests": "   Doc-tests one\n\nrunning 0 tests",
            "colours and line ends": f"\x1b[1m{header}\x1b[0m\r\nrunning 1 test\r",
        }
        self.program("one", {})
        for flags in (("--workspace", "--no-fail-fast"), ("-p", "one", "--lib")):
            for name, text in texts.items():
                with self.subTest(name=name, flags=flags):
                    self.forget()
                    plan = {"a": [f"say:{text}", "ok"], "redteam::x": ["fail"]}
                    (self.root / "programs/one/tests.json").write_text(json.dumps(plan))
                    done = self.run_script("test", *flags)
                    self.assert_kept(done, "the first result stays: ")
                    self.assertNotIn("is never repeated", done.stdout)
        # The same text from the only failed test: it is still not understood.
        self.forget()
        (self.root / "programs/one/tests.json").write_text(json.dumps({"a": [f"say:{texts['a list']}", "ok"]}))
        self.assert_kept(self.run_script(*ALL), "is not understood")

    def test_numbers_that_do_not_agree(self):
        script = load()
        cargo = [("--workspace",), ("--no-fail-fast",)]
        whole = ("     Running unittests src/lib.rs (target/debug/deps/one-0a1b)\n\nrunning 4 tests\ntest a ... FAILED\n"
                 "test b - should panic ... ok\ntest c ... ignored, needs a network\ntest d ... ok\n\nfailures:\n\n"
                 "---- a stdout ----\nno\n\n\nfailures:\n    a\n\n"
                 "test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n"
                 "error: test failed, to rerun pass `-p one --lib`\n   Doc-tests one\n\nrunning 0 tests\n\n"
                 "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n"
                 "error: 1 target failed:\n    `-p one --lib`\n")
        self.assertEqual([(one.name, one.program, one.last_lines) for one in script.failures(whole, 101, cargo)],
                         [("a", "target/debug/deps/one-0a1b", ["no"])])
        for old, new in (("running 4", "running 5"), ("2 passed", "3 passed"), ("1 failed;", "2 failed;"), ("1 ignored", "0 ignored"),
                         ("0 measured", "1 measured"), ("test d ... ok\n", ""), ("test d ... ok", "test d ... FAILED"),
                         ("test d ... ok", "test b ... ok"), ("test d ... ok", "test d ... that\nok"),
                         ("    a\n", "    d\n"), ("    a\n", "    a\n    d\n"), ("---- a", "---- d"), ("\nno\n", "\n---- a stdout ----\n"),
                         ("failures:\n\n----", "failures:\nwords\n----"),
                         ("1 target failed", "2 targets failed"), ("    `-p one --lib`", "    `-p two --lib`"),
                         ("\n   Doc-tests", "\nmore\n   Doc-tests"), ("error: test failed, to rerun pass `-p one --lib`\n", ""),
                         ("     Running", "running 1 test\n     Running"), ("finished in 0.00s\n\nerror: 1", "finished in 0.00s\nmore\nerror: 1")):
            with self.subTest(old=old, new=new):
                self.assertIn(old, whole)
                with self.assertRaises(script.KeepResult):
                    script.failures(whole.replace(old, new, 1), 101, cargo)
        first = ("     Running unittests src/lib.rs (target/debug/deps/two-0a1b)\n\nrunning 0 tests\n\n"
                 "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n")
        total = "error: 1 target failed:\n    `-p one --lib`\n"
        one, alone = [("-p", "one"), ("--lib",)], whole[:whole.index("   Doc-tests")]
        self.assertEqual(len(script.failures(first + whole, 101, cargo)), 1)
        self.assertEqual(len(script.failures(alone, 101, one)), 1)
        for name, output, options in (("words after a program", first + "words\n" + whole, cargo), ("two counts of Cargo", whole + total, cargo),
                                      ("a second program", first + alone, one), ("a count that Cargo does not write", alone + total, one)):
            with self.subTest(name=name), self.assertRaises(script.KeepResult):
                script.failures(output, 101, options)

    def test_a_test_that_starts_its_own_program_again(self):
        done = "\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s\n"
        for beside in (f"\nrunning 1 test\ntest b ... ok{done}", "\nrunning 1 test\nsome words"):
            with self.subTest(beside=beside):
                self.forget()
                shutil.rmtree(self.root / "programs", ignore_errors=True)
                shutil.rmtree(self.root / "packages", ignore_errors=True)
                self.program("one", {"a": ["fail", "ok"], "b": [f"beside:{beside}", "ok"]})
                result = self.run_script(*ALL)
                self.assertEqual(result.returncode, 0, result.stdout)
        for beside in (f"\nrunning 1 test{done}", "test b ... ok", "running 2 tests", done, "words test c ... FAILED"):
            with self.subTest(beside=beside):
                self.forget()
                for left in (self.summary, self.temp / "repeated-tests/repeated-tests.json"):
                    left.unlink(missing_ok=True)
                (self.root / "programs/one/tests.json").write_text(json.dumps({"a": ["fail", "ok"], "b": [f"beside:{beside}", "ok"]}))
                self.assert_kept(self.run_script(*ALL), "the first result stays: ")

    def test_the_repeat_ran_this_one_test_and_it_passed(self):
        script = load()
        failure = script.Failure("m::a", "one-0a1b", [])

        def run(name="m::a", verdict="ok", started="1 test", counts=(1, 0, 0, 0)):
            return (f"\nrunning {started}\ntest {name} ... {verdict}\n\ntest result: ok. {counts[0]} passed; {counts[1]} failed; "
                    f"{counts[2]} ignored; {counts[3]} measured; 3 filtered out; finished in 0.00s\n\n")
        none = "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.00s\n\n"
        for name, output in (("alone", run()), ("beside empty runs", none + run() + none), ("that should panic", run("m::a - should panic")),
                             ("with colours", run(verdict="\x1b[32mok\x1b[0m").replace("test result: ok", "test result: \x1b[32mok\x1b[0m")),
                             ("with other line ends", run().replace("\n", "\r\n"))):
            with self.subTest(passed=name):
                self.assertIs(script.repeat_passed(0, output, failure), True)
        for name, result, output in (
                ("Cargo failed", 101, run()), ("the output is not complete", 0, None), ("no test ran", 0, none),
                ("it was ignored", 0, run(verdict="ignored", counts=(0, 0, 1, 0))),
                ("a summary that does not say passed", 0, run(counts=(0, 0, 1, 0))),
                ("no summary", 0, run().split("\n\n")[0]),
                ("two tests in the program", 0, run(started="2 tests")),
                ("a second program that gave no summary", 0, run() + "\nrunning 3 tests\n"),
                ("another test", 0, run("m::b")), ("a longer name", 0, run("m::a_b")), ("the end of the name", 0, run("a")),
                ("the test twice", 0, run().replace("\n\n", "\ntest m::a ... ok\n\n", 1)),
                ("two programs", 0, run() + run()), ("a summary of two", 0, run(counts=(2, 0, 0, 0)))):
            with self.subTest(not_passed=name):
                self.assertIs(script.repeat_passed(result, output, failure), False)

    def limited(self, limit, args, cwd=None, env=None):
        """The script with another limit for the output it keeps."""
        self.sources()
        start = ("import importlib.util, sys\nspec = importlib.util.spec_from_file_location('script', sys.argv[1])\n"
                 "script = importlib.util.module_from_spec(spec)\nspec.loader.exec_module(script)\n"
                 "script.MOST_KEPT = int(sys.argv[2])\nsys.exit(script.main(sys.argv[3:]))")
        return subprocess.run([sys.executable, "-I", "-c", start, str(SCRIPT), str(limit), *args], cwd=cwd or self.root, env=env or self.env,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=50)

    def test_kept_output_has_a_limit(self):
        self.assertLessEqual(load().MOST_KEPT, 64 << 20)
        words = "x" * 200_000
        self.program("one", {"a": [f"say:{words}", "ok"]})
        done = self.limited(100_000, ["cargo", *ALL])
        self.assert_kept(done, "too long to keep")
        self.assertIn(words, done.stdout)  # It is still passed on.
        self.forget()
        done = self.limited(1_000_000, ["cargo", *ALL])
        self.assertEqual(done.returncode, 0, done.stdout)
        # The reports show the start of a long line.
        self.assertLess(self.summary.stat().st_size, 2_000)

    def test_a_report_is_written_whole(self):
        script = load()
        with mock.patch.dict(os.environ, self.env):
            job = script.Job()
            job.tests = [{"test": "a"}]
            job.save(closed=False)
            job.write_report()
            before = {path: path.read_text() for path in (job.state, job.report)}
            job.failed, job.tests = 2, [{"test": "b"}]
            seen = []

            def killed(new, path):
                # What a kill at this moment leaves: the old text in its place and the whole new one beside it.
                seen.append(path)
                self.assertEqual(path.read_text(), before[path])
                json.loads(Path(new).read_text())
                self.assertEqual(Path(new).parent, path.parent)
                raise KeyboardInterrupt
            with mock.patch.object(script.os, "replace", killed):
                for write in (lambda: job.save(closed=True), job.write_report):
                    self.assertRaises(KeyboardInterrupt, write)
            self.assertEqual(seen, [job.state, job.report])
            self.assertEqual({path: path.read_text() for path in before}, before)
            job.save(closed=True)
            job.write_report()
            again = script.Job()
            self.assertEqual((again.failed, again.closed, again.tests), (2, True, [{"test": "b"}]))
            self.assertEqual(sorted(path.name for path in job.state.parent.iterdir()), ["repeated-tests.json", "state.json"])

    def test_never_by_the_program_or_the_file(self):
        script = load()
        folder = REPO / "elastos/crates"
        for name in script.NEVER_PROGRAMS:
            self.assertEqual(len(list(folder.glob(f"*/tests/{name}.rs"))), 1, name)
        cases = [(name, f"tests/{name}.rs", "fail") for name in script.NEVER_PROGRAMS]
        cases += [("other_closed_list", "tests/other_closed_list.rs", "fail"), ("plain", "tests/start_census.rs", "fail"),
                  # The program's file is in the output of Cargo, the test's own in its panic.
                  ("one", None, "say:thread 'a' panicked at crates/elastos-server/src/start_census_tests.rs:12:5:\nno")]
        for name, source, does in cases:
            with self.subTest(name=name):
                self.forget()
                shutil.rmtree(self.root / "programs", ignore_errors=True)
                shutil.rmtree(self.root / "packages", ignore_errors=True)
                self.program(name, {"row_1_manifest_resources": [does, "ok"]}, source)
                self.assert_kept(self.run_script(*ALL), "row_1_manifest_resources is never repeated (")
        # The name of the program counts without the file, and the file without the program.
        found = script.Failure("a", "deps/pictures-0a1b", [], ("src/lib.rs",)), script.Failure("a", "deps/one-0a1b", [], ("tests/pictures.rs",))
        for failure in found:
            self.assertIn("one answer", script.CargoTests(None, []).never(failure))
        tests = script.CargoTests(None, [])
        tests.cargo = [("--manifest-path", str(REPO / "elastos/Cargo.toml"))]
        self.assertIsNone(tests.never(script.Failure("the_built_program_rolls_back_a_release_that_dies_or_never_becomes_healthy",
                                                     "deps/one-0a1b", [], ("tests/update_rollback.rs",))))

    def test_a_rust_test_that_plants_a_fault_under_a_plain_name(self):
        self.program("one", {"tests::the_guard_works": ["fail", "ok"]})
        source = self.root / "src/deep/guard.rs"
        source.parent.mkdir(parents=True)
        command = self.command(ALL)
        (self.root / "tests.rs").unlink()

        def run(text):
            self.forget()
            for left in (self.summary, self.temp / "repeated-tests/repeated-tests.json"):
                left.unlink(missing_ok=True)
            source.write_bytes(text if isinstance(text, bytes) else text.encode())
            return subprocess.run(command, cwd=self.root, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=50)
        plain = "/// A sentence.\n#[test]\nfn the_guard_works() {\n    assert!(guard());\n}\n"
        other = "\n#[tokio::test]\nasync fn another() {\n    let mutant = 1;\n}\n"
        # Another test's fault, before or after it, is not this test's.
        self.assertEqual(run(other + "\n" + plain + other).returncode, 0)
        for name, text in (
                ("in its text", plain.replace("guard()", "refuses(planted_key())")), ("in its comment", plain.replace("A sentence", "Falsifier: x")),
                ("a note about it", plain.replace("A sentence", "Catches: x")), ("in a helper beside it", plain + "\nfn sabotage() {}\n"), ("another word", plain.replace("guard()", "guard(MUTATED)")),
                ("a second test of this name", plain + "\nmod more {\n    #[test]\n    fn the_guard_works() { oracle() }\n}\n")):
            with self.subTest(name=name):
                self.assert_kept(run(text), "tests::the_guard_works is never repeated (red team and planted faults: its source says ")
        self.assert_kept(run(plain.replace("guard()", 'include_str!("lib.rs").is_empty()')), "a rule about the source")
        self.assert_kept(run(other), "its source was not found")
        self.assert_kept(run(plain.encode() + b"\xff"), "its source cannot be read")
        # Build output and other people's packages are not the source.
        source.unlink()
        (self.root / "target").mkdir()
        source = self.root / "target/guard.rs"
        self.assert_kept(run(plain), "its source was not found")

    def test_rust_tests_that_plant_a_fault(self):
        script = load()
        for name in ("operations_table_row_check_refuses_each_bad_table", "a_short_marker_fingerprint_is_forged"):
            folder = REPO / ("capsules/wallet-provider" if "table" in name else "elastos")
            self.assertIsNone(script.never(name))
            self.assertIn("planted faults: its source says", script.planted_rust(name, folder))

    def test_a_pattern_can_name_more_than_one_program(self):
        self.program("one", {"a": ["fail", "ok"]})
        self.assert_kept(self.run_script("test", "-p", "o*", "--lib"), "others may not have run")
        self.forget()
        self.assert_kept(self.run_script("test", "-p", "one", "--test", "o?e"), "others may not have run")

    def test_with_the_real_cargo(self):
        """The words of the real Cargo and libtest, and its `runner` setting."""
        project = self.root / "project"
        (project / "src").mkdir(parents=True)
        (project / "tests").mkdir()
        shutil.copy(REPO / "rust-toolchain.toml", project)
        (project / "Cargo.toml").write_text('[package]\nname = "tiny"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n')
        real = {**self.env, "PATH": os.environ["PATH"], "CARGO_TARGET_DIR": str(self.root / "target"),
                **{name: os.environ[name] for name in ("HOME", "CARGO_HOME", "RUSTUP_HOME") if name in os.environ}}
        (project / "src/lib.rs").write_text("")
        if not shutil.which("cargo") or subprocess.run(["cargo", "check", "--offline"], cwd=project, env=real, capture_output=True).returncode:
            self.skipTest("there is no cargo here that compiles an empty library")
        (project / "src/lib.rs").write_text('''//! ```
//! assert_eq!(tiny::first("doc"), true);
//! ```
/// ```no_run
/// tiny::first("x");
/// ```
pub fn first(name: &str) -> bool {
    std::fs::OpenOptions::new().write(true).create_new(true)
        .open(std::path::Path::new(env!("CARGO_TARGET_DIR")).join(name)).is_ok()
}
#[cfg(test)]
mod tests {
    #[test]
    fn once() { assert!(!super::first("once"), "not there yet"); }
    #[test]
    fn once_more() {}
    #[test]
    #[should_panic(expected = "good")]
    fn panics() { if !super::first("panics") { panic!("good") } }
    #[test]
    #[ignore = "with a reason"]
    fn later() {}
}
''')
        (project / "tests/other.rs").write_text("#[test]\nfn once() {}\n")

        def run(*args):
            return subprocess.run([sys.executable, "-I", str(SCRIPT), "cargo", "test", "--offline", *args], cwd=project, env=real,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=300)
        done = run("--workspace", "--no-fail-fast")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("error: 1 target failed:", done.stdout)
        tests = self.report()["tests"]
        self.assertEqual([(test["test"], test["repeat"]) for test in tests], [("tests::once", "passed"), ("tests::panics", "passed")])
        self.assertTrue(all(re.fullmatch(r"tiny-[0-9a-f]{16}", test["program"]) for test in tests))
        self.assertIn("src/lib.rs:", self.summary.read_text())
        # Each repeat ran one test in one program.
        repeats = done.stdout.split("::warning")[-1]
        self.assertEqual(re.findall(r"(?m)^running .*", repeats).count("running 1 test"), 2, repeats)
        # One program, and a test that writes a false end before a second failure.
        self.summary.unlink()
        for left in ("state.json", "repeated-tests.json"):
            (self.temp / "repeated-tests" / left).unlink()
        (project / "src/lib.rs").write_text('''#[test]
fn a() {
    println!("failures:\\n    a\\n\\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\\n");
    println!("error: test failed, to rerun pass `-p tiny --lib`");
    assert!(std::fs::create_dir(std::path::Path::new(env!("CARGO_TARGET_DIR")).join("a")).is_err());
}
#[test]
fn b() { panic!("always") }
''')
        done = run("-p", "tiny", "--lib")
        self.assertEqual(done.returncode, 101, done.stdout)
        self.assertRegex(done.stdout, "the first result stays: the (list of failed tests|test summary of a program) does not agree")
        self.assertIsNone(self.report())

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
        for file in plan:
            if not (self.root / file).exists():
                (self.root / file).write_text("test('a page', async () => {});\n")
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

    def test_a_guard_by_the_name_of_its_file(self):
        for file in ("bus-closed-list.test.mjs", "v3-census.test.mjs", "tcp-tripwire.test.mjs", "home-source-gate.test.mjs"):
            with self.subTest(file=file):
                self.assert_kept(self.run_suite({file: {"a": ["fail", "ok"]}}), f"{file}: a is never repeated (")

    def test_a_page_test_that_plants_a_fault_under_a_plain_name(self):
        file, helper = self.root / "scripts/one.test.mjs", self.root / "scripts/lib/helper.mjs"
        helper.parent.mkdir()
        plain = "import { open } from './lib/helper.mjs';\nawait import('./lib/helper.mjs?v=1');\ntest('3px site', async () => { await open(); });\n"
        clean = "export const open = () => {};\n"

        def run():
            for left in (self.summary, self.root / "temp/repeated-tests/repeated-tests.json"):
                left.unlink(missing_ok=True)
            return self.run_suite({"scripts/one.test.mjs": {"3px site": ["fail", "ok"]}})
        file.write_text(plain)
        helper.write_text(clean)
        self.assertEqual(run().returncode, 0)
        signs = ("await assert.rejects(check(page));", "assert.throws(() => check(seen));", "const { rejects } = assert;", "const mutate = text => text;",
                 "new Mutant()", "sabotage(page)", "// a planted 3px label", "label = 'Site in Browser:'; // the variant", "// the approval oracle",
                 "const brokenView = 1;", "// six layout breaks", "'must fail the independent check'", "// this should be caught", "// falsifier", "// it is caught",
                 "historicalTestSource('a:b')", "process.env.VIEW_BEFORE", "execFileSync('git', ['show', ref])", "import('data:text/javascript,1')",
                 "await import(changed)", "await import(`${made}`)", "route.fulfill({ response, body })", "test('control: x', run)", "// on purpose")
        for text in signs:
            for path, others in ((file, plain), (helper, clean)):
                with self.subTest(text=text, file=path.name):
                    path.write_text(others + text + "\n")
                    done = run()
                    self.assert_kept(done, "scripts/one.test.mjs: 3px site is never repeated (")
                    self.assertIn("planted faults: its source says ", done.stdout)
                    path.write_text(others)
        for name, change in (("not text", lambda: helper.write_bytes(b"\xff")), ("not there", helper.unlink)):
            with self.subTest(name=name):
                change()
                self.assert_kept(run(), "its source cannot be read")
        self.assertIn("its source cannot be read", load().planted_page("scripts/none.test.mjs", self.root))

    def test_every_present_page_test(self):
        """Prints for each file of the suite that can start a browser, or cannot be read, whether it may run once more."""
        script = load()
        command, = re.findall(r"(?m)^exec node scripts/run-node-tests\.mjs (elastos/.*)$", (REPO / "scripts/test-behaviour.sh").read_text())
        files = []
        for pattern in command.split():
            found = sorted(str(path.relative_to(REPO)) for path in REPO.glob(pattern))
            self.assertTrue(found, pattern)
            files += found
        may, may_not = [], []
        for file in files:
            try:
                sources = script.page_sources(file, REPO)
                starts = REPO / "scripts/lib/browser-launch-recovery.mjs" in sources  # Only this module notes that a test started one.
            except (OSError, ValueError):
                starts = True
            if starts and "node:test" in (REPO / file).read_text():
                reason = script.planted_page(file, REPO)
                (may_not if reason else may).append(file)
                print(f"{'may not be repeated' if reason else 'may be repeated'}: {file}{f' ({reason})' if reason else ''}")
        self.assertEqual(sorted(may), PAGES_THAT_MAY_REPEAT, "read a new file as the comment above the list says, then add it there")
        for name in ("view-origin", "view-round3", "view-round4", "view-round5", "view-live-needs", "view-layout"):
            self.assertIn(f"scripts/wallet-connection-{name}.test.mjs", may_not)

    def test_a_parent_whose_failed_subtest_is_missing(self):
        self.assert_kept(self.run_suite({"one": {"a": ["fail", "ok"], "p": ["parent", "ok"]}}), "p has a failed subtest that is not in the list")
        self.assert_kept(self.run_suite({"one": {"a": ["fail", "ok"], "p": ["parent", "ok"], "p > b": ["ok"]}, "two": {"p > b": ["fail", "ok"]}}),
                         "p has a failed subtest that is not in the list")

    def test_a_list_that_is_too_long(self):
        script = load()
        (self.root / "files.json").write_text(json.dumps({"one": {"a": ["ok"]}}))
        for limit, readable in ((10, False), (1_000_000, True)):
            script.MOST_KEPT = limit

            class Suite:
                @staticmethod
                def run(command, **more):
                    done = subprocess.run(command, cwd=self.root, env={**self.env, **more}, capture_output=True)
                    return done.returncode, None
            result, report = script.PageTests(Suite, ["./scripts/test-behaviour.sh"]).first()
            self.assertEqual((result, report is not None), (0, readable))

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
