#!/usr/bin/env python3
"""The installed-program table must never turn a missing, silent, broken or hanging test into a PASS, nor
give a PASS that the installed program did not earn."""
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE / "v3-acceptance"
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
# A stand-in for a Home that shows these apps, and one more after the owner has added it.
LAUNCHER = RAN + """home, shown = c.homes[0], {shown}
  def post(path, body):
      if {added} == 200: shown.append(dict(target="app"))
      return type("Reply", (), dict(status={added}))
  home.port, home.post = 1, post
  home.ok = lambda path, *_: dict(targets=shown) if path.endswith("summary") else dict(capsule_id="app-1")
  assert home.open_from_launcher("app", "bafy") == "app-1"
  """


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
        self.git("init", "-q")
        self.commit = self.save()
        # The runner from a folder of its own, so that local changes in this checkout do not colour the results.
        self.run_py = self.root / "harness/scripts/v3-acceptance/run.py"
        shutil.copytree(SOURCE, self.run_py.parent, ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copy2(HERE / "v3-installed-binary-acceptance.sh", self.run_py.parent.parent)
        for name in ("elastos", "other"):
            (self.root / name).write_text(f'#!/bin/sh\n# {name}\n[ "$1" = crash ] && kill -SEGV $$\necho "$1"\n')
            (self.root / name).chmod(0o755)

    def git(self, *args, tree=None):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-C",
                               str(tree or self.root / "tree"), *args], check=True, capture_output=True,
                              text=True).stdout.strip()

    def save(self, tree=None):
        self.git("add", ".", tree=tree)
        self.git("commit", "-qm", "saved", tree=tree)
        return self.git("rev-parse", "HEAD", tree=tree)

    def table(self, files, *options, seconds=60, extra=None):
        for name, text in files.items():
            (self.tests / name).write_text(text)
        env = dict(os.environ, V3_BIN=str(self.root), RUNNER_TEMP=str(self.root), V3_TREE=str(self.root / "tree"),
                   V3_BUILT="1", V3_PATH_SECONDS=str(seconds))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT"):
            env.pop(name, None)
        env.update(extra or {})
        # The script asks this before the build.
        env.setdefault("V3_COMMIT", subprocess.run([sys.executable, str(self.run_py), "--source"], env=env,
                                                   capture_output=True, text=True).stdout.strip())
        done = subprocess.run([sys.executable, str(self.run_py), "--tests", str(self.tests), "--out", str(self.root / "out"),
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
        self.assertEqual((result["passed"], result["commit"]), (["CC-4"], self.commit))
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
        done = subprocess.run([sys.executable, "-O", "-c", "import v3home"], capture_output=True, cwd=SOURCE)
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

    def test_only_git_can_name_the_commit(self):
        tree, passes = self.root / "tree", RAN + 'proven("fine")\n'
        self.assertEqual(self.one(passes)[2]["commit"], self.commit)
        (tree / "a").write_text("a new file nobody committed")
        _, _, result, _ = self.one(passes)
        self.assertEqual((result["passed"], result["commit"]), ([], self.commit + "-dirty"))
        self.save()
        # Said before the build, but not what git says now; changed while the tests ran; a copy that git does not know.
        shutil.copytree(tree, self.root / "copy", ignore=shutil.ignore_patterns(".git"))
        touch = RAN + 'Path(os.environ["V3_TREE"], "b").touch()\n  proven("fine")\n'
        for text, extra in ((passes, {"V3_COMMIT": self.commit}), (passes, {"V3_COMMIT": ""}),
                            (passes, {"V3_TREE": str(self.root / "copy")}), (touch, {})):
            with self.subTest(extra or "changed while the tests ran"):
                state, _, result, _ = self.one(text, extra=extra)
                self.assertEqual((state, result["passed"], result["commit"][:7]), ("PASS", [], "unknown"))

    def test_shared_tests_that_nobody_committed_close_nothing(self):
        harness = self.root / "harness"
        self.git("init", "-q", tree=harness)
        self.save(harness)
        self.assertEqual(self.one(RAN + 'proven("fine")\n')[2]["passed"], ["CC-4"])
        with (self.run_py.parent / "v3home.py").open("a") as file:
            file.write("# a local change\n")
        _, _, result, _ = self.one(RAN + 'proven("fine")\n')
        self.assertEqual((result["passed"], result["commit"]), ([], self.commit + "-dirty"))

    def test_a_second_block_cannot_hide_the_first(self):
        good, bad = 'proven("first worked")', 'assert False, "second failed"'
        for first, second in ((good, bad), (bad, good), (good, good)):
            with self.subTest(f"{first}, {second}"):
                again = f'\n with c.check("CC-4") as proven:\n  c.homes[0].run("version")\n  {second}\n'
                state, _, result, _ = self.one(RAN + first + again)
                self.assertEqual((state, result["passed"]), ("NO RESULT", []))
        other = '\n with c.check("CORE-1") as proven:\n  assert False, "in a check of another path"\n'
        self.assertEqual(self.one(RAN + good + other)[0], "NO RESULT")

    def test_an_answer_counts_for_the_program_that_runs(self):
        """An update that replaces the file does not make the old program, still running, the new one."""
        text = CHECK + """home = install(c, "other"); home.start = None
  import http.server, threading
  server = http.server.HTTPServer(("127.0.0.1", 0), http.server.SimpleHTTPRequestHandler)
  threading.Thread(target=server.serve_forever, daemon=True).start()
  home.port, home.running = server.server_port, home.installed()
  shutil.copy2(Path(os.environ["V3_BIN"]) / "elastos", home.elastos)
  home.get("/")
  proven("the update works")
"""
        state, private, _, _ = self.one(text)
        self.assertEqual(state, "NO RESULT")
        self.assertIn("a program other than the one that was built", private)

    def test_an_app_that_the_launcher_does_not_show_is_not_connected(self):
        for shown, state in (([], "NOT CONNECTED"), ([{"target": "wallet"}], "NOT CONNECTED"),
                             ([{"target": "app"}, {"target": "x", "id": "bafy"}], "FAIL"), ([{"target": "app"}], "PASS")):
            with self.subTest(shown):
                self.assertEqual(self.one(
                    LAUNCHER.format(shown=shown, added=404) + "proven('opened')\n")[0], state)
        # Added by a request that no page sends, and then by one that a page does send.
        for page, state in (("", "NOT CONNECTED"), ("fetch('/api/home/apps/install')", "PASS")):
            with self.subTest(page):
                self.assertEqual(self.one(LAUNCHER.format(shown=[], added=200) + f"""
  (home.data / "capsules/home").mkdir(parents=True)
  (home.data / "capsules/home/a.js").write_text({page!r})
  if home.no_page(): raise NotConnected("no page")
  proven("opened")
""")[0], state)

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
        """Each result: (platform, {check: state, or None when it was not tried}, {field: another value}, {row field})."""
        spec = importlib.util.spec_from_file_location("run", self.run_py)
        run = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(run)
        numbers = {check: number for number, (_, checks) in run.PATHS.items() for check in checks}
        paths = []
        for number, (platform, states, changes, *row) in enumerate(results):
            paths.append(self.root / f"result-{number}.json")
            paths[-1].write_text(json.dumps(dict({
                "schema": run.SCHEMA, "harness": run.harness(), "commit": "c" * 40, "platform": platform, "rows": [
                    dict({"check": check, "path": numbers[check], "state": state or "NOT CONNECTED",
                          "ran": state is not None, "test": "branch", "test_sha256": "a"}, **(row[0] if row else {}))
                    for check, state in states.items()]}, **changes)))
        done = subprocess.run([sys.executable, str(self.run_py.with_name("combine.py")), *map(str, paths), "--out",
                               str(self.root / "both.json"), *options], capture_output=True, text=True)
        rows = {row["check"]: row["state"] for row in json.loads((self.root / "both.json").read_text())["rows"]} \
            if not done.returncode else {}
        return done, rows

    def test_a_check_closes_only_when_both_systems_pass(self):
        checks = ("CORE-1", "BUS-1", "NS-1", "KIT-2", "CC-1", "CC-2")
        mac = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        linux = dict(zip(checks, ("PASS", "FAIL", "NO RESULT", None, "PASS", None)))
        done, rows = self.combine(("Darwin-arm64", mac, {}), ("Linux-x86_64", linux, {}))
        self.assertEqual([rows[check] for check in checks],
                         ["PASS", "FAIL", "NO RESULT", "NO RESULT", "NO RESULT", "NOT CONNECTED"])
        self.assertIn("1 of 20 checks are closed", done.stdout)
        one = {"CC-4": "PASS"}
        self.assertEqual(self.combine(("Darwin-arm64", one, {}))[1]["CC-4"], "NO RESULT")
        self.assertEqual(self.combine(("Darwin-arm64", one, {}), ("Linux-x86_64", one, {}),
                                      ("Linux-aarch64", {"CC-4": "FAIL"}, {}))[1]["CC-4"], "FAIL")
        # A check that no result names is not closed.
        self.assertEqual(self.combine(("Darwin-arm64", one, {}), ("Linux-x86_64", one, {}),
                                      options=["--require-all"])[0].returncode, 1)
        self.assertEqual(self.combine(("Darwin-arm64", {}, {}), ("Linux-x86_64", {}, {}),
                                      options=["--require-all"])[0].returncode, 1)

    def test_results_that_prove_nothing_together_are_refused(self):
        one = {"CC-4": "PASS"}
        for change in ({"commit": "d" * 40}, {"schema": "elastos.v3-acceptance/v1"}, {"harness": "b" * 64}):
            with self.subTest(change):
                self.assertIn("refused", self.combine(("Darwin-arm64", one, change), ("Linux-x86_64", one, {}))[0].stderr)
        for commit in ("unknown (programs given with --bin)", "c" * 40 + "-dirty", "", "c" * 12):
            both = {"commit": commit}
            with self.subTest(both):
                self.assertIn("refused", self.combine(("Darwin-arm64", one, both), ("Linux-x86_64", one, both))[0].stderr)
        # Another version of the path's own test: on one system only, or a shared one that is no longer the file here.
        shared = {"test": "shared", "test_sha256": "b"}
        for rows in ([{"test_sha256": "a"}, {"test_sha256": "b"}], [shared, shared]):
            with self.subTest(rows):
                self.assertIn("another version", self.combine(
                    ("Darwin-arm64", one, {}, rows[0]), ("Linux-x86_64", one, {}, rows[1]))[0].stderr)

    def test_a_real_result_of_these_tests_can_be_combined(self):
        name = next(SOURCE.glob("path-04-*.py")).name
        (self.run_py.parent / name).write_text(RAN + 'proven("fine")\n')
        self.tests = self.run_py.parent
        _, _, result = self.table({}, "--path", "4")
        both = []
        for system in ("Darwin-arm64", "Linux-aarch64"):
            both.append(self.root / f"{system}.json")
            both[-1].write_text(json.dumps(dict(result, platform=system)))
        combine = [sys.executable, str(self.run_py.with_name("combine.py")), *map(str, both)]
        done = subprocess.run(combine, capture_output=True, text=True)
        self.assertIn("1 of 20 checks are closed", done.stdout, done.stderr)
        # The test asks more today: yesterday's result does not count any more.
        with (self.run_py.parent / name).open("a") as file:
            file.write("# asks more\n")
        self.assertIn("run it again", subprocess.run(combine, capture_output=True, text=True).stderr)

    def test_the_private_file_is_refused_in_ci(self):
        done = subprocess.run([sys.executable, str(SOURCE / "run.py"), "--out", str(self.root / "out"), "--private", "x"],
                              env=dict(os.environ, CI="true", V3_BIN="/"), capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("refused in CI", done.stderr)

    def test_a_branch_brings_its_own_path_test(self):
        own = self.root / "tree/scripts/v3-acceptance"
        own.mkdir(parents=True)
        (own / "path-04-mine.py").write_text(RAN + 'proven("from the branch")\n')
        self.save()
        _, rows, _ = self.table({"path-04-a.py": RAN + 'proven("shared")\n'}, "--path", "4")
        self.assertEqual((rows["CC-4"]["state"], rows["CC-4"]["test"]), ("PASS", "branch"))
        self.assertIn("from the branch", self.private.read_text())

    def test_only_its_own_test_folders_are_ever_deleted(self):
        spec = importlib.util.spec_from_file_location("run", SOURCE / "run.py")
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
        numbers = [path.name[:7] for path in SOURCE.glob("path-*.py")]
        self.assertEqual(len(numbers), len(set(numbers)), "a path file is there twice")
        self.assertEqual(set(numbers) | {"path-01", "path-08", "path-09"},
                         {f"path-{number:02d}" for number in range(1, 13)})


if __name__ == "__main__":
    unittest.main()
