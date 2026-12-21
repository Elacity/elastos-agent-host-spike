"""Run Cargo normally. Only complete libtest failures qualify for one exact retry."""
import os
from pathlib import Path
import re
import signal
import subprocess
import sys

MAX_LOG = 16 * 1024 * 1024
# One child at a time. Five 120s retries fit inside the 120 minute CI job.
RETRY_SECONDS = 120
TARGET = re.compile(r"error: test failed, to rerun pass `-p (\w[\w-]*) (--lib|--(?:bin|test) \w[\w-]*)`")
RESULT = re.compile(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; .*")
ROW = re.compile(r"test (\w+(?:::\w+)*)(?: - should panic)? \.\.\. (ok|FAILED)")


def deadline(signum, frame):
    raise TimeoutError


def run(command, retry=False):
    log = bytearray()
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          env=dict(os.environ, CARGO_TERM_COLOR="never"), start_new_session=True) as child:
        try:
            if retry:
                signal.alarm(RETRY_SECONDS)
            for chunk in iter(lambda: child.stdout.read1(65536), b""):
                sys.stdout.buffer.write(chunk)
                sys.stdout.buffer.flush()
                if len(log) <= MAX_LOG:
                    log.extend(chunk[:MAX_LOG + 1 - len(log)])
            status = child.wait()
        except BaseException:
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            raise
        finally:
            signal.alarm(0)
    if len(log) > MAX_LOG and (status or retry):
        print("Retry log exceeds 16 MiB")
        return status, ""
    return status, log.decode(errors="replace") if status or retry else ""


def failures(log, command):
    aggregate = "--no-fail-fast" in command
    # Pair each harness summary with Cargo's own package/target selector. With
    # --no-fail-fast the final list must account for exactly those targets.
    pending, cases, targets = [], [], []
    count = summary = captured = None
    lines = iter(log.splitlines())
    for line in lines:
        if not line:
            continue
        if summary:
            match = TARGET.fullmatch(line)
            if not match:
                return []
            package, target = match.groups()
            if "-p" in command and (package != command[command.index("-p") + 1] or target != "--lib"):
                return []
            if "--exact" in command and pending != [command[command.index("--") - 1]]:
                return []
            selector = f"-p {package} {target}"
            if selector in targets or len(set(pending)) != summary:
                return []
            targets.append(selector)
            cases.extend((package, target, name) for name in pending)
            pending, summary = [], None
        elif line.startswith("running "):
            start = re.fullmatch(r"running (\d+) tests?", line)
            if count is not None or not start:
                return []
            count = int(start[1])
        elif line.startswith("test result:"):
            result = RESULT.fullmatch(line)
            if not result or count != sum(map(int, result.groups()[1:])):
                return []
            if int(result[3]) != len(pending) or (result[1] == "FAILED") != bool(pending):
                return []
            summary = len(pending)
            count = captured = None
        elif line.startswith("test ") and line.endswith(" ... FAILED"):
            row = ROW.fullmatch(line)
            if count is None or not row or captured:
                return []
            pending.append(row[1])
            if len(cases) + len(pending) > 5:
                raise ValueError("More than five tests failed. Retry limit exceeded.")
        elif line.startswith("---- ") and line.endswith(" stdout ----"):
            captured = line.removeprefix("---- ").removesuffix(" stdout ----")
        elif "panicked at" in line:
            if captured not in pending or not line.startswith(f"thread '{captured}' "):
                return []
        elif line.startswith("error"):
            n = len(targets)
            if aggregate and line == f"error: {n} target{'s' if n != 1 else ''} failed:":
                if list(lines) != [f"    `{target}`" for target in targets]:
                    return []
                aggregate = False
                break
            return []
        elif "process didn't exit successfully" in line or "aborting" in line:
            return []
    return [] if aggregate or count is not None or pending else cases


def passed(log, name):
    lines = log.splitlines()
    if [line for line in lines if line.startswith(("running ", "error:"))] != ["running 1 test"]:
        return False
    rows = [row.groups() for line in lines if (row := ROW.fullmatch(line))]
    summaries = [line for line in lines if line.startswith("test result:")]
    return (rows == [(name, "ok")] and len(summaries) == 1 and
            summaries[0].startswith("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;"))


def main(command):
    # The behaviour suite owns its Node verdict. Even Cargo-shaped output
    # from a test fixture in that suite cannot authorize a retry.
    if command[:2] != ["cargo", "test"]:
        os.execvp(command[0], command)
    status, log = run(command)
    if status != 101:
        return status
    try:
        cases = failures(log, command)
        if not cases:
            raise ValueError("Cargo did not report a complete set of test failures")
    except ValueError as error:
        print(error)
        return status
    flags = [arg for arg in command if arg in ("--locked", "--no-default-features")]
    if "--features" in command:
        flags += ["--features", command[command.index("--features") + 1]]
    failed = False
    for package, target, name in cases:
        args = ["cargo", "test", *flags, "-p", package, *target.split(), "--", "--exact", name, "--test-threads=1"]
        try:
            code, output = run(args, retry=True)
        except TimeoutError:
            print(f"Retry timed out: {package} {name}", flush=True)
            failed = True
            continue
        if code or not passed(output, name):
            print(f"Retry did not pass exactly one test: {package} {name}", flush=True)
            failed = True
            continue
        line = f"FLAKY: {package} {name}"
        with (Path(os.environ["RUNNER_TEMP"]) / "flaky-tests.txt").open("a") as report:
            print(line, file=report)
        print(line, flush=True)
    return status if failed else 0


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, deadline)
    signal.signal(signal.SIGTERM, lambda sig, frame: sys.exit(128 + sig))
    sys.exit(main(sys.argv[1:]))
