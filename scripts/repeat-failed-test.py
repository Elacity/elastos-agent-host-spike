#!/usr/bin/env python3
"""Run a test command; in the merge queue repeat a failed test once, alone, and name it.

    python3 -I scripts/repeat-failed-test.py cargo test ...
    python3 -I scripts/repeat-failed-test.py ./scripts/test-behaviour.sh

Outside the merge queue this only starts the command: same process, same output, same
result. In the merge queue it passes the output through live and returns the command's
result, with one exception: every failed test was named by libtest or by the behaviour
suite's own list, the job has had at most MOST_FAILURES failed tests so far, none of them
is on the NEVER list, and each one passes when it runs once more by itself. Whatever is
not clearly that case keeps the first result.

In the behaviour suite the test file is what runs once more, and only a page test may be
repeated: one that started a browser itself. All other tests there, among them every rule
about the repository's own text, give one answer.

A repeat always leaves three traces, the first of them before it starts: a warning with
the test's name, a table in the job summary, and repeated-tests/repeated-tests.json in
RUNNER_TEMP, which the job uploads.
"""
import collections
import html
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
MOST_FAILURES = 2  # in a whole job, over all its commands
LAST_LINES = 15
CARGO_TEST_FAILED = 101

# Tests that are never repeated: (group, reason, pattern in the test's full name).
# A command that runs in lab/ is refused as a whole, whatever its tests are called. Only the
# tests of NOT_PLANTED are ordinary ones that start real programs and wait for them.
NEVER = (
    ("red team and planted faults", "one miss means that a planted fault can go unnoticed",
     r"red_?team|plant(?:s|ed)?(?![a-z])|falsif"),
    ("census and wiring", "they read the source and give one answer; a second one would hide a change",
     r"census|wiring|(?<![a-z])wired|tripwire|closed_list"),
    ("core size", "it is a count against a budget, not a timing", r"core_?size|core_?budget"),
    ("cargo audit", "it is a verdict about known faults in dependencies", r"cargo_?audit|rustsec|advisor(?:y|ies)"),
)
NEVER_FOLDER = ("lab", "red team and planted faults", "the lab proves that planted faults are found")
NOT_PLANTED = "lab/agent-conformance"
# Page tests also break a page on purpose and expect that to be seen.
NEVER_PAGE = (("red team and planted faults", "it expects a fault that was put in on purpose",
               r"mutat|sabotag|broken|(?<![a-z])breaks?(?![a-z])|oracle|launch-recovery"),)
PAGE_COMMAND = ["./scripts/test-behaviour.sh"]
PAGE_REPORT = "NODE_TEST_GUARD_REPORT"  # where scripts/run-node-tests.mjs writes its list

# The arguments this script understands. With any other one there is no repeat.
CARGO_FLAGS = {"--workspace", "--locked", "--offline", "--frozen", "--lib", "--release", "--no-fail-fast",
               "--no-default-features", "--all-features"}
CARGO_VALUES = {"-p", "--package", "--features", "-F", "--test", "--bin", "--manifest-path", "--target-dir",
                "--target", "--profile", "--color"}
TEST_FLAGS = {"--ignored", "--include-ignored", "--nocapture", "--no-capture"}
TEST_VALUES = {"--test-threads", "--color"}

COLOR = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
PROGRAM = re.compile(r"^ +Running (?:unittests )?\S.* \((.+)\)$")
DOCTESTS = re.compile(r"^ +Doc-tests \S+$")
STARTED = re.compile(r"^running (\d+) tests?$")
RESULT = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; \d+ filtered out\b")
PROGRAM_FAILED = re.compile(r"^error: test failed, to rerun pass `.+`$")
ALL_FAILED = re.compile(r"^error: (\d+) targets? failed:$")

Failure = collections.namedtuple("Failure", "name program last_lines")


class KeepResult(Exception):
    """The first result stays, for this reason."""


