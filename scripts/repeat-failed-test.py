#!/usr/bin/env python3
"""Run a test command; in the merge queue repeat a failed test once, alone, and name it.

    python3 -I scripts/repeat-failed-test.py cargo test ...
    python3 -I scripts/repeat-failed-test.py ./scripts/test-behaviour.sh

Outside the merge queue this only starts the command: same process, same output, same
result. In the merge queue it passes the output through live and returns the command's
result, with one exception: every failed test was named by libtest or by the behaviour
suite's own list, the job has had at most MOST_FAILURES failed tests so far, none of them
is on the NEVER list, and each one passes when it runs once more by itself. Whatever is
not clearly that case keeps the first result. A failed test's own output may look like lines
of Cargo or libtest, so every such line must have its place and every number must agree.

In the behaviour suite the test file is what runs once more, and only a page test may be
repeated: one that started a browser itself. All other tests there, among them every rule
about the repository's own text, give one answer.

Some tests put a fault in on purpose and demand that it is seen. Their names do not always say
so, so the source is read too: a page test's file with its helper files, and a Rust test's own
text. A sign of such a fault, or a source that cannot be read or found, keeps the first result.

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
LONGEST_LINE = 300  # characters of one of those lines
MOST_KEPT = 32 << 20  # bytes of one command's output, or of a list of results; the biggest suite writes about 2 MB
CARGO_TEST_FAILED = 101

# Tests that are never repeated: (group, reason, pattern). The pattern is looked for in the test's
# full name, in the name of its program, and in the files that it is in.
# A command that runs in lab/ is refused as a whole, whatever its tests are called. Only the
# tests of NOT_PLANTED are ordinary ones that start real programs and wait for them.
NEVER = (
    ("red team and planted faults", "one miss means that a planted fault can go unnoticed",
     r"red[-_ ]?team|plant(?:s|ed)?(?![a-z])|falsif"),
    ("census and wiring", "they read the source and give one answer; a second one would hide a change",
     r"census|wiring|(?<![a-z])wired|trip[-_ ]?wire|closed[-_ ]?list|inventory|source[-_ ]?gate"),
    ("pinned values", "they compare with recorded values and give one answer", r"pinned|golden|frozen"),
    ("core size", "it is a count against a budget, not a timing", r"core[-_ ]?size|core[-_ ]?budget"),
    ("cargo audit", "it is a verdict about known faults in dependencies", r"cargo[-_ ]?audit|rustsec|advisor(?:y|ies)"),
)
# Test programs (a file in a tests folder) that give one answer, whatever their tests are called: they
# read the source, or compare fixed inputs with fixed answers, and wait for nothing.
NEVER_PROGRAMS = ("bus_closed_list", "empty_folders", "golden_vectors", "manifest_guard", "no_tcpip_tripwire",
                  "ns1_namespace_contract", "pictures", "pinned_vectors", "release_signing")
NEVER_FOLDER = ("lab", "red team and planted faults", "the lab proves that planted faults are found")
NOT_PLANTED = "lab/agent-conformance"
# Page tests also break a page on purpose and expect that to be seen.
NEVER_PAGE = (("red team and planted faults", "it expects a fault that was put in on purpose",
               r"mutat|sabotag|broken|(?<![a-z])breaks?(?![a-z])|oracle|launch-recovery"),)
# The same in the source. PLANTED counts for a Rust test and for a page test. The rest only counts for a page
# test: another version of the product, or a check that has to fail. An ordinary word can match too; that is the strict side.
PLANTED = (r"mutat(?:e[sd]?|ed|ion|ing|or)|mutant|sabotag|(?<![a-z])plant(?:s|ed|ing)?(?![a-z])|oracle|falsif|red[-_ ]?team"
           r"|on purpose|deliberate|tamper|(?<![a-z])(?:catches|caught)(?![a-z])")
PLANTED_PAGE = (PLANTED + r"|mutat|plant|variant|broken|(?<![a-z])breaks(?![a-z])|unfixed|before the fix|historical"
                r"|(?:must|should|expected to) (?:be )?(?:fail|caught|catch|reject|refuse)|(?<![a-z])(?:rejects|throws)(?![a-z])"
                r"|_BEFORE(?![a-z])|_COMPARE_|git\W{1,12}show(?![a-z])|data:text/javascript|\bfulfill\(\{\s*response\b|[\"'`]control:")
COMPUTED_IMPORT = r"\bimport\((?!\s*[\"'])"  # a module that is made or chosen while the test runs
LOADS_PLAYWRIGHT = "scripts/product-smoke-browser.mjs"  # its only such import is Playwright, from where it is installed
SCRIPT_FILE = re.compile(r"[\"'`]([^\"'`\s?]+\.[cm]?js)(?:\?[^\"'`\s]*)?[\"'`]")
IMPORTED_FILE = re.compile(r"(?:\bfrom|^\s*import)\s*[\"'](\.[^\"'?]*)", re.M)
READS_SOURCE = re.compile(r'include_str!\([^)]*\.(?:rs|lock)"')
RUST_TEST = re.compile(r"^\s*#\[(?:\w+::)*test\b")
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
PROGRAM = re.compile(r"^ +Running (?:unittests )?(\S.*) \((.+)\)$")
DOCTESTS = re.compile(r"^ +Doc-tests \S+$")
DOCTESTS_TIME = re.compile(r"^all doctests ran in \S+; merged doctests compilation took \S+$")
STARTED = re.compile(r"^running (\d+) tests?$")
STATUS = re.compile(r"^test (\S.*?)(?: - should panic)? \.\.\. (ok|FAILED|ignored)(?:, .*)?$")
TITLE = re.compile(r"^---- (\S.*) stdout ----$")
RESULT = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; \d+ filtered out\b")
ONE_PASSED = ("ok", "1", "0", "0", "0")
PROGRAM_FAILED = re.compile(r"^error: test failed, to rerun pass `(.+)`$")
ALL_FAILED = re.compile(r"^error: (\d+) targets? failed:$")
PANICKED = re.compile(r"\bpanicked at (\S+\.rs):\d+")
# What looks like a line of Cargo or libtest, anywhere in a line. Where one is not expected, nothing is repeated.
LOOKS_LIKE = re.compile(r"test result: |error: (?:test failed|doctest failed|\d+ targets? failed)|\brunning \d+ tests?\b"
                        r"|\bRunning .*\(.*\)\s*$|\bDoc-tests |^\s*(?:failures|successes):\s*$|^\s*---- .* ----\s*$|\btest \S.* \.\.\. ")

# `files`: where the test is, as Cargo and the test's own panic tell it.
Failure = collections.namedtuple("Failure", "name program last_lines files", defaults=((),))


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
    if any(set(option[1]) & set("*?[") for option in cargo if option[0] in ("-p", "--package", "--test", "--bin")):
        return "--no-fail-fast" in names  # a pattern can stand for more than one
    return "--no-fail-fast" in names or (
        sum(name in ("-p", "--package") for name in names) == 1 and "--workspace" not in names
        and sum(name in ("--lib", "--test", "--bin") for name in names) == 1)


def ending(lines):
    """The last lines, as the reports show them."""
    lines = list(lines)
    while lines and not lines[-1].strip():
        lines.pop()
    return [line[:LONGEST_LINE] for line in lines[-LAST_LINES:]]


def without_blank_end(lines):
    lines = list(lines)
    while lines and not lines[-1]:
        lines.pop()
    return lines


def read_run(lines):
    """Reads one libtest run from the start of `lines`: its failed tests with their output, and the
    lines after it. Every line of libtest must be in its place, and all its numbers must agree.

    A test may start its own program again for one test, and those lines come between ours. They are
    understood when such an inner run passed, or was stopped before it gave a result. The program's
    own summary comes last, and its numbers must agree with every other result."""
    lines = collections.deque(lines)

    def following():
        if not lines:
            raise KeepResult("a program gave no test summary")
        return lines.popleft()

    def not_understood(line):
        return KeepResult(f"a line of the output is not understood: {line[:LONGEST_LINE]!r}")
    line = following()
    while not line:
        line = following()
    if not STARTED.match(line):
        raise not_understood(line)
    started, results, shown, names = int(STARTED.match(line)[1]), [], {}, []
    inner = inner_ended = 0
    while True:
        line = following()
        test, summary = STATUS.match(line), RESULT.match(line)
        if line == "running 1 test":
            inner += 1
        elif summary and inner_ended < inner and summary.groups() == ONE_PASSED:
            inner_ended += 1
        elif line == "failures:" or summary:
            break
        elif test:
            results.append(test.groups())
        elif LOOKS_LIKE.search(line):
            raise not_understood(line)
        # Any other line here is from a program that a test started.
    if line == "failures:":
        title = None
        while (line := following()) != "failures:":
            if TITLE.match(line):
                title = TITLE.match(line)[1]
                if title in shown:
                    raise KeepResult(f"the output of {title} is there twice")
                shown[title] = []
            elif LOOKS_LIKE.search(line) or (title is None and line):
                raise not_understood(line)
            elif title is not None:
                shown[title].append(line)
        while re.match(r"^    \S", line := following()):
            names.append(line[4:])
        if line:
            raise not_understood(line)
        line = following()
        if not RESULT.match(line):
            raise not_understood(line)
    verdict, *counts = RESULT.match(line).groups()
    seen = [sum(one == kind for _, one in results) for kind in ("ok", "FAILED", "ignored")]
    seen[0] -= inner_ended
    if len(results) - len(set(name for name, _ in results)) > inner_ended:
        raise KeepResult("the output has results of more tests than the program ran")
    if list(map(int, counts)) != [*seen, 0] or sum(seen) != started or (verdict == "FAILED") != (seen[1] > 0):
        raise KeepResult("the test summary of a program does not agree with its tests")
    failed = sorted(name for name, one in results if one == "FAILED")
    if sorted(names) != failed or len(set(failed)) != len(failed) or not set(shown) <= set(failed):
        raise KeepResult("the list of failed tests does not agree with the tests")
    return [(name, shown.get(name, [])) for name in names], list(lines)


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
    if not runs_every_program(cargo):
        raise KeepResult("Cargo stopped at the first failed program, so others may not have run")
    # Cargo's last words: how many programs failed, and which.
    totals = [at for at, line in enumerate(lines) if ALL_FAILED.match(line)]
    listed = None
    if len(totals) != (("--no-fail-fast",) in cargo):
        raise KeepResult("Cargo's own count of failed programs is missing, or is there twice")
    if totals:
        listed = without_blank_end(lines[totals[0] + 1:])
        if len(listed) != int(ALL_FAILED.match(lines[totals[0]])[1]):
            raise KeepResult("Cargo's own count of failed programs does not agree with its list")
        lines = lines[:totals[0]]
    sections = []
    for line in lines:
        program = PROGRAM.match(line)
        if program or DOCTESTS.match(line):
            sections.append((program, []))
        elif sections:
            sections[-1][1].append(line)
        elif LOOKS_LIKE.search(line):
            raise KeepResult("a test result comes before the first program")
    if listed is None and len(sections) != 1:
        raise KeepResult("Cargo was to run one program, and the output does not show exactly one")
    found, failed = [], []
    for program, section in sections:
        section = without_blank_end(section)
        ended = PROGRAM_FAILED.match(section[-1]) if section else None
        tests, rest = read_run(section[:-1] if ended else section)
        while program is None and (rest := without_blank_end(rest)):
            # Documentation tests may come in more than one run.
            if DOCTESTS_TIME.match(rest[0]) or not rest[0]:
                rest = rest[1:]
                continue
            more, rest = read_run(rest)
            tests += more
        if any(rest):
            raise KeepResult("something follows the test summary of a program")
        if bool(tests) != bool(ended) or (tests and program is None):
            raise KeepResult("Cargo and a program do not agree about its result")
        if ended:
            failed.append(f"    `{ended[1]}`")
            for name, text in tests:
                files = (program[1], *PANICKED.findall("\n".join(text)))
                found.append(Failure(name, program[2], ending(text), files))
    if listed is not None and listed != failed:
        raise KeepResult("Cargo's own count of failed programs is different")
    if not found:
        raise KeepResult("no failed test was named")
    return found


def never(name, rules=NEVER):
    """Why this test may not be repeated, or None."""
    return next((f"{group}: {reason}" for group, reason, pattern in rules if re.search(pattern, name, re.I)), None)


def sign(pattern, text):
    """The first sign of a planted fault in this text, as a reason, or None."""
    found = re.search(pattern, text, re.I)
    return found and f"red team and planted faults: its source says {found[0]!r}"


def page_sources(file, root):
    """The text of a page test's file and of every file in scripts/ that it names, and that those name:
    {path: text}. OSError or ValueError when one cannot be read."""
    root = Path(os.path.realpath(root))
    texts, left = {}, [Path(os.path.realpath(root / file))]
    while left:
        path = left.pop()
        if path in texts:
            continue
        texts[path] = text = path.read_text(encoding="utf-8")
        for name in IMPORTED_FILE.findall(text):
            if not (path.parent / name).is_file():
                raise FileNotFoundError(f"{path.name} imports {name}, which is not there")
        # Any file name counts, not only an import: a test may also start a script or build an address.
        # The product's own files are not read: their words say nothing about the test.
        for name in SCRIPT_FILE.findall(text):
            for folder in (path.parent, root):
                found = Path(os.path.realpath(folder / name))
                if root / "scripts" in found.parents and found.is_file():
                    left.append(found)
    return texts


def planted_page(file, root="."):
    """Why this page test's file may not run again, or None when it and its helper files are free of planted faults."""
    try:
        texts = page_sources(file, root)
    except (OSError, ValueError) as error:
        return f"its source cannot be read: {error}"
    for path, text in texts.items():
        name = os.path.relpath(path, os.path.realpath(root))
        reason = sign(PLANTED_PAGE, text) or (name != LOADS_PLAYWRIGHT and sign(COMPUTED_IMPORT, text))
        if reason:
            return f"{reason} in {name}"
    return None


