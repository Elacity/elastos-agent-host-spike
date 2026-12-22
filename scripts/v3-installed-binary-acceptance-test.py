#!/usr/bin/env python3
"""The installed-program table must never turn a missing, silent, broken or hanging test into a PASS, nor
give a PASS that the installed program did not earn."""
import hashlib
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
# A stand-in for a Home: what its launcher shows, and what it answers when an app is opened.
LAUNCHER = RAN + """home = c.homes[0]; home.port = 1
  home.opened.add("open-before")
  home.ok = lambda path, *_: dict(targets={shown}) if path.endswith("summary") else {opened}
  home.open_from_launcher("app", "bafy")
  proven("opened")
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
        self.assertEqual(len({row["path"] for row in rows.values()}), 16)  # 15 paths and PERF-1
        self.assertEqual(rows.pop("PERF-1")["state"], "NO RESULT")
        self.assertEqual({(row["state"], row["ran"], row["test"]) for row in rows.values()},
                         {("NOT CONNECTED", False, "none")})
        self.assertIn("E2E-2 to E2E-5", done.stdout)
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
        self.assertRegex(done.stdout, r"CC-4 .* PASS on (Mac|Linux) (ARM64|x86-64) ")  # one system never shows a plain PASS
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

    def test_the_launcher_must_show_and_open_the_app(self):
        app, good = {"target": "app"}, {"capsule_id": "new", "attach_kind": "component", "launch_status": "launched"}
        for shown, opened, state in (
                ([app], good, "PASS"), ([], good, "NOT CONNECTED"), ([{"target": "wallet"}], good, "NOT CONNECTED"),
                ([dict(app, role="shell")], good, "NOT CONNECTED"),  # Home hides these
                ([app, {"target": "x", "id": "bafy"}], good, "FAIL"),
                ([app], dict(good, launch_status="failed"), "FAIL"), ([app], dict(good, attach_kind="iframe"), "FAIL"),
                ([app], dict(good, capsule_id=None), "FAIL"),
                ([app], dict(good, capsule_id="open-before"), "NO RESULT")):
            with self.subTest(f"{shown} {opened}"):
                self.assertEqual(self.one(LAUNCHER.format(shown=shown, opened=opened))[0], state)

    def test_a_person_adds_an_app_with_the_installed_command(self):
        """Without the command a check waits, whatever a page or a file says about it."""
        state, private, _, _ = self.one(RAN + """home = c.homes[0]
  (home.data / "capsules/home").mkdir(parents=True)
  (home.data / "capsules/home/a.js").write_text("// /api/home/apps/install elastos capsule install")
  home.add_app(home.folder, "bafy")
  proven("added")
""")
        self.assertEqual(state, "NOT CONNECTED")
        self.assertIn("has no `elastos capsule install`", private)

    def test_the_owner_approves_the_command_that_adds_an_app(self):
        (self.root / "elastos").write_text("""#!/bin/sh
case "$*" in
  *--help) echo "Usage: elastos capsule install <CID>" ;;
  "capsule install bafy") while [ ! -e "$HOME/approved" ]; do sleep 0.1; done; echo '{"active_cid":"bafy"}' ;;
  "capsule install no") echo "Error: Home declined." >&2; exit 1 ;;
esac
""")
        for sentence, cid, state in (("Install app 0.1.0.", "bafy", "PASS"), ("Install other 9.", "bafy", "FAIL"),
                                     ("Install app 0.1.0.", "no", "FAIL")):
            with self.subTest(f"{sentence} {cid}"):
                self.assertEqual(self.one(CHECK + f"""home = install(c); home.port = 1
  (home.folder / "capsule.json").write_text('{{"name": "app", "version": "0.1.0"}}')
  home.passkey = type("Key", (), dict(sign=lambda self, options, origin: "signed"))()
  def ok(path, body):
      if path.endswith("waiting"): return dict(requests=[dict(request_id="r", summary="{sentence}")])
      if path.endswith("approve"):
          assert body["response"] == "signed" and body["request_id"] == "r"
          (home.folder / "approved").touch()
      return dict(options=dict(publicKey=None))
  home.ok = ok
  home.add_app(home.folder, "{cid}")
  proven("added")