def split_arguments(args):
    """The cargo options, and the options for the test program, of `test ...`, without test names."""
    cut = args.index("--") if "--" in args else len(args)

    def kept(part, flags, values, dropped=()):
        found, rest = [], list(part)
        while rest:
            word = rest.pop(0)
            if word in values:
                if not rest:
                    raise KeepResult(f"the option {word} has no value")
                found.append((word, rest.pop(0)))
            elif word in flags:
                found.append((word,))
            elif word.startswith("--") and word.partition("=")[0] in values:
                found.append(tuple(word.split("=", 1)))
            elif word.startswith("-") and word not in dropped:
                raise KeepResult(f"the option {word} is not known to this script")
        return found
    return kept(args[:cut], CARGO_FLAGS, CARGO_VALUES), kept(args[cut + 1:], TEST_FLAGS, TEST_VALUES, ("--exact",))


def runs_every_program(cargo):
    """Cargo stops at the first failed program, unless it is told not to or there is only one."""
    names = [option[0] for option in cargo]
    return "--no-fail-fast" in names or (
        sum(name in ("-p", "--package") for name in names) == 1 and "--workspace" not in names
        and sum(name in ("--lib", "--test", "--bin") for name in names) == 1)


def last_lines(section, name):
    """The end of what libtest shows for one failed test."""
    title = re.compile(r"^---- " + re.escape(name) + r" (?:stdout|stderr) ----$")
    start = next((at for at, line in enumerate(section) if title.match(line)), None)
    if start is None:
        return []
    found = []
    for line in section[start + 1:]:
        if line == "failures:" or re.match(r"^---- .+ (?:stdout|stderr) ----$", line):
            break
        found.append(line)
    while found and not found[-1].strip():
        found.pop()
    return found[-LAST_LINES:]


def failed_in(program, section):
    """The failed tests of one program. Its summary, its list and its counts must agree."""
    end = next(at for at, line in enumerate(section) if PROGRAM_FAILED.match(line))
    section = section[:end]
    started = next((int(STARTED.match(line)[1]) for line in section if STARTED.match(line)), None)
    at = next((at for at in reversed(range(len(section))) if RESULT.match(section[at])), None)
    if started is None or at is None:
        raise KeepResult("a failed program gave no test summary")
    verdict, *counts = RESULT.match(section[at]).groups()
    passed, failed, ignored, measured = map(int, counts)
    if verdict != "FAILED" or started != passed + failed + ignored + measured:
        raise KeepResult("the test summary of a failed program does not add up")
    names, line = [], at - 2
    while section[at - 1] == "" and line >= 0 and re.match(r"^    \S", section[line]):
        names.insert(0, section[line][4:])
        line -= 1
    if line < 0 or section[line] != "failures:" or len(names) != failed or len(set(names)) != failed or not names:
        raise KeepResult("the list of failed tests is not complete")
    return [Failure(name, program, last_lines(section, name)) for name in names]


def failures(output, result, cargo):
    """Every failed test of the command, by name, or KeepResult."""
    lines = COLOR.sub("", output).replace("\r\n", "\n").split("\n")
    if result != CARGO_TEST_FAILED:
        raise KeepResult(f"the command ended with {result}, which is not a failed test")
    if any(line.startswith("error: could not compile") for line in lines):
        raise KeepResult("the build failed")
    if any("process didn't exit successfully" in line for line in lines):
        raise KeepResult("a program ended without a normal test result")
    if any(line.startswith("error: doctest failed") for line in lines):
        raise KeepResult("a documentation test failed, and that is not libtest in a test program")
    sections = []
    for line in lines:
        program = PROGRAM.match(line)
        if program or DOCTESTS.match(line):
            sections.append((program[1] if program else None, []))
        elif sections:
            sections[-1][1].append(line)
    failed = [(program, section) for program, section in sections if any(map(PROGRAM_FAILED.match, section))]
    if not failed or any(program is None for program, _ in failed):
        raise KeepResult("no failed test was named")
    if not runs_every_program(cargo):
        raise KeepResult("Cargo stopped at the first failed program, so others may not have run")
    if ("--no-fail-fast",) in cargo:
        totals = [int(ALL_FAILED.match(line)[1]) for line in lines if ALL_FAILED.match(line)]
        if totals != [len(failed)]:
            raise KeepResult("Cargo's own count of failed programs is missing or different")
    return [failure for program, section in failed for failure in failed_in(program, section)]


