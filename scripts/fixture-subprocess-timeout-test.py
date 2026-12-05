#!/usr/bin/env python3
"""Exercise test subprocess ceilings, diagnostics, and descendant cleanup."""

import importlib.util
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "fixture_subprocess_timeout", Path(__file__).with_name("fixture-subprocess-timeout.py"))
timeouts = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = timeouts
spec.loader.exec_module(timeouts)


class SubprocessTimeoutTests(unittest.TestCase):
    def test_sleep_ceiling_and_scale(self):
        cmd = [sys.executable, "-I", "-S", "-c", "import time; time.sleep(1.4)", "sleep-fixture"]
        with mock.patch.dict(os.environ, {timeouts.SCALE_ENV: "1"}):
            with self.assertRaises(timeouts.SubprocessTimeoutError) as caught:
                timeouts.run_subprocess(cmd, timeout=1, label="sleeping-child.py", capture_output=True)
        error = caught.exception
        self.assertIsInstance(error, subprocess.TimeoutExpired)
        self.assertGreaterEqual(error.elapsed, 1)
        for value in ("sleeping-child.py", "sleep-fixture", "ceiling 1.00s", f"{error.elapsed:.2f}s"):
            self.assertIn(value, str(error))
        with mock.patch.dict(os.environ, {timeouts.SCALE_ENV: "2"}):
            result = timeouts.run_subprocess(cmd, timeout=1, capture_output=True)
        self.assertEqual(result.returncode, 0)

    def test_scale_validation(self):
        for value in ("0", "-1", "0.5", "abc", "nan", "inf", "999"):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, timeouts.SCALE_ENV):
                timeouts.scaled_timeout(1, {timeouts.SCALE_ENV: value})
        for value in ({}, {timeouts.SCALE_ENV: ""}, {timeouts.SCALE_ENV: "1"}):
            self.assertEqual(timeouts.scaled_timeout(3, value), 3)
        self.assertEqual(timeouts.scaled_timeout(3, {timeouts.SCALE_ENV: "20"}), 60)
        for base in (0, -1, float("nan"), float("inf")):
            with self.subTest(base=base), self.assertRaises(ValueError):
                timeouts.scaled_timeout(base)

    def test_timeout_kills_group_even_after_parent_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            pid_file = Path(directory, "grandchild.pid")
            code = ("import subprocess, sys; from pathlib import Path; "
                    "p = subprocess.Popen([sys.executable, '-I', '-S', '-c', "
                    "'import time; time.sleep(60)']); Path(sys.argv[1]).write_text(str(p.pid))")
            real_popen = subprocess.Popen
            children = []

            def record(*args, **kwargs):
                child = real_popen(*args, **kwargs)
                children.append(child)
                return child

            with mock.patch.dict(os.environ, {timeouts.SCALE_ENV: "1"}), \
                    mock.patch.object(subprocess, "Popen", record):
                with self.assertRaises(timeouts.SubprocessTimeoutError):
                    timeouts.run_subprocess([sys.executable, "-I", "-S", "-c", code, str(pid_file)],
                                            timeout=1, capture_output=True)
            self.assertIsNotNone(children[0].returncode)
            pid = int(pid_file.read_text())
            try:
                for _ in range(50):
                    try:
                        os.kill(pid, 0)
                    except ProcessLookupError:
                        break
                    # Linux can retain a stopped orphan as a zombie until init reaps it.
                    stat = Path(f"/proc/{pid}/stat")
                    if stat.exists() and stat.read_text().split(") ", 1)[1].startswith("Z"):
                        break
                    time.sleep(0.1)
                else:
                    self.fail("grandchild survived the group timeout")
            finally:
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def test_post_kill_drain_is_bounded(self):
        proc = mock.Mock(pid=12345)
        proc.communicate.side_effect = subprocess.TimeoutExpired(["escaped-writer"], 5, output=b"tail")
        proc.wait.side_effect = subprocess.TimeoutExpired(["escaped-writer"], 5)
        with mock.patch.object(os, "killpg"):
            self.assertEqual(timeouts.stop_subprocess(proc), (b"tail", None))
        proc.communicate.assert_called_once_with(timeout=5)
        proc.wait.assert_called_once_with(timeout=5)
        for stream in (proc.stdin, proc.stdout, proc.stderr):
            stream.close.assert_called_once_with()

    def test_wait_reports_command_and_elapsed(self):
        proc = mock.Mock(args=["quick-child", "argument"])
        proc.wait.side_effect = subprocess.TimeoutExpired(proc.args, 5)
        with mock.patch.dict(os.environ, {timeouts.SCALE_ENV: "2"}):
            with self.assertRaises(timeouts.SubprocessTimeoutError) as caught:
                timeouts.wait_subprocess(proc, timeout=5)
        proc.wait.assert_called_once_with(timeout=10)
        self.assertIn("quick-child", str(caught.exception))
        self.assertIn("argument", str(caught.exception))
        self.assertIn("ceiling 10.00s", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