def planted_rust(name, folder):
    """Why this Rust test may not run again, or None. Looks at every function of this name below the folder: its
    comment, and its text up to the next test, so that a helper beside it counts too."""
    name, seen = name.rpartition("::")[2], False
    function = re.compile(rf"\bfn {re.escape(name)}\b")

    def unreadable(error):
        raise error
    try:
        for here, folders, files in os.walk(folder, onerror=unreadable):
            folders[:] = [one for one in folders if one not in ("target", "node_modules", ".git")]
            for path in (Path(here) / file for file in files if file.endswith(".rs")):
                text = path.read_text(encoding="utf-8")
                if f"fn {name}" not in text:
                    continue
                lines = text.split("\n")
                for at in (at for at, line in enumerate(lines) if function.search(line)):
                    seen, start, end = True, at, at + 1
                    while start and lines[start - 1].strip() not in ("", "}"):
                        start -= 1
                    while end < len(lines) and not RUST_TEST.match(lines[end]):
                        end += 1
                    whole = "\n".join(lines[start:end])
                    reason = sign(PLANTED, whole) or (READS_SOURCE.search(whole) and "a rule about the source: it reads a source file")
                    if reason:
                        return f"{reason} in {os.path.relpath(path, folder)}"
    except (OSError, ValueError) as error:
        return f"its source cannot be read: {error}"
    return None if seen else "its source was not found"