def never(name, rules=NEVER):
    """Why this test may not be repeated, or None."""
    return next((f"{group}: {reason}" for group, reason, pattern in rules if re.search(pattern, name, re.I)), None)


def never_here(cargo):
    folder, group, reason = NEVER_FOLDER
    manifest = next((option[1] for option in cargo if option[0] == "--manifest-path"), ".")
    here = (Path(manifest).resolve(), *Path(manifest).resolve().parents)
    if REPO / folder in here and REPO / NOT_PLANTED not in here:
        raise KeepResult(f"never repeated ({group}: {reason})")


class Child:
    """Runs a command with its output passed through live. A signal to us goes on to it."""

    def __init__(self):
        self.process = None
        self.stopped = None
        for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(number, self.stop)

    def stop(self, number, _frame):
        self.stopped = number
        if self.process is not None and self.process.returncode is None:
            self.process.send_signal(number)

    def run(self, command, **more):
        """The result and the output, or None for output that was not complete."""
        if self.stopped:
            return 128 + self.stopped, None
        # One pipe keeps Cargo's lines (stderr) and the tests' lines (stdout) in their order.
        self.process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        env={**environment(), **more})
        if self.stopped:
            self.process.send_signal(self.stopped)
        parts, broken = [], []

        def copy():
            source = self.process.stdout.fileno()
            while True:
                part = os.read(source, 1 << 16)
                if not part:
                    return
                parts.append(part)
                try:
                    while part and not broken:
                        part = part[os.write(1, part):]
                except OSError:
                    broken.append(True)
        reader = threading.Thread(target=copy, daemon=True)
        reader.start()
        result = self.process.wait()
        # A program that a test left behind may hold the pipe open; do not wait for it.
        reader.join(5)
        if self.stopped:
            return 128 + self.stopped, None
        whole = not reader.is_alive() and not broken
        return (128 - result if result < 0 else result), b"".join(parts).decode("utf-8", "replace") if whole else None


def environment():
    """Our environment as we got it. In the C locale Python itself adds LC_CTYPE."""
    env = dict(os.environ)
    try:
        given = Path("/proc/self/environ").read_bytes().split(b"\0")
    except OSError:
        return env
    if not any(entry.startswith(b"LC_CTYPE=") for entry in given):
        env.pop("LC_CTYPE", None)
    return env


def become(command):
    """Replace this process with the command, with the signal and locale settings it had without us."""
    sys.stdout.flush()
    signal.signal(signal.SIGPIPE, signal.SIG_DFL)
    os.execvpe(command[0], command, environment())


def say(text):
    print(text, flush=True)


def warn(text):
    text = text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    say(f"\n::warning title=Repeated test::{text}")


class Job:
    """What this job has seen so far, over all its commands, and its three reports."""

    def __init__(self):
        self.name = os.environ.get("GITHUB_JOB", "")
        self.summary = os.environ.get("GITHUB_STEP_SUMMARY", "")
        temp = os.environ.get("RUNNER_TEMP", "")
        if not (self.name and self.summary and temp):
            raise KeepResult("GITHUB_JOB, GITHUB_STEP_SUMMARY and RUNNER_TEMP are needed to report a repeat")
        folder = Path(temp) / "repeated-tests"
        folder.mkdir(exist_ok=True)
        self.state, self.report = folder / "state.json", folder / "repeated-tests.json"
        self.failed, self.closed = 0, False
        if self.state.exists():
            state = json.loads(self.state.read_text())
            self.failed, self.closed = int(state["failed"]), bool(state["closed"])
        self.tests = json.loads(self.report.read_text())["tests"] if self.report.exists() else []

    def save(self, closed):
        self.closed = closed
        self.state.write_text(json.dumps({"failed": self.failed, "closed": closed}) + "\n")

    def write_report(self):
        self.report.write_text(json.dumps({"job": self.name, "tests": self.tests}, indent=2) + "\n")

    def append_summary(self, text):
        with open(self.summary, "a", encoding="utf-8") as summary:
            summary.write(text)

    def announce(self, found, command):
        """Name every test before the first repeat starts."""
        def cell(text):
            text = "".join(c if c.isprintable() or c in "\n\t" else "?" for c in text)
            # An empty line would end the table.
            return html.escape(text).replace("\n", "&#10;")
        rows = "".join(f"<tr><td>{cell(self.name)}</td><td><code>{cell(failure.name)}</code></td>"
                       f"<td><pre>{cell(chr(10).join(failure.last_lines) or '(no output)')}</pre></td></tr>\n"
                       for failure in found)
        self.append_summary("\n### Failed tests that were repeated once\n\n<table>\n<tr><th>Job</th><th>Test</th>"
                            f"<th>Last lines of the first failure</th></tr>\n{rows}</table>\n\n")
        entries = [{"test": failure.name, "program": Path(failure.program).name, "command": command,
                    "repeat": "not finished"} for failure in found]
        self.tests += entries
        self.write_report()
        for failure in found:
            warn(f"{failure.name} failed in {self.name} and is repeated once, by itself")
        return entries

    def settle(self, entry, passed):
        entry["repeat"] = "passed" if passed else "failed"
        self.write_report()
        self.append_summary(f"- <code>{html.escape(entry['test'])}</code>: the repeat {entry['repeat']}\n")


