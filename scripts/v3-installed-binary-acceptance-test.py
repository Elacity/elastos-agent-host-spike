#!/usr/bin/env python3
"""The installed-program table must never turn a missing, silent, broken or hanging test into a PASS, nor
give a PASS that the installed program did not earn."""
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
# A test that installs a stand-in program: these tests are about the runner, not about the product.
USE = """import os, shutil, subprocess, sys, time
from pathlib import Path
from v3home import Case, NotConnected
def install(case, program="elastos"):
    home = case.home()
    home.elastos.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path(os.environ["V3_BIN"]) / program, home.elastos)
    return home
"""
CHECK = USE + 'with Case("CC-4") as c:\n with c.check("CC-4") as proven:\n  '
RAN = CHECK + 'install(c).run("version")\n  '


class TableTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.tests = self.root / "tests"
        self.tests.mkdir()
        self.private = self.root / "private.txt"
        (self.root / "tree").mkdir()
        (self.root / "tree/rust-toolchain.toml").write_text('channel = "1.95.0"\n')
        for name in ("elastos", "other"):
            (self.root / name).write_text(f'#!/bin/sh\n# {name}\n[ "$1" = crash ] && kill -SEGV $$\necho "$1"\n')
            (self.root / name).chmod(0o755)

    def table(self, files, *options, seconds=60, extra=None):
        for name, text in files.items():
            (self.tests / name).write_text(text)
        env = dict(os.environ, V3_BIN=str(self.root), RUNNER_TEMP=str(self.root), V3_TREE=str(self.root / "tree"),
                   V3_BUILT="1", V3_COMMIT="c" * 40, V3_PATH_SECONDS=str(seconds))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS"):
            env.pop(name, None)
        env.update(extra or {})
        done = subprocess.run([sys.executable, str(RUN), "--tests", str(self.tests), "--out", str(self.root / "out"),
                               "--private", str(self.private), *options], env=env, capture_output=True, text=True)
        self.assertTrue((self.root / "out/v3-acceptance.json").is_file(), done.stderr)
        result = json.loads((self.root / "out/v3-acceptance.json").read_text())
        self.assertEqual(done.stdout, (self.root / "out/v3-acceptance.txt").read_text())
        return done, {row["check"]: row for row in result["rows"]}, result

    def one(self, text, *options, **settings):
        """Run one test file for path 4: (state, what the private file says, the whole result, the process)."""
        done, rows, result = self.table({"path-04-a.py": text}, "--path", "4", *options, **settings)
        return rows["CC-4"]["state"], self.private.read_text(), result, done

    def test_every_check_has_a_row_and_nothing_passes_without_a_test(self):
        done, rows, result = self.table({})
        self.assertEqual(done.returncode, 0)
        self.assertEqual(len({row["path"] for row in rows.values()}), 12)
        self.assertEqual({(row["state"], row["ran"], row["test"]) for row in rows.values()},
                         {("NOT CONNECTED", False, "none")})
        self.assertEqual(result["passed"], [])
        self.assertIn("0 of the 0 checks tried", done.stdout)
        self.assertIn("no acceptance test is plugged in", self.private.read_text())
        self.assertEqual(self.table({}, "--require-all")[0].returncode, 1)

    def test_states_come_from_the_test_and_details_stay_private(self):
        done, rows, result = self.table({
            "path-04-a.py": RAN + 'proven("it stopped")\n',
            "path-05-a.py": USE + 'with Case("PAID-1") as c:\n with c.check("PAID-1"): raise NotConnected("no gate")\n',
            "path-06-a.py": USE + 'with Case("ID-1") as c:\n with c.check("ID-1"): assert False, "wrong name"\n'})
        self.assertEqual({check: rows[check]["state"] for check in ("CC-4", "PAID-1", "ID-1")},
                         {"CC-4": "PASS", "PAID-1": "NOT CONNECTED", "ID-1": "FAIL"}, self.private.read_text())
        self.assertEqual((result["passed"], result["commit"]), (["CC-4"], "c" * 40))
        self.assertIn("1 of the 3 checks tried", done.stdout)
        self.assertRegex(done.stdout, r"CC-4 .* PASS on (Mac|Linux) ")  # one system never shows a plain PASS
        # The repository is public: what a test saw stays out of everything but the private file.
        public = done.stdout + done.stderr + "".join(path.read_text() for path in (self.root / "out").iterdir())
        for seen in ("it stopped", "no gate", "wrong name"):
            self.assertNotIn(seen, public)
            self.assertIn(seen, self.private.read_text())
        self.assertEqual(self.private.stat().st_mode & 0o077, 0)

    def test_a_broken_test_is_no_result(self):
        def printed(line):
            return f"print({line!r}, flush=True)\n"
        broken = {
            "a wait ran out": CHECK + 'raise TimeoutError("slow")\n',
            "silent": USE + 'with Case("CC-4") as c: pass\n',
            "no output at all": "pass\n",
            "proves nothing": RAN + "pass\n",
            "two proofs": RAN + 'proven("one"); proven("two")\n',
            "stops early": USE + 'with Case("CC-4") as c: raise RuntimeError("no program")\n',
            "passes, then crashes": RAN + 'proven("fine")\nraise SystemExit(3)\n',
            "two answers": printed("RESULT\tCC-4\tFAIL\tbad\nRESULT\tCC-4\tPASS\tgood"),
            "unknown word": printed("RESULT\tCC-4\tSKIPPED\tlater"),
            "no reason": printed("RESULT\tCC-4\tPASS\t "),
            "another path's check": printed("RESULT\tCORE-1\tPASS\tfine"),
        }
        for name, text in broken.items():
            with self.subTest(name):
                state, private, result, done = self.one(text, "--require-all")
                self.assertEqual((state, result["passed"], done.returncode), ("NO RESULT", [], 1), private)

    def test_a_pass_needs_the_installed_program(self):
        for name, text in {
                "printed by hand": 'print("RESULT\\tCC-4\\tPASS\\tthe record verifies")\n',
                "never used": CHECK + 'proven("fine")\n',
                "installed, never used": CHECK + 'install(c); proven("fine")\n',
                "used outside the check": USE + 'with Case("CC-4") as c:\n install(c).run("version")\n'
                                                ' with c.check("CC-4") as proven: proven("fine")\n',
                "another program too": RAN + 'install(c, "other").run("version"); proven("fine")\n',
                "another program": RAN.replace("install(c)", 'install(c, "other")') + 'proven("fine")\n'}.items():
            with self.subTest(name):
                state, private, result, _ = self.one(text)
                self.assertEqual((state, result["passed"]), ("NO RESULT", []), private)
        self.assertEqual(self.one(RAN + 'proven("fine")\n')[0], "PASS")

    def test_an_error_after_the_proof_takes_the_pass_away(self):
        for error, state in (('assert False, "late"', "FAIL"), ('raise TimeoutError("late")', "NO RESULT"),
                             ('raise RuntimeError("late")', "NO RESULT"),
                             ('raise NotConnected("late")', "NOT CONNECTED")):
            with self.subTest(error):
                self.assertEqual(self.one(RAN + f'proven("fine")\n  {error}\n')[0], state)
        # The same after the check has ended, for example a last look that the app really stopped.
        self.assertEqual(self.one(RAN + 'proven("fine")\n assert False, "still running"\n')[0], "FAIL")
        self.assertEqual(self.one(RAN + 'proven("fine")\n raise TimeoutError("late")\n')[0], "NO RESULT")

    def test_python_without_assertions_cannot_pass(self):
        text = RAN + 'assert False, "wrong"\n  proven("fine")\n'
        self.assertEqual(self.one(text, extra={"PYTHONOPTIMIZE": "1"})[0], "FAIL")
        done = subprocess.run([sys.executable, "-O", "-c", "import v3home"], capture_output=True, cwd=RUN.parent)
        self.assertNotEqual(done.returncode, 0)

    def test_a_crash_is_not_a_refusal(self):
        state, private, _, _ = self.one(
            CHECK + 'code, _, _ = install(c).command("crash")\n  assert code\n  proven("refused")\n')
        self.assertEqual(state, "FAIL")
        self.assertIn("crashed", private)

    def test_only_the_named_refusal_counts(self):
        for answer, state in (('False, "Error: bundle_revoked: by its publisher"', "PASS"),
                              ('False, "Error: signing failed before staging"', "FAIL"),
                              ('False, "Error: bundle_store_io: disk full"', "FAIL"), ('True, "bafy"', "FAIL")):
            with self.subTest(answer):
                self.assertEqual(self.one(
                    CHECK + f'home = install(c); home.run("version")\n  home.stage = lambda *_: ({answer})\n'
                    '  home.refused("app", "signature", "bundle_revoked")\n  proven("refused")\n')[0], state)

    def test_given_programs_name_no_commit_and_close_nothing(self):
        state, _, result, done = self.one(RAN + 'proven("fine")\n', "--require-all", extra={"V3_BUILT": "0"})
        self.assertEqual((state, result["passed"], done.returncode), ("PASS", [], 1))
        self.assertTrue(result["commit"].startswith("unknown"))
        self.assertIn("Commit unknown", done.stdout)

    def test_a_program_that_changes_during_the_run_closes_nothing(self):
        state, _, result, _ = self.one(
            RAN + 'Path(os.environ["V3_BIN"], "elastos").write_text("new")\n  proven("fine")\n')
        self.assertEqual((state, result["passed"]), ("NO RESULT", []))

    def test_the_commit_is_read_from_the_tree(self):
        tree = self.root / "tree"

        def git(*args):
            return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false",
                                   "-C", str(tree), *args], check=True, capture_output=True, text=True).stdout.strip()
        git("init", "-q")
        (tree / "a").write_text("1")
        git("add", ".")
        git("commit", "-qm", "one")
        self.assertEqual(self.one("pass\n")[2]["commit"], git("rev-parse", "HEAD"))
        (tree / "a").write_text("2")
        _, _, result, _ = self.one(RAN + 'proven("fine")\n')
        self.assertEqual((result["commit"], result["passed"]), (git("rev-parse", "HEAD") + "-dirty", []))

    def test_a_hanging_test_is_no_result_and_leaves_nothing_running(self):
        state, private, _, _ = self.one(RAN + '''proven("fine")
  stubborn = "trap '' TERM; while :; do sleep 0.2; done"
  folder = Path(os.environ["V3_WORK"]) / "home/left-running"
  subprocess.Popen(["/bin/sh", "-c", stubborn, str(folder)], start_new_session=True)
  Path(os.environ["V3_BIN"], "started").touch()
  time.sleep(60)
''', seconds=5)
        self.assertTrue((self.root / "started").exists())
        self.assertEqual(state, "NO RESULT")
        self.assertIn("the runner stopped this test", private)
        table = subprocess.run(["ps", "-axwwo", "command="], capture_output=True, text=True).stdout
        self.assertNotIn("home/left-running", "\n".join(row for row in table.splitlines() if self.root.name in row))

    def test_a_program_whose_command_names_nothing_is_stopped_too(self):
        state, _, _, _ = self.one(RAN + """proven("fine")
  left = subprocess.Popen(["/bin/sleep", "4321"], start_new_session=True)
  (Path(os.environ["V3_WORK"]) / "sessions").write_text(str(left.pid))
  Path(os.environ["V3_BIN"], "left").write_text(str(left.pid))
""")
        self.assertEqual(state, "PASS")
        with self.assertRaises(ProcessLookupError):
            os.kill(int((self.root / "left").read_text()), 0)

    def combine(self, *results, options=()):
        paths = []
        for number, (platform, states, changes) in enumerate(results):
            paths.append(self.root / f"result-{number}.json")
            paths[-1].write_text(json.dumps(dict({"commit": "c" * 40, "platform": platform, "rows": [
                {"check": check, "state": state or "NOT CONNECTED", "ran": state is not None}
                for check, state in states.items()]}, **changes)))
        done = subprocess.run([sys.executable, str(RUN.with_name("combine.py")), *map(str, paths), "--out",
                               str(self.root / "both.json"), *options], capture_output=True, text=True)
        rows = {row["check"]: row["state"] for row in json.loads((self.root / "both.json").read_text())["rows"]} \
            if not done.returncode else {}
        return done, rows

    def test_a_check_closes_only_when_both_systems_pass(self):
        mac = {"A": "PASS", "B": "PASS", "C": "PASS", "D": "PASS", "E": None, "F": None}
        linux = {"A": "PASS", "B": "FAIL", "C": "NO RESULT", "D": None, "E": "PASS", "F": None}
        done, rows = self.combine(("Darwin-arm64", mac, {}), ("Linux-x86_64", linux, {}))
        self.assertEqual(rows, {"A": "PASS", "B": "FAIL", "C": "NO RESULT", "D": "NO RESULT", "E": "NO RESULT",
                                "F": "NOT CONNECTED"})
        self.assertIn("1 of 6 checks are closed", done.stdout)
        self.assertEqual(self.combine(("Darwin-arm64", {"A": "PASS"}, {}))[1], {"A": "NO RESULT"})
        self.assertEqual(self.combine(("Darwin-arm64", {"A": "PASS"}, {}), ("Linux-x86_64", {"A": "PASS"}, {}),
                                      ("Linux-aarch64", {"A": "FAIL"}, {}))[1], {"A": "FAIL"})
        for change in ({"commit": "d" * 40}, {"commit": "unknown (programs given with --bin)"}):
            self.assertIn("refused", self.combine(("Darwin-arm64", {"A": "PASS"}, change),
                                                  ("Linux-x86_64", {"A": "PASS"}, {}))[0].stderr)
        dirty = {"commit": "c" * 40 + "-dirty"}
        self.assertIn("refused", self.combine(("Darwin-arm64", {"A": "PASS"}, dirty),
                                              ("Linux-x86_64", {"A": "PASS"}, dirty))[0].stderr)

    def test_the_private_file_is_refused_in_ci(self):
        done = subprocess.run([sys.executable, str(RUN), "--out", str(self.root / "out"), "--private", "x"],
                              env=dict(os.environ, CI="true", V3_BIN="/"), capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("refused in CI", done.stderr)

    def test_a_branch_brings_its_own_path_test(self):
        own = self.root / "tree/scripts/v3-acceptance"
        own.mkdir(parents=True)
        (own / "path-04-mine.py").write_text(RAN + 'proven("from the branch")\n')
        _, rows, _ = self.table({"path-04-a.py": RAN + 'proven("shared")\n'}, "--path", "4")
        self.assertEqual((rows["CC-4"]["state"], rows["CC-4"]["test"]), ("PASS", "branch"))
        self.assertIn("from the branch", self.private.read_text())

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
        _, rows, _ = self.table({"path-04-a.py": RAN + 'proven("ok")\n'}, "--path", "4")
        self.assertEqual(rows["CORE-1"]["state"], "NOT CONNECTED")
        self.assertFalse(rows["CORE-1"]["ran"])

    def test_the_path_files_are_all_there(self):
        """The owners of paths 1, 8 and 9 bring those files with their own change. No other file may be missing."""
        numbers = [path.name[:7] for path in RUN.parent.glob("path-*.py")]
        self.assertEqual(len(numbers), len(set(numbers)), "a path file is there twice")
        self.assertEqual(set(numbers) | {"path-01", "path-08", "path-09"},
                         {f"path-{number:02d}" for number in range(1, 13)})


if __name__ == "__main__":
    unittest.main()
