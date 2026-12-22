#!/usr/bin/env python3
"""The installed-program table must never turn a missing, silent, broken or hanging test into a PASS."""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
RUN = HERE / "v3-acceptance/run.py"
USE = "from v3home import Case, NotConnected\n"


class TableTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.tests = self.root / "tests"
        self.tests.mkdir()

    def table(self, files, *options, seconds=60, extra=None):
        for name, text in files.items():
            (self.tests / name).write_text(text)
        env = dict(os.environ, V3_BIN=str(self.root), RUNNER_TEMP=str(self.root), V3_TREE=str(self.root / "tree"),
                   V3_PATH_SECONDS=str(seconds))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS"):
            env.pop(name, None)
        env.update(extra or {})
        self.private = self.root / "private.txt"
        done = subprocess.run([sys.executable, str(RUN), "--tests", str(self.tests), "--out", str(self.root / "out"),
                               *([] if extra else ["--private", str(self.private)]), *options], env=env, capture_output=True, text=True)
        result = json.loads((self.root / "out/v3-acceptance.json").read_text())
        self.assertEqual(done.stdout, (self.root / "out/v3-acceptance.txt").read_text())
        return done, {row["check"]: row for row in result["rows"]}, result

    def test_every_check_has_a_row_and_nothing_passes_without_a_test(self):
        done, rows, result = self.table({})
        self.assertEqual(done.returncode, 0)
        self.assertEqual(len({row["path"] for row in rows.values()}), 12)
        self.assertEqual({row["state"] for row in rows.values()}, {"NOT CONNECTED"})
        self.assertEqual(result["closed"], [])
        self.assertIn("no acceptance test is plugged in", self.private.read_text())
        self.assertEqual(self.table({}, "--require-all")[0].returncode, 1)

    def test_states_and_reasons_come_from_the_test(self):
        done, rows, result = self.table({
            "path-04-a.py": USE + 'with Case("CC-4") as c:\n with c.check("CC-4") as proven: proven("it stopped")\n',
            "path-05-a.py": USE + 'with Case("PAID-1") as c:\n with c.check("PAID-1"): raise NotConnected("no gate")\n',
            "path-06-a.py": USE + 'with Case("ID-1") as c:\n with c.check("ID-1"): assert False, "wrong name"\n',
            "path-12-a.sh": 'printf "RESULT\\tSEC-AUD\\tPASS\\tthe record verifies\\n"\n'})
        self.assertEqual((rows["CC-4"]["state"], rows["CC-4"]["reason"]), ("PASS", "it stopped"))
        self.assertEqual((rows["PAID-1"]["state"], rows["ID-1"]["state"]), ("NOT CONNECTED", "FAIL"))
        # The repository is public: what a test saw stays out of everything but the private file.
        public = done.stdout + done.stderr + "".join(
            path.read_text() for path in (self.root / "out").iterdir())
        for seen in ("no gate", "wrong name"):
            self.assertNotIn(seen, public)
            self.assertIn(seen, self.private.read_text())
        self.assertEqual(self.private.stat().st_mode & 0o077, 0)
        self.assertEqual(result["closed"], ["CC-4", "SEC-AUD"])

    def test_a_broken_test_is_no_result(self):
        broken = {
            "a wait ran out": USE + 'with Case("CC-4") as c:\n with c.check("CC-4"): raise TimeoutError("slow")\n',
            "silent": USE + 'with Case("CC-4") as c: pass\n',
            "no output at all": "pass\n",
            "proves nothing": USE + 'with Case("CC-4") as c:\n with c.check("CC-4"): pass\n',
            "stops early": USE + 'with Case("CC-4") as c: raise RuntimeError("no program")\n',
            "passes, then crashes": 'print("RESULT\\tCC-4\\tPASS\\tfine", flush=True)\nraise SystemExit(3)\n',
            "two answers": 'print("RESULT\\tCC-4\\tFAIL\\tbad\\nRESULT\\tCC-4\\tPASS\\tgood")\n',
            "unknown word": 'print("RESULT\\tCC-4\\tSKIPPED\\tlater")\n',
            "no reason": 'print("RESULT\\tCC-4\\tPASS\\t ")\n',
            "another path's check": 'print("RESULT\\tCORE-1\\tPASS\\tfine")\n',
        }
        for name, text in broken.items():
            with self.subTest(name):
                done, rows, _ = self.table({"path-04-a.py": text}, "--path", "4", "--require-all")
                self.assertEqual(rows["CC-4"]["state"], "NO RESULT", rows["CC-4"])
                self.assertTrue(rows["CC-4"]["reason"])
                self.assertEqual(done.returncode, 1)

    def test_a_hanging_test_is_no_result(self):
        text = 'import time\nprint("RESULT\\tCC-4\\tPASS\\tfine", flush=True)\ntime.sleep(60)\n'
        _, rows, _ = self.table({"path-04-a.py": text}, "--path", "4", seconds=2)
        self.assertEqual(rows["CC-4"]["state"], "NO RESULT")
        self.assertIn("did not end", self.private.read_text())

    def test_the_private_file_is_refused_in_ci(self):
        done = subprocess.run([sys.executable, str(RUN), "--out", str(self.root / "out"), "--private", "x"],
                              env=dict(os.environ, CI="true", V3_BIN="/"), capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("refused in CI", done.stderr)

    def test_a_branch_brings_its_own_path_test(self):
        text = USE + 'with Case("CC-4") as c:\n with c.check("CC-4") as proven: proven("%s")\n'
        own = self.root / "tree/scripts/v3-acceptance"
        own.mkdir(parents=True)
        (own / "path-04-mine.py").write_text(text % "from the branch")
        _, rows, _ = self.table({"path-04-a.py": text % "shared"}, "--path", "4")
        self.assertEqual((rows["CC-4"]["reason"], rows["CC-4"]["test"]), ("from the branch", "branch"))

    def test_only_its_own_test_folders_are_ever_deleted(self):
        spec = importlib.util.spec_from_file_location("run", RUN)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        base = self.root / "elastos-v3-acceptance"
        (base / "p1-x/deep").mkdir(parents=True)
        (self.root / "precious").mkdir()
        (base / "p2-link").symlink_to(self.root / "precious")
        for wrong in (base, self.root, Path("/"), self.root / "precious", base / "p1-x/deep", base / "p2-link",
                      base / "p1-x/.."):
            with self.subTest(wrong), self.assertRaises(SystemExit):
                run.clear(wrong, base)
        with self.assertRaises(SystemExit):
            run.clear(self.root / "precious", self.root)
        self.assertTrue((self.root / "precious").is_dir() and (base / "p1-x/deep").is_dir())
        run.clear(base / "p1-x", base)
        self.assertFalse((base / "p1-x").exists())

    def test_paths_that_were_not_run_say_so(self):
        _, rows, _ = self.table({"path-04-a.py": USE + 'with Case("CC-4") as c:\n with c.check("CC-4") as p: p("ok")\n'},
                                "--path", "4")
        self.assertEqual(rows["CORE-1"]["state"], "NOT CONNECTED")
        self.assertFalse(rows["CORE-1"]["ran"])

    def test_no_path_has_two_test_files(self):
        numbers = [path.name[:7] for path in RUN.parent.glob("path-*")]
        self.assertEqual(len(numbers), len(set(numbers)), "a path file is there twice")
        self.assertLessEqual(set(numbers), {f"path-{number:02d}" for number in range(1, 13)})


if __name__ == "__main__":
    unittest.main()