def repeat_command(cargo_name, cargo, options, failure):
    """The same Cargo command for one test. Cargo sets up the same folder and environment as
    before, and its `runner` setting starts only the program that had the failure."""
    program = os.path.realpath(failure.program)
    only = json.dumps([sys.executable, "-I", str(Path(__file__).resolve()), "--only", program])
    return [cargo_name, "test", "--config", f"target.'cfg(all())'.runner={only}",
            *(word for option in cargo for word in option), "--",
            *(word for option in options for word in option), failure.name, "--exact"]


def repeat_passed(result, output, failure):
    """One program ran one test, this one, and it passed."""
    if result != 0 or output is None:
        return False
    lines = COLOR.sub("", output).split("\n")
    started = [line for line in lines if STARTED.match(line) and STARTED.match(line)[1] != "0"]
    results = [match.groups() for match in map(RESULT.match, lines) if match and match.groups()[1:] != ("0",) * 4]
    title = f"test {failure.name} "
    return (started == ["running 1 test"] and results == [("ok", "1", "0", "0", "0")]
            and sum(line.startswith((title + "... ", title + "- should panic ... ")) for line in lines) == 1)


class CargoTests:
    """`cargo test ...`: libtest names the failed tests in the output, and each runs alone."""

    def __init__(self, child, command):
        self.child, self.command = child, command

    def first(self):
        return self.child.run(self.command)

    def failures(self, result, output):
        if output is None:
            raise KeepResult("its output is not complete")
        self.cargo, self.options = split_arguments(self.command[2:])
        never_here(self.cargo)
        return failures(output, result, self.cargo)

    def never(self, failure):
        return never(failure.name) or never(Path(failure.program).name)

    def repeats(self, found):
        """For each repeat: the failed tests it settles, and whether they passed."""
        for failure in found:
            again = repeat_command(self.command[0], self.cargo, self.options, failure)
            yield [failure], repeat_passed(*self.child.run(again), failure)