""", seconds=30)[0], state)

    def test_a_branch_cannot_bring_an_older_helper(self):
        own = self.root / "tree/scripts/v3-acceptance"
        own.mkdir(parents=True)
        (own / "v3home.py").write_text("raise SystemExit('the older helper of the branch was used')\n")
        (own / "beside.py").write_text("WORD = 'from beside the test'\n")
        (own / "path-04-mine.py").write_text("import beside\n" + RAN + "proven(beside.WORD)\n")
        self.save()
        _, rows, _ = self.table({}, "--path", "4")
        self.assertEqual(rows["CC-4"]["state"], "PASS", self.private.read_text())
        self.assertIn("from beside the test", self.private.read_text())

    def test_only_the_programs_of_this_build_are_tested(self):
        """Cargo may put its programs in another folder; what an older build left in the usual one is not used."""
        tree, target, tools = self.root / "tree", self.root / "target", self.root / "tools"
        for folder in (tree / "elastos", target / "release", tools):
            folder.mkdir(parents=True)
        (tree / "components.json").write_text('{"external": {}}')
        self.save()
        for name in ("elastos", "bundle-cid", "left-over"):
            (target / "release" / name).write_text("#!/bin/sh\necho older build\n")
            (target / "release" / name).chmod(0o755)
        (tools / "cargo").write_text("""#!/bin/sh
mkdir -p "$CARGO_TARGET_DIR/triple/release"
for name in elastos bundle-cid; do
  file="$CARGO_TARGET_DIR/triple/release/$name"
  printf '#!/bin/sh\\necho this build\\n' > "$file"; chmod 755 "$file"
  echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$file'"}'
done
echo '{"reason":"compiler-artifact","target":{"name":"a-library"},"executable":null}'
""")
        (tools / "cargo").chmod(0o755)
        for path in self.run_py.parent.glob("path-*.py"):
            path.unlink()
        (self.run_py.parent / "path-04-a.py").write_text(CHECK + """assert "this build" in install(c).run("version")
  names = sorted(path.name for path in Path(os.environ["V3_BIN"]).iterdir())
  assert names == ["bundle-cid", "elastos"], names
  proven("the new program")
