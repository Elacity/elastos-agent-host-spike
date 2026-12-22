#!/usr/bin/env python3
"""scripts/ci-cc2-macos-paths.py, and the CI step that loads it from the base commit."""
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import textwrap
import unittest

sys.dont_write_bytecode = True
REPO = Path(__file__).resolve().parents[1]
RULE = "scripts/ci-cc2-macos-paths.py"
WORKFLOW = (REPO / ".github/workflows/ci.yml").read_text()


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


rule = load("ci_cc2_macos_paths", REPO / RULE)
fixture_git = load("fixture_git_env", Path(__file__).with_name("fixture-git-env.py"))
JOBS = "jobs:\n  lint:\n    steps: old\n\n  cc2-repro-macos:\n    steps: old\n\n  test-elastos:\n    steps: old\n"


MAIN = "fn other() {}\n" + "\n" * 20 + "    Build(options) => {\n        build_cmd::run_with_options(options)?;\n    }\n"


def source_list(*paths):
    return "const SOURCES: &[(&str, &[u8])] = sources![\n" + "".join(f'    "{path}",\n' for path in paths) + "];\n"


class Rule(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.env = fixture_git.fixture_git_env(self.root, {key: "fixture" for key in fixture_git.IDENTITY})
        self.git("init", "-q", "-b", "main")
        self.base = self.commit({
            "README.md": "note\n", RULE: (REPO / RULE).read_text(), rule.WORKFLOW: JOBS, rule.MAIN: MAIN,
            rule.SOURCE_LIST: source_list("elastos/Cargo.lock", "elastos/old.rs")})

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), *args], env=self.env, check=True,
                              capture_output=True, text=True).stdout.strip()

    def commit(self, files):
        for name, text in files.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "fixture")
        return self.git("rev-parse", "HEAD")

    def change(self, files, base=None):
        self.git("checkout", "-q", "--detach", base or self.base)
        return self.commit(files)

    def decide(self, head, base=None):
        return rule.decide({"BASE_SHA": base or self.base, "HEAD_SHA": head}, self.repo)[0]

    def test_an_unrelated_change_skips(self):
        self.assertFalse(self.decide(self.change({
            "README.md": "changed\n", rule.MAIN: MAIN.replace("fn other() {}", "fn other() { new() }"),
            "tools/capsule-builder-extra/x": "", "elastos/Cargo.lock.bak": ""})))

    def test_every_input_runs(self):
        listed = rule.builder_sources((REPO / rule.SOURCE_LIST).read_text())
        self.assertIn("elastos/Cargo.lock", listed)
        base = self.change({rule.SOURCE_LIST: source_list(*listed)})
        for name in (*listed, *rule.FILES, *(prefix + "new" for prefix in rule.PREFIXES),
                     "tools/capsule-builder/builder-pin.json", "tools/capsule-builder/macos-receipt.json"):
            with self.subTest(name=name):
                text = source_list(*listed, "elastos/x.rs") if name == rule.SOURCE_LIST else "changed\n"
                self.assertTrue(self.decide(self.change({"README.md": "x\n", name: text}, base), base))

    def test_every_fixed_input_exists(self):
        for name in (*rule.FILES, *rule.PREFIXES, rule.SOURCE_LIST, rule.WORKFLOW):
            self.assertTrue((REPO / name).exists(), name)

    def test_a_file_that_leaves_or_joins_the_builder_list_runs(self):
        new = source_list("elastos/Cargo.lock", "elastos/new.rs")
        self.assertTrue(self.decide(self.change({"elastos/old.rs": "x\n"})))
        self.assertTrue(self.decide(self.change({rule.SOURCE_LIST: new, "elastos/new.rs": "x\n"})))

    def test_only_a_changed_cc2_job_makes_the_workflow_an_input(self):
        self.assertFalse(self.decide(self.change({rule.WORKFLOW: JOBS.replace("lint:\n    steps: old", "lint:\n    steps: new")})))
        self.assertTrue(self.decide(self.change({rule.WORKFLOW: JOBS.replace("macos:\n    steps: old", "macos:\n    steps: new")})))
        self.assertEqual(len(rule.cc2_jobs(WORKFLOW)), 3)

    def test_main_is_an_input_only_around_the_build_command(self):
        for old, new in (("run_with_options(options)?", "run_with_options(other)?"), ("    }\n", "    _ => {}\n    }\n"),
                         ("build_cmd", "elsewhere")):
            self.assertIn(old, MAIN)
            self.assertTrue(self.decide(self.change({rule.MAIN: MAIN.replace(old, new)})), new)
        real = (REPO / rule.MAIN).read_text()
        around = "\n".join(rule.build_commands(real))
        for line in ("build_cmd::run_with_options(options)?;", "build_cmd::run(dir)?;", "Build(build_cmd::BuildOptions),"):
            self.assertIn(line, around)
        self.assertLess(len(around), len(real) / 5)

    def test_anything_unreadable_runs(self):
        notes = self.change({"README.md": "changed\n"})
        self.assertFalse(self.decide(notes))
        self.assertTrue(self.decide(self.base), "an empty change list")
        self.assertTrue(self.decide("0" * 40))
        self.assertTrue(self.decide(notes, "0" * 40))
        self.assertTrue(rule.decide({}, self.repo)[0])
        for broken in ("", "= sources![\n];\n", source_list("elastos/a.rs") .replace('",', '"')):
            self.assertTrue(self.decide(self.change({"README.md": "y\n", rule.SOURCE_LIST: broken})))

    def step(self, base, head):
        """Run the workflow's own decide step."""
        start = WORKFLOW.index('          rule="$RUNNER_TEMP/cc2-macos-paths-rule.py"\n')
        script = textwrap.dedent(WORKFLOW[start:WORKFLOW.index("          fi\n", start) + len("          fi\n")])
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "output"
            result = subprocess.run(["bash", "-e", "-c", script], cwd=self.repo, capture_output=True, text=True, timeout=60,
                                    env={**self.env, "BASE_SHA": base, "HEAD_SHA": head, "RUNNER_TEMP": temp,
                                         "GITHUB_OUTPUT": str(output)})
            self.assertEqual(result.returncode, 0, result.stderr)
            return output.read_text()

    def test_the_workflow_uses_the_base_commits_rule(self):
        notes = {"README.md": "changed\n"}
        skip_all = 'import os\nopen(os.environ["GITHUB_OUTPUT"], "a").write("run=false\\n")\n'
        self.assertEqual(self.step(self.base, self.change(notes)), "run=false\n")
        self.assertEqual(self.step(self.base, self.change({"elastos/old.rs": "x\n"})), "run=true\n")
        # A change that rewrites the rule is judged by the rule it replaces.
        self.assertEqual(self.step(self.base, self.change({RULE: skip_all, "elastos/old.rs": "x\n"})), "run=true\n")
        # No base, a base without the rule, a rule that fails and any other answer run the job.
        self.assertEqual(self.step("", self.change(notes)), "run=true\n")
        self.git("checkout", "-q", "--detach", self.base)
        (self.repo / RULE).unlink()
        bare = self.commit({"README.md": "no rule\n"})
        self.assertEqual(self.step(bare, self.change(notes, bare)), "run=true\n")
        for text in ("raise SystemExit(1)\n", skip_all.replace("false", "False"), skip_all + skip_all):
            base = self.change({RULE: text})
            self.assertEqual(self.step(base, self.change(notes, base)), "run=true\n", text)


if __name__ == "__main__":
    unittest.main()
