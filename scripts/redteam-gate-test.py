#!/usr/bin/env python3
"""Exercise the CI result policy and compile-free selection without Rust."""
import contextlib
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import shutil
import tempfile
import textwrap
import sys
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("redteam_gate", Path(__file__).with_name("redteam-gate.py"))
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)


class RedteamGateTests(unittest.TestCase):
    def run_case(self, case):
        with contextlib.redirect_stderr(io.StringIO()) as output:
            passed = gate.run_suite(unittest.defaultTestLoader.loadTestsFromTestCase(case))
        return passed, output.getvalue()

    def test_result_policy_rejects_skip_empty_failure_error_and_unexpected_success(self):
        class Pass(unittest.TestCase):
            def test_body(self):
                pass

        self.assertTrue(self.run_case(Pass)[0])
        for reason in ("missing /usr/bin/sandbox-exec", "missing /usr/bin/cc",
                       "outer sandbox prevents sandbox-exec from applying even a permissive stock profile",
                       "missing rustc 1.91.0", "missing IOKit device AppleSMC on this runner"):
            class Skip(unittest.TestCase):
                def test_body(self):
                    self.skipTest(reason)
            with self.subTest(reason=reason):
                passed, output = self.run_case(Skip)
                self.assertFalse(passed)
                self.assertIn(reason, output)
                self.assertIn("zero skips", output)
        class Failure(unittest.TestCase):
            def test_body(self):
                self.fail("planted failure")
        class Error(unittest.TestCase):
            def test_body(self):
                raise RuntimeError("planted error")
        class Unexpected(unittest.TestCase):
            @unittest.expectedFailure
            def test_body(self):
                pass
        for case in (Failure, Error, Unexpected):
            self.assertFalse(self.run_case(case)[0])
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertFalse(gate.run_suite(unittest.TestSuite()))

    def test_recorded_expected_failure_is_preserved(self):
        class Recorded(unittest.TestCase):
            @unittest.expectedFailure
            def test_body(self):
                self.fail("recorded finding")
        self.assertTrue(self.run_case(Recorded)[0])

    def test_ci_step_rejects_a_stale_right_and_new_expected_failure_finding(self):
        # Run the exact workflow shell, using the real fork named-right test.
        # Only its native observation is injected; right parsing, profile reads,
        # unittest discovery/results and git's clean-tree check remain real.
        # The rights registry and profile selection remain real too; engine exec
        # is checked on its live source.
        repo = Path(__file__).resolve().parents[1]
        workflow = (repo / ".github/workflows/ci.yml").read_text()
        step = workflow.split("      - name: hosted red-team suite\n", 1)[1].split("\n\n", 1)[0]
        command = textwrap.dedent(step.split("        run: |\n", 1)[1])
        spec = importlib.util.spec_from_file_location("fixture_git", repo / "scripts/fixture-git-env.py")
        fixture_git = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixture_git)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = fixture_git.fixture_git_env(root, dict.fromkeys(fixture_git.IDENTITY, "probe"))
            for folder in ("scripts", "lab/redteam/py", "lab/redteam/support"):
                (root / folder).mkdir(parents=True)
            for name in ("redteam-gate.py", "fixture-git-env.py"):
                shutil.copyfile(repo / "scripts" / name, root / "scripts" / name)
            for name in ("test_confine_fork.py", "test_confine_mach.py", "sbx.py", "named_rights.py", "falsifier_data.py"):
                shutil.copyfile(gate.PY / name, root / "lab/redteam/support" / name)
            shutil.copyfile(gate.PY / "test_confine_iokit.py",
                            root / "lab/redteam/support/test_confine_iokit.py")
            for name in ("engine_plan.rs", "rights_table.rs"):
                relative = Path("elastos/crates/elastos-runtime/src/provider") / name
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(repo / relative, root / relative)
            for provider in ("model-provider", "wallet-provider", "did-provider"):
                dest = root / "capsules" / provider / "confine.sb"
                dest.parent.mkdir(parents=True)
                shutil.copyfile(repo / "capsules" / provider / "confine.sb", dest)
            bridge = root / "lab/redteam/py/test_fixture.py"
            bridge.write_text(textwrap.dedent("""\
                import sys
                import importlib.util
                from pathlib import Path
                sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'support'))
                import test_confine_fork as fork
                spec = importlib.util.spec_from_file_location('engine_iokit', Path(__file__).resolve().parents[1] / 'support/test_confine_iokit.py')
                iokit = importlib.util.module_from_spec(spec)
                sys.modules[spec.name] = iokit
                spec.loader.exec_module(iokit)
                def setup(cls):
                    cls.skip_reason = None
                    cls.binary = cls.root = cls.parent = "fixture"
                def launch(self, profile):
                    # Runtime owns engine starts; the provider denies fork.
                    line = 'fork=-1 errno=1\\n'
                    return fork.sbx.Result(0, line, '', argv=[fork.sbx.SANDBOX_EXEC, '-f', str(profile)])
                fork.ForkNamedRight.setUpClass = classmethod(setup)
                fork.ForkNamedRight._launch = launch
                def load_tests(loader, tests, pattern):
                    tests.addTests(loader.loadTestsFromName('test_model_allows_only_named_rights', fork.ForkNamedRight))
                    tests.addTests(loader.loadTestsFromName('test_live_model_profile_matches_every_named_right', iokit.IokitRules))
                    return tests
                """))
            for module, names in (("test_confine_iokit", ("IokitProbe", "IokitNamedRight")),
                                  ("test_confine_iokit_set", ("PropProbe",))):
                (root / "lab/redteam/py" / (module + ".py")).write_text(
                    "import unittest\n" + "".join(
                        f"class {name}(unittest.TestCase):\n"
                        "    def test_device(self):\n"
                        "        self.skipTest('fixture hardware absent')\n" for name in names))
            (root / ".gitignore").write_text("__pycache__/\n")
            def git(*args):
                subprocess.run(["git", "-C", str(root), *args], env=env, check=True, capture_output=True)
            for args in (("init", "-q"), ("add", "."), ("commit", "-qm", "fixture")):
                git(*args)
            def run():
                return subprocess.run(["bash", "-euo", "pipefail", "-c", command],
                                      cwd=root / "lab/redteam", env=env, text=True, capture_output=True)
            original_bridge = bridge.read_text()
            baseline = run()
            self.assertEqual(baseline.returncode, 0, baseline.stderr)
            shim = root / "broken-git"
            shim.mkdir()
            (shim / "git").write_text("#!/bin/sh\nexit 128\n")
            (shim / "git").chmod(0o755)
            original_path = env["PATH"]
            for exit_code in (128, 127):
                (shim / "git").write_text(f"#!/bin/sh\nexit {exit_code}\n")
                env["PATH"] = str(shim) + os.pathsep + original_path
                broken = run()
                env["PATH"] = original_path
                self.assertNotEqual(broken.returncode, 0, broken.stderr)
                self.assertIn("git status failed", broken.stderr)
            (root / ".git").rename(root / "saved-git")
            try:
                nonrepo = run()
                self.assertNotEqual(nonrepo.returncode, 0, nonrepo.stderr)
                self.assertIn("git status failed", nonrepo.stderr)
            finally:
                (root / "saved-git").rename(root / ".git")
            rights = root / "lab/redteam/support/named_rights.py"
            original = rights.read_text()
            rights.write_text(original + textwrap.dedent("""\
                RIGHTS["CRITICAL-cc-model-confine-051"] = NamedRight(
                    finding="CRITICAL-cc-model-confine-051", name="retired-fork",
                    forms=(FORK_ALLOW,), family=re.compile(r"process"),
                    observed=re.compile(r"fork=[1-9][0-9]* errno=0\\n"),
                    decision="fixture only", measurement="retired right plant")
                """))
            # Avoid same-second pyc reuse for the temporary row mutation.
            shutil.rmtree(rights.parent / "__pycache__", ignore_errors=True)
            planted = run()
            self.assertNotEqual(planted.returncode, 0)
            self.assertIn("CRITICAL-cc-model-confine-051", planted.stderr)
            self.assertIn("unexpectedly found", planted.stderr)
            self.assertIn("FAILED (failures=2)", planted.stderr)
            # The real named-right assertion fails even with a clean fixture;
            # the dirty-tree check cannot be the reason this plant is caught.
            git("add", str(rights.relative_to(root)))
            git("commit", "-qm", "retired right fixture")
            clean_plant = run()
            self.assertNotEqual(clean_plant.returncode, 0)
            self.assertIn("unexpectedly found", clean_plant.stderr)
            rights.write_text(original)
            git("add", str(rights.relative_to(root)))
            git("commit", "-qm", "restore empty rights")
            shutil.rmtree(rights.parent / "__pycache__", ignore_errors=True)
            restored = run()
            self.assertEqual(restored.returncode, 0, restored.stderr)
            # The former provider fork-success right now belongs to engine exec.
            # A stale engine form must fail both dirty and committed fixtures.
            stale = original.replace('(ENGINE_EXEC,),',
                                     '(ENGINE_EXEC.replace("ENGINE_COPY", "stale"),),', 1)
            self.assertNotEqual(stale, original)
            rights.write_text(stale)
            shutil.rmtree(rights.parent / "__pycache__", ignore_errors=True)
            planted = run()
            self.assertNotEqual(planted.returncode, 0)
            self.assertIn("NamedRightExceeded", planted.stderr)
            self.assertIn("engine-exec: the named form occurs 0 times", planted.stderr)
            git("add", str(rights.relative_to(root)))
            git("commit", "-qm", "stale engine exec fixture")
            clean_plant = run()
            self.assertNotEqual(clean_plant.returncode, 0)
            self.assertIn("NamedRightExceeded", clean_plant.stderr)
            rights.write_text(original)
            shutil.rmtree(rights.parent / "__pycache__", ignore_errors=True)
            git("add", str(rights.relative_to(root)))
            git("commit", "-qm", "restore engine exec")
            restored = run()
            self.assertEqual(restored.returncode, 0, restored.stderr)
            # An expected failure alone returns 0 from unittest. The CI shell
            # must reject the finding it wrote, including an untracked file.
            bridge.write_text(textwrap.dedent("""\
                import unittest
                from pathlib import Path
                class NewFinding(unittest.TestCase):
                    @unittest.expectedFailure
                    def test_new_allow(self):
                        Path('CRITICAL.md').write_text('fixture finding\\n')
                        self.fail('unrecorded fixture allow')
                """))
            git("add", str(bridge.relative_to(root)))
            git("commit", "-qm", "expected failure fixture")
            finding = run()
            self.assertNotEqual(finding.returncode, 0)
            self.assertIn("OK (expected failures=1)", finding.stderr)
            self.assertTrue((root / "lab/redteam/CRITICAL.md").is_file())
            self.assertIn("CRITICAL.md", finding.stderr)
            self.assertIn("dirty tree under lab/redteam", finding.stderr)
            (root / "lab/redteam/CRITICAL.md").unlink()
            bridge.write_text(original_bridge)
            git("add", str(bridge.relative_to(root)))
            git("commit", "-qm", "restore fixture")
            self.assertEqual(run().returncode, 0)

    def test_host_and_history_bound_classes_stay_out_of_source_selection(self):
        sys.path.insert(0, str(gate.PY))
        self.addCleanup(sys.path.remove, str(gate.PY))
        full = unittest.TestLoader().discover(str(gate.PY), pattern="test_*.py")
        def classes(suite):
            found = set()
            for test in suite:
                if isinstance(test, unittest.TestSuite):
                    found.update(classes(test))
                else:
                    found.add(type(test).__module__ + "." + type(test).__name__)
            return found
        discovered = classes(full)
        for name in ("test_confine_mach.MachLookupRules",
                     "test_agent_host_falsifier_honesty.AgentHostFalsifierHonesty"):
            with self.subTest(name=name):
                self.assertNotIn(name, gate.SOURCE_TESTS)
                self.assertIn(name, discovered)

    def test_source_entrypoint_loads_selection_once_and_uses_guard(self):
        selection = unittest.TestSuite()
        with mock.patch.object(sys, "argv", ["redteam-gate.py", "source"]), \
                mock.patch.object(unittest, "TestLoader") as loader, \
                mock.patch.object(gate, "run_source_suite", return_value=True) as guarded:
            self.addCleanup(sys.path.remove, str(gate.PY))
            loader.return_value.loadTestsFromNames.return_value = selection
            self.assertEqual(gate.main(), 0)
            loader.return_value.loadTestsFromNames.assert_called_once_with(gate.SOURCE_TESTS)
            loader.return_value.discover.assert_not_called()
            guarded.assert_called_once_with(selection)

    def test_source_guard_rejects_process_plants_and_hides_sandbox_exec(self):
        for argv, options in ((["/usr/bin/cc"], {}), (["git"], {"shell": True}),
                              (["git"], {"executable": "/usr/bin/cc"}),
                              ("git status", {}), ([], {})):
            class Plant(unittest.TestCase):
                def test_body(self):
                    subprocess.Popen(argv, **options)
            with self.subTest(argv=argv, options=options), contextlib.redirect_stderr(io.StringIO()) as output:
                self.assertFalse(gate.run_source_suite(unittest.defaultTestLoader.loadTestsFromTestCase(Plant)))
                self.assertIn("source mode refuses subprocess", output.getvalue())
        class Safe(unittest.TestCase):
            def test_body(self):
                self.assertFalse(os.path.isfile(Path("/usr/bin/sandbox-exec")))
                self.assertFalse(os.path.isfile(b"/usr/bin/sandbox-exec"))
                self.assertTrue(os.path.isfile(__file__))
                with self.assertRaises(FileNotFoundError):
                    subprocess.Popen(["/nonexistent/compiler"])
                subprocess.run(["git", "--version"], check=True, capture_output=True)
                subprocess.run(["tar", "--version"], check=True, capture_output=True)
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertTrue(gate.run_source_suite(unittest.defaultTestLoader.loadTestsFromTestCase(Safe)))

    def test_hosted_filter_checks_real_discovery_and_source_membership(self):
        sys.path.insert(0, str(gate.PY))
        self.addCleanup(sys.path.remove, str(gate.PY))
        full = unittest.TestLoader().discover(str(gate.PY), pattern="test_*.py")
        def classes(suite):
            return {type(test).__module__ + "." + type(test).__name__
                    for child in suite for test in leaves(child)}
        def leaves(test):
            if isinstance(test, unittest.TestSuite):
                return [leaf for child in test for leaf in leaves(child)]
            return [test]
        expected_hardware = frozenset({
            "test_confine_iokit.IokitProbe",
            "test_confine_iokit.IokitNamedRight",
            "test_confine_iokit_set.PropProbe",
        })
        self.assertIsInstance(gate.HARDWARE_BOUND_TESTS, frozenset)
        self.assertEqual(gate.HARDWARE_BOUND_TESTS, expected_hardware)
        discovered = classes(full)
        self.assertTrue(set(gate.SOURCE_TESTS) <= discovered)
        with contextlib.redirect_stderr(io.StringIO()) as output:
            hosted = gate.filter_suite(full)
        self.assertEqual(classes(hosted), discovered - expected_hardware)
        for name in expected_hardware:
            self.assertIn(name, output.getvalue())
        for name in ("test_confine_iokit.IokitRules", "test_confine_iokit_set.PropRules"):
            self.assertIn(name, classes(hosted))
        with mock.patch.object(gate, "HARDWARE_BOUND_TESTS", gate.HARDWARE_BOUND_TESTS | {"stale.Missing"}):
            with self.assertRaisesRegex(ValueError, "stale.Missing"):
                gate.filter_suite(full)

    def test_hosted_filter_keeps_import_errors_nesting_and_rejects_skips(self):
        failure = unittest.TestLoader().loadTestsFromName("nonexistent_redteam_module")
        with mock.patch.object(gate, "HARDWARE_BOUND_TESTS", frozenset()), \
                contextlib.redirect_stderr(io.StringIO()):
            filtered = gate.filter_suite(unittest.TestSuite([failure]))
            self.assertIsInstance(next(iter(filtered)), unittest.TestSuite)
            self.assertEqual(filtered.countTestCases(), 1)
            self.assertFalse(gate.run_suite(filtered))
        class Skip(unittest.TestCase):
            def test_body(self):
                self.skipTest("planted hosted skip")
        with mock.patch.object(gate, "HARDWARE_BOUND_TESTS", frozenset()), \
                contextlib.redirect_stderr(io.StringIO()) as output:
            self.assertFalse(gate.run_suite(gate.filter_suite(
                unittest.defaultTestLoader.loadTestsFromTestCase(Skip))))
            self.assertIn("planted hosted skip", output.getvalue())


if __name__ == "__main__":
    unittest.main()