""")
        env = dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(target),
                   RUNNER_TEMP=str(self.root))
        for name in ("GITHUB_STEP_SUMMARY", "CI", "GITHUB_ACTIONS", "V3_COMMIT", "V3_BUILT", "V3_BIN", "V3_TREE"):
            env.pop(name, None)
        done = subprocess.run([str(self.run_py.parent.parent / "v3-installed-binary-acceptance.sh"), "--tree", str(tree),
                               "--path", "4", "--out", str(self.root / "out"), "--private", str(self.private)],
                              env=env, capture_output=True, text=True)
        self.assertTrue(self.private.is_file(), done.stderr)
        result = json.loads((self.root / "out/v3-acceptance.json").read_text())
        self.assertEqual((result["passed"], result["commit"]), (["CC-4"], self.git("rev-parse", "HEAD")),
                         self.private.read_text())
        self.assertEqual(sorted(path.name for path in target.iterdir()), ["release", "triple"])  # its links are gone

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
        numbers = dict({check: number for number, (_, checks) in run.PATHS.items() for check in checks}, **{"PERF-1": 0})
        paths = []
        for number, (platform, states, changes, *row) in enumerate(results):
            rows = [dict({"check": check, "path": numbers[check], "state": states.get(check) or "NOT CONNECTED",
                          "ran": states.get(check) is not None, "test": "branch",
                          "test_file": f"scripts/v3-acceptance/path-{numbers[check]:02d}-x.py",
                          "test_sha256": "a"}, **(row[0] if row and check in states else {})) for check in numbers]
            paths.append(self.root / f"result-{number}.json")
            paths[-1].write_text(json.dumps(dict({
                "schema": run.SCHEMA, "harness": run.harness(), "commit": "c" * 40, "platform": platform,
                "program_sha256": "e" * 64, "rows": rows,
                "passed": sorted(row["check"] for row in rows if row["state"] == "PASS")}, **changes)))
        done = subprocess.run([sys.executable, str(self.run_py.with_name("combine.py")), *map(str, paths), "--out",
                               str(self.root / "both.json"), *options], capture_output=True, text=True)
        rows = {row["check"]: row["state"] for row in json.loads((self.root / "both.json").read_text())["rows"]} \
            if not done.returncode else {}
        return done, rows

    def test_a_check_closes_only_when_all_three_systems_pass(self):
        checks = ("CORE-1", "BUS-1", "NS-1", "KIT-2", "CC-1", "CC-2")
        mac = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        arm = dict(zip(checks, ("PASS", "PASS", "PASS", "PASS", None, None)))
        intel = dict(zip(checks, ("PASS", "FAIL", "NO RESULT", None, "PASS", None)))
        done, rows = self.combine(("Darwin-arm64", mac, {}), ("Linux-aarch64", arm, {}), ("Linux-x86_64", intel, {}))
        self.assertEqual([rows[check] for check in checks],
                         ["PASS", "FAIL", "NO RESULT", "NO RESULT", "NO RESULT", "NOT CONNECTED"])
        self.assertIn("0 of 23 checks are closed. 1 pass on Mac ARM64, Linux ARM64, Linux x86-64", done.stdout)
        self.assertRegex(done.stdout, r"(?m)^KIT-2 +NO RESULT +PASS +PASS +not run +Linux x86-64: not run$")
        self.assertRegex(done.stdout, r"(?m)^CC-1 .*Mac ARM64: not run; Linux ARM64: not run$")
        self.assertRegex(done.stdout, r"(?m)^CC-2 +NOT CONNECTED +not run +not run +not run$")
        one, systems = {"CC-4": "PASS"}, ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")
        names = dict(zip(systems, ("Mac ARM64", "Linux ARM64", "Linux x86-64")))
        for missing in systems:
            with self.subTest(f"without {missing}"):
                rest = [(system, one, {}) for system in systems if system != missing]
                # No result file, and one in which this check was not tried.
                for results in (rest, [*rest, (missing, {}, {})], [*rest, rest[0]]):
                    done, rows = self.combine(*results)
                    self.assertEqual(rows["CC-4"], "NO RESULT", done.stderr)
                    self.assertRegex(done.stdout, rf"(?m)^CC-4 +NO RESULT .* {names[missing]}: not run$")
                # A failure stays a failure, also while another system has no result.
                failed = [(system, {"CC-4": "FAIL"}, {}) if system == rest[0][0] else (system, one, {})
                          for system, _, _ in rest]
                self.assertEqual(self.combine(*failed)[1]["CC-4"], "FAIL")
                self.assertEqual(self.combine(*rest, (missing, {"CC-4": "FAIL"}, {}))[1]["CC-4"], "FAIL")
        # Two results from one system: the worse one counts.
        every = [(system, one, {}) for system in systems]
        self.assertEqual(self.combine(*every)[1]["CC-4"], "PASS")
        self.assertEqual(self.combine(*every, ("Linux-aarch64", {"CC-4": "FAIL"}, {}))[1]["CC-4"], "FAIL")
        # A check that no result names is not closed.
        self.assertEqual(self.combine(*every, options=["--require-all"])[0].returncode, 1)
        self.assertEqual(self.combine(*((system, {}, {}) for system in systems),
                                      options=["--require-all"])[0].returncode, 1)

    def test_a_result_that_contradicts_itself_is_refused(self):
        one, row = {"CC-4": "PASS"}, {"check": "CC-4", "path": 4, "state": "PASS", "ran": True}
        for name, result in {
                "no program": ("Linux-x86_64", one, {"program_sha256": None}),
                "not counted by its runner": ("Linux-x86_64", one, {"passed": []}),
                "counted without a PASS": ("Linux-x86_64", {}, {"passed": ["CC-4"]}),
                "passed without a run": ("Linux-x86_64", one, {}, {"ran": False}),
                "a word nobody knows": ("Linux-x86_64", one, {}, {"state": "FINE"}),
                "in another path": ("Linux-x86_64", one, {}, {"path": 5}),
                "another path's test": ("Linux-x86_64", one, {}, {
                    "test_file": "scripts/v3-acceptance/path-02-app-install.py"}),
                "no test": ("Linux-x86_64", one, {}, {"test_file": None}),
                "a word for true": ("Linux-x86_64", one, {}, {"ran": "false"}),
                "rows missing": ("Linux-x86_64", one, {"rows": [row]}),
                "another system": ("Windows-x86_64", one, {}),
                "another kind of Mac": ("Darwin-x86_64", one, {})}.items():
            with self.subTest(name):
                self.assertIn("refused", self.combine(("Darwin-arm64", one, {}), result)[0].stderr)

    def test_path_2_needs_the_owners_no_and_the_app_itself(self):
        """The helpers of the CORE-1 test, with a stand-in for the command and for Home."""
        helpers = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        (self.root / "elastos").write_text("""#!/bin/sh
case "$1$V3_KIND" in
  version*) ;;
  *silent) echo bafy ;;
  *) while [ ! -e "$HOME/no" ]; do sleep 0.1; done; [ "$V3_KIND" = stubborn ] || { echo "Error: declined" >&2; exit 1; } ;;
esac
""")
        for kind, shown, state in (("asks", [], "PASS"), ("silent", [], "FAIL"), ("stubborn", [], "FAIL"),
                                   ("asks", [{"target": "app"}], "FAIL")):
            with self.subTest(f"{kind} {shown}"):
                self.assertEqual(self.one(helpers + CHECK + f"""home = install(c); home.port = 1
  type(home).env = property(lambda self: dict(os.environ, HOME=str(self.folder), V3_KIND="{kind}"))
  def ok(path, body=None):
      if path.endswith("cancel"): (home.folder / "no").touch()
      if path.endswith("summary"): return dict(targets={shown})
      return dict(requests=[dict(request_id="r")] if "{kind}" != "silent" else [])
  home.ok, home.post = ok, lambda *_: type("Reply", (), dict(status=404))
  declined(home, "app", "bafy")
  proven("no means no")
