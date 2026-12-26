#!/usr/bin/env python3
"""The facts check itself: what was not seen, or is bad in one worker, never passes."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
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


@unittest.skipUnless(sys.platform == "darwin", "the rules of a Mac's box")
class OwnRules(unittest.TestCase):
    """Connections and signals are tried under the rules that this very process was started with."""
    CLOSED = """(version 1)(deny default)(deny network*)(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))
(allow file-read*)(allow sysctl-read)"""

    def boxed(self, rules, starts):
        """A program that is started as Home starts a worker, and goes on running."""
        with starts:
            child = subprocess.Popen(["/usr/bin/sandbox-exec", "-p", rules, "-D", "PROVIDER_EXECUTABLE=/bin/cat", "/bin/cat"],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            self.addCleanup(child.stdout.close)
            self.addCleanup(child.wait)
            self.addCleanup(child.stdin.close)
            child.stdin.write(b"up\n")
            child.stdin.flush()
            self.assertEqual(child.stdout.readline(), b"up\n")
        return child.pid

    def refused(self, pid, starts):
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            # Which files it opens is asked elsewhere: the rules here let /bin/cat start, so they allow reading.
            real = starts.box["macos_allowed"]
            box = {**starts.box, "macos_allowed": lambda one, name, *more:
                   False if one == pid and name == b"file-read-data" else real(one, name, *more)}
            with mock.patch.object(facts.runpy, "run_path", return_value=box):
                return facts.macos_refusals([pid], home, {}, starts)

    def test_a_closed_box_refuses_and_every_opening_is_found(self):
        starts = facts.Starts(os.getpid())
        pid = self.boxed(self.CLOSED, starts)
        self.assertEqual(starts.of(pid), (self.CLOSED, ["PROVIDER_EXECUTABLE", "/bin/cat"]))
        self.assertLessEqual(set(facts.TRIED), set(self.refused(pid, starts)[pid]))
        for rule, what in (('(allow network-outbound (remote ip "localhost:*"))', "connect to an address"),
                           ("(allow signal (target pgrp))", "signal another process")):
            with self.subTest(rule):
                pid = self.boxed(self.CLOSED + rule, starts)
                with self.assertRaisesRegex(AssertionError, f"it can {what}"):
                    self.refused(pid, starts)

    def test_a_start_that_was_not_seen_is_no_result(self):
        starts = facts.Starts(os.getpid())
        pid = self.boxed(self.CLOSED, starts)
        with self.assertRaisesRegex(facts.NotSeen, "its start"):
            facts.Starts(os.getpid()).of(pid)
        started, _ = starts.seen[pid]
        # Before and after `sandbox-exec` cut the name from the path. The kernel shows five words both times.
        for words in (["PROVIDER_EXECUTABLE=/bin/cat", "/bin/cat"], ["PROVIDER_EXECUTABLE", "/bin/cat"]):
            starts.seen[pid] = started, [self.CLOSED, "-D", *words]
            self.assertEqual(starts.of(pid), (self.CLOSED, ["PROVIDER_EXECUTABLE", "/bin/cat"]))
        for start, words, why in (((0, 0), ["-D", "PROVIDER_EXECUTABLE=/bin/cat"], "another process"),
                                  (started, ["-D", "PROVIDER_EXECUTABLE"], "is missing"), (started, ["-D"], "is missing"),
                                  (started, ["-D", "OTHER", "/bin/cat", "-D"], "is missing"), (started, [], "is missing")):
            with self.subTest(words), self.assertRaisesRegex(facts.NotSeen, why):
                starts.seen[pid] = start, [self.CLOSED, *words]
                starts.of(pid)


if __name__ == "__main__":
    unittest.main()