def manifest_of(cargo):
    return Path(next((option[1] for option in cargo if option[0] == "--manifest-path"), "./Cargo.toml")).resolve()


def never_here(cargo):
    folder, group, reason = NEVER_FOLDER
    here = manifest_of(cargo).parents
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
        parts, broken, too_long = [], [], []

        def copy():
            source, size = self.process.stdout.fileno(), 0
            while True:
                part = os.read(source, 1 << 16)
                if not part:
                    return
                size += len(part)
                if size > MOST_KEPT:
                    too_long.append(True)
                    parts.clear()
                else:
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
        whole = not reader.is_alive() and not broken and not too_long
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

    @staticmethod
    def write_whole(path, value):
        """The file has the old text or the new one, never a part, whenever we are stopped."""
        part = path.with_name(f"{path.name}.part")
        part.write_text(json.dumps(value, indent=2) + "\n")
        os.replace(part, path)

    def save(self, closed):
        self.closed = closed
        self.write_whole(self.state, {"failed": self.failed, "closed": closed})

    def write_report(self):
        self.write_whole(self.report, {"job": self.name, "tests": self.tests})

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
    lines = COLOR.sub("", output).replace("\r\n", "\n").split("\n")
    started = [line for line in lines if STARTED.match(line) and STARTED.match(line)[1] != "0"]
    results = [match.groups() for match in map(RESULT.match, lines) if match and match.groups()[1:] != ("0",) * 4]
    title = f"test {failure.name} "
    return (started == ["running 1 test"] and results == [ONE_PASSED]
            and sum(line.startswith((title + "... ", title + "- should panic ... ")) for line in lines) == 1)