""", seconds=30)[0], state)
        for title, after, status, state in (
                ("The app", 1, 204, "PASS"), ("Could not start The app", 1, 204, "FAIL"),
                ("The app", 0, 204, "NO RESULT"), ("The app", 10, 204, "NO RESULT"), ("The app", 1, 503, "FAIL")):
            with self.subTest(f"{title} {after} {status}"):
                self.assertEqual(self.one(helpers + RAN + f"""home, count = c.homes[0], [0]
  def frame(app, want):
      text = f"Presses: {{count[0]}}. Note: The app"
      if want not in text: raise NoResult("it never showed " + want)
      return dict(revision=1, nodes=[dict(kind="heading", spans=[dict(text="{title}")]),
                                     dict(kind="paragraph", spans=[dict(text=text)])])
  def post(path, body):  # only the request of Home's page counts
      if path == "/api/apps/home/press": count[0] = {after}
      return type("Reply", (), dict(status={status} if path == "/api/apps/home/press" else 200))()
  home.frame, home.post, home.press = frame, post, lambda *_: count.__setitem__(0, {after})
  works(home, "app-1", "The app")
  proven("it works")
""")[0], state)
        for signs, state in ((1, "PASS"), (0, "FAIL"), (2, "FAIL")):
            with self.subTest(f"signs {signs}"):
                self.assertEqual(self.one(helpers + RAN + f"""home = c.homes[0]
  home.passkey = type("Key", (), dict(count=3))()
  home.add_app = lambda *_: setattr(home.passkey, "count", 3 + {signs})
  add(home, home.folder, "bafy")
  proven("one yes for one app")
""")[0], state)

    def test_path_2_takes_only_homes_own_refusal_of_a_changed_file(self):
        """A program that crashes, ends early, cannot read a file or cannot start has not refused anything."""
        helpers = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        differs = "installed folder differs from the signed capsule record bundle CID for"
        kubo = {"bin/kubo": "Error: kubo was refused: provider executable differs from verified release checksum",
                "capsules/kubo/ipfs": f"Error: kubo was refused: bundle_cid_mismatch: {differs} kubo: record a",
                "bin/ipfs-provider": "installed component 'ipfs-provider' at /h failed checksum verification against /c"}
        # What the command answers for a changed file: (how it ended, what it said). None is Home's own refusal.
        for name, answer, state in (
                ("refused", None, "PASS"), ("crash", (-11, ""), "FAIL"), ("early exit", (0, ""), "FAIL"),
                ("parse error", (1, "Error: expected value at line 1"), "FAIL"),
                ("spawn error", (1, "Error: Failed to spawn ipfs-provider: killed"), "FAIL"),
                ("panic with the right words", (1, "panicked at {words}"), "FAIL"),
                ("right words, but no refusal", (0, "{words}"), "FAIL")):
            for broken in kubo:  # one file at a time; the others are refused as they should be
                with self.subTest(f"kubo: {name}, {broken}"):
                    self.assertEqual(self.one(helpers + RAN + f"""home, kubo = c.homes[0], {kubo!r}
  for file in kubo:
      (home.data / file).parent.mkdir(parents=True, exist_ok=True); (home.data / file).write_text("the file")
  def kubo_that_ran(home):
      for file, words in kubo.items():
          if (home.data / file).read_text() != "the file":
              ended, said = {answer!r} if file == {broken!r} and {answer!r} else (1, words)
              return "", ended, said.replace("{{words}}", words)
      return "signed kubo daemon", None, ""
  programs_of_providers(home)
  proven("refused")
