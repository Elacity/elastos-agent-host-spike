#!/usr/bin/env python3
"""Exercise test subprocess ceilings, diagnostics, and descendant cleanup."""

import importlib.util
import math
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
        result = timeouts.run_subprocess(
            [sys.executable, "-I", "-S", "-c", "import time; time.sleep(0.2)"],
            timeout=5, capture_output=True)
        self.assertEqual(result.returncode, 0)
        ceiling = timeouts.scaled_timeout(1)
        sleep_secs = math.ceil(ceiling) + 30
        cmd = [sys.executable, "-I", "-S", "-c",
               f"import time; time.sleep({sleep_secs})", "sleep-fixture"]
        with self.assertRaises(timeouts.SubprocessTimeoutError) as caught:
            timeouts.run_subprocess(cmd, timeout=1, label="sleeping-child.py", capture_output=True)
        error = caught.exception
        self.assertIsInstance(error, subprocess.TimeoutExpired)
        self.assertEqual(error.timeout, ceiling)
        self.assertGreaterEqual(error.elapsed, ceiling)
        self.assertLess(error.elapsed, sleep_secs)
        for value in ("sleeping-child.py", "sleep-fixture", f"ceiling {ceiling:.2f}s",
                      f"{error.elapsed:.2f}s"):
            self.assertIn(value, str(error))

    def test_run_subprocess_applies_timeout_scale(self):
        for expires in (False, True):
            with self.subTest(expires=expires), \
                    mock.patch.dict(os.environ, {timeouts.SCALE_ENV: "4"}), \
                    mock.patch.object(subprocess, "Popen") as popen, \
                    mock.patch.object(timeouts, "stop_subprocess", return_value=(b"", b"")):
                proc = popen.return_value
                proc.returncode = 0
                if expires:
                    proc.communicate.side_effect = subprocess.TimeoutExpired(["fixture"], 12)
                    with self.assertRaises(timeouts.SubprocessTimeoutError) as caught:
                        timeouts.run_subprocess(["fixture"], timeout=3)
                    self.assertIn("ceiling 12.00s (3 * 4)", str(caught.exception))
                else:
                    proc.communicate.return_value = (b"", b"")
                    timeouts.run_subprocess(["fixture"], timeout=3)
                proc.communicate.assert_called_once_with(input=None, timeout=12.0)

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
            base = 2
            sleep_secs = math.ceil(timeouts.scaled_timeout(base)) + 60
            code = ("import os, subprocess, sys; from pathlib import Path; "
                    "p = subprocess.Popen([sys.executable, '-I', '-S', '-c', "
                    f"'import time; time.sleep({sleep_secs})']); "
                    "target = Path(sys.argv[1]); temporary = target.with_suffix('.tmp'); "
                    "temporary.write_text(str(p.pid)); os.replace(temporary, target)")
            real_popen = subprocess.Popen
            children = []

            def record(*args, **kwargs):
                child = real_popen(*args, **kwargs)
                children.append(child)
                # The time limit under test begins when the grandchild is there.
                while not pid_file.exists() and child.poll() is None:
                    time.sleep(0.01)
                return child

            with mock.patch.object(subprocess, "Popen", record):
                with self.assertRaises(timeouts.SubprocessTimeoutError):
                    timeouts.run_subprocess([sys.executable, "-I", "-S", "-c", code, str(pid_file)],
                                            timeout=base, capture_output=True)
            self.assertIsNotNone(children[0].returncode)
            pid = int(pid_file.read_text())
            try:
                self.assertTrue(timeouts.wait_process_stopped(pid, timeout=5),
                                "grandchild survived the group timeout")
            finally:
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def test_wait_process_stopped_handles_reap_races_and_non_proc_hosts(self):
        cases = (
            ("gone", False, ProcessLookupError(), None, True),
            ("zombie", True, None, "123 (comm with ) delimiter) Z rest", True),
            ("dead", True, None, "123 (comm) X rest", True),
            ("dead-lowercase", True, None, "123 (comm) x rest", True),
            ("stat-vanished", True, None, FileNotFoundError(), True),
            ("stat-process-gone", True, None, ProcessLookupError(), True),
            ("linux-live", True, None, "123 (comm) S rest", False),
            ("mac-live", False, None, FileNotFoundError(), False),
        )
        for name, has_proc, kill_error, stat_result, expected in cases:
            with self.subTest(name=name), \
                    mock.patch.object(os, "kill", side_effect=kill_error), \
                    mock.patch.object(os.path, "isdir", return_value=has_proc) as isdir, \
                    mock.patch("builtins.open", mock.mock_open()) as stat, \
                    mock.patch.object(time, "monotonic", side_effect=[0, 1000]), \
                    mock.patch.object(time, "sleep") as sleep:
                if isinstance(stat_result, Exception):
                    stat.side_effect = stat_result
                else:
                    stat.return_value.__enter__.return_value.read.return_value = stat_result
                self.assertEqual(timeouts.wait_process_stopped(123), expected)
                isdir.assert_called_once_with("/proc/self")
                if not has_proc:
                    stat.assert_not_called()
                sleep.assert_not_called()

    def test_wait_process_stopped_polls_until_exit(self):
        with mock.patch.object(os, "kill", side_effect=[None, ProcessLookupError()]), \
                mock.patch.object(os.path, "isdir", return_value=False), \
                mock.patch.object(time, "monotonic", side_effect=[0, 0]), \
                mock.patch.object(time, "sleep") as sleep:
            self.assertTrue(timeouts.wait_process_stopped(123))
        sleep.assert_called_once_with(0.05)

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

    def test_a_group_of_ended_programs_still_gives_its_output(self):
        proc = mock.Mock(pid=12345)
        proc.communicate.return_value = (b"tail", None)
        with mock.patch.object(os, "killpg", side_effect=PermissionError(1, "Operation not permitted")):
            self.assertEqual(timeouts.stop_subprocess(proc), (b"tail", None))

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
