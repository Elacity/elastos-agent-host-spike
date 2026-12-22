#!/usr/bin/env python3
"""The facts check itself: what was not seen, or is bad in one worker, never passes."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock

path = Path(__file__).with_name("app_worker_facts.py")
spec = importlib.util.spec_from_file_location("app_worker_facts", path)
facts = importlib.util.module_from_spec(spec)
spec.loader.exec_module(facts)
GOOD = {"program": "d", "filter": ["2", "1", 0], "environment": "",
        "files": {"0": "pipe:[1]", "1": "pipe:[2]", "2": "pipe:[3]"}}


class Facts(unittest.TestCase):
    def linux(self, code=0, stderr="", uid=501, **changed):
        """One look at a Linux worker whose reader answers this."""
        done = subprocess.CompletedProcess([], code, json.dumps({**GOOD, **changed}) if not code else "", stderr)
        refused = mock.Mock(side_effect=PermissionError)
        with mock.patch.object(facts.subprocess, "run", return_value=done), \
                mock.patch.object(facts.os, "getuid", return_value=uid), \
                mock.patch.object(facts.os, "listdir", refused), \
                mock.patch.object(facts.Path, "read_bytes", refused):
            return facts.linux(7, "/home/me", "d")

    def test_a_good_worker_shows_every_fact(self):
        self.assertEqual(self.linux(), facts.FACTS["linux"])

    def test_a_refused_sudo_is_no_result(self):
        with self.assertRaisesRegex(facts.NotSeen, "a password is required"):
            self.linux(code=1, stderr="sudo: a password is required")
        with mock.patch.object(facts.subprocess, "run", side_effect=FileNotFoundError):
            with self.assertRaises(facts.NotSeen):
                facts.linux(7, "/home/me", "d")

    def test_each_wrong_fact_is_a_failure(self):
        for changed in ({"program": "other"}, {"filter": ["0", "1", 0]}, {"filter": ["2", "1", 8]},
                        {"files": {**GOOD["files"], "3": "pipe:[4]"}}, {"files": {**GOOD["files"], "1": "/home/me/key"}},
                        {"files": {**GOOD["files"], "1": "socket:[9]"}}, {"environment": "ELASTOS_DATA_DIR=/x"},
                        {"environment": "A=1\0TMPDIR=/home/me/a b"}):
            with self.subTest(changed), self.assertRaises(AssertionError):
                self.linux(**changed)

    def test_a_home_with_a_space_in_its_name_is_found(self):
        with self.assertRaises(AssertionError):
            facts.check_environment("TMPDIR=/Users/me/Library/Application Support/elastos/x", "/Users/me/Library/Application Support/elastos")
        facts.check_environment("", "/Users/me/Library/Application Support/elastos")

    def test_one_bad_worker_is_named_whichever_it_is(self):
        every = facts.FACTS[sys.platform]
        self.assertEqual(facts.look({"a": 1, "b": 2}, "/h", "d", lambda *_: every), {"a": every, "b": every})
        for bad, name in ((1, "a"), (2, "b")):
            def broken(pid, *_):
                assert pid != bad, "it holds a file"
                return every

            def hidden(pid, *_):
                if pid == bad:
                    raise facts.NotSeen("sudo")
                return every

            def partial(pid, *_):
                return every[1:] if pid == bad else every
            with self.assertRaisesRegex(AssertionError, f"the worker of {name}: it holds a file"):
                facts.look({"a": 1, "b": 2}, "/h", "d", broken)
            for one in (hidden, partial):
                with self.assertRaisesRegex(facts.NotSeen, f"the worker of {name}: "):
                    facts.look({"a": 1, "b": 2}, "/h", "d", one)


if __name__ == "__main__":
    unittest.main()
