#!/usr/bin/env python3
"""Exercise the booking runner without a real Home or signed release."""
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "booking", Path(__file__).with_name("core1-booking-run.py"))
booking = importlib.util.module_from_spec(spec)
spec.loader.exec_module(booking)


class BookingTest(unittest.TestCase):
    def test_census_keeps_unmerged_rows_skipped(self):
        rows = booking.census()
        self.assertEqual([str(n) for n in range(1, 14)] + ["VM"],
                         [row["row"] for row in rows])
        self.assertEqual(["5", "6", "VM"],
                         [row["row"] for row in rows if row["in_candidate"]])
        self.assertTrue(all(row["status"] == "SKIP" for row in rows if not row["in_candidate"]))
        self.assertEqual("#2089", rows[0]["pr"])
        self.assertEqual("#2085", rows[4]["pr"])
        self.assertEqual("#2081", rows[5]["pr"])

    def test_regressions_require_actual_named_test_results(self):
        test = "test_name"
        cases = (
            (0, "test module::test_name ... ok", "PASS"),
            (0, "running 0 tests", "NOT RUN"),
            (0, "test module::other_test_name ... ok", "NOT RUN"),
            (0, "test module::test_name ... ignored", "NOT RUN"),
            (101, "test module::test_name ... FAILED", "FAIL"),
            (101, "could not compile", "NOT RUN"),
            (0, "test module::test_name ... FAILED", "FAIL"),
            (101, "test module::test_name ... ok", "FAIL"),
            (None, "running 1 test", "FAIL"),
        )
        for code, stdout, status in cases:
            with self.subTest(stdout=stdout):
                self.assertEqual(status, booking.regression_status(
                    test, dict(returncode=code, stdout=stdout)))

    def test_regression_rows_execute_all_checks(self):
        rows = booking.census()
        self.assertTrue(all(row["status"] == "NOT RUN"
                            for row in rows if row["row"] in {"5", "6", "VM"}))
        with patch.object(booking, "command", side_effect=lambda argv, *_args, **_kwargs: {
            "returncode": 0, "stdout": f"test module::{argv[-3]} ... ok",
        }) as execute:
            booking.run_regression_rows(rows, Path("."), {})
        for row in (rows[5], rows[-1]):
            self.assertEqual("PASS", row["status"])
            self.assertEqual("source fixtures", row["scope"])
            self.assertEqual("NOT RUN", row["installed_proof"]["status"])
        self.assertEqual(sum(map(len, booking.REGRESSIONS.values())), execute.call_count)

    def test_refusal_needs_the_right_error_and_unchanged_store(self):
        for case, expected in booking.REFUSALS.items():
            for code, line, after, status in (
                (1, "Error: " + expected + " details", None, "PASS"),
                (1, "Error: something else", None, "FAIL"),
                (1, "Error: " + expected + " details", {".": [0, None]}, "FAIL"),
                (0, expected, None, "FAIL"),
                (-9, expected, None, "FAIL"),
                (None, expected, None, "FAIL"),
            ):
                with self.subTest(case=case, code=code, line=line, after=after):
                    observed = dict(returncode=code, stderr=line)
                    self.assertEqual(status, booking.outcome(
                        case, observed, None, after, "ba", "")["status"])

    def test_command_that_starts_and_times_out_fails(self):
        observed = booking.command(
            [sys.executable, "-c", "import time; time.sleep(30)"], None, Path("."), timeout=0.1)
        self.assertIn("Timed out", observed["error"])
        self.assertEqual("FAIL", booking.outcome(
            "member", observed, None, None, "bd", "")["status"])

    def test_later_pass_does_not_hide_failure(self):
        row = {"cases": [{"status": "FAIL"}, {"status": "PASS"},
                         {"status": "NOT RUN", "reason": "missing fixture"}]}
        booking.summarize_cases(row)
        self.assertEqual("FAIL", row["status"])

    def test_staging_start_error_is_not_a_product_failure(self):
        observed = dict(returncode=None, start_error="Runtime file is missing")
        result = booking.outcome("member", observed, None, None, "bd", "")
        self.assertEqual("NOT RUN", result["status"])
        self.assertEqual("Runtime file is missing", result["reason"])

    def test_acceptance_needs_files_not_only_success_output(self):
        accepted = {"returncode": 0, "stdout": '{"cid":"bd","files_written":true}'}
        store = {".": [0, None], "bd": [0, None],
                 "bd/index.html": [0, "body"], "bd.sig.json": [0, "sig"]}
        for state, status in (
            (store, "PASS"),
            (None, "FAIL"),
            ({**store, "bd/index.html": [0, "different"]}, "FAIL"),
            ({**store, "bd.sig.json": [0, "different"]}, "FAIL"),
            ({**store, "unrelated": [0, "unexpected"]}, "FAIL"),
        ):
            self.assertEqual(status, booking.outcome(
                "member", accepted, None, state, "bd", "sig", {"index.html": "body"})["status"])

    def test_acceptance_requires_a_fresh_write_to_empty_store(self):
        store = {".": [0, None], "bd": [0, None],
                 "bd/index.html": [0, "body"], "bd.sig.json": [0, "sig"]}
        for written, before in ((False, None), (True, store)):
            accepted = dict(returncode=0, stdout=json.dumps(dict(cid="bd", files_written=written)))
            self.assertEqual("FAIL", booking.outcome(
                "member", accepted, before, store, "bd", "sig", {"index.html": "body"},
            )["status"])

    def test_staging_order_and_byte_change(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clean = root / "clean"
            unpinned = root / "unpinned"
            member = root / "member"
            (clean / "browser").mkdir(parents=True)
            original = b"fixture"
            (clean / "browser/index.html").write_bytes(original)
            (clean / "capsule.json").write_text('{"type":"web-projection"}')
            shutil.copytree(clean, unpinned)
            (unpinned / "capsule.json").write_text(json.dumps({
                "type": "web-projection", "requires": [{"kind": "capsule", "name": "dep"}],
            }))
            shutil.copytree(clean, member)
            (member / "capsule.json").write_text(json.dumps({
                "type": "web-projection", "requires": [{"kind": "capsule", "name": "web"}],
            }))
            for label, cid, publisher in (
                ("clean", "ba", "a"), ("wrong-publisher", "ba", "b"),
                ("unpinned", "bc", "a"), ("member", "bd", "a"),
            ):
                (root / (label + ".sig.json")).write_text(json.dumps({
                    "cid": cid, "signer_did": "did:key:" + publisher,
                }))
            store = root / "capsules/by-cid"
            measured = []
            staged = []
            literal = {
                "changed-byte": "bundle_signature_names_another_cid:",
                "wrong-publisher": "bundle_signature_not_accepted:",
                "unpinned": "bundle_not_release_row:",
                "clean": "bundle_not_release_row:",
            }

            def fake(argv, _env, _home):
                folder = Path(argv[2])
                cid = {"clean": "ba", "changed-byte": "bb", "unpinned": "bc", "member": "bd"}[
                    folder.name]

                def finish(result):
                    result["command"] = [str(part) for part in argv]
                    return result

                if len(argv) == 3:
                    measured.append(folder.name)
                    return finish(dict(returncode=0, stdout=json.dumps(dict(cid=cid))))
                signature = Path(argv[4])
                staged.append((folder.name, signature.name))
                self.assertFalse(store.exists())
                if folder.name == "changed-byte":
                    self.assertEqual(bytes([original[0] ^ 1]) + original[1:],
                                     (folder / "browser/index.html").read_bytes())
                    self.assertEqual(original, (clean / "browser/index.html").read_bytes())
                    case = "changed-byte"
                elif folder.name == "member":
                    shutil.copytree(folder, store / cid)
                    shutil.copyfile(signature, store / (cid + ".sig.json"))
                    return finish(dict(returncode=0, stdout='{"cid":"bd","files_written":true}'))
                elif signature.name == "wrong-publisher.sig.json":
                    case = "wrong-publisher"
                elif signature.name == "unpinned.sig.json":
                    case = "unpinned"
                else:
                    case = "clean"
                return finish(dict(returncode=1, stderr="Error: " + literal[case]))

            row = booking.census()[4]
            with patch.object(booking, "command", fake):
                booking.stage("elastos", root, root, root, root, {}, row)
            self.assertEqual(
                ["changed-byte", "wrong-publisher", "unpinned", "clean", "member"],
                [case["case"] for case in row["cases"]])
            self.assertEqual(
                ["changed-byte", "clean", "unpinned", "clean", "member"],
                [Path(item["command"][2]).name for item in row["cid_commands"]])
            self.assertEqual([
                ("changed-byte", "clean.sig.json"),
                ("clean", "wrong-publisher.sig.json"),
                ("unpinned", "unpinned.sig.json"),
                ("clean", "clean.sig.json"),
                ("member", "member.sig.json"),
            ], [
                (Path(case["actual"]["command"][2]).name, Path(case["actual"]["command"][4]).name)
                for case in row["cases"]
            ])
            self.assertEqual(
                ["changed-byte", "clean", "unpinned", "clean", "member"], measured)
            self.assertEqual([
                ("changed-byte", "clean.sig.json"),
                ("clean", "wrong-publisher.sig.json"),
                ("unpinned", "unpinned.sig.json"),
                ("clean", "clean.sig.json"),
                ("member", "member.sig.json"),
            ], staged)
            self.assertEqual("PASS", row["status"])
            self.assertEqual(
                {"clean": "ba", "changed-byte": "bb", "wrong-publisher": "ba",
                 "unpinned": "bc", "member": "bd"},
                row["fixture_cids"])
            self.assertEqual(4, len(set(row["fixture_cids"].values())))
            bare = json.loads((member / "capsule.json").read_text())
            bare.pop("requires")
            (member / "capsule.json").write_text(json.dumps(bare))
            with self.assertRaisesRegex(ValueError, "name-only"):
                booking.stage("elastos", root, root, root, root, {}, booking.census()[4])
            (member / "capsule.json").write_text(json.dumps({
                "type": "web-projection",
                "requires": [{"kind": "capsule", "name": "web"}],
            }))

            def unchanged_cid(argv, env, home):
                if len(argv) == 3 and argv[2].name == "changed-byte":
                    return dict(returncode=0, stdout='{"cid":"ba"}')
                return fake(argv, env, home)

            shutil.rmtree(store)
            shutil.rmtree(root / "changed-byte")
            row = booking.census()[4]
            with patch.object(booking, "command", unchanged_cid):
                with self.assertRaisesRegex(ValueError, "CID relationships"):
                    booking.stage("elastos", root, root, root, root, {}, row)
            self.assertEqual("FAIL", row["status"])
            for label, cid, did in (
                ("wrong-publisher", "ba", "a"),
                ("unpinned", "bc", "b"),
                ("member", "bd", "b"),
            ):
                signature = root / (label + ".sig.json")
                original_signature = signature.read_text()
                signature.write_text(json.dumps(dict(cid=cid, signer_did="did:key:" + did)))
                shutil.rmtree(root / "changed-byte")
                with patch.object(booking, "command", fake):
                    with self.assertRaisesRegex(ValueError, "distinct publisher"):
                        booking.stage("elastos", root, root, root, root, {}, booking.census()[4])
                signature.write_text(original_signature)
            self.assertEqual(5, len(staged))


    def test_receipts_do_not_turn_skips_into_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "receipt"
            receipt = {"rows": booking.census()}
            booking.write_receipts(out, receipt)
            self.assertEqual(receipt, json.loads((out / "receipt.json").read_text()))
            summary = (out / "receipt.txt").read_text()
            self.assertIn("1 | SKIP | #2089", summary)
            self.assertIn("6 | NOT RUN | #2081 | Installed release launch, staging and refresh | NOT RUN",
                          summary)
            with self.assertRaises(FileExistsError):
                booking.write_receipts(out, receipt)


if __name__ == "__main__":
    unittest.main()