""")[0], state)
        checksum = "installed component '{name}' at /h failed checksum verification against /c"
        record = "bundle_cid_mismatch: " + differs + " {name}: record a"
        for name, says, state in (
                ("refused", None, "PASS"), ("crash", "Skipping {name}: Failed to spawn {name}: signal 9", "FAIL"),
                ("ends early", "Skipping {name}: exited before it was ready", "FAIL"),
                ("parse error", "Skipping {name}: cannot admit '{name}': capsule.json: expected value", "FAIL"),
                ("panic", "Skipping {name}: {words}\npanicked at x", "FAIL"),
                ("started all the same", "{start} /h\nSkipping {name}: {words}", "FAIL"),
                ("another file's refusal", "Skipping {name}: {other}", "FAIL")):
            # One file at a time; the others are refused as they should be.
            for broken, opens in ((file, opens) for opens in (True, False) for file in (
                    "bin/did-provider", "capsules/did-provider/capsule.json", "bin/wallet-provider",
                    "capsules/wallet-provider/capsule.json")):
                with self.subTest(f"provider: {name}, {broken}, app opens: {opens}"):
                    self.assertEqual(self.one(helpers + RAN + f"""home, says = c.homes[0], {says!r}
  for name in SECOND:
      for file, text in ((f"bin/{{name}}", "the file"), (f"capsules/{{name}}/capsule.json", '{{"description": "it"}}')):
          (home.data / file).parent.mkdir(parents=True, exist_ok=True); (home.data / file).write_text(text)
  home.log = home.folder / "home.log"; home.log.write_text("could not start the installed app: an older start")
  (home.data / "logs").mkdir()
  def start():
      runtime = own = ""
      home.opens = True
      for name, line in SECOND.items():
          files = {{f"bin/{{name}}": {checksum!r}, f"capsules/{{name}}/capsule.json": {record!r}}}
          changed = [file for file in files if (home.data / file).read_text() not in ("the file", '{{"description": "it"}}')]
          if not changed: runtime += line + " /h\\n"; continue
          words, other = files.pop(changed[0]), files.popitem()[1]
          here = changed[0] == {broken!r}
          told = here and says or "Skipping {{name}}: {{words}}"
          for mark, text in (("words", words), ("other", other), ("start", line), ("name", name)):
              told = told.replace("{{" + mark + "}}", text)
          home.opens = {opens} if here else changed[0] != "bin/did-provider"
          if home.opens: runtime += told + "\\n"
          else:
              runtime = line + " /h\\n" if line in told else ""
              own = "Runtime could not start the installed app error=" + told.split(": ", 1)[1] + "\\n"
              break
      (home.data / "logs/runtime.log").write_text(runtime)
      home.log.open("a").write(own)
  home.stop, home.start = (lambda: None), start
  home.post = lambda *_: type("Reply", (), dict(status=200, json=dict(capsule_id="a" if home.opens else None)))
  providers_of_the_second_process(home, "app")
  proven("refused")
