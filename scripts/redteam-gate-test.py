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
        repo = Path(__file__).resolve().parents[1]
        workflow = (repo / ".github/workflows/ci.yml").read_text()
        step = workflow.split("      - name: full red-team suite\n", 1)[1].split("\n\n", 1)[0]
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
            for provider in ("model-provider", "wallet-provider", "did-provider"):
                dest = root / "capsules" / provider / "confine.sb"
                dest.parent.mkdir(parents=True)
                shutil.copyfile(repo / "capsules" / provider / "confine.sb", dest)
            bridge = root / "lab/redteam/py/test_fixture.py"
            bridge.write_text(textwrap.dedent("""\
                import sys
                from pathlib import Path
                sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'support'))
                import test_confine_fork as fork
                def setup(cls):
                    cls.skip_reason = None
                    cls.binary = cls.root = cls.parent = "fixture"
                def launch(self, profile):
                    line = 'fork=42 errno=0\\n' if 'model-provider' in str(profile) else 'fork=-1 errno=1\\n'
                    return fork.sbx.Result(0, line, '', argv=[fork.sbx.SANDBOX_EXEC, '-f', str(profile)])
                fork.ForkNamedRight.setUpClass = classmethod(setup)
                fork.ForkNamedRight._launch = launch
                def load_tests(loader, tests, pattern):
                    return loader.loadTestsFromName('test_model_allows_only_named_rights', fork.ForkNamedRight)
                """))
            (root / ".gitignore").write_text("__pycache__/\n")
            def git(*args):
                subprocess.run(["git", "-C", str(root), *args], env=env, check=True, capture_output=True)
            for args in (("init", "-q"), ("add", "."), ("commit", "-qm", "fixture")):
                git(*args)
            def run():
                return subprocess.run(["bash", "-euo", "pipefail", "-c", command],
                                      cwd=root / "lab/redteam", env=env, text=True, capture_output=True)
            baseline = run()
            self.assertEqual(baseline.returncode, 0, baseline.stderr)
            rights = root / "lab/redteam/support/named_rights.py"
            original = rights.read_text()
            rights.write_text(original.replace('forms=("(allow process-fork)",)', 'forms=("(allow process-fork (literal stale))",)', 1))
            # Avoid same-second pyc reuse for the temporary row mutation.
            shutil.rmtree(rights.parent / "__pycache__", ignore_errors=True)
            planted = run()
            self.assertNotEqual(planted.returncode, 0)
            self.assertIn("model fork allow beyond its named right", planted.stderr)
            rights.write_text(original)
            shutil.rmtree(rights.parent / "__pycache__", ignore_errors=True)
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

    def test_host_and_history_bound_classes_stay_in_full_discovery_only(self):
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

    def test_source_selection_runs_without_platform_tools_or_compilers(self):
        sys.path.insert(0, str(gate.PY))
        self.addCleanup(sys.path.remove, str(gate.PY))
        real_popen = subprocess.Popen
        real_isfile = os.path.isfile
        def checked_popen(args, *positional, **kwargs):
            # Snapshots use git and tar. Missing-tool fixtures may attempt an
            # absent binary, which must retain its real FileNotFoundError.
            if not str(args[0]).startswith("/nonexistent/"):
                self.assertIn(Path(args[0]).name, ("git", "tar"), repr(args))
            return real_popen(args, *positional, **kwargs)
        with mock.patch.object(os.path, "isfile", side_effect=lambda path:
                               False if str(path) == "/usr/bin/sandbox-exec" else real_isfile(path)), \
                mock.patch.object(subprocess, "Popen", side_effect=checked_popen), \
                contextlib.redirect_stderr(io.StringIO()) as output, \
                contextlib.redirect_stdout(io.StringIO()):
            suite = unittest.TestLoader().loadTestsFromNames(gate.SOURCE_TESTS)
            passed = gate.run_suite(suite)
        self.assertTrue(passed, output.getvalue())


if __name__ == "__main__":
    unittest.main()
