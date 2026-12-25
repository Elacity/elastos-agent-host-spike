#!/usr/bin/env python3
"""run-python-tests.py runs every test once, several at a time, and hides no failure."""
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest

SCRIPT = Path(__file__).with_name("run-python-tests.py").resolve()


class RunPythonTestsTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def write(self, body, name="sample-test.py", ending="if __name__ == '__main__':\n    unittest.main()\n"):
        path = self.root / name
        path.write_text(f"import os, sys, time, unittest\nfrom pathlib import Path\nROOT = Path({str(self.root)!r})\n"
                        "def mark(test):\n    with open(ROOT / 'ran', 'a') as ran:\n        ran.write(test.id().rpartition('.')[2] + '\\n')\n"
                        + textwrap.dedent(body) + ending)
        return path

    def run_tests(self, path, *arguments, isolated=False):
        return subprocess.run([sys.executable, *(["-I"] if isolated else []), str(SCRIPT), str(path), *arguments],
                              capture_output=True, text=True, timeout=60)

    def ran(self):
        path = self.root / "ran"
        return sorted(path.read_text().split()) if path.exists() else []

    MANY = """
        class Many(unittest.TestCase):
            pass
        for number in range(37):
            def one(self, number=number):
                mark(self)
            setattr(Many, f"test_{number:02}", one)
    """

    def test_every_test_runs_exactly_once(self):
        for jobs in ("1", "3", "8", "50"):
            with self.subTest(jobs=jobs):
                (self.root / "ran").unlink(missing_ok=True)
                done = self.run_tests(self.write(self.MANY), "--jobs", jobs)
                self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
                self.assertRegex(done.stdout, r"\Asample-test\.py: 37 of 37 tests passed, \d+ at a time, in [\d.]+s\n\Z")
                self.assertEqual(self.ran(), [f"test_{number:02}" for number in range(37)])

    def test_the_tests_run_side_by_side(self):
        """Four tests that each wait until all four have started can only pass together. This is the
        gain itself, and no clock is read: one at a time, the first of them gives up."""
        path = self.write("""
            class Together(unittest.TestCase):
                def meet(self):
                    (ROOT / self.id().rpartition('.')[2]).touch()
                    until = time.monotonic() + LIMIT
                    while len(list(ROOT.glob('test_meet_*'))) < 4:
                        self.assertLess(time.monotonic(), until, 'the others never started')
                        time.sleep(0.01)
                test_meet_a = test_meet_b = test_meet_c = test_meet_d = meet
            """.replace("= meet", "= None") + """
            for letter in 'abcd':
                exec(f"def test_meet_{letter}(self): self.meet()")
                setattr(Together, f"test_meet_{letter}", locals()[f"test_meet_{letter}"])
        """)
        source = path.read_text()
        path.write_text(source.replace("LIMIT", "30"))
        done = self.run_tests(path, "--jobs", "4")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        for met in self.root.glob("test_meet_*"):
            met.unlink()
        path.write_text(source.replace("LIMIT", "0.2"))
        self.assertEqual(self.run_tests(path, "--jobs", "1").returncode, 1)

    def test_a_failure_is_shown_and_fails(self):
        for fault, shown in (("self.fail('the reason')", "the reason"), ("raise ValueError('the error')", "the error"),
                             ("os._exit(0)", "reported none"), ("os._exit(3)", "ended with 3"),
                             ("os.kill(os.getpid(), 9)", "ended with -9"), ("sys.exit(0)", "SystemExit")):
            with self.subTest(fault=fault):
                (self.root / "ran").unlink(missing_ok=True)
                done = self.run_tests(self.write(self.MANY + f"""
        class Bad(unittest.TestCase):
            def test_bad(self):
                {fault}
    """), "--jobs", "4")
                self.assertEqual(done.returncode, 1, done.stdout)
                self.assertIn(shown, done.stdout)
                self.assertIn("Bad.test_bad", done.stdout)
                self.assertNotIn("38 of 38", done.stdout)
                # The other tests ran all the same.
                self.assertGreaterEqual(len(self.ran()), 37 - 2)

    def test_a_file_that_runs_other_tests_than_it_names_fails(self):
        done = self.run_tests(self.write(self.MANY, ending="if __name__ == '__main__':\n    unittest.main(argv=['x', 'Many.test_00'])\n"))
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("did not report Many.test_36", done.stdout)
        # Fewer tests than it was given.
        done = self.run_tests(self.write(self.MANY, ending="if __name__ == '__main__':\n    unittest.main(argv=['x', 'Many.test_00'])\n"), "--jobs", "1")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("reported ['1']", done.stdout)
        done = self.run_tests(self.write(self.MANY, ending=""))
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("0 of 37 tests passed", done.stdout)

    def test_a_skipped_test_is_counted_as_skipped(self):
        done = self.run_tests(self.write("""
            class Some(unittest.TestCase):
                def test_a(self):
                    pass
                @unittest.skip('not here')
                def test_b(self):
                    self.fail()
        """))
        self.assertEqual((done.returncode, "2 of 2 tests passed (1 skipped)" in done.stdout), (0, True), done.stdout)

    def test_no_test_and_no_file_fail(self):
        done = self.run_tests(self.write(""))
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("has no tests", done.stderr)
        self.assertNotEqual(self.run_tests(self.root / "missing-test.py").returncode, 0)
        self.assertNotEqual(self.run_tests(self.write("raise OSError('import')\n")).returncode, 0)
        done = self.run_tests(self.write(self.MANY + "\n    def load_tests(loader, tests, pattern):\n        return tests\n"))
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("run it by itself", done.stderr)

    def test_a_class_of_another_file_keeps_its_tests(self):
        self.write("""
            class Shared(unittest.TestCase):
                def test_shared(self):
                    mark(self)
        """, name="shared_tests.py", ending="")
        path = self.write("""
            from shared_tests import Shared as Renamed
            class Own(unittest.TestCase):
                def test_own(self):
                    mark(self)
        """)
        done = self.run_tests(path)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(self.ran(), ["test_own", "test_shared"])
        # With -I Python does not look beside the file, here as in a direct run.
        self.assertNotEqual(self.run_tests(path, isolated=True).returncode, 0)

    def test_stopping_it_stops_its_tests(self):
        path = self.write("""
            class Long(unittest.TestCase):
                def test_long(self):
                    (ROOT / 'pid').write_text(str(os.getpid()) + ' ')
                    time.sleep(60)
        """)
        process = subprocess.Popen([sys.executable, str(SCRIPT), str(path)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            until = time.monotonic() + 30
            while not re.fullmatch(r"\d+ ", (self.root / "pid").read_text() if (self.root / "pid").exists() else ""):
                self.assertLess(time.monotonic(), until, "the test never started")
                time.sleep(0.02)
            process.send_signal(signal.SIGTERM)
            self.assertEqual(process.wait(timeout=30), 128 + signal.SIGTERM)
            child = int((self.root / "pid").read_text())
            while time.monotonic() < until:
                try:
                    os.kill(child, 0)
                except ProcessLookupError:
                    return
                time.sleep(0.02)
            self.fail("the test outlived the script that started it")
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate()


if __name__ == "__main__":
    unittest.main()