""", seconds=20)[0], state)

    def test_the_refusals_of_path_2_are_the_words_of_the_product(self):
        """When somebody rewords one, this fails at once, and not only the next installed run."""
        text = (SOURCE / "path-02-app-install.py").read_text().split("\nwith Case(")[0]
        words = subprocess.run([sys.executable, "-c", text + "\nprint(json.dumps(SAID_IN))"], check=True, text=True,
                               capture_output=True, env=dict(os.environ, PYTHONPATH=str(SOURCE))).stdout
        for sentence, file in json.loads(words).items():
            with self.subTest(sentence):
                self.assertIn(sentence, (HERE.parent / file).read_text(), f"{file} no longer says this")

    def test_path_11_tells_the_machine_from_the_program(self):
        """Stand-ins for the container engine, cargo and the build check. A machine that cannot run the builder, also
        when it loses it in the middle, is NO RESULT. While the builder works, a failed build is the program's fault."""
        helpers = (SOURCE / "path-11-developer-tools.py").read_text().split("\nwith Case(")[0]
        tools = self.root / "tools"
        (tools / "rust/toolchains/1.2.3-here/lib/rustlib/wasm32-unknown-unknown").mkdir(parents=True)
        for name, text in {"docker": """echo "$*" >> "$0.calls"
case "$1 $V3_KIND" in
  "image missing") exit 1 ;;
  "run crashes") echo "qemu: uncaught target signal 11" >&2; exit 139 ;;
  "run silent") exit 0 ;;
  "run other") echo "host: aarch64-unknown-linux-gnu" ;;
  "run denied") echo "Error: Mounts denied" >&2; exit 125 ;;
  "run "*) [ ! -e "$0.gone" ] || { echo "cannot connect to the engine" >&2; exit 125; }
           echo "host: x86_64-unknown-linux-gnu"
           for word in "$@"; do case "$word" in *:/target:rw) shared=${word%:/target:rw} ;; esac; done
           [ "$V3_KIND" = apart ] || cat "$shared/question" > "$shared/answer" ;;
esac
""", "cargo": """echo "warning: /app/Cargo.toml: unused manifest key" >&2
[ -z "$V3_SAYS" ] || { echo "$V3_SAYS" >&2; exit 101; }
""", "check": """[ "$1" != loses ] || touch "$(dirname "$0")/docker.gone"
[ -z "$2" ] || { printf '%s\\n' "$2" >&2; exit 1; }
"""}.items():
            (tools / name).write_text("#!/bin/sh\n" + text)
            (tools / name).chmod(0o700)
        calls = tools / "docker.calls"

        def state(code, kind="works", says="", channel="1.2.3", room=0):
            calls.write_text("")
            (tools / "docker.gone").unlink(missing_ok=True)
            return self.one(helpers + RAN + f"""ROOM = {room}
  os.environ.update(PATH="{tools}" + os.pathsep + os.environ["PATH"], RUSTUP_HOME="{tools}/rust", V3_KIND="{kind}",
                    V3_SAYS={says!r})
  pin = dict(builder_image="the-image", rust_channel="{channel}")
  builder(pin, c.homes[0].folder)
  {code}
  proven("it works")
""")[0]
        for kind, wanted in (("works", "PASS"), ("missing", "NO RESULT"), ("crashes", "NO RESULT"),
                             ("silent", "NO RESULT"), ("other", "NO RESULT"),
                             ("denied", "NO RESULT"), ("apart", "NO RESULT")):  # no folder of this machine in it
            with self.subTest(kind):
                self.assertEqual(state("", kind), wanted, self.private.read_text())
                lines = calls.read_text().splitlines()
                run = [line.split() for line in lines if line.startswith("run ")]
                self.assertEqual(len(run), kind != "missing")
                for words in run:  # nothing is fetched, and the container is removed by its own name
                    self.assertIn("--pull=never", words)
                    self.assertIn(f"rm --force {words[words.index('--name') + 1]}", lines)
        self.assertEqual(state("", channel="9.9.9"), "NO RESULT")  # no wasm32 library of that Rust here
        self.assertEqual(state("", room=1 << 80), "NO RESULT")  # no room on the disk
        command = "CC-2: Command '['/home/bin/elastos', 'capsule', 'build']' returned non-zero exit status 1."
        broken = "AttributeError: 'list' object has no attribute 'get'"  # what [] instead of an answer leads to
        other = "CC-2: no-lockfile: expected 'require a regular Cargo.lock file', got 'cannot connect to the engine'"
        proven = ("CC-2: component_sha256 differs from bundle bytes", "CC-2: bundle_cid differs: a != b", broken,
                  "CC-2: symlink: the build was not refused", "CC-2: Expecting value: line 1 column 1 (char 0)")
        for builder, says, wanted in (
                ("keeps", "", "PASS"),
                # What the words prove stays so, also when the builder dies right afterwards.
                *((builder, says, "FAIL") for says in proven for builder in ("keeps", "loses")),
                # These can come from a lost builder, so the machine is asked.
                *((builder, says, wanted) for says in (command, other, "CC-2: [Errno 28] No space left on device")
                  for builder, wanted in (("keeps", "FAIL"), ("loses", "NO RESULT")))):
            with self.subTest(f"{builder} the builder: {says}"):
                self.assertEqual(state(f'sealed_build(["{tools}/check", "{builder}", {says!r}], pin, '
                                       "dict(os.environ, TMPDIR=str(c.homes[0].folder)))"),
                                 wanted, self.private.read_text())
        for says, wanted in (
                ("", "PASS"),
                ("error: failed to parse lock file at: /app/Cargo.lock", "FAIL"),
                ("error: cannot update the lock file /app/Cargo.lock because --locked was passed to prevent this\nto do "
                 "so without accessing the network use --offline", "FAIL"),
                ("error: something nobody has seen before", "FAIL"),
                ("error: failed to download `wit-bindgen v0.57.1`\nattempting to make an HTTP request, but --offline was "
                 "specified", "NO RESULT"),
                ("error: toolchain '1.95.0' is not installed", "NO RESULT")):
            with self.subTest(says):
                self.assertEqual(state('fetch(Path("/app"), dict(os.environ))', says=says), wanted,
                                 self.private.read_text())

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

    def test_only_main_with_its_own_test_closes_a_check(self):
        """One repository with the runner and the path test in it, as this one."""
        tree, name = self.root / "harness", next(SOURCE.glob("path-04-*.py")).name
        test = self.run_py.parent / name
        (tree / "rust-toolchain.toml").write_text('channel = "1.95.0"\n')
        test.write_text(RAN + 'proven("fine")\n')
        self.git("init", "-q", "-b", "main", tree=tree)
        self.save(tree)

        def every(main="main", again=True, systems=3, **changes):
            if again:
                self.table({}, "--path", "4", extra={"V3_TREE": str(tree)})
            result = json.loads((self.root / "out/v3-acceptance.json").read_text())
            paths = []
            for system in ("Darwin-arm64", "Linux-aarch64", "Linux-x86_64")[:systems]:
                paths.append(self.root / f"{system}.json")
                rows = [dict(row, **changes) if row["ran"] else row for row in result["rows"]]
                paths[-1].write_text(json.dumps(dict(result, platform=system, rows=rows)))
            return subprocess.run([sys.executable, str(self.run_py.with_name("combine.py")), "--main", main,
                                   *map(str, paths)], capture_output=True, text=True)
        done = every()
        self.assertRegex(done.stdout, r"CC-4 +closed +PASS +PASS +PASS", done.stderr)
        self.assertIn("1 of 23 checks are closed", done.stdout)
        # The same, on main and with its own test, but without the third machine.
        done = every(systems=2)
        self.assertRegex(done.stdout, r"CC-4 +NO RESULT +PASS +PASS +not run +Linux x86-64: not run", done.stderr)
        self.assertIn("0 of 23 checks are closed. 0 pass", done.stdout)
        # A test that is not the one in the commit, and a main that nobody can find, close nothing.
        for changed in (every(test_sha256="a" * 64), every(test_file="scripts/v3-acceptance/path-04-other.py"),
                        every(main="no-such-branch")):
            self.assertRegex(changed.stdout, r"CC-4 +passes on all 3 +PASS +PASS +PASS", changed.stderr)
            self.assertIn("0 of 23 checks are closed. 1 pass on Mac ARM64, Linux ARM64, Linux x86-64", changed.stdout)
        # A branch closes nothing, and its commit does not count either after main has merged it.
        self.git("checkout", "-qb", "work", tree=tree)
        test.write_text(RAN + 'proven("better")\n')
        self.save(tree)
        self.assertRegex(every().stdout, r"CC-4 +passes on all 3")
        self.git("checkout", "-q", "main", tree=tree)
        self.git("merge", "-q", "--no-ff", "-m", "merge", "work", tree=tree)
        self.git("checkout", "-q", "work", tree=tree)
        self.assertRegex(every().stdout, r"CC-4 +passes on all 3")
        self.git("checkout", "-q", "main", tree=tree)
        self.assertRegex(every().stdout, r"CC-4 +closed")
        # Main has moved on, whatever changed: this result closes nothing any more, a new one does.
        (tree / "later").write_text("")
        self.save(tree)
        self.assertIn("this is not main's newest commit", every(again=False).stdout)
        self.assertRegex(every().stdout, r"CC-4 +closed")
        # A runner that main does not have can show something, but closes nothing.
        for part in ("v3home.py", "combine.py"):
            with self.subTest(part):
                other = self.root / f"checkout-with-another-{part}"
                subprocess.run(["git", "clone", "-q", str(tree), str(other)], check=True)
                self.run_py = other / "scripts/v3-acceptance/run.py"
                with (self.run_py.parent / part).open("a") as file:
                    file.write("# not the one on main\n")
                self.save(other)
                self.assertIn("this runner is not the one on main", every("origin/main").stdout)

    def test_perf_1_needs_its_measurement_on_three_systems(self):
        tree, mib = self.root / "harness", 1024 * 1024
        (tree / "elastos").mkdir()
        (tree / "elastos/perf-budgets.json").write_text(json.dumps({
            "standard_app_package_mib": 2, "first_app_open_ms": 500, "app_helper_memory_mib": 24,
            "home_idle_memory_mib": 250}))
        gate = tree / "scripts/perf-gate.py"
        gate.write_text("# the gate\n")
        (tree / "scripts/perf-gate-home.mjs").write_text("// the browser half\n")
        self.git("init", "-q", "-b", "main", tree=tree)
        commit = self.save(tree)
        source = {"commit": commit, "clean": True, "tree": self.git("rev-parse", "HEAD^{tree}", tree=tree)}
        browser = tree / "scripts/perf-gate-home.mjs"
        parts = {path.relative_to(tree).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                 for path in (gate, browser, tree / "elastos/perf-budgets.json")}
        measured_by = parts.pop("scripts/perf-gate.py")
        systems = ("Darwin arm64", "Linux x86_64", "Linux aarch64")

        def state(change=None, on="Linux aarch64", machines=systems):
            paths = []
            for machine in machines:
                receipt = {"source": dict(source), "machine": f"{machine}, 8 cores", "gate_sha256": measured_by,
                           "gate_parts_sha256": dict(parts),
                           "runtime_sha256": "sha256:" + "e" * 64,
                           "helper_basis": "started by Home, running Documents", "packages": {"documents": 9},
                           "rounds": [{"open_ms": 9, "idle": {"total": 9}, "not_running": [],
                                       "idle_after_first_app": {"programs": [
                                           {"program": "elastos-component-worker", "bytes": 9}]}} for _ in range(5)],
                           "results": {name: {"values": [9], "counted": 9, "holds": True}
                                       for name in ("package", "open", "helper", "idle")}}  # its own verdict
                if change and machine == on:
                    change(receipt)
                paths += ["--perf", str(self.root / f"{machine}.json")]
                Path(paths[-1]).write_text(json.dumps(receipt))
            done, rows = self.combine(("Darwin-arm64", {}, {"commit": commit}), ("Linux-aarch64", {}, {"commit": commit}),
                                      options=["--main", "main", *paths])
            self.assertEqual(done.returncode, 0, done.stderr)
            return rows["PERF-1"], "PERF-1     closed" in done.stdout

        def each(*path):
            """Give every round its own value at this place; None leaves it out."""
            def put(values):
                def change(receipt):
                    for row, value in zip(receipt["rounds"], values):
                        for name in path[:-1]:
                            row = row[name]
                        row[path[-1]] = value
                return change
            return put
        opened, idle = each("open_ms"), each("idle", "total")
        helpers = each("idle_after_first_app", "programs")

        def helper(size):
            return [{"program": "elastos-component-worker", "bytes": size}]
        self.assertEqual(state(), ("PASS", True))
        self.assertEqual(state(lambda r: r.pop("results")), ("PASS", True))  # nobody reads the gate's own verdict
        self.assertEqual(state(machines=()), ("NO RESULT", False))
        for missing in systems:
            self.assertEqual(state(machines=[name for name in systems if name != missing]), ("NO RESULT", False))
        for name, change, wanted in (
                ("too slow, though its summary says 9", opened([9, 9, 501, 501, 501]), "FAIL"),
                ("too large once", idle([9, 9, 9, 9, 251 * mib]), "FAIL"),
                ("a helper too large once", helpers([helper(9)] * 4 + [helper(25 * mib)]), "FAIL"),
                ("an app too large", lambda r: r["packages"].update(big=3 * mib), "FAIL"),
                ("one opening value", opened([9, None, None, None, None]), "NO RESULT"),
                ("one idle value", idle([9, None, None, None, None]), "NO RESULT"),
                ("a reading of nothing", opened([0, 0, 9, 9, 9]), "NO RESULT"),
                ("a helper in one round of five", helpers([helper(9), [], [], [], []]), "NO RESULT"),
                ("no app measured", lambda r: r.update(packages={}), "NO RESULT"),
                ("one round", lambda r: r.update(rounds=r["rounds"][:1]), "NO RESULT"),
                ("another tree", lambda r: r["source"].update(tree="d" * 40), "NO RESULT"),
                ("no program", lambda r: r.update(runtime_sha256=None), "NO RESULT"),
                ("another gate", lambda r: r.update(gate_sha256="d" * 64), "NO RESULT"),
                ("a gate that does not say", lambda r: r.pop("gate_sha256"), "NO RESULT"),
                ("another browser script", lambda r: r["gate_parts_sha256"].update(
                    {"scripts/perf-gate-home.mjs": "d" * 64}), "NO RESULT"),
                ("a browser script nobody names", lambda r: r["gate_parts_sha256"].pop(
                    "scripts/perf-gate-home.mjs"), "NO RESULT"),
                ("no parts", lambda r: r.pop("gate_parts_sha256"), "NO RESULT"),
                ("Home not whole", each("not_running")([[], ["shell"]]), "FAIL"),
                ("apps run without the helper", lambda r: r.update(
                    helper_basis="installed, but Home ran Documents without it"), "FAIL"),
                ("helper alone", lambda r: r.update(helper_basis="the program alone"), "NOT CONNECTED"),
                ("other commit", lambda r: r["source"].update(commit="d" * 40), "NO RESULT"),
                ("local changes", lambda r: r["source"].update(clean=False), "NO RESULT")):
            for machine in systems:
                with self.subTest(f"{name} on {machine}"):
                    self.assertEqual(state(change, machine), (wanted, False))
        gate.write_text("# a gate that asks more\n")
        self.save(tree)
        self.assertEqual(state(), ("PASS", False))

    def test_a_result_of_an_older_shared_test_is_refused(self):
        name = next(SOURCE.glob("path-04-*.py")).name
        (self.run_py.parent / name).write_text(RAN + 'proven("fine")\n')
        self.tests = self.run_py.parent
        self.table({}, "--path", "4")
        combine = [sys.executable, str(self.run_py.with_name("combine.py")), str(self.root / "out/v3-acceptance.json")]
        self.assertEqual(subprocess.run(combine, capture_output=True).returncode, 0)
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
        """The owners of paths 1, 8, 9 and 13 to 15 bring those files with their own change. No other file may be missing."""
        numbers = [path.name[:7] for path in SOURCE.glob("path-*.py")]
        self.assertEqual(len(numbers), len(set(numbers)), "a path file is there twice")
        self.assertEqual(set(numbers) | {"path-01", "path-08", "path-09", "path-13", "path-14", "path-15"},
                         {f"path-{number:02d}" for number in range(1, 16)})


if __name__ == "__main__":
    unittest.main()