class PageTests:
    """The behaviour suite: its supervisor writes a list of results, and a failed test's file runs alone."""

    def __init__(self, child, command):
        self.child, self.command = child, command

    def run(self, command):
        """The result, and the supervisor's list or None."""
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "results.json"
            result, _ = self.child.run(command, **{PAGE_REPORT: str(path)})
            try:
                return result, json.loads(path.read_text())
            except (OSError, ValueError):
                return result, None

    def first(self):
        return self.run(self.command)

    def failures(self, result, report):
        if result != 1:
            raise KeepResult(f"the command ended with {result}, which is not a failed test")
        if report is None:
            raise KeepResult("there is no readable list of results")
        if report["complete"] is not True:
            raise KeepResult("the run was cut off, or something else than a named test failed")
        found, self.tests = [], {}
        for test in report["tests"]:
            # A parent that failed only because of its subtests is not one more failure.
            if test["outcome"] != "failed" or test["type"] == "subtestsFailed":
                continue
            file = os.path.relpath(test["file"], os.path.realpath("."))
            name = f"{file}: {' > '.join(test['path'])}"
            if test["file"] not in report["files"] or file.startswith(".."):
                raise KeepResult(f"{name} is not in one of the files that the suite runs")
            if test["type"] != "testCodeFailure":
                raise KeepResult(f"{name} did not fail by itself ({test['type']}): a crash or a timeout is not repeated")
            failure = Failure(name, file, test["text"].rstrip().split("\n")[-LAST_LINES:])
            if failure.name in self.tests:
                raise KeepResult(f"two failed tests are called {name}")
            self.tests[failure.name] = test
            found.append(failure)
        if not found:
            raise KeepResult("no failed test was named")
        return found

    def never(self, failure):
        reason = never(failure.name, NEVER + NEVER_PAGE)
        if reason is None and self.tests[failure.name]["browser"] is not True:
            reason = "not a page test: it started no browser itself, as a rule about the repository's text"
        return reason

    def repeats(self, found):
        for file in dict.fromkeys(failure.program for failure in found):
            here = [failure for failure in found if failure.program == file]
            result, report = self.run([*self.command, "file", file])
            yield here, result == 0 and self.passed(report, [self.tests[failure.name] for failure in here])

    @staticmethod
    def passed(report, tests):
        """This one file ran to its end without a failure, and each of the tests passed; a skip is no pass."""
        def place(test):
            return test["file"], test["path"], test["line"], test["column"]
        return (report is not None and report["complete"] is True and report["files"] == [tests[0]["file"]]
                and all(test["outcome"] != "failed" for test in report["tests"])
                and all({again["outcome"] for again in report["tests"] if place(again) == place(test)} == {"passed"}
                        for test in tests))


def judge_and_repeat(tests, command, result, output):
    """True when every failed test passed alone. Raises KeepResult when nothing may be repeated."""
    job = Job()
    earlier = job.closed
    job.save(closed=True)  # until every repeat has passed
    if earlier:
        raise KeepResult("this job already has a failure that counts")
    found = tests.failures(result, output)
    job.failed += len(found)
    job.save(closed=True)
    if job.failed > MOST_FAILURES:
        raise KeepResult(f"{job.failed} tests failed in this job, and at most {MOST_FAILURES} may be repeated")
    for failure in found:
        reason = tests.never(failure)
        if reason:
            raise KeepResult(f"{failure.name} is never repeated ({reason})")
    entries = job.announce(found, " ".join(command))
    for settled, passed in tests.repeats(found):
        for failure in settled:
            entry = entries[found.index(failure)]
            job.settle(entry, passed)
            say(f"\nrepeat-failed-test: {failure.name}: the repeat {entry['repeat']}")
        if not passed:
            return False
    if tests.child.stopped:
        return False
    job.save(closed=False)
    return True


def main(args):
    if args[:1] == ["--only"]:
        # Cargo starts us in place of each test program of a repeat.
        wanted, program = args[1:3]
        if os.path.realpath(program) == wanted:
            become([program, *args[3:]])
        return 0
    if args == PAGE_COMMAND:
        kind = PageTests
    elif len(args) >= 2 and os.path.basename(args[0]) == "cargo" and args[1] == "test":
        kind = CargoTests
    else:
        print(f"usage: repeat-failed-test.py cargo test ... | {PAGE_COMMAND[0]}", file=sys.stderr)
        return 2
    if os.environ.get("GITHUB_EVENT_NAME") != "merge_group":
        become(args)
    child = Child()
    tests = kind(child, args)
    result, output = tests.first()
    if result == 0 or child.stopped:
        return result
    try:
        if judge_and_repeat(tests, args, result, output):
            return 0
        say("repeat-failed-test: the first result stays: a repeat did not pass")
    except KeepResult as reason:
        say(f"\nrepeat-failed-test: the first result stays: {reason}")
    except (OSError, ValueError, KeyError, TypeError) as error:
        # No report, no repeat.
        say(f"\nrepeat-failed-test: the first result stays: a repeat could not be reported: {error!r}")
    return result


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