class CargoTests:
    """`cargo test ...`: libtest names the failed tests in the output, and each runs alone."""

    def __init__(self, child, command):
        self.child, self.command, self.cargo = child, command, []

    def first(self):
        return self.child.run(self.command)

    def failures(self, result, output):
        if output is None:
            raise KeepResult("its output is not complete, or is too long to keep")
        self.cargo, self.options = split_arguments(self.command[2:])
        never_here(self.cargo)
        return failures(output, result, self.cargo)

    def never(self, failure):
        program = Path(failure.program).name
        if program.rpartition("-")[0] in NEVER_PROGRAMS or Path(failure.files[0]).stem in NEVER_PROGRAMS:
            return f"{program}: every test of this program gives one answer"
        return (next(filter(None, map(never, (failure.name, program, *failure.files))), None)
                or planted_rust(failure.name, manifest_of(self.cargo).parent))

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
                return result, json.loads(path.read_text()) if path.stat().st_size <= MOST_KEPT else None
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
            if test["outcome"] in ("passed", "skipped"):
                continue
            if test["type"] == "subtestsFailed":
                if not any(below["outcome"] == "failed" and below["file"] == test["file"] and len(below["path"]) > len(test["path"])
                           and below["path"][:len(test["path"])] == test["path"] for below in report["tests"]):
                    raise KeepResult(f"{' > '.join(test['path'])} has a failed subtest that is not in the list")
                continue
            file = os.path.relpath(test["file"], os.path.realpath("."))
            name = f"{file}: {' > '.join(test['path'])}"
            if test["file"] not in report["files"] or file.startswith(".."):
                raise KeepResult(f"{name} is not in one of the files that the suite runs")
            if test["type"] != "testCodeFailure":
                raise KeepResult(f"{name} did not fail by itself ({test['type']}): a crash or a timeout is not repeated")
            failure = Failure(name, file, ending(test["text"].split("\n")))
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
        return reason or planted_page(failure.program)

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
