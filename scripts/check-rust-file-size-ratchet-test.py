#!/usr/bin/env python3
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "check_rust_file_size_ratchet",
    Path(__file__).with_name("check-rust-file-size-ratchet.py"),
)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


class RustFileSizeRatchetTest(unittest.TestCase):
    def test_repo_passes(self):
        self.assertEqual(checker.scan(checker.ROOT), [])
        proc = subprocess.run(
            [sys.executable, str(checker.ROOT / "scripts/check-rust-file-size-ratchet.py")],
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_rejects_new_oversized_file_and_ratchet_growth(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            new_file = root / "elastos/crates/elastos-server/src/big_new.rs"
            new_file.parent.mkdir(parents=True)
            new_file.write_text("fn x() {}\n" * 1505)

            existing = root / "elastos/crates/elastos-server/src/monolith.rs"
            existing.write_text("fn y() {}\n" * 2005)

            hits = checker.scan(root, {"elastos/crates/elastos-server/src/monolith.rs": 2000})
            self.assertEqual(len(hits), 2)
            self.assertIn("big_new.rs: 1505 prod lines exceeds new-file cap 1500", hits[0])
            self.assertIn("monolith.rs: 2005 prod lines exceeds ratchet ceiling 2000", hits[1])

    def test_excludes_cfg_test_even_with_block_comments_and_counts_cfg_any(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            f = root / "elastos/crates/elastos-server/src/small_prod_inline_cfg.rs"
            f.parent.mkdir(parents=True)
            f.write_text(
                "pub fn ok() {}\n" * 50
                + "#[cfg(test)]\nmod tests {\n"
                + "    /* block comment with } */\n"
                + "    #[test] fn t() {}\n" * 2000
                + "}\n"
            )
            self.assertEqual(checker.scan(root, {}), [])

            g = root / "elastos/crates/elastos-server/src/cfg_any_prod.rs"
            g.write_text("#[cfg(any(test, unix))]\nmod shared {\n" + "fn p() {}\n" * 1510 + "}\n")
            hits = checker.scan(root, {})
            self.assertEqual(len(hits), 1)
            self.assertIn("cfg_any_prod.rs:", hits[0])

    def test_a_condition_over_several_lines_is_read_like_one_on_a_line(self):
        # rustfmt breaks a long condition after each part.
        module = "mod m {\n" + "    fn p() {}\n" * 1510 + "}\n"
        cases = {
            "#[cfg(all(\n    test, // only here\n    unix,\n    any(target_os = \"macos\", target_os = \"linux\")\n))]\n": 2,
            "#[cfg(any(\n    test,\n    unix,\n))]\n": 1518,
            "#[cfg(all(\n    not(test),\n    unix,\n))]\n": 1518,
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "one.rs"
            for condition, lines in cases.items():
                path.write_text("fn before() {}\n" + condition + module + "fn after() {}\n")
                self.assertEqual(len(checker.non_test_lines(path)), lines, condition)


if __name__ == "__main__":
    unittest.main()
