"""Path 22 must report a desktop failure and still try the phone."""
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).parent / "v3-acceptance"
sys.path.insert(0, str(HERE))
import local_market
import journey
import path_parts
import two_homes
import v3home


class PaidApp(unittest.TestCase):
    def test_a_desktop_failure_does_not_skip_the_phone(self):
        attempts = []

        def first_home(case, name, edit):
            attempts.append(name)
            raise AssertionError(name)

        with tempfile.TemporaryDirectory() as work, patch.dict(os.environ, V3_WORK=work), \
                patch.object(v3home, "Case") as case, patch.object(v3home, "PAGES"), \
                patch.object(path_parts, "of_path"), patch.object(local_market, "market"), \
                patch.object(two_homes, "fixed_home", first_home):
            with self.assertRaisesRegex(AssertionError, "dora-desk"):
                runpy.run_path(str(HERE / "path-22-paid-app.py"))
            self.assertEqual(attempts, ["dora-desk", "dora-phone"])
            check = case.return_value.__enter__.return_value.check.return_value
            check.__enter__.return_value.assert_not_called()

    def test_a_phone_timeout_keeps_both_reasons_and_cannot_be_set_aside(self):
        for desk in (v3home.Outside("port", "busy"), v3home.NoResult("desk timeout")):
            errors = [desk, v3home.NoResult("phone timeout")]
            with self.subTest(desk=desk), tempfile.TemporaryDirectory() as work, \
                    patch.dict(os.environ, V3_WORK=work), patch.object(v3home, "Case"), \
                    patch.object(path_parts, "of_path", side_effect=errors):
                with self.assertRaises(v3home.NoResult) as caught:
                    runpy.run_path(str(HERE / "path-22-paid-app.py"))
                self.assertIs(type(caught.exception), v3home.NoResult)
                self.assertEqual(str(caught.exception), f"desk: {desk}; phone: phone timeout")

    def test_two_reasons_outside_home_are_both_kept(self):
        errors = [v3home.Outside("port", "busy"), v3home.Outside("tool", "no node")]
        with tempfile.TemporaryDirectory() as work, patch.dict(os.environ, V3_WORK=work), \
                patch.object(v3home, "Case"), patch.object(path_parts, "of_path", side_effect=errors):
            with self.assertRaises(v3home.Outside) as caught:
                runpy.run_path(str(HERE / "path-22-paid-app.py"))
            self.assertEqual(str(caught.exception), "[port] busy; phone: [tool] no node")

    def test_a_phone_pass_preserves_the_desktop_failure(self):
        with tempfile.TemporaryDirectory() as work, patch.dict(os.environ, V3_WORK=work):
            steps = journey.Journey(None, "E2E-2", sizes=("desk", "phone"))
            with self.assertRaisesRegex(AssertionError, "desktop failure"):
                with steps.step("open", "desk"):
                    raise AssertionError("desktop failure")
            with steps.step("open", "phone"):
                pass
            self.assertIn("open\tFAIL\ton a desk: desktop failure", (Path(work) / "steps").read_text())


if __name__ == "__main__":
    unittest.main()
