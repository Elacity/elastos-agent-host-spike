#!/usr/bin/env python3
"""Run every test of one unittest file, several at a time.

    python3 scripts/run-python-tests.py scripts/NAME-test.py [--jobs N]

The tests of the files that use this each make their own temporary folder and mostly wait
for git and other programs, one after another. Here the file runs in up to eight processes
at once, one per processor at most, and each process gets a few tests by name.

Nothing is left out: the names come from the file's own loader, each process must report
that it ran exactly the tests it was given, by name and by number, and the total must be
the number of names. The output of a process with a failure is shown whole. A file that
collects its tests in a load_tests function is refused, because it has no such names.
"""
import argparse
import importlib.util
import os
from pathlib import Path
import queue
import re
import signal
import subprocess
import sys
import threading
import time
import unittest

MOST_JOBS = 8
RAN = re.compile(r"^Ran (\d+) tests? in ", re.M)
# `test_x (module.Class) ...`, and since Python 3.11 `test_x (module.Class.test_x) ...`.
STARTED = re.compile(r"^(\w+) \([\w.<>]*?(\w+)(?:\.\1)?\)", re.M)
VERDICT = re.compile(r"^OK(?: \(skipped=(\d+)\))?$", re.M)


def test_names(path):
    """Class.method of every test, as `python3 FILE Class.method` takes them."""
    # What `python3 FILE` does: the file's folder comes first. `python3 -I FILE` leaves it out.
    if not sys.flags.isolated:
        sys.path[0] = str(path.parent)
    spec = importlib.util.spec_from_file_location("tests_by_name", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    if hasattr(module, "load_tests"):
        raise SystemExit("run-python-tests: this file collects its tests in load_tests; run it by itself")
    names, waiting = {}, [unittest.defaultTestLoader.loadTestsFromModule(module)]
    while waiting:
        suite = waiting.pop(0)
        if isinstance(suite, unittest.TestSuite):
            waiting += list(suite)
            continue
        # The class can come from another file; the name that this file has for it is what counts.
        known = [name for name, value in vars(module).items() if value is type(suite)]
        if not known:
            raise SystemExit(f"run-python-tests: cannot name this test on a command line: {suite.id()}")
        method = suite.id().rpartition(".")[2]
        name = f"{known[0]}.{method}"
        if name in names:
            raise SystemExit(f"run-python-tests: two tests have this name: {name}")
        names[name] = (method, type(suite).__name__)
    if not names:
        raise SystemExit("run-python-tests: the file has no tests")
    return names


def groups_of(names, jobs):
    """Small groups in the file's order, so that no process ends up with all the slow ones."""
    size = max(1, len(names) // (jobs * 6))
    return [names[at:at + size] for at in range(0, len(names), size)]


def judge(names, status, output):
    """(tests that ran, tests skipped, the failure or None) of one process. names gives each test
    as unittest itself reports it."""
    ran, verdict = RAN.findall(output), VERDICT.findall(output)
    if status != 0:
        return 0, 0, f"ended with {status}"
    if ran != [str(len(names))]:
        return 0, 0, f"was given {len(names)} tests and reported {ran or 'none'}"
    if missing := set(names.values()) - set(STARTED.findall(output)):
        return 0, 0, "did not report " + ", ".join(sorted(".".join(reversed(test)) for test in missing))
    if len(verdict) != 1:
        return 0, 0, "gave no single verdict"
    return len(names), int(verdict[0] or 0), None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("file", type=Path)
    parser.add_argument("--jobs", type=int, default=min(MOST_JOBS, os.cpu_count() or 1))
    arguments = parser.parse_args()
    if arguments.jobs < 1:
        parser.error("--jobs is at least 1")
    path = arguments.file.resolve(strict=True)
    # A shell starts its background jobs with SIGINT ignored, and children inherit that.
    if signal.getsignal(signal.SIGINT) is signal.SIG_IGN:
        signal.signal(signal.SIGINT, signal.default_int_handler)
    names = test_names(path)
    waiting, processes, results, lock = queue.Queue(), set(), [], threading.Lock()
    stopped = threading.Event()
    for group in groups_of(list(names), arguments.jobs):
        waiting.put(group)

    def work():
        while not stopped.is_set():
            try:
                group = waiting.get_nowait()
            except queue.Empty:
                return
            with lock:
                if stopped.is_set():
                    return
                process = subprocess.Popen([sys.executable, *(["-I"] if sys.flags.isolated else []), str(path), "-v", *group], stdin=subprocess.DEVNULL,
                                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
                processes.add(process)
            output = process.communicate()[0]
            with lock:
                processes.discard(process)
                results.append((group, output, *judge({name: names[name] for name in group}, process.returncode, output)))

    def stop(number, _frame):
        stopped.set()
        for process in list(processes):
            process.send_signal(number)
        raise SystemExit(128 + number)
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, stop)
    started = time.monotonic()
    workers = [threading.Thread(target=work, daemon=True) for _ in range(arguments.jobs)]
    for worker in workers:
        worker.start()
    for worker in workers:
        worker.join()
    failed = [(group, output, reason) for group, output, _, _, reason in results if reason]
    for group, output, reason in failed:
        print(output.rstrip())
        print(f"run-python-tests: {path.name} {' '.join(group)}: {reason}\n")
    ran, skipped = (sum(result[at] for result in results) for at in (2, 3))
    print(f"{path.name}: {ran} of {len(names)} tests passed{f' ({skipped} skipped)' if skipped else ''}, "
          f"{arguments.jobs} at a time, in {time.monotonic() - started:.1f}s")
    return 0 if not failed and ran == len(names) else 1


if __name__ == "__main__":
    sys.exit(main())
