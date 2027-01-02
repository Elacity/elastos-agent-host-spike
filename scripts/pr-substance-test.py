#!/usr/bin/env python3
"""scripts/pr-substance.py on pull requests in throwaway git repositories."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("pr-substance.py")
spec = importlib.util.spec_from_file_location("fixture_git_env", Path(__file__).with_name("fixture-git-env.py"))
fixture_git = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture_git)
# No zero byte, so git takes them for text; 0x90 begins no letter of UTF-8.
PIXELS = b"X\x90\xdfZ\x91\xde\n" * 40


class PullRequestTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.repo = self.root / "repo"
        self.env = fixture_git.fixture_git_env(self.root, {key: "fixture" for key in fixture_git.IDENTITY})
        self.repo.mkdir()
        self.git("init", "-q", "-b", "work")
        self.commit({"src/lib.rs": b"fn one() {}\n"})
        self.git("update-ref", "refs/remotes/origin/base", "HEAD")

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), *args], env=self.env, check=True, capture_output=True).stdout

    def commit(self, files):
        for name, content in files.items():
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / name).write_bytes(content)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "change")

    def verdict(self, files):
        self.commit(files)
        env = {**self.env, "BASE_REF": "base", "HEAD_SHA": self.git("rev-parse", "HEAD").decode().strip()}
        return subprocess.run([sys.executable, str(SCRIPT)], cwd=self.repo, env=env, capture_output=True, text=True)

    def test_a_file_of_bytes_that_git_takes_for_text_is_a_change(self):
        run = self.verdict({"tests/photo.rgb": PIXELS})
        self.assertEqual((run.returncode, run.stderr), (0, ""))
        self.assertIn("pr-substance: OK (1 files", run.stdout)

    def test_such_bytes_in_a_comment_do_not_hide_a_change_of_comments_only(self):
        run = self.verdict({"src/lib.rs": b"// caf\xe9\nfn one() {}\n"})
        self.assertEqual(run.returncode, 1, run.stderr)
        self.assertIn("COMMENT-ONLY", run.stdout)


if __name__ == "__main__":
    unittest.main()
