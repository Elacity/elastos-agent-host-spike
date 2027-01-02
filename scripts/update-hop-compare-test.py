#!/usr/bin/env python3
"""Observer regressions with mocked processes and transport; no Runtime Homes."""

import copy
import contextlib
import base64
import errno
import gzip
import hashlib
import http.client
import http.server
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import resource
import shlex
import socket
import sys
import tarfile
import tempfile
import threading
import unittest
import urllib.error
import subprocess
import shutil
from types import SimpleNamespace
from unittest.mock import Mock, call, patch

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("observer", Path(__file__).with_name("update-hop-compare.py"))
observer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(observer)
signing_spec = importlib.util.spec_from_file_location("installer_fixture", Path(__file__).with_name("install-bootstrap-test.py"))
signing_fixture = importlib.util.module_from_spec(signing_spec)
signing_spec.loader.exec_module(signing_fixture)


HOLDER_NODE = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"


def public_did(key):
    alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    number, encoded = int.from_bytes(b"\xed\x01" + key, "big"), ""
    while number:
        number, digit = divmod(number, 58)
        encoded = alphabet[digit] + encoded
    return "did:key:z" + encoded


HOLDER_DID = public_did(bytes.fromhex(HOLDER_NODE))


def public_ticket(node=HOLDER_NODE):
    document = {"topic": None, "endpoints": [{"id": node, "addrs": [{"Ip": "127.0.0.1:4433"}]}]}
    return base64.b32encode(json.dumps(document).encode()).decode().lower().rstrip("=")


def cleanup_test_identity(pid):
    """Kernel identities for the synthetic census used by cleanup unit tests."""
    row = next((row for row in observer.cli_census() if row["pid"] == pid), {})
    return {"pid": pid, "parent": row.get("parent", 1), "group": row.get("group", pid),
            "start": f"fixture:{pid}"}


class RunExitTests(unittest.TestCase):
    def test_success_keeps_stderr_empty(self):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            self.assertEqual(observer.run_exit({}, True), 0)
        self.assertEqual(stderr.getvalue(), "")

    def test_failure_prints_the_need_message_on_one_line(self):
        for field in ("failure", "prerequisite_failure"):
            stderr = io.StringIO()
            try:
                observer.need(False, "installed closure failed\nclaimed generation required")
            except ValueError as error:
                result = {field: observer.cli_safe_error(error)}
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(observer.run_exit(result, False), 1)
            self.assertEqual(stderr.getvalue(),
                             "update hop failed: installed closure failed claimed generation required\n")

    def failure_of(self, step, processes=None):
        """The words for the error that a step ends with."""
        try:
            step()
        except (OSError, subprocess.SubprocessError) as error:
            return observer.cli_safe_error(error, processes)
        self.fail("the step did not fail")

    def test_an_unexpected_system_error_names_its_word_operation_and_steps_without_a_path(self):
        with tempfile.TemporaryDirectory(prefix="private-") as folder:
            missing, there = Path(folder) / "absent", Path(folder) / "there"
            there.write_text("{}")
            processes = observer.CliProcesses(Path(folder))
            processes.command(["/bin/sh", "-c", "exit 0"], {}, folder, "m1-version")
            words = os.strerror
            for step, expected in (
                (lambda: observer.digest(missing),
                 rf"\(FileNotFoundError ENOENT, {words(errno.ENOENT)}, in \S+\._?open\w*, steps digest:\d+\)"),
                # No outside function stands between the step and the system: then the step's own line says which call it was.
                (lambda: observer.cli_write_private(there, b""),
                 rf"\(FileExistsError EEXIST, {words(errno.EEXIST)}, in descriptor = os\.open\(.*, steps cli_write_private:\d+\)"),
                (lambda: processes.command([str(missing)], {}, folder, "m1-setup"),
                 rf"\(FileNotFoundError ENOENT, .*, in subprocess\._execute_child, steps command:\d+ > spawn:\d+, "
                 r"last program m1-version, number 1\)"),
                (lambda: observer.cli_home_response("http://127.0.0.1:" + str(self.closed_port()) + "/api", 10),
                 rf"\(URLError ECONNREFUSED, {words(errno.ECONNREFUSED)}, in request\.do_open, steps cli_home_response:\d+\)"),
            ):
                said = self.failure_of(step, processes if "m1-version" in expected else None)
                self.assertRegex(said, "^fixture operation failed " + expected)
                self.assertNotIn("private-", said)

    @staticmethod
    def closed_port():
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            return probe.getsockname()[1]

    def test_an_error_without_a_system_number_gets_no_wrong_word(self):
        private = "/private/person"

        def raising(error):
            def step():
                raise error
            return step

        for error, expected in (
            # A name service counts its own errors from 1 to 15; 8 is another error for the system.
            (urllib.error.URLError(socket.gaierror(8, "nodename nor servname provided " + private)), "(URLError)"),
            (urllib.error.HTTPError("http://localhost" + private, 403, "Forbidden", {}, None), "(HTTPError 403)"),
            (subprocess.TimeoutExpired([private], 5), "(TimeoutExpired)"),
            (observer.shutil.Error([(private, private, "why")]), "(Error)"),
        ):
            # Raised outside the tool, so none of its own steps is named.
            self.assertEqual(self.failure_of(raising(error)), "fixture operation failed " + expected)

    def test_an_error_that_says_little_names_its_step(self):
        for step, expected in ((lambda: observer.need(*[True]), r"^fixture field type invalid$"),
                               (lambda: observer.digest(None), r"^fixture field type invalid, in \S+, steps digest:\d+$"),
                               (lambda: observer.source({"root": "/", "mode": None}, "role"), r"^StopIteration, in .*, steps source:\d+$")):
            with patch.object(observer, "read", return_value={"sources": [], "default_source": "default"}), \
                 patch.object(observer, "data", return_value=Path("/")):
                try:
                    step()
                except (TypeError, StopIteration) as error:
                    self.assertRegex(observer.cli_safe_error(error), expected)
                else:
                    self.fail("the step did not fail")

    def test_cleanup_and_path_failures_have_a_reason(self):
        for result, reason in (
            ({"cleanup": {"errors": ["holder remains active after cleanup"]}}, "holder remains active after cleanup"),
            ({"paths": {"cli": {"status": "unavailable", "reason": "target peer admission failed"}}},
             "cli: target peer admission failed"),
        ):
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(observer.run_exit(result, False), 1)
            self.assertEqual(stderr.getvalue(), "update hop failed: " + reason + "\n")


class CiCapacityTests(unittest.TestCase):
    # Physical bundles in the pinned macos-15 arm64 image; aliases are separate.
    xcode_apps = ("Xcode_26.3.app", "Xcode_26.2.app", "Xcode_26.1.1.app", "Xcode_26.0.1.app",
                  "Xcode_16.4.app", "Xcode_16.3.app", "Xcode_16.2.app", "Xcode_16.1.app", "Xcode_16.app")

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name).resolve()
        self.apps = self.root / "Applications"
        self.apps.mkdir()
        for name in self.xcode_apps:
            (self.apps / name).mkdir()
        self.active = self.apps / "Xcode_16.4.app"
        self.override = self.apps / "Xcode_16.app"

    def test_allowlist_matches_physical_image_bundles(self):
        self.assertEqual(observer.CI_XCODE_APPS, self.xcode_apps)

    def test_hosted_prepare_resolves_aliases_and_reclaims_for_both_space_gates(self):
        work = self.root / "work"
        checkout, temp = work / "source", work / "temp"
        checkout.mkdir(parents=True)
        temp.mkdir()
        (self.apps / "Xcode.app").symlink_to(self.active, target_is_directory=True)
        (self.apps / "Xcode_16.0.app").symlink_to(self.override, target_is_directory=True)
        developer = "Contents/Developer"
        for bundle in (self.active, self.override):
            (bundle / developer / "SDKs/MacOSX.sdk").mkdir(parents=True)
        selected = str(self.apps / "Xcode.app" / developer)
        sdk = str(self.active / developer / "SDKs/MacOSX.sdk")
        environment = {"CI": "true", "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
                       "RUNNER_TEMP": str(temp), "DEVELOPER_DIR": str(self.apps / "Xcode_16.0.app" / developer)}
        roots = {"/Applications": self.apps, "/Users/runner/work": work, "/Users/runner": self.root}
        original = observer.cli_reclaim_xcode
        for gib, deletions in ((22, 3), (50, 7)):
            with self.subTest(growth_gib=gib):
                for name in self.xcode_apps:
                    (self.apps / name).mkdir(exist_ok=True)
                removed = []
                def run(argv, **kwargs):
                    if argv == ["/usr/bin/xcode-select", "-p"]:
                        output = selected
                    elif argv == ["/usr/bin/xcrun", "--show-sdk-path"]:
                        output = sdk
                    elif argv[:2] == ["/usr/bin/du", "-sk"]:
                        output = str(6 * 1024**2) + "\t" + argv[-1]
                    elif argv[:4] == ["/usr/bin/sudo", "-n", "/usr/bin/python3", "-I"]:
                        path = Path(argv[-1])
                        self.assertEqual(path.parent, self.apps)
                        removed.append(path.name)
                        shutil.rmtree(path)
                        output = ""
                    else:
                        self.fail("unexpected command: " + repr(argv))
                    return subprocess.CompletedProcess(argv, 0, stdout=output)
                def reclaim(apps, protected, growth, measure, remove):
                    self.assertEqual(growth, 22 * 1024**3)
                    self.assertEqual(protected, {self.active, self.override})
                    # The release controller supplies 50 GiB to this same helper.
                    return original(apps, protected, gib * 1024**3, measure, remove)
                with patch.dict(observer.os.environ, environment, clear=True), \
                     patch.object(observer.sys, "platform", "darwin"), \
                     patch.object(observer.pwd, "getpwuid", return_value=SimpleNamespace(pw_name="runner")), \
                     patch.object(observer, "__file__", str(checkout / "scripts/update-hop-compare.py")), \
                     patch.object(observer, "Path", side_effect=lambda value: roots.get(value, Path(value))) as paths, \
                     patch.object(observer.subprocess, "run", side_effect=run), \
                     patch.object(observer.shutil, "disk_usage", side_effect=lambda _: SimpleNamespace(
                         total=100 * 1024**3, free=(8 + 6 * len(removed)) * 1024**3)), \
                     patch.object(observer, "cli_reclaim_xcode", side_effect=reclaim):
                    paths.cwd.return_value = checkout
                    receipt = observer.cli_prepare_ci_disk()
                self.assertEqual(receipt["status"], "ready")
                self.assertEqual(receipt["planned_growth_bytes"], gib * 1024**3)
                self.assertEqual(len(removed), deletions)
                self.assertEqual(receipt["retained"], sorted([self.active.name, self.override.name]))
                self.assertEqual(receipt["image_inventory"], "https://github.com/actions/runner-images/blob/"
                                 "4da2307112a0fad2fd2ecaca8ba7d08683b8c581/images/macos/macos-15-arm64-Readme.md")
                self.assertTrue((self.apps / "Xcode.app" / developer).is_dir())
                self.assertTrue((self.apps / "Xcode_16.0.app" / developer).is_dir())

    def test_reclaim_preserves_both_selected_apps_and_measures_each_deletion(self):
        removed = []
        def remove(path):
            removed.append(path.name)
            path.rmdir()
        def measure():
            return SimpleNamespace(total=1000, free=100 + 100 * len(removed))
        # Reclaim stops as soon as the planned growth fits the free bytes.
        receipt = observer.cli_reclaim_xcode(self.apps, {self.active, self.override}, 300, measure, remove)
        self.assertEqual(removed, ["Xcode_26.3.app", "Xcode_26.2.app"])
        self.assertEqual(receipt["status"], "ready")
        self.assertEqual(receipt["free_bytes_after"], 300)
        self.assertEqual(receipt["planned_growth_bytes"], 300)
        self.assertTrue(self.active.is_dir() and self.override.is_dir())
        self.assertTrue((self.apps / "Xcode_26.1.1.app").exists())

    def test_alias_and_unlisted_apps_are_preserved_and_shortfall_fails_closed(self):
        candidate = self.apps / "Xcode_26.3.app"
        candidate.rmdir()
        candidate.symlink_to(self.active, target_is_directory=True)
        (self.apps / "Xcode_99.app").mkdir()
        removed = []
        def remove(path):
            removed.append(path.name)
            path.rmdir()
        receipt = observer.cli_reclaim_xcode(self.apps, {self.active, self.override}, 101,
                                             lambda: SimpleNamespace(total=1000, free=100), remove)
        self.assertEqual(receipt["status"], "unavailable")
        self.assertEqual(receipt["free_bytes_before"], 100)
        self.assertEqual(receipt["free_bytes_after"], 100)
        self.assertEqual([entry["app"] for entry in receipt["removed"]], removed)
        self.assertNotIn(candidate.name, removed)
        self.assertTrue(candidate.is_symlink() and (self.apps / "Xcode_99.app").exists())

    def test_reclaim_refuses_unexpected_selected_ancestry_and_symlink_roots(self):
        outside = self.root / "Xcode_16.4.app"
        outside.mkdir()
        measure, remove = lambda: SimpleNamespace(total=1000, free=100), lambda path: path.rmdir()
        with self.assertRaisesRegex(ValueError, "selected Xcode ancestry"):
            observer.cli_reclaim_xcode(self.apps, {outside}, 100, measure, remove)
        alias = self.root / "alias"
        alias.symlink_to(self.apps, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "physical Xcode"):
            observer.cli_reclaim_xcode(alias, {self.active}, 100, measure, remove)

    def test_public_reclaim_refuses_local_execution_and_path_override(self):
        with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted"}), \
             patch.object(observer.sys, "platform", "darwin"), patch.object(observer.pwd, "getpwuid", return_value=SimpleNamespace(pw_name="maya")), \
             patch.object(observer.subprocess, "run") as process, self.assertRaisesRegex(ValueError, "disposable hosted Mac"):
            observer.cli_prepare_ci_disk()
        process.assert_not_called()
        with patch.object(observer.sys, "argv", ["observer", "prepare-ci-disk", str(self.apps)]), \
             patch.object(observer, "cli_prepare_ci_disk") as prepare, contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(observer.main(), 2)
        prepare.assert_not_called()

    def android(self):
        runner_home = self.root / "runner"
        sdk = runner_home / "Library/Android/sdk"
        sdk.mkdir(parents=True)
        (sdk / "unused-tool").write_bytes(b"unused CI Android tool")
        (sdk.parent / "keep-user-data").write_bytes(b"keep parent")
        (sdk.parent / "sdk-old").mkdir()
        return runner_home, sdk

    def receipt(self):
        return {"status": "unavailable", "retained": [self.active.name, self.override.name], "removed": [],
                "free_bytes_before": 100, "free_bytes_after": 100, "total_bytes": 1000, "planned_growth_bytes": 101}

    def test_android_reclaim_uses_exact_sdk_and_preserves_apple_tools_and_siblings(self):
        runner_home, sdk = self.android()
        removed = []
        def remove(path):
            self.assertEqual(path, sdk)
            removed.append(path)
            shutil.rmtree(path)
            return 300
        def measure():
            return SimpleNamespace(total=1000, free=100 if not removed else 400)
        receipt = observer.cli_reclaim_android(runner_home, observer.os.geteuid(), self.receipt(), measure, remove)
        self.assertEqual(receipt["status"], "ready")
        self.assertEqual(receipt["removed"], [{"tool": "runner Android SDK", "allocated_bytes": 300, "free_bytes_before": 100, "free_bytes_after": 400}])
        self.assertTrue(self.active.is_dir() and self.override.is_dir())
        self.assertTrue((sdk.parent / "keep-user-data").is_file() and (sdk.parent / "sdk-old").is_dir())

    def test_android_already_ready_needs_no_delete_or_ancestry_probe(self):
        receipt = self.receipt()
        receipt["status"] = "ready"
        with patch.object(observer.Path, "stat", side_effect=AssertionError("unexpected path probe")):
            result = observer.cli_reclaim_android(self.root / "absent", -1, receipt,
                                                  lambda: self.fail("unexpected measure"), lambda _: self.fail("unexpected delete"))
        self.assertIs(result, receipt)

    def test_android_symlink_parent_and_foreign_sdk_owner_are_refused(self):
        runner_home, sdk = self.android()
        for kind in ("foreign owner", "SDK symlink", "parent symlink"):
            with self.subTest(kind=kind), contextlib.ExitStack() as stack:
                if kind == "foreign owner":
                    real_stat = Path.stat
                    def foreign(path, *args, **kwargs):
                        actual = real_stat(path, *args, **kwargs)
                        return SimpleNamespace(st_uid=actual.st_uid + 1, st_mode=actual.st_mode) if path == sdk else actual
                    stack.enter_context(patch.object(observer.Path, "stat", foreign))
                else:
                    selected = sdk if kind == "SDK symlink" else sdk.parent
                    target = selected.with_name(selected.name + "-moved")
                    selected.rename(target)
                    selected.symlink_to(target, target_is_directory=True)
                    stack.callback(lambda path=selected, saved=target: (path.unlink(), saved.rename(path)))
                with self.assertRaisesRegex(ValueError, "Android SDK ancestry or owner"):
                    observer.cli_reclaim_android(runner_home, observer.os.geteuid(), self.receipt(),
                                                lambda: SimpleNamespace(total=1000, free=100), lambda _: self.fail("unexpected delete"))

    def test_android_runner_home_owner_and_nonhosted_execution_are_refused(self):
        runner_home, sdk = self.android()
        with self.assertRaisesRegex(ValueError, "runner home ancestry or owner"):
            observer.cli_reclaim_android(runner_home, observer.os.geteuid() + 1, self.receipt(),
                                        lambda: SimpleNamespace(total=1000, free=100), lambda _: self.fail("unexpected delete"))
        with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"}), \
             patch.object(observer.sys, "platform", "darwin"), patch.object(observer.pwd, "getpwuid", return_value=SimpleNamespace(pw_name="runner")), \
             patch.object(observer.subprocess, "run") as process, self.assertRaisesRegex(ValueError, "disposable hosted Mac"):
            observer.cli_prepare_ci_disk()
        process.assert_not_called()

    def test_android_shortfall_keeps_the_measured_unavailable_receipt(self):
        runner_home, sdk = self.android()
        receipt = observer.cli_reclaim_android(runner_home, observer.os.geteuid(), self.receipt(),
                                               lambda: SimpleNamespace(total=1000, free=100), shutil.rmtree)
        self.assertEqual(receipt["status"], "unavailable")
        self.assertEqual(receipt["free_bytes_after"], 100)
        self.assertEqual(len(receipt["removed"]), 1)
        error = ValueError("hosted Mac capacity unavailable")
        error.capacity = receipt
        stderr = io.StringIO()
        with patch.object(observer.sys, "argv", ["observer", "prepare-ci-disk"]), \
             patch.object(observer, "cli_prepare_ci_disk", side_effect=error), contextlib.redirect_stderr(stderr):
            self.assertEqual(observer.main(), 2)
        self.assertEqual(json.loads(stderr.getvalue())["capacity"], receipt)


class HolderTransportTests(unittest.TestCase):
    def test_canonical_public_did_derives_carrier_node_bytes(self):
        self.assertEqual(observer.cli_holder_node_id(HOLDER_DID), HOLDER_NODE)
        # A second public RFC 8032 vector exercises the other compressed sign bit.
        node = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        self.assertEqual(observer.cli_holder_node_id(public_did(bytes.fromhex(node))), node)

    def test_canonical_did_refuses_aliases_wrong_codec_and_malformed_encoding(self):
        values = [None, {}, "did:key:holder", HOLDER_DID + "1", HOLDER_DID.replace("z6Mk", "z6Mm"),
                  HOLDER_DID[:-1] + "0", "did:key:z1" + HOLDER_DID[9:],
                  public_did(bytes.fromhex(HOLDER_NODE)[:-1]), public_did(bytes.fromhex(HOLDER_NODE) + b"\0")]
        for value in values:
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "canonical Ed25519"):
                observer.cli_holder_node_id(value)

    def test_public_bootstrap_shape_has_no_did_and_binds_owned_node(self):
        public = {"schema": "elastos.carrier.bootstrap/v1", "transport": "carrier", "role": "publisher",
                  "node_id": HOLDER_NODE, "ticket": public_ticket(), "generated_at": 1}
        observer.cli_holder_bootstrap(public, HOLDER_NODE)
        for key, value in [("schema", None), ("schema", "other"), ("transport", "other"), ("role", "runtime"),
                           ("node_id", None), ("node_id", 123), ("node_id", "f" * 64), ("node_id", HOLDER_NODE.upper()),
                           ("ticket", None), ("ticket", 123), ("ticket", ""), ("ticket", "invalid-ticket"),
                           ("ticket", "a"), ("ticket", "a" * 65537)]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                observer.cli_holder_bootstrap({**public, key: value}, HOLDER_NODE)
        for key in ("schema", "transport", "role", "node_id", "ticket"):
            missing = dict(public)
            del missing[key]
            with self.subTest(missing=key), self.assertRaises(ValueError):
                observer.cli_holder_bootstrap(missing, HOLDER_NODE)


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        self.config = {"old": {"version": "0.7.1-rc.1"},
                       "new": {"version": "0.7.1-rc.2+fixture", "binary_sha256": "new"}}
        self.before = {"binary_sha256": "old"}
        self.after = {"binary_sha256": "old", "host_exit": None}

    def evidence(self, host="", command=""):
        return observer.update_evidence(self.config, self.before, self.after, host, command)

    def test_attempt_requires_expected_version_line_or_exact_new_binary(self):
        for text in ["Installing capsule", "prefix Installing 0.7.1-rc.1 → 0.7.1-rc.2+fixture...",
                     "Installing 0.7.1-rc.1 → 0.7.1-rc.20+fixture...",
                     "Installing 0.7.1-rc.0 → 0.7.1-rc.2+fixture...",
                     "Installing 0x7x1-rcx1 → 0x7x1-rcx2fixture..."]:
            with self.subTest(text=text):
                self.assertFalse(self.evidence(command=text)["attempted"])
        exact = "  Installing 0.7.1-rc.1 → 0.7.1-rc.2+fixture...\n"
        self.assertTrue(self.evidence(command=exact)["attempted"])
        self.assertTrue(self.evidence(host=exact)["attempted"])
        for digest in [None, "unrelated", "old"]:
            self.after["binary_sha256"] = digest
            self.assertFalse(self.evidence()["attempted"])
        self.after["binary_sha256"] = "new"
        self.assertTrue(self.evidence()["attempted"])
        self.before["binary_sha256"] = "new"
        self.assertFalse(self.evidence()["attempted"])

    def test_cache_stage_requires_complete_updater_line(self):
        for line in ["  Capsule cache unchanged\n", "  Cleared 2 changed cached capsule(s): chat, app-one\n",
                     "  Updated 1 cached capsule(s): chat\n", "  Removed 1 cached capsule(s): chat\n"]:
            self.assertTrue(self.evidence(host=line)["cache_stage_observed"])
        for line in ["prefix Capsule cache unchanged", "Capsule cache unchanged later",
                     "Cleared 1 changed cached capsule", "Cleared 0 changed cached capsule(s): chat",
                     "Updated 0 cached capsule(s): chat", "Updated 1 cached capsule(s): ",
                     "Removed 0 cached capsule(s): chat", "Removed 1 cached capsule(s): "]:
            self.assertFalse(self.evidence(host=line)["cache_stage_observed"])

    def test_response_loss_requires_observed_supersession_exit(self):
        for text in ["Error: operator peer returned an empty response\n",
                     "Error: connection lost\n\nCaused by:\n    timed out\n"]:
            for exit_code in [None, 0, 1, -9]:
                self.after["host_exit"] = exit_code
                self.assertFalse(self.evidence(command=text)["operator_response_lost"])
            self.after["host_exit"] = 75
            self.assertTrue(self.evidence(command=text)["operator_response_lost"])
        self.assertFalse(self.evidence(command="Error: unrelated timeout")["operator_response_lost"])

    def test_semantic_match_keeps_raw_component_hash_failure(self):
        new = {"version": "new", "binary_sha256": "binary", "components_sha256": "signed",
               "catalogue_sha256": "catalogue"}
        after = {"installed_version": "new", "binary_version": "elastos new", "binary_sha256": "binary",
                 "components_sha256": "rewritten", "components_semantic_sha256": "same-json",
                 "catalogue": {".": "catalogue"}, "preserved": {}, "host_exit": None,
                 "healthy": True, "host_lock": "held"}
        checks = observer.compare({"role": "cli", "new": new,
                                   "before": {"installed_version": "old", "preserved": {}}, "after": after,
                                   "attempted": True, "apply_exit": 0, "new_components_semantic_sha256": "same-json"})
        self.assertEqual(checks["components_content"]["status"], "passed")
        self.assertEqual(checks["components_sha256"]["status"], "failed")


class TargetIdentityTests(unittest.TestCase):
    def run_observer(self, bootstrap_did, local_did="did:key:operator"):
        # Exercise run() ordering and admission using in-memory child/HTTP fakes.
        # Only ordinary temporary JSON/log files are created.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "result"
            config = {"root": str(root), "proof_kind": "harness-self-test", "source": {}, "approval": "test",
                      "old": {"version": "old", "binary_sha256": "old"},
                      "new": {"version": "new", "binary_sha256": "new"},
                      "ports": {"publisher": 12001, "cli": 12002, "operator": 12003}}
            for role in ("publisher", "controller", "cli", "operator"):
                (root / role).mkdir()
                observer.write(root / role / "sources.json", {
                    "default_source": "fixture", "sources": [{"name": "fixture", "publisher_dids": ["did:key:publisher"]}]})
            calls, processes = [], []

            class Process:
                def __init__(self, argv, **kwargs):
                    self.role, self.args = Path(argv[0]).parent.name, argv[1:]
                    calls.append((self.role, self.args))
                    self.pid = 10000 + len(processes)
                    self.returncode = None if self.args[0] == "gateway" else 0
                    processes.append(self)
                    stream = kwargs["stdout"]
                    if self.args[:2] == ["node", "info"]:
                        did = local_did if self.role == "operator" else "did:key:" + self.role
                        stream.write(json.dumps({"did": did}).encode())
                    elif self.args == ["--version"]:
                        stream.write(b"elastos new" if stream.name.endswith("-after.log") else b"elastos old")
                    stream.flush()

                def poll(self):
                    return self.returncode

                def wait(self, timeout=None):
                    self.returncode = 0
                    return 0

            def active(role):
                return any(p.role == role and p.args[0] == "gateway" and p.poll() is None for p in processes)

            def stop(pid, _signal):
                next(p for p in processes if p.pid == pid).returncode = 0

            def bootstrap(url, timeout):
                role = next(role for role, port in config["ports"].items() if f":{port}/" in url)
                did = bootstrap_did if role == "operator" else "did:key:" + role
                return io.BytesIO(json.dumps({"schema": "elastos.carrier.bootstrap/v1", "did": did, "ticket": "fixture"}).encode())

            def snapshot(_config, role, host, version):
                return {"binary_version": version, "binary_sha256": version.split()[-1], "host_exit": host.poll()}

            with contextlib.ExitStack() as stack:
                stack.enter_context(patch.multiple(observer,
                    inspect=lambda _: {"components": {"semantic_sha256": "fixture"}},
                    data=lambda _, role: root / role, home=lambda _, role: root / role,
                    binary=lambda _, role: root / role / "elastos", snapshot=snapshot,
                    compare=lambda _: {"mock": {"status": "passed"}},
                    health=lambda port: active(next(role for role, value in config["ports"].items() if value == port)),
                    lock_state=lambda path: "held" if active(path.parent.name) else "released"))
                stack.enter_context(patch.object(observer.subprocess, "Popen", Process))
                stack.enter_context(patch.object(observer.socket, "socket"))
                stack.enter_context(patch.object(observer.os, "killpg", stop))
                stack.enter_context(patch.object(observer.time, "sleep"))
                opener = stack.enter_context(patch.object(observer.urllib.request, "build_opener"))
                opener.return_value.open.side_effect = bootstrap
                stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
                observer.run(config, output)
            return calls, observer.read(output / "result.json")

    def test_local_identity_precedes_gateway_and_matching_target_is_admitted(self):
        calls, result = self.run_observer("did:key:operator")
        info = next(i for i, (role, args) in enumerate(calls) if role == "operator" and args[:2] == ["node", "info"])
        start = next(i for i, (role, args) in enumerate(calls) if role == "operator" and args[0] == "gateway")
        admit = next(i for i, (_, args) in enumerate(calls) if args[:3] == ["node", "peer", "add"])
        self.assertLess(info, start)
        self.assertLess(start, admit)
        self.assertTrue(any(role == "controller" and args[:2] == ["node", "update"] for role, args in calls))
        self.assertEqual(result["paths"]["operator"]["status"], "passed")

    def test_spoofed_bootstrap_stops_before_peer_admission_or_operator_apply(self):
        calls, result = self.run_observer("did:key:attacker")
        self.assertFalse(any(args[:3] == ["node", "peer", "add"] for _, args in calls))
        self.assertFalse(any(args[:2] == ["node", "update"] for _, args in calls))
        self.assertIn("identity differs", result["paths"]["operator"]["reason"])

    def test_missing_local_identity_stops_before_operator_gateway(self):
        calls, result = self.run_observer("did:key:operator", local_did="")
        self.assertFalse(any(role == "operator" and args[0] == "gateway" for role, args in calls))
        self.assertIn("identity unavailable", result["paths"]["operator"]["reason"])


class CliFixtureTests(unittest.TestCase):
    """Public byte fixtures and process fakes prove observer behavior only."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name).resolve()
        self.manifest = {"schema": "elastos.update-hop.fixture/v1", "mode": observer.CLI_MODE,
                         "reference": "github-actions:test/repo:123", "approval": "isolated observer self-test",
                         "proof_scope": "ci-rehearsal", "proof_kind": "harness-self-test", "source": {"commit": "a" * 40, "tree": "b" * 40},
                         "old": {"version": "0.7.1-rc.1", "source": {"commit": "c" * 40, "tree": "d" * 40}},
                         "new": {"version": "0.7.1-rc.2", "source": {"commit": "e" * 40, "tree": "f" * 40}},
                         "channel": "canary", "signer_did": "did:key:zfixture", "platform": "aarch64-darwin",
                         "files": {}, "publications": {}, "selectors": {
                             "m1-install": {"positive": "old", "refusals": list(observer.CLI_REFUSALS)},
                             "m2-discovery": {"positive": "new", "refusals": list(observer.CLI_REFUSALS)}}}
        def add(name, content, mode=0o600, cid=True):
            relative = "payload/" + name
            path = self.root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            raw = json.dumps(content, sort_keys=True).encode() if isinstance(content, dict) else content
            path.write_bytes(raw)
            binding = {"bytes": len(raw), "sha256": hashlib.sha256(raw).hexdigest(), "mode": mode}
            if cid:
                binding["cid"] = "b" + base64.b32encode(b"\x01\x55\x12\x20" + hashlib.sha256(raw).digest()).decode().lower().rstrip("=")
            self.manifest["files"][relative] = binding
            return relative
        self.add = add
        signer = self.manifest["signer_did"]
        self.manifest["installer"] = add("install.sh", b"frozen test bytes", cid=False)
        catalogue = add("catalogue.json", {"signer_did": "did:key:zcatalog", "signature": "00" * 64,
                                              "payload": {"schema": "elastos.model.catalog/v1"}})
        components = add("components.json", {"capsules": {"test": {"cid": "qualified"}}, "external": {},
                                                "model_catalog": {"head_cid": self.manifest["files"][catalogue]["cid"],
                                                                  "publisher_dids": ["did:key:zcatalog"]}})
        future_components = add(observer.CLI_INSTALLER_CASE + "/components.json", {
            "capsules": {"test": {"cid": "qualified"}},
            "external": {observer.CLI_FUTURE_COMPONENT: {"install_path": "tools/update-hop-future",
                                                         "platforms": {"aarch64-darwin": {"strategy": observer.CLI_FUTURE_KIND}}}},
            "model_catalog": {"head_cid": self.manifest["files"][catalogue]["cid"], "publisher_dids": ["did:key:zcatalog"]}})
        old_bin, new_bin, bad_bin = (add(name, value, 0o755) for name, value in
                                    (("old-bin", b"old"), ("new-bin", b"new"), ("bad-bin", b"bad")))
        for phase in observer.CLI_PHASES:
            phase_components = future_components if phase == observer.CLI_INSTALLER_CASE else components
            bin_path = old_bin if phase in ("old", "wrong-version") else bad_bin if phase == "tampered-binary" else new_bin
            def binding(relative):
                return {key: self.manifest["files"][relative][key] for key in ("cid", "sha256")} | {"size": self.manifest["files"][relative]["bytes"]}
            binary_binding = binding(bin_path)
            if phase == "tampered-binary":
                binary_binding["sha256"] = self.manifest["files"][new_bin]["sha256"]
            payload = {"schema": "elastos.release/v1", "channel": "canary",
                       "version": observer.cli_phase_version(self.manifest, phase),
                       "platforms": {"x86_64-darwin" if phase == "wrong-platform" else "aarch64-darwin": {"binary": binary_binding, "components": binding(phase_components)}}}
            release = add(phase + "/release.json", {"payload": payload, "signature": "00" * 64,
                                                   "signer_did": "did:key:zother" if phase == "wrong-signer-release" else signer})
            head = add(phase + "/head.json", {"payload": {"schema": "elastos.release.head/v1", "channel": "canary", "version": payload["version"],
                                                         "latest_release_cid": self.manifest["files"][release]["cid"], "release_sha256": self.manifest["files"][release]["sha256"]},
                                             "signature": "00" * 64, "signer_did": "did:key:zother" if phase == "wrong-signer-head" else signer})
            receipt = add(phase + "/receipt.json", {"last_head_cid": self.manifest["files"][head]["cid"], "last_release_cid": self.manifest["files"][release]["cid"]}, cid=False)
            self.manifest["publications"][phase] = {"head": head, "release": release, "receipt": receipt,
                                                     "binary": bin_path, "components": phase_components, "catalogue": catalogue}
        self.manifest["holder"] = {"files": {".local/bin/elastos": old_bin, observer.CLI_DATA + "/components.json": components,
                                               observer.CLI_DATA + "/bin/ipfs-provider": add("ipfs-provider", b"provider", 0o755),
                                               observer.CLI_DATA + "/bin/kubo": add("kubo", b"kubo", 0o755),
                                               observer.CLI_DATA + "/ipfs-repo/blocks/fixture": add("public-block", b"public block")}, "content": {}}
        for publication in self.manifest["publications"].values():
            for key in ("head", "release", "binary", "components", "catalogue"):
                relative = publication[key]
                self.manifest["holder"]["content"][self.manifest["files"][relative]["cid"]] = relative
        self.manifest["consumer"] = {"files": {"config/test.json": add("consumer-config.json", {"test": True}),
                                                 "state/value": add("consumer-state", b"preserve data"),
                                                 "capsules/test/entry.wasm": add("qualified-support", b"qualified support")}}
        self.manifest["build"] = add("build.json", {"schema": "elastos.update-hop.build/v1", "source": self.manifest["source"],
            "command": list(observer.CLI_BUILD_COMMAND), "status": "passed", "cleanup": {"passed": True},
            **{name: {"source": self.manifest[name]["source"], "version": self.manifest[name]["version"], "sha256": self.manifest["files"][relative]["sha256"],
                      "version_environment": self.manifest[name]["version"]} for name, relative in (("old", old_bin), ("new", new_bin))}})
        self.manifest["preserve"] = {"config": ["config"], "data": ["state"], "support": ["capsules"]}
        self.config = {"schema": self.manifest["schema"], "mode": observer.CLI_MODE, "root": str(self.root),
                       "immutable": {"reference": self.manifest["reference"], "manifest": "manifest.json"}}
        self.freeze()
        self.env = patch.dict(observer.os.environ, {"ELASTOS_CI_FIXTURE_MANIFEST_SHA256": self.config["immutable"]["sha256"],
                                                    "ELASTOS_CI_FIXTURE_REFERENCE": self.manifest["reference"], "ELASTOS_CI_REQUIRE_REAL_RUNTIME": "0", "ELASTOS_CI_FIXTURE_SCOPE": "ci-rehearsal"})
        self.env.start()
        self.addCleanup(self.env.stop)
        observer.os.environ.pop("ELASTOS_UPDATE_HOP_TARGET_VERSION", None)

    def freeze(self):
        observer.write(self.root / "manifest.json", self.manifest)
        self.config["immutable"]["sha256"] = observer.digest(self.root / "manifest.json")
        if hasattr(self, "env"):
            observer.os.environ["ELASTOS_CI_FIXTURE_MANIFEST_SHA256"] = self.config["immutable"]["sha256"]

    def copy_fixture(self):
        source = self.add("copy-readme", b"public Kubo block store readme", 0o600)
        destination = self.root / "copy-home"
        target = destination / "ipfs-repo/blocks/_README"
        target.parent.mkdir(parents=True)
        target.write_bytes(b"original Kubo readme")
        target.chmod(0o444)
        return source, destination, target

    def test_copy_atomically_replaces_owned_readonly_kubo_readme(self):
        source, destination, target = self.copy_fixture()
        original_inode = target.stat().st_ino
        observer.cli_copy(self.root, self.manifest, {"ipfs-repo/blocks/_README": source}, destination)
        self.assertEqual(target.read_bytes(), (self.root / source).read_bytes())
        self.assertEqual(target.stat().st_mode & 0o777, 0o600)
        self.assertNotEqual(target.stat().st_ino, original_inode)
        self.assertEqual(list(target.parent.glob(".elastos-fixture-copy-*")), [])

    def test_copy_source_and_copied_hash_failures_preserve_original_and_cleanup(self):
        source, destination, target = self.copy_fixture()
        original = target.stat()
        for corrupt_source in (True, False):
            with self.subTest(corrupt_source=corrupt_source):
                if corrupt_source:
                    (self.root / source).write_bytes(b"changed source")
                    operation = contextlib.nullcontext()
                else:
                    (self.root / source).write_bytes(b"public Kubo block store readme")
                    operation = patch.object(observer.shutil, "copyfileobj", side_effect=lambda _, output: output.write(b"wrong copy"))
                with operation, self.assertRaisesRegex(ValueError, "fixture changed before copy|copied fixture bytes differ"):
                    observer.cli_copy(self.root, self.manifest, {"ipfs-repo/blocks/_README": source}, destination)
                self.assertEqual(target.read_bytes(), b"original Kubo readme")
                self.assertEqual(target.stat().st_ino, original.st_ino)
                self.assertEqual(target.stat().st_mode, original.st_mode)
                self.assertEqual(list(target.parent.glob(".elastos-fixture-copy-*")), [])

    def test_copy_refuses_symlink_parent_and_nonregular_targets(self):
        source, destination, target = self.copy_fixture()
        target.unlink()
        for kind in ("symlink", "directory", "fifo", "parent-symlink"):
            with self.subTest(kind=kind):
                if kind == "symlink":
                    target.symlink_to(self.root / source)
                elif kind == "directory":
                    target.mkdir()
                elif kind == "fifo":
                    os.mkfifo(target)
                else:
                    target.parent.rmdir()
                    target.parent.symlink_to(self.root / "payload", target_is_directory=True)
                with self.assertRaisesRegex(ValueError, "symlink|escapes fixture root|owned regular file"):
                    observer.cli_copy(self.root, self.manifest, {"ipfs-repo/blocks/_README": source}, destination)
                if kind == "directory":
                    target.rmdir()
                elif kind == "parent-symlink":
                    target.parent.unlink()
                    target.parent.mkdir()
                else:
                    target.unlink()
                self.assertEqual((self.root / source).read_bytes(), b"public Kubo block store readme")
                self.assertEqual(list(destination.rglob(".elastos-fixture-copy-*")), [])

    def test_copy_refuses_foreign_owned_target_or_parent(self):
        source, destination, target = self.copy_fixture()
        lstat = Path.lstat
        for foreign in (target, target.parent):
            def ownership(path):
                info = lstat(path)
                if path == foreign:
                    return SimpleNamespace(st_uid=os.geteuid() + 1, st_mode=info.st_mode)
                return info
            with self.subTest(foreign=foreign.name), patch.object(Path, "lstat", ownership), self.assertRaisesRegex(ValueError, "owned"):
                observer.cli_copy(self.root, self.manifest, {"ipfs-repo/blocks/_README": source}, destination)
            self.assertEqual(target.read_bytes(), b"original Kubo readme")
            self.assertEqual(list(target.parent.glob(".elastos-fixture-copy-*")), [])

    def test_copy_error_cleans_temporary_and_preserves_original(self):
        source, destination, target = self.copy_fixture()
        with patch.object(observer.shutil, "copyfileobj", side_effect=OSError("copy interrupted")), self.assertRaisesRegex(OSError, "copy interrupted"):
            observer.cli_copy(self.root, self.manifest, {"ipfs-repo/blocks/_README": source}, destination)
        self.assertEqual(target.read_bytes(), b"original Kubo readme")
        self.assertEqual(target.stat().st_mode & 0o777, 0o444)
        self.assertEqual(list(target.parent.glob(".elastos-fixture-copy-*")), [])

    def test_copy_preserves_target_replaced_during_preparation(self):
        source, destination, target = self.copy_fixture()
        copy = shutil.copyfileobj
        def replace_target(input_stream, output):
            copy(input_stream, output)
            changed = target.with_name("changed")
            changed.write_bytes(b"new owner-written target")
            os.replace(changed, target)
        with patch.object(observer.shutil, "copyfileobj", side_effect=replace_target), self.assertRaisesRegex(ValueError, "target changed before replacement"):
            observer.cli_copy(self.root, self.manifest, {"ipfs-repo/blocks/_README": source}, destination)
        self.assertEqual(target.read_bytes(), b"new owner-written target")
        self.assertEqual(list(target.parent.glob(".elastos-fixture-copy-*")), [])

    def coordination_fixture(self):
        home = self.root / "coordination-home"
        directory = home / observer.CLI_DATA
        directory.mkdir(parents=True)
        binary = home / ".local/bin/elastos"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"old")
        for name in ("components.json", "model-catalog.json"):
            observer.write(directory / name, {})
        observer.write(directory / "sources.json", {"default_source": "default", "sources": [{}]})
        observer.cli_copy(self.root, self.manifest, self.manifest["consumer"]["files"], directory)
        lock = directory / "host-process.lock"
        observer.write(lock, {"pid": 12345, "role": "principal-root-upgrade", "addr": "offline"})
        lock.chmod(0o600)
        return home, lock

    def installed_metadata_fixture(self, home, name="old", consumed=True):
        directory = home / observer.CLI_DATA / ("installation" if consumed else observer.CLI_PUBLISHER)
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        directory.chmod(0o700)
        for key, filename in (("head", "release-head.json"), ("release", "release.json")):
            path = directory / filename
            path.write_bytes((self.root / self.manifest["publications"][name][key]).read_bytes())
            path.chmod(0o600)
        return directory

    def test_consumed_metadata_is_authoritative_snapshot_and_publisher_is_preserved_data(self):
        home, _ = self.coordination_fixture()
        publisher = self.installed_metadata_fixture(home, consumed=False)
        legacy = observer.cli_state(self.manifest, home)
        self.assertIsNone(legacy["installed_metadata"])
        self.assertEqual(observer.cli_legacy_installed_metadata(home), observer.cli_expected_installed_metadata(self.manifest, "old"))
        for path in publisher.iterdir():
            path.chmod(0o644)  # Frozen installer metadata uses its historical accepted mode.
        self.assertEqual(observer.cli_legacy_installed_metadata(home), observer.cli_expected_installed_metadata(self.manifest, "old"))
        legacy_release = publisher / "release.json"
        legacy_release.chmod(0o666)
        with self.assertRaisesRegex(ValueError, "legacy installed metadata ownership/mode/bound"):
            observer.cli_legacy_installed_metadata(home)
        legacy_release.chmod(0o644)
        installed = self.installed_metadata_fixture(home, "new")
        current = observer.cli_state(self.manifest, home)
        self.assertEqual(current["installed_metadata"], observer.cli_expected_installed_metadata(self.manifest, "new"))
        self.assertEqual(legacy["data"], current["data"])
        self.assertTrue(all(relative not in current["data"] for relative in observer.CLI_INSTALLED_METADATA))
        self.assertIn(observer.CLI_PUBLISHER + "/release.json", current["data"])
        (installed / "release.json").write_bytes(b"substituted consumed release")
        changed = observer.cli_state(self.manifest, home)
        self.assertNotEqual(current, changed)
        self.assertEqual(current["data"], changed["data"])
        (publisher / "release.json").write_bytes(b"changed publication")
        self.assertNotEqual(changed["data"], observer.cli_state(self.manifest, home)["data"])

    def test_consumed_metadata_refuses_partial_unsafe_or_unknown_inventory(self):
        for case in ("partial", "symlink file", "symlink directory", "file mode", "directory mode", "hard link", "unknown", "fifo"):
            with self.subTest(case=case):
                home = self.root / ("metadata-" + case.replace(" ", "-"))
                installed = self.installed_metadata_fixture(home)
                target = installed / "release.json"
                if case == "partial":
                    target.unlink()
                elif case == "symlink file":
                    target.unlink()
                    target.symlink_to(self.root / self.manifest["publications"]["old"]["release"])
                elif case == "symlink directory":
                    other = installed.with_name("foreign-installation")
                    installed.rename(other)
                    installed.symlink_to(other, target_is_directory=True)
                elif case == "file mode":
                    target.chmod(0o644)
                elif case == "directory mode":
                    installed.chmod(0o755)
                elif case == "hard link":
                    os.link(target, home / "foreign-link")
                elif case == "unknown":
                    (installed / "migration-scratch").write_bytes(b"unclassified authority")
                else:
                    target.unlink()
                    os.mkfifo(target, 0o600)
                with self.assertRaises((ValueError, OSError)):
                    observer.cli_installed_metadata(home)

    def test_migration_scratch_remains_in_ordinary_preservation_snapshot(self):
        home, _ = self.coordination_fixture()
        before = observer.cli_state(self.manifest, home)
        stage = home / observer.CLI_DATA / ".elastos.installation-migrate"
        stage.mkdir(mode=0o700)
        (stage / "release.json").write_bytes(b"incomplete migration")
        after = observer.cli_state(self.manifest, home)
        self.assertNotEqual(before["data"], after["data"])
        self.assertIn(".elastos.installation-migrate/release.json", after["data"])

    def test_consumed_metadata_refuses_foreign_file_owner_and_oversize(self):
        home = self.root / "metadata-owner"
        installed = self.installed_metadata_fixture(home)
        fstat = observer.os.fstat
        def foreign_file(descriptor):
            info = fstat(descriptor)
            return SimpleNamespace(st_mode=info.st_mode, st_uid=os.geteuid() + 1,
                                   st_nlink=info.st_nlink, st_size=info.st_size)
        with patch.object(observer.os, "fstat", side_effect=foreign_file), self.assertRaisesRegex(ValueError, "file ownership"):
            observer.cli_installed_metadata(home)
        (installed / "release.json").write_bytes(b"x" * (256 * 1024 + 1))
        with self.assertRaisesRegex(ValueError, "file ownership/mode/bound"):
            observer.cli_installed_metadata(home)

    def test_coordination_pid_change_is_separate_from_user_data_and_other_locks(self):
        home, lock = self.coordination_fixture()
        other = lock.with_name("user.lock")
        other.write_bytes(b"user data")
        before = observer.cli_state(self.manifest, home)
        observer.write(lock, {"pid": 54321, "role": "principal-root-upgrade", "addr": "offline"})
        after = observer.cli_state(self.manifest, home)
        self.assertNotEqual(before["coordination"], after["coordination"])
        self.assertEqual(before["data"], after["data"])
        self.assertEqual(after["coordination"]["status"], "released")
        self.assertNotIn("host-process.lock", after["data"])
        self.assertIn("user.lock", after["data"])
        other.write_bytes(b"changed user data")
        self.assertNotEqual(after["data"], observer.cli_state(self.manifest, home)["data"])

    def test_coordination_file_follows_the_umask_but_is_never_writable_by_others(self):
        # The Runtime creates host-process.lock with the person's umask (0644 under
        # Ubuntu's 002 after its 022 clamp) inside the 0700 data directory.
        home, lock = self.coordination_fixture()
        for mode in (0o600, 0o644):
            lock.chmod(mode)
            self.assertEqual(observer.cli_coordination(home)["status"], "released")
        for mode in (0o664, 0o646, 0o4600):
            lock.chmod(mode)
            with self.subTest(mode=oct(mode)), self.assertRaisesRegex(ValueError, "coordination file mode differs"):
                observer.cli_coordination(home)

    def test_coordination_refuses_held_flock(self):
        home, lock = self.coordination_fixture()
        with lock.open("rb") as owner:
            observer.fcntl.flock(owner, observer.fcntl.LOCK_EX | observer.fcntl.LOCK_NB)
            with self.assertRaisesRegex(ValueError, "lock is held"):
                observer.cli_state(self.manifest, home)
        self.assertEqual(observer.cli_coordination(home)["status"], "released")

    def test_the_variable_names_another_start_and_the_update_job_never_sets_it(self):
        stable = Path(observer.__file__).with_name("update-hop-stable-release.json")
        self.assertEqual(observer.cli_previous_pin(stable)["version"], "2.0.2")
        with patch.dict(os.environ, {observer.CLI_PIN_ENV: str(stable)}):
            self.assertEqual(observer.cli_previous_pin(), observer.cli_previous_pin(stable))
            # A path that somebody names goes first.
            self.assertNotEqual(observer.cli_previous_pin(observer.CLI_PREVIOUS_PIN)["version"], "2.0.2")
        for workflow in (Path(observer.__file__).resolve().parents[1] / ".github/workflows").glob("*.yml"):
            for variable in (observer.CLI_PIN_ENV, observer.CLI_BROKEN_ONCE_ENV):
                self.assertNotIn(variable, workflow.read_text(), workflow.name)

    def test_the_start_from_source_is_the_source_that_the_published_release_signs(self):
        """Two commits called themselves 2.1.0-rc.4. The lab built the earlier one, which made another wallet at sign-up, so
        its path was green where the published release stopped."""
        signed = Path(observer.__file__).resolve().parents[1] / (
            "elastos/crates/elastos-server/tests/fixtures/release-" + observer.CLI_SOURCE_RELEASE["version"] + ".json.gz")
        raw = gzip.decompress(signed.read_bytes())
        release = json.loads(raw)
        self.assertEqual({"version": release["payload"]["version"], "signer": release["signer_did"], "source": release["payload"]["source"]},
                         observer.CLI_SOURCE_RELEASE)
        # The file is the published one, as long as GitHub's own update job starts from that version too.
        pin = observer.cli_previous_pin(observer.CLI_PREVIOUS_PIN)
        if pin["version"] == observer.CLI_SOURCE_RELEASE["version"]:
            self.assertEqual((hashlib.sha256(raw).hexdigest(), release["signer_did"]), (pin["release_sha256"], pin["signer_did"]))

    def test_a_release_from_source_is_built_once_and_counts_only_with_its_hash(self):
        cache, work, built = self.root / "cache", self.root / "work", []

        def build(folder, output, _kubo):
            self.assertFalse(folder.exists())
            built.append(folder)
            output.mkdir()
            (output / "pin.json").write_text(str(len(built)))
        work.mkdir()  # a build that was stopped left it
        with patch.object(observer, "cli_build_source_release", build):
            def kept():
                told = observer.cli_keep_source_release(cache, work, self.root / "kubo")
                file = Path(told["folder"]) / "release.tar"
                self.assertEqual((told["sha256"], file.parent.name), (observer.digest(file), observer.CLI_SOURCE_RELEASE["source"]["commit"] + "-with-old-helper"))
                self.assertEqual(sorted(path.name for path in file.parent.iterdir()), ["release.sha256", "release.tar"])
                self.assertTrue(os.access(file, os.X_OK))
                with tarfile.open(file) as archive:
                    return archive.extractfile("./pin.json").read(), file
            self.assertEqual(kept()[0], b"1")
            said, file = kept()
            self.assertEqual((said, len(built)), (b"1", 1))
            file.write_bytes(file.read_bytes() + b"x")
            self.assertEqual(kept()[0], b"2")

        def fail(folder, *_):
            folder.mkdir()
            raise ValueError("no crates here")
        file.unlink()
        with patch.object(observer, "cli_build_source_release", fail), self.assertRaisesRegex(ValueError, "no crates here"):
            observer.cli_keep_source_release(cache, work, self.root / "kubo")
        self.assertFalse(work.exists())
        self.assertEqual([path.name for path in file.parent.iterdir()], ["release.sha256"])
        # The real one starts with nothing that is there already.
        with self.assertRaisesRegex(ValueError, "fresh work and output folders"):
            observer.cli_build_source_release(self.root, self.root / "new", self.root / "kubo")
        # Without node it does not begin to compile.
        with patch.object(observer.shutil, "which", return_value=None), self.assertRaisesRegex(ValueError, "node is required"):
            observer.cli_build_source_release(self.root / "work-2", self.root / "new", self.root / "kubo")
        self.assertFalse((self.root / "work-2").exists())

    def test_the_runtime_of_a_home_is_where_its_installer_put_it(self):
        home = self.root / "placed"
        command, kept = home / ".local/bin/elastos", home / observer.CLI_DATA / "bin/elastos"
        command.parent.mkdir(parents=True)
        kept.parent.mkdir(parents=True)
        kept.write_text("runtime")
        command.write_text("runtime")
        self.assertEqual(observer.cli_runtime(home), command)
        command.unlink()
        command.symlink_to(kept)
        self.assertEqual(observer.cli_runtime(home), kept)
        command.unlink()
        command.symlink_to(self.root / "elsewhere")
        self.assertEqual(observer.cli_runtime(home), command)
        # Both releases of a buyer's journey serve what a seller needs.
        self.assertEqual(observer.cli_beside("old"), {})
        self.assertEqual(observer.cli_beside("new"), {})
        with patch.object(observer, "CLI_CONTENT", str(self.root)):
            self.assertEqual(observer.cli_beside(None), {})
            for side in ("old", "new"):
                self.assertEqual(observer.cli_beside(side)[observer.CLI_MEDIA_TOOLS], "media-tools")
                self.assertIn("custody-provider", observer.cli_beside(side))
        roots = (kept.parent,)
        original = observer.cli_rollback_release_snapshot(home, roots)
        keeper = str(kept.with_name(".elastos.first-update").relative_to(home))
        (home / keeper).write_text("new")
        observer.cli_confirm_rollback(home, roots, original, keeper, observer.digest(home / keeper))
        with self.assertRaisesRegex(ValueError, "another program waits"):
            observer.cli_confirm_rollback(home, roots, original, keeper, "0" * 64)
        with self.assertRaisesRegex(ValueError, "release or support checksums"):
            observer.cli_confirm_rollback(home, roots, original)
        with self.assertRaisesRegex(ValueError, "local rehearsal"):
            observer.cli_run({}, self.root / "results", own=lambda steps: steps)

    def test_a_look_for_the_holder_while_content_is_read_is_no_fallback_of_an_update(self):
        server = observer.CliBootstrap(self.root, {})

        def ask(path):
            connection = http.client.HTTPConnection(server.url.removeprefix("http://"), timeout=5)
            connection.request("GET", path)
            self.assertEqual(connection.getresponse().status, 503)
            connection.close()
            return server.content_lookups, server.fallback_requests
        try:
            self.assertEqual(ask(observer.CLI_CONTENT_LOOKUP), (0, 1))
            with server.content():
                self.assertEqual(ask(observer.CLI_CONTENT_LOOKUP), (1, 1))
                self.assertEqual(ask("/release.json"), (1, 2))
            self.assertEqual(ask(observer.CLI_CONTENT_LOOKUP), (1, 3))
        finally:
            server.close()

    def test_coordination_refuses_malformed_metadata_and_unsafe_mode(self):
        home, lock = self.coordination_fixture()
        valid = {"pid": 12345, "role": "principal-root-upgrade", "addr": "offline"}
        observer.write(lock, {**valid, "process_birth": "12345:987654"})
        self.assertEqual(observer.cli_coordination(home)["status"], "released")
        malformed = [{**valid, "pid": value} for value in (True, 0, -1, "12345", 0x100000000)]
        malformed += [{**valid, "process_birth": value} for value in ("", None, 123, True)]
        malformed += [{**valid, "role": "gateway"}, {**valid, "addr": "127.0.0.1:1"}, {**valid, "extra": True}, {"pid": 12345}]
        for metadata in malformed:
            with self.subTest(metadata=metadata), self.assertRaisesRegex(ValueError, "metadata differs"):
                observer.write(lock, metadata)
                observer.cli_state(self.manifest, home)
        lock.write_text('{"pid":1,"pid":2,"role":"principal-root-upgrade","addr":"offline"}')
        with self.assertRaisesRegex(ValueError, "repeats a field"):
            observer.cli_state(self.manifest, home)
        observer.write(lock, valid)
        lock.chmod(0o664)
        with self.assertRaisesRegex(ValueError, "file mode differs"):
            observer.cli_state(self.manifest, home)

    def test_coordination_refuses_symlink_and_foreign_owned_file(self):
        home, lock = self.coordination_fixture()
        original = lock.with_name("original")
        lock.rename(original)
        lock.symlink_to(original)
        with self.assertRaisesRegex(ValueError, "symlink"):
            observer.cli_state(self.manifest, home)
        lock.unlink()
        original.rename(lock)
        lstat = Path.lstat
        def foreign_owner(path):
            info = lstat(path)
            return SimpleNamespace(st_uid=os.geteuid() + 1, st_mode=info.st_mode) if path == lock else info
        with patch.object(Path, "lstat", foreign_owner), self.assertRaisesRegex(ValueError, "owned regular file"):
            observer.cli_state(self.manifest, home)

    def admit(self, local_rehearsal=None):
        with patch.object(observer, "cli_installer_metadata", return_value=[self.manifest["signer_did"], ""]), patch.object(observer, "cli_signature") as signatures:
            admitted = observer.cli_admit(self.config, local_rehearsal)
            self.assertEqual(signatures.call_count, 3 * len(self.manifest["publications"]))
            return admitted

    def local_fixture(self):
        reference = "local-rehearsal:" + self.manifest["source"]["commit"] + ":UP-03-test"
        self.manifest.update(proof_scope="local-rehearsal", reference=reference)
        self.config["immutable"]["reference"] = reference
        build = observer.cli_json(self.root / self.manifest["build"])
        build.update(proof_scope="local-rehearsal", reference=reference)
        for name in ("old", "new"):
            self.manifest[name]["source"] = dict(self.manifest["source"])
            build[name]["source"] = dict(self.manifest["source"])
        self.manifest["build"] = self.add("local-build.json", build, cid=False)
        self.freeze()
        return reference

    @contextlib.contextmanager
    def local_environment(self):
        source = dict(self.manifest["source"])
        def git(argv, **kwargs):
            if argv[1] == "status":
                return ""
            return source["commit" if argv[-1] == "HEAD" else "tree"] + "\n"
        with patch.dict(observer.os.environ, {"CI": "", "GITHUB_ACTIONS": "", "ELASTOS_CI_FIXTURE_REFERENCE": "", "ELASTOS_CI_FIXTURE_SCOPE": ""}), \
             patch.object(observer.sys, "platform", "darwin"), patch.object(observer.platform, "machine", return_value="arm64"), \
             patch.object(observer.subprocess, "check_output", side_effect=git):
            yield

    def test_local_scope_requires_its_explicit_selector_and_preserves_all_refusals(self):
        reference = self.local_fixture()
        with self.local_environment():
            with self.assertRaisesRegex(ValueError, "proof scope differs"):
                self.admit()
            self.assertEqual(self.admit(reference)["proof_scope"], "local-rehearsal")
            with patch.object(observer, "cli_installer_metadata", return_value=[self.manifest["signer_did"], ""]), patch.object(observer, "cli_signature"):
                receipt = observer.cli_inspect(self.config, reference)
            self.assertEqual(receipt["reference"], reference)
            self.assertEqual(receipt["retrieval_reference"], "")
            for selector in receipt["selectors"].values():
                self.assertEqual(selector["refusals"], list(observer.CLI_REFUSALS))
            with self.assertRaisesRegex(ValueError, "scope or reference differs"):
                self.admit(reference.replace("UP-03-test", "other-test"))

    def test_local_selector_refuses_hosted_authority_dirty_source_and_candidate_substitution(self):
        reference = self.local_fixture()
        for variable, value, expected in (
            ("CI", "true", "hosted CI authority"),
            ("GITHUB_ACTIONS", "true", "hosted CI authority"),
            ("ELASTOS_CI_FIXTURE_REFERENCE", "github-actions:test/repo:123", "artifact retrieval"),
            ("ELASTOS_CI_FIXTURE_SCOPE", "production-positive", "proof scope differs"),
            ("ELASTOS_CI_FIXTURE_SCOPE", "ci-rehearsal", "proof scope differs"),
        ):
            with self.subTest(variable=variable, value=value), self.local_environment(), patch.dict(observer.os.environ, {variable: value}), \
                 self.assertRaisesRegex(ValueError, expected):
                observer.cli_local_rehearsal(reference)
        with self.local_environment():
            with patch.object(observer.subprocess, "check_output", return_value=" M scripts/update-hop-compare.py\n"), \
                 self.assertRaisesRegex(ValueError, "clean admitted source"):
                observer.cli_local_rehearsal(reference)
            with self.assertRaisesRegex(ValueError, "source commit differs"):
                observer.cli_local_rehearsal(reference.replace("a" * 40, "c" * 40))
            with patch.object(observer.sys, "platform", "linux"):
                self.assertEqual(observer.cli_local_rehearsal(reference), self.manifest["source"])
            with patch.object(observer.sys, "platform", "win32"), self.assertRaisesRegex(ValueError, "native Mac or Linux"):
                observer.cli_local_rehearsal(reference)
            with self.assertRaisesRegex(ValueError, "exact source commit"):
                observer.cli_local_rehearsal("local-rehearsal:short:fixture")

    def test_local_fixture_refuses_scope_source_and_build_receipt_substitution(self):
        reference = self.local_fixture()
        with self.local_environment():
            for scope in ("production-positive", "ci-rehearsal"):
                self.manifest["proof_scope"] = scope
                self.freeze()
                with self.assertRaisesRegex(ValueError, "scope or reference differs"):
                    self.admit(reference)
            self.manifest["proof_scope"] = "local-rehearsal"
            self.manifest["source"]["tree"] = "c" * 40
            self.freeze()
            with self.assertRaisesRegex(ValueError, "source tree differs"):
                self.admit(reference)
            self.manifest["source"]["tree"] = "b" * 40
            self.manifest["old"]["source"]["commit"] = "c" * 40
            self.freeze()
            with self.assertRaisesRegex(ValueError, "compiled Runtime source differs"):
                self.admit(reference)
            self.manifest["old"]["source"] = dict(self.manifest["source"])
            original = observer.cli_json(self.root / self.manifest["build"])
            for field, value, expected in (
                ("proof_scope", "ci-rehearsal", "hop proof scope"),
                ("reference", reference + "-other", "local hop reference"),
            ):
                build = {**original, field: value}
                self.manifest["build"] = self.add("substituted-build-" + field + ".json", build, cid=False)
                self.freeze()
                with self.assertRaisesRegex(ValueError, expected):
                    self.admit(reference)

    def test_local_manifest_reference_cannot_be_relabelled_as_ci_proof(self):
        self.local_fixture()
        self.manifest["proof_scope"] = "ci-rehearsal"
        self.freeze()
        with patch.dict(observer.os.environ, {"ELASTOS_CI_FIXTURE_SCOPE": "ci-rehearsal"}), \
             self.assertRaisesRegex(ValueError, "local fixture requires its explicit selector"):
            self.admit()
        self.positive()
        self.manifest["reference"] = self.config["immutable"]["reference"] = "fixture:relabelled"
        self.freeze()
        with self.assertRaisesRegex(ValueError, "local build requires its explicit selector"):
            self.admit()

    def test_local_option_refuses_capacity_compare_and_non_cli_fixtures(self):
        reference = "local-rehearsal:" + "a" * 40 + ":UP-03-test"
        for operation, fixture in (("prepare-ci-disk", {}), ("compare", {}), ("inspect", {"mode": "comparison"}), ("run", {"mode": "comparison"})):
            argv = ["observer", operation, str(self.root / "fixture.json"), "--local-rehearsal", reference]
            with self.subTest(operation=operation), patch.object(observer.sys, "argv", argv), \
                 patch.object(observer, "read", return_value=fixture), patch.object(observer.os, "umask"), patch.object(observer.signal, "signal"), \
                 contextlib.redirect_stderr(io.StringIO()) as stderr:
                self.assertEqual(observer.main(), 2)
            self.assertIn("local rehearsal applies only", stderr.getvalue())

    def positive(self):
        self.manifest["proof_scope"] = "production-positive"
        self.manifest["publications"] = {name: self.manifest["publications"][name] for name in ("old", "new")}
        for selector in self.manifest["selectors"].values():
            selector["refusals"] = []
        observer.os.environ["ELASTOS_CI_FIXTURE_SCOPE"] = "production-positive"
        self.freeze()

    def test_real_positive_scope_admits_without_negative_signing_inputs(self):
        self.positive()
        self.assertEqual(self.admit()["proof_scope"], "production-positive")
        code, calls, result = self.fake_run()
        self.assertEqual(code, 0, result)
        self.assertEqual(result["proof_scope"], "production-positive")
        self.assertEqual([argv[1:] for argv, _ in calls if argv[1] == "update"],
                         [["update", "--check"], ["update"], ["update"], ["update"]])
        self.assertEqual(set(result["paths"]["m2-discovery"]["checks"]), {"check", "apply", "repeat", "repeat-noop"})

    def test_disposable_package_cannot_enter_real_positive_admission(self):
        observer.os.environ["ELASTOS_CI_FIXTURE_SCOPE"] = "production-positive"
        with self.assertRaisesRegex(ValueError, "proof scope differs"):
            self.admit()

    def test_disposable_hop_requires_two_binary_hashes_and_compiled_version_receipt(self):
        pub = self.manifest["publications"]["new"]
        original = pub["binary"]
        pub["binary"] = self.manifest["publications"]["old"]["binary"]
        self.freeze()
        with self.assertRaisesRegex(ValueError, "artifact CID/size|artifact hash|different old/new"):
            self.admit()
        pub["binary"] = original
        build_path = self.root / self.manifest["build"]
        build = observer.cli_json(build_path)
        build["new"]["version_environment"] = self.manifest["old"]["version"]
        relative = self.add("wrong-build.json", build)
        self.manifest["build"] = relative
        self.freeze()
        with self.assertRaisesRegex(ValueError, "compiled version input"):
            self.admit()

    def test_admission_requires_complete_public_package_and_independent_pin(self):
        self.assertEqual(self.admit()["proof_kind"], "harness-self-test")
        observer.os.environ["ELASTOS_CI_FIXTURE_MANIFEST_SHA256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "independently pinned"):
            observer.cli_admit(self.config)

    def test_payload_parity_extra_files_and_symlinks_are_refused(self):
        path = self.root / self.manifest["installer"]
        original = path.read_bytes()
        path.write_bytes(b"altered")
        with self.assertRaisesRegex(ValueError, "size differs|hash differs"):
            self.admit()
        path.write_bytes(original)
        extra = self.root / "payload/extra"
        extra.write_text("unlisted")
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.admit()
        extra.unlink()
        path.unlink()
        path.symlink_to(self.root / "payload/kubo")
        with self.assertRaisesRegex(ValueError, "symlink"):
            self.admit()

    def test_outer_retrieval_cannot_repin_inner_snapshot_or_mock_proof(self):
        observer.os.environ["ELASTOS_CI_FIXTURE_REFERENCE"] = "github-actions:test/repo:456"
        self.admit()
        self.config["immutable"]["reference"] = "fixture:substituted"
        with self.assertRaisesRegex(ValueError, "manifest identity"):
            self.admit()
        self.config["immutable"]["reference"] = self.manifest["reference"]
        observer.os.environ["ELASTOS_CI_REQUIRE_REAL_RUNTIME"] = "1"
        with self.assertRaisesRegex(ValueError, "requires real-runtime"):
            self.admit()

    def test_actual_signature_helper_and_native_binary_admission_refuse_stubs(self):
        with self.assertRaisesRegex(ValueError, "signature invalid"):
            observer.cli_signature(Path(__file__).with_name("install.sh"),
                                   self.root / self.manifest["publications"]["old"]["head"],
                                   "elastos.release.head.v1", self.manifest["signer_did"], observer.cli_environment(self.root))
        with self.assertRaisesRegex(ValueError, "Mach-O"):
            observer.cli_native_executable(self.root / self.manifest["publications"]["old"]["binary"], "aarch64-darwin")
        native = self.root / "header-only"
        native.write_bytes(b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16)
        observer.cli_native_executable(native, "aarch64-darwin")
        with self.assertRaisesRegex(ValueError, "architecture"):
            observer.cli_native_executable(native, "x86_64-darwin")
        with self.assertRaisesRegex(ValueError, "ELF"):
            observer.cli_native_executable(native, "x86_64-linux")
        elf = self.root / "elf-header-only"
        elf.write_bytes(b"\x7fELF\x02\x01" + b"\0" * 10 + (3).to_bytes(2, "little") + (0x3e).to_bytes(2, "little") + b"\0" * 44)
        observer.cli_native_executable(elf, "x86_64-linux")
        for platform_name, error in (("aarch64-linux", "ELF"), ("x86_64-darwin", "Mach-O")):
            with self.subTest(platform=platform_name), self.assertRaisesRegex(ValueError, error):
                observer.cli_native_executable(elf, platform_name)

    def test_stamped_real_installer_defaults_are_read_without_execution(self):
        actual = Path(__file__).with_name("install.sh").read_text()
        installer = self.root / "stamped-install.sh"
        stamped = actual.replace("__MAINTAINER_DID__", self.manifest["signer_did"]).replace("__HEAD_CID__", "")
        installer.write_text(stamped)
        self.assertEqual(observer.cli_installer_metadata(installer, observer.cli_environment(self.root)),
                         [self.manifest["signer_did"], ""])
        installer.write_text(stamped.replace('HEAD_CID="${ELASTOS_HEAD_CID:-}"',
                                            'HEAD_CID="${ELASTOS_HEAD_CID:-pinned-head}"'))
        self.assertEqual(observer.cli_installer_metadata(installer, {})[1], "pinned-head")
        with self.assertRaisesRegex(ValueError, "trust override"):
            observer.cli_installer_metadata(installer, {"ELASTOS_HEAD_CID": ""})
        installer.write_text(stamped + '\nMAINTAINER_DID="${ELASTOS_MAINTAINER_DID:-substituted}"\n')
        with self.assertRaisesRegex(ValueError, "literal trust default"):
            observer.cli_installer_metadata(installer, {})

    def test_descendant_match_ignores_groups_and_unrelated_processes(self):
        rows = [{"pid": 10, "parent": 1, "group": 10},
                {"pid": 11, "parent": 10, "group": 11},
                {"pid": 12, "parent": 11, "group": 12},
                {"pid": 13, "parent": 1, "group": 10}]
        self.assertEqual(observer.cli_descendant_pids(list(reversed(rows)), {10}), {11, 12})
        self.assertEqual(observer.cli_descendant_pids(rows, set()), set())

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_cleanup_keeps_provider_group_owned_after_host_exits(self):
        class Host:
            pid, returncode = 34000, 0
            live = True
            def poll(self):
                return None if self.live else 0
            def wait(self, timeout=None):
                return 0
        host = Host()
        manager = observer.CliProcesses(self.root)
        manager.processes = [host]
        manager.providers[host.pid] = f"fixture:{host.pid}"
        executable = self.root / "payload/kubo"
        manager.roots[str(executable)] = {observer.digest(executable)}
        rows = [{"pid": 34001, "parent": host.pid, "group": 34001, "command": "/proc/self/fd/9"},
                {"pid": 34002, "parent": 34001, "group": 34001, "command": "helper"},
                {"pid": 35001, "parent": 1, "group": 35001, "command": "/proc/self/fd/9"}]
        def killpg(group, sig):
            if group == host.pid:
                host.live = False
                rows[0]["parent"] = 1
            if group == 34001 and sig == observer.signal.SIGKILL:
                rows[:] = [row for row in rows if row["group"] != group]
        with patch.object(observer, "cli_census", side_effect=lambda: [dict(row) for row in rows]), \
             patch.object(observer.os, "readlink", return_value=str(executable)) as readlink, \
             patch.object(observer.os, "killpg", side_effect=killpg) as groups, \
             patch.object(observer.os, "kill") as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        self.assertEqual(cleanup["errors"], [])
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertIn(unittest.mock.call(34001, observer.signal.SIGKILL), groups.call_args_list)
        self.assertEqual({call.args[0] for call in pids.call_args_list}, {34001, 34002})
        self.assertTrue(all("35001" not in str(call) for call in readlink.call_args_list))
        self.assertTrue(all(call.args[0] != 35001 for call in groups.call_args_list))

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_cleanup_ends_provider_group_after_host_dies_on_sigkill(self):
        class Host:
            pid, returncode = 36000, 0
            live = True
            def poll(self):
                return None if self.live else 0
            def wait(self, timeout=None):
                return 0
        host = Host()
        manager = observer.CliProcesses(self.root)
        manager.processes = [host]
        manager.providers[host.pid] = f"fixture:{host.pid}"
        executable = self.root / "payload/kubo"
        manager.roots[str(executable)] = {observer.digest(executable)}
        rows = [{"pid": 36001, "parent": host.pid, "group": 36001, "command": "/proc/self/fd/9"},
                {"pid": 36002, "parent": 36001, "group": 36001, "command": "helper"}]
        def killpg(group, sig):
            if group == host.pid and sig == observer.signal.SIGKILL:
                host.live = False
                rows[0]["parent"] = 1
            if group == 36001 and sig == observer.signal.SIGKILL:
                rows[:] = [row for row in rows if row["group"] != group]
        def kill(pid, sig):
            if sig == observer.signal.SIGKILL:
                rows[:] = [row for row in rows if row["pid"] != pid]
        with patch.object(observer, "cli_census", side_effect=lambda: [dict(row) for row in rows]), \
             patch.object(observer.os, "readlink", return_value=str(executable)), \
             patch.object(observer.os, "killpg", side_effect=killpg) as groups, \
             patch.object(observer.os, "kill", side_effect=kill) as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        self.assertEqual(cleanup["errors"], [])
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertIn(unittest.mock.call(36001, observer.signal.SIGKILL), groups.call_args_list)
        self.assertIn(unittest.mock.call(36001, observer.signal.SIGKILL), pids.call_args_list)

    def test_cleanup_ends_provider_group_registered_while_host_was_alive(self):
        class Host:
            pid, returncode = 30000, 0
            live = True
            def poll(self):
                return None if self.live else 0
            def wait(self, timeout=None):
                return 0
        host = Host()
        manager = observer.CliProcesses(self.root)
        manager.processes = [host]
        manager.providers[host.pid] = f"fixture:{host.pid}"
        executable = self.root / "payload/kubo"
        manager.roots[str(executable)] = {observer.digest(executable)}
        manager.providers[host.pid] = "macos:10:0"
        identities = {30000: {"pid": 30000, "parent": 0, "group": 30000, "start": "macos:10:0"},
                      31000: {"pid": 31000, "parent": 30000, "group": 31000, "start": "macos:11:0"},
                      31001: {"pid": 31001, "parent": 31000, "group": 31000, "start": "macos:12:0"}}
        rows = [{"pid": 31000, "parent": host.pid, "group": 31000, "command": "/proc/self/fd/9"},
                {"pid": 31001, "parent": 31000, "group": 31000, "command": "helper"}]
        def identity(pid):
            return None if not host.live and pid == host.pid else identities.get(pid)
        def killpg(group, sig):
            if group == 31000 and sig == observer.signal.SIGKILL:
                rows[:] = [row for row in rows if row["group"] != group]
        def kill(pid, sig):
            if sig == observer.signal.SIGKILL:
                rows[:] = [row for row in rows if row["pid"] != pid]
        with patch.object(observer, "cli_census", side_effect=lambda: [dict(row) for row in rows]), \
             patch.object(observer, "cli_process_identity", side_effect=identity), \
             patch.object(observer.os, "readlink", return_value=str(executable)), \
             patch.object(observer.os, "killpg", side_effect=killpg) as groups, \
             patch.object(observer.os, "kill", side_effect=kill) as pids, patch.object(observer.time, "sleep"):
            manager.observe_providers(host.pid)
            host.live = False
            rows[0]["parent"] = 1
            cleanup = manager.cleanup()
        self.assertEqual(cleanup["errors"], [])
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertIn(unittest.mock.call(31000, observer.signal.SIGKILL), groups.call_args_list)
        self.assertIn(unittest.mock.call(31000, observer.signal.SIGKILL), pids.call_args_list)

    def test_cleanup_refuses_reused_pid_at_each_signal_boundary(self):
        # Same pid, command and group throughout; only the kernel birth changes.
        for boundary in ("initial", "between-passes", "before-group", "before-pid"):
            with self.subTest(boundary=boundary):
                manager = observer.CliProcesses(self.root)
                manager.providers[31000] = "original"
                row = {"pid": 31000, "parent": 1, "group": 31000, "command": "helper"}
                start, calls = ["reused" if boundary == "initial" else "original"], []
                reads = [0]
                def identity(pid):
                    reads[0] += 1
                    # First census admission uses one identity read. The signal
                    # helper must check again for both killpg and kill.
                    if boundary == "before-group" and reads[0] >= 2:
                        start[0] = "reused"
                    return {**row, "start": start[0]}
                def killpg(pid, sig):
                    calls.append(("group", sig, start[0]))
                    if boundary == "before-pid":
                        start[0] = "reused"
                def kill(pid, sig):
                    calls.append(("pid", sig, start[0]))
                def sleep(_):
                    if boundary == "between-passes":
                        start[0] = "reused"
                with patch.object(observer, "cli_census", return_value=[row]), \
                     patch.object(observer, "cli_process_identity", side_effect=identity), \
                     patch.object(observer.os, "killpg", side_effect=killpg), \
                     patch.object(observer.os, "kill", side_effect=kill), \
                     patch.object(observer.time, "sleep", side_effect=sleep):
                    result = manager.cleanup()
                self.assertFalse(result["errors"])
                self.assertEqual(result["remaining_pids"], [])
                self.assertTrue(result["ended"])
                self.assertTrue(all(start == "original" for _, _, start in calls))
                if boundary in ("initial", "before-group"):
                    self.assertEqual(calls, [])
                if boundary == "between-passes":
                    self.assertEqual([sig for _, sig, _ in calls], [observer.signal.SIGTERM] * 2)
                if boundary == "before-pid":
                    self.assertEqual(len(calls), 1)

    def test_cleanup_and_observation_continue_past_ended_provider_identities(self):
        for reason in ("gone", "zombie", "foreign-owned"):
            with self.subTest(reason=reason):
                manager = observer.CliProcesses(self.root)
                rows = [{"pid": pid, "parent": 30000, "group": pid, "command": "provider"}
                        for pid in (31000, 32000)]
                def identity(pid):
                    if pid == 31000:
                        if reason == "gone":
                            return None
                        raise ValueError("fixture kernel process identity is incomplete")
                    return {"pid": pid, "group": pid, "start": f"birth:{pid}"}
                def kill(pid, sig):
                    rows[:] = [row for row in rows if row["pid"] != pid]
                with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
                     patch.object(observer, "cli_process_identity", side_effect=identity), \
                     patch.object(observer.os, "killpg") as groups, \
                     patch.object(observer.os, "kill", side_effect=kill) as pids, \
                     patch.object(observer.time, "sleep"):
                    manager.observe_providers(30000)
                    self.assertEqual(manager.providers, {32000: "birth:32000"})
                    # A provider recorded earlier can become ended too.
                    manager.providers[31000] = "old-birth"
                    result = manager.cleanup()
                self.assertEqual(result["errors"], [])
                self.assertEqual(result["remaining_pids"], [])
                self.assertEqual({call.args[0] for call in groups.call_args_list}, {32000})
                self.assertEqual({call.args[0] for call in pids.call_args_list}, {32000})
                self.assertTrue(any(item["pid"] == 31000 for item in result["ended"]))

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_failed_cleanup_drains_only_matching_gateway_groups(self):
        manager = observer.CliProcesses(self.root)
        home = self.root / "homes/initial-home"
        data = home / observer.CLI_DATA
        records = data / "gateway-owned-runtimes/generation"
        records.mkdir(parents=True)
        rows = [{"pid": pid, "parent": 1, "group": group, "command": "/proc/self/fd/9"}
                for pid, group in ((31000, 31000), (31001, 31000), (32000, 32000), (33000, 33001))]
        for pid, start in ((31000, "fixture:31000"), (32000, "old"), (33000, "fixture:33000")):
            self.write_private(records / f"{pid}.json", {
                "pid": pid, "process_start": start, "coords_path": str(data / f"child-{pid}.json")})

        def kill(pid, sig):
            if sig == observer.signal.SIGKILL:
                rows[:] = [row for row in rows if row["pid"] != pid]

        with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
             patch.object(observer.os, "killpg") as groups, patch.object(observer.os, "kill", side_effect=kill) as pids, \
             patch.object(observer.time, "sleep"):
            result = manager.cleanup(failed_homes=[home])
        self.assertEqual(groups.call_args_list, [unittest.mock.call(31000, sig)
                                                for sig in (observer.signal.SIGTERM, observer.signal.SIGKILL)])
        self.assertEqual({call.args[0] for call in pids.call_args_list}, {31000, 31001})
        self.assertEqual(result["remaining_pids"], [])

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_cleanup_does_not_signal_recycled_historic_process_groups(self):
        class Exited:
            pid, returncode = 30000, 0
            def poll(self):
                return 0
            def wait(self, timeout=None):
                return 0
        manager = observer.CliProcesses(self.root)
        manager.processes = [Exited()]
        unrelated = {"pid": 30001, "parent": 1, "group": 30000, "command": "/unowned/process"}
        with patch.object(observer, "cli_census", return_value=[unrelated]), patch.object(observer.os, "killpg") as groups, patch.object(observer.os, "kill") as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        groups.assert_not_called()
        pids.assert_not_called()
        self.assertTrue(cleanup["errors"])

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_cleanup_stops_verified_orphan_root_and_its_group_children(self):
        manager = observer.CliProcesses(self.root)
        executable = self.root / "payload/kubo"
        manager.roots[str(executable)] = {observer.digest(executable)}
        rows = [{"pid": 31000, "parent": 1, "group": 31000, "command": str(executable)},
                {"pid": 31001, "parent": 31000, "group": 31000, "command": "/usr/bin/owned-child"}]
        def kill(pid, sig):
            rows[:] = [row for row in rows if row["pid"] != pid]
        with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), patch.object(observer.os, "killpg"), patch.object(observer.os, "kill", side_effect=kill) as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        self.assertEqual({call.args[0] for call in pids.call_args_list}, {31000, 31001})
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertFalse(cleanup["errors"])

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_cleanup_signals_verified_pid_when_its_group_is_already_gone(self):
        manager = observer.CliProcesses(self.root)
        executable = self.root / "payload/kubo"
        manager.roots[str(executable)] = {observer.digest(executable)}
        rows = [{"pid": 31000, "parent": 1, "group": 31000, "command": str(executable)},
                {"pid": 31001, "parent": 31000, "group": 31000, "command": "/usr/bin/owned-child"}]
        def killpg(group, sig):
            raise ProcessLookupError()
        def kill(pid, sig):
            rows[:] = [row for row in rows if row["pid"] != pid]
        with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
             patch.object(observer.os, "killpg", side_effect=killpg) as groups, \
             patch.object(observer.os, "kill", side_effect=kill) as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        self.assertEqual({call.args[0] for call in pids.call_args_list}, {31000, 31001})
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertFalse(cleanup["errors"])

    @patch.object(observer, "cli_process_identity", new=cleanup_test_identity)
    def test_cleanup_rechecks_fd_exec_provider_hash_before_signalling(self):
        class Host:
            pid, returncode = 33000, 0
            def poll(self):
                return None
            def wait(self, timeout=None):
                return 0

        executable = self.root / "payload/kubo"
        expected_hash = observer.digest(executable)
        manager = observer.CliProcesses(self.root)
        manager.processes = [Host()]
        manager.roots[str(executable)] = {expected_hash}
        row = {"pid": 33001, "parent": 33000, "group": 33001, "command": "/proc/self/fd/9"}
        rows = [row]
        def kill(pid, sig):
            rows.clear()
        with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
             patch.object(observer.os, "readlink", return_value=str(executable)) as readlink, \
             patch.object(observer.os, "killpg") as groups, \
             patch.object(observer.os, "kill", side_effect=kill) as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        self.assertFalse(cleanup["errors"])
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertEqual({call.args[0] for call in pids.call_args_list}, {row["pid"]})
        readlink.assert_called()
        self.assertIn(unittest.mock.call(33001, observer.signal.SIGTERM), groups.call_args_list)

        executable.write_bytes(b"changed installed provider")
        manager = observer.CliProcesses(self.root)
        manager.processes = [Host()]
        manager.roots[str(executable)] = {expected_hash}
        with patch.object(observer, "cli_census", return_value=[row]), \
             patch.object(observer.os, "readlink", return_value=str(executable)), \
             patch.object(observer.os, "killpg"), \
             patch.object(observer.os, "kill") as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        pids.assert_not_called()
        self.assertTrue(any("cleanup executable hash differs" in error for error in cleanup["errors"]))

    def test_paths_private_json_and_phase_mapping_are_refused(self):
        with self.assertRaisesRegex(ValueError, "noncanonical"):
            observer.cli_path(self.root, "payload/../outside")
        relative = self.add("kubo-config.json", {"Identity": {"PrivKey": "private operator material"}})
        self.freeze()
        with self.assertRaisesRegex(ValueError, "private key"):
            self.admit()
        (self.root / relative).unlink()
        del self.manifest["files"][relative]
        self.manifest["selectors"]["m2-discovery"]["positive"] = "old"
        self.freeze()
        with self.assertRaisesRegex(ValueError, "phase mapping"):
            self.admit()

    def test_wrong_signer_and_receipt_admission_cannot_skip_verification(self):
        with patch.object(observer, "cli_installer_metadata", return_value=[self.manifest["signer_did"], ""]), patch.object(observer, "cli_signature", side_effect=ValueError("fixture envelope signature invalid")):
            with self.assertRaisesRegex(ValueError, "signature invalid"):
                observer.cli_admit(self.config)
        self.manifest["publications"]["wrong-signer-head"] = self.manifest["publications"]["wrong-version"]
        self.freeze()
        with self.assertRaisesRegex(ValueError, "signer phase"):
            self.admit()

    def test_refusal_requires_exact_boundary_unchanged_files_and_real_failure(self):
        failure = {"exit": 1}
        self.assertEqual(observer.cli_refusal("wrong-signer-head", failure, "Checking for updates", "Carrier connection failed", True)["status"], "failed")
        self.assertEqual(observer.cli_refusal("wrong-signer-release", failure, "Fetching release:", "Signer DID mismatch", True)["status"], "passed")
        command_line = "Run this once: curl -fsSL '" + observer.CLI_INSTALL_GATEWAY + "/install.sh' | bash"
        known = "does not know: " + observer.CLI_FUTURE_COMPONENT
        installer = observer.cli_refusal(observer.CLI_INSTALLER_CASE, failure, "Components verified", command_line + "\n" + known, True)
        self.assertEqual((installer["status"], installer["boundary"]), ("passed", "installer"))
        for stdout, stderr, exit_code, unchanged in (
                ("Components verified", command_line, 1, True),
                ("Components verified", known + "\nRun the publisher's install command (install.sh) once.", 1, True),
                ("Components verified", command_line.replace("https://publisher.invalid", "http://127.0.0.1:1") + "\n" + known, 1, True),
                ("Components verified", command_line + "\n" + known + "\nThe signed release is not valid", 1, True),
                ("Components verified", command_line + "\n" + known, 0, True),
                ("Components verified", command_line + "\n" + known, 124, True),
                ("Components verified", command_line + "\n" + known, 1, False)):
            with self.subTest(stderr=stderr, exit=exit_code, unchanged=unchanged):
                self.assertEqual(observer.cli_refusal(observer.CLI_INSTALLER_CASE, {"exit": exit_code}, stdout, stderr, unchanged)["status"], "failed")
        self.assertEqual(observer.cli_refusal("wrong-signer-head", failure, "Fetching release:", "Signer DID mismatch", True)["status"], "failed")
        for code, unchanged in ((0, True), (124, True), (1, False)):
            self.assertEqual(observer.cli_refusal("tampered-binary", {"exit": code}, "Downloading ElastOS for", "SHA-256 mismatch", unchanged)["status"], "failed")
        self.assertEqual(observer.cli_refusal("tampered-binary", failure, "Downloading ElastOS for\nDownloading the update file list", "SHA-256 mismatch", True)["status"], "failed")
        for case, stdout, stderr in (("wrong-platform", "Fetching release:", "No binary CID for platform aarch64-darwin"),
                                     ("wrong-version", "Downloading binary\nDownloading components", "Downloaded binary version mismatch"),
                                     ("wrong-version", "Downloading ElastOS for\nDownloading the update file list", "Installed binary version mismatch")):
            self.assertEqual(observer.cli_refusal(case, failure, stdout, stderr, True)["status"], "passed")
            for changed_stdout, changed_stderr, unchanged in ((stdout, "Carrier connection failed", True), (stdout, stderr, False)):
                self.assertEqual(observer.cli_refusal(case, failure, changed_stdout, changed_stderr, unchanged)["status"], "failed")

    def test_unknown_kind_refusal_fails_when_installed_support_changes(self):
        home, _ = self.coordination_fixture()
        self.manifest["preserve"]["support"] = ["capsules/sentinel"]  # As the real manifest: cli_state skips release support.
        data = home / observer.CLI_DATA
        support = {"capsules/home/browser/index.html": b"<html>home</html>", "bin/ipfs-provider": b"provider"}
        for relative, body in support.items():
            (data / relative).parent.mkdir(parents=True, exist_ok=True)
            (data / relative).write_bytes(body)
        command_line = "Run this once: curl -fsSL '" + observer.CLI_INSTALL_GATEWAY + "/install.sh' | bash"
        stderr = command_line + "\ndoes not know: " + observer.CLI_FUTURE_COMPONENT

        def refuse(original):
            unchanged = observer.cli_refusal_state(self.manifest, observer.CLI_INSTALLER_CASE, home) == original
            return observer.cli_refusal(observer.CLI_INSTALLER_CASE, {"exit": 1}, "Components verified", stderr, unchanged)["status"]
        original = observer.cli_refusal_state(self.manifest, observer.CLI_INSTALLER_CASE, home)
        self.assertEqual(set(original["support"]), set(support))
        self.assertEqual(refuse(original), "passed")
        for relative in support:
            with self.subTest(relative=relative):
                original = observer.cli_refusal_state(self.manifest, observer.CLI_INSTALLER_CASE, home)
                (data / relative).write_bytes(b"partially installed")
                self.assertEqual(observer.cli_state(self.manifest, home), {k: v for k, v in original.items() if k != "support"})
                self.assertEqual(refuse(original), "failed")

    def qualified_home_support(self, support=None, marker=b"", platform="darwin-arm64"):
        support = support or self.root / "support"
        (support / "bin").mkdir(parents=True, exist_ok=True)
        # With a marker this is the published release, which has the old helper too.
        natives = (*observer.CLI_NATIVE_SETUP, *(observer.CLI_PREVIOUS_ONLY if marker else ()))
        for name in (*natives, "custody-provider"):
            path = support / "bin" / name
            path.write_bytes(marker + name.encode())
            path.chmod(0o755)
        registry = {"capsules": {}, "external": {name: {
            "install_path": "bin/" + name, "platforms": {platform: {"checksum": "sha256:" + observer.digest(support / "bin" / name)}}}
            for name in natives}}
        for name in (*observer.CLI_WEB_CAPSULES, *(observer.CLI_PREVIOUS_PAGES if marker else ())):
            if marker and name in observer.CLI_OPTIONAL_ON_PREVIOUS:
                continue  # these apps joined the default profile after the earlier release
            registry["external"][name] = {"install_path": "capsules/" + name, "platforms": {"*": {
                "release_path": name + ".tar.gz", "extract_path": name, "install_path": "capsules/" + name}},
                **({"agent_app": True} if name in ("helper", "agent-host") else {})}
            capsule = support / "capsules" / name
            capsule.mkdir(parents=True, exist_ok=True)
            entrypoint = observer.cli_entrypoint(name, bool(marker))  # with a marker this is the published release
            page = entrypoint == "browser/index.html"
            if name == "gba-nonogram":
                source = Path(__file__).resolve().parents[1] / "capsules" / name
                for part in ("capsule.json", "LICENSE", "ATTRIBUTION.md"):
                    shutil.copyfile(source / part, capsule / part)
            else:
                observer.write(capsule / "capsule.json", {"schema": "elastos.capsule/v1", "name": name, "role": "app",
                               "type": "wasm", "entrypoint": entrypoint, "execution": "web-projection" if page else "component"})
            document = capsule / entrypoint
            if page:
                (capsule / "browser").mkdir(exist_ok=True)
                (capsule / "browser/shell.js").write_bytes(b"export const home = true;")
                # A folder and a file whose name goes on with "-": a walk through folders and a list of names order them differently.
                (capsule / "browser/shell").mkdir(exist_ok=True)
                for part in ("shell/part.js", "shell-part.js"):
                    (capsule / "browser" / part).write_bytes(b"export const part = true;")
            document.write_bytes((b"<html>installed " if page else b"program ") + marker + name.encode() + b" fixture</html>")
            registry["capsules"][name] = {"cid": "", "sha256": "", "size": 0, "install_path": "capsules/" + name,
                "entrypoint": entrypoint, "entrypoint_sha256": "sha256:" + observer.digest(document),
                "entrypoint_size": document.stat().st_size, "platforms": [platform],
                "browser_assets": [{"path": path.relative_to(capsule).as_posix(), "sha256": "sha256:" + observer.digest(path),
                                    "size": path.stat().st_size} for path in sorted((capsule / "browser").rglob("*")) if path.is_file()]}
        # The published release carries WalletConnect's page and its program. The project number comes from whoever makes a release.
        if marker:
            vendor = (support / observer.CLI_CONNECTOR).parent
            vendor.mkdir(exist_ok=True)
            program = marker + b"WalletConnect program"
            (vendor / "reown-appkit.js").write_bytes(program)
            pinned = {"sdk_package": "@walletconnect/ethereum-provider", "sdk_version": "2.23.9",
                      "sdk_sha256": hashlib.sha256(program).hexdigest()}
            observer.write(vendor / "adapter.json", pinned)
            observer.write(support / observer.CLI_CONNECTOR,
                           {"schema": "elastos.walletconnect.connector/v1", "project_id": "published-project", **pinned})
        # Release 2.0.2 names its services elastos://; this tree names them localhost://.
        local = "elastos" if marker else "localhost"
        for name, provides in (("ipfs-provider", local + "://ipfs/*"), ("localhost-provider", "localhost://*"),
                               ("object-provider", local + "://object/*"), ("wallet-provider", local + "://wallet/meta/status"),
                               ("net-provider", local + "://net/*"), ("exit-provider", local + "://exit/*"),
                               ("browser-engine-adapter", local + "://browser-engine/*")):
            registry["external"][name]["provider_runtime"] = {"role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider", "provides": provides}
        if observer.CLI_DID_SETUP:
            did = support / "capsules/did-provider/capsule.json"
            did.parent.mkdir(parents=True, exist_ok=True)
            observer.write(did, {"schema": "elastos.capsule/v1", "name": "did-provider", "role": "provider",
                                 "provides": local + "://did/*", "authority": {"capabilities": []}})
            registry["external"]["did-provider"]["provider_runtime"] = {
                "role": "provider", "substrate": "native", "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider", "provides": local + "://did/*"}
        registry["external"]["home"] = {"install_path": "capsules/home", "description": "Qualified source Home",
            "platforms": {"*": {"release_path": "home.tar.gz", "extract_path": "home", "install_path": "capsules/home"}}}
        registry["external"]["custody-provider"] = {"install_path": "bin/custody-provider", "platforms": {
            platform: {"release_path": "custody-provider-" + platform, "install_path": "bin/custody-provider"}}}
        observer.write(support / "components.json", registry)
        return support

    def previous_release(self, runtime, version="0.7.1", engine=None):
        """A maintainer-signed published release laid out as fetch-previous-release writes it."""
        previous = self.root / "previous"
        platform = "linux-amd64" if engine else "darwin-arm64"
        support = self.qualified_home_support(previous / "support", b"published ", platform)
        (previous / "elastos").write_bytes(runtime.read_bytes())
        (previous / "elastos").chmod(0o755)
        external = {
            name: {"platforms": {platform: {"cid": "Qm" + name, "release_path": name + "-" + platform, "size": 1,
                                            "checksum": "sha256:" + observer.digest(support / "bin" / name)}}}
            for name in (*observer.CLI_NATIVE_SETUP, *observer.CLI_PREVIOUS_ONLY)}
        if engine:
            shutil.copyfile(self.root / observer.CLI_ENGINE_ARCHIVE, previous / observer.CLI_ENGINE_ARCHIVE)
            external["llama-server"] = {"version": engine["capsule_manifest"]["version"],
                                        "platforms": {platform: dict(engine, cid="QmEngine")}}
        observer.write(previous / "components.json", {"schema": "elastos.components/v1", "external": external})
        (previous / "install.sh").write_text(Path(observer.__file__).with_name("install.sh").read_text())
        source = {"commit": "9" * 40, "tree": "8" * 40}
        artifacts = {key: {"cid": "Qm" + key, "sha256": observer.digest(previous / name), "size": (previous / name).stat().st_size}
                     for key, name in (("binary", "elastos"), ("components", "components.json"))}
        envelope = signing_fixture.sign_envelope({"schema": "elastos.release/v1", "channel": "canary", "version": version,
                                                  "source": source, "platforms": {"x86_64-linux" if engine else "aarch64-darwin": artifacts}},
                                                 "elastos.release.v1", b"\x07" * 32)
        observer.write(previous / "release.json", envelope)
        raw = (previous / "release.json").read_bytes()
        observer.write(self.root / "previous-pin.json", {
            "schema": "elastos.update-hop.previous-release/v1", "version": version, "signer_did": envelope["signer_did"],
            "release_cid": "b" + base64.b32encode(b"\x01\x55\x12\x20" + hashlib.sha256(raw).digest()).decode().lower().rstrip("="),
            "release_sha256": hashlib.sha256(raw).hexdigest(), "head_cid": observer.cli_v0_cid(b"published head")})
        pin = patch.object(observer, "CLI_PREVIOUS_PIN", self.root / "previous-pin.json")
        pin.start()
        self.addCleanup(pin.stop)
        return previous, source

    def qualified_localhost_metadata(self, support, fault=None):
        files = {"capsule.json": json.dumps({"schema": "elastos.capsule/v1", "name": "localhost-provider",
                 "version": "0.1.0", "role": "provider", "type": "microvm", "entrypoint": "rootfs.ext4",
                 "icon": "icons", "provides": "localhost://*"}).encode(),
                 **{"icons/icon-" + str(size) + ".png": b"fixture icon " + str(size).encode() for size in (32, 64, 128, 256)}}
        if fault == "missing manifest":
            del files["capsule.json"]
        elif fault == "missing icon":
            del files["icons/icon-256.png"]
        output = io.BytesIO()
        with observer.tarfile.open(fileobj=output, mode="w:gz") as archive:
            for name in ("localhost-provider", "localhost-provider/icons"):
                member = observer.tarfile.TarInfo(name)
                member.type, member.mode = observer.tarfile.DIRTYPE, 0o755
                archive.addfile(member)
            for name, raw in sorted(files.items()):
                member = observer.tarfile.TarInfo("localhost-provider/" + name)
                member.size, member.mode = len(raw), 0o644
                archive.addfile(member, io.BytesIO(raw))
            if fault in ("traversal", "link", "hard link", "unsafe mode"):
                member = observer.tarfile.TarInfo("../escaped" if fault == "traversal" else "localhost-provider/extra")
                member.mode = 0o777 if fault == "unsafe mode" else 0o644
                if fault in ("link", "hard link"):
                    member.type = observer.tarfile.SYMTYPE if fault == "link" else observer.tarfile.LNKTYPE
                    member.linkname = "../../foreign"
                archive.addfile(member, io.BytesIO(b""))
            elif fault == "entry count":
                for index in range(1024):
                    member = observer.tarfile.TarInfo("localhost-provider/empty-" + str(index))
                    member.type, member.mode = observer.tarfile.DIRTYPE, 0o755
                    archive.addfile(member)
            elif fault == "oversized member":
                member = observer.tarfile.TarInfo("localhost-provider/oversized")
                member.size, member.mode = 16 * 1024**2 + 1, 0o644
                archive.addfile(member, io.BytesIO(bytes(member.size)))  # whole, so only its size is wrong
        path = self.root / observer.CLI_LOCALHOST_METADATA
        path.write_bytes(b"invalid archive bytes" if fault == "invalid tar" else output.getvalue())
        path.chmod(0o600)
        registry = observer.cli_json(support / "components.json")
        registry["external"]["localhost-provider"]["capsule_metadata"] = {
            "install_path": "capsules/localhost-provider", "platforms": {"*": {
                "checksum": "sha256:" + observer.digest(path), "size": path.stat().st_size,
                "release_path": observer.CLI_LOCALHOST_METADATA, "extract_path": "localhost-provider",
                "install_path": "capsules/localhost-provider"}}}
        observer.write(support / "components.json", registry)
        return path

    def setup_fixture(self, initial_home=False, support=None, metadata=False):
        support = support or self.qualified_home_support()
        metadata_path = self.qualified_localhost_metadata(support) if metadata else None
        entries, paths = {}, []
        for name in observer.CLI_WEB_CAPSULES:
            entries[name], capsule_paths, _ = observer.cli_qualified_home(support, "darwin-arm64", name)
            paths.extend(capsule_paths)
        mapping = {}
        did_paths = [support / "capsules/did-provider/capsule.json"] if observer.CLI_DID_SETUP else []
        for path in [*(support / "bin" / name for name in observer.CLI_NATIVE_SETUP), *paths, *did_paths]:
            target = path.relative_to(support).as_posix()
            mapping[target] = self.add("setup/" + target, path.read_bytes(), 0o755 if target.startswith("bin/") else 0o600)
        mapping[observer.CLI_OPENER] = self.add("setup/opener", b"fixture no-op utility", 0o700)
        self.manifest["consumer"]["files"].update(mapping)
        for relative in mapping.values():
            self.manifest["holder"]["content"][self.manifest["files"][relative]["cid"]] = relative
        artifacts = {}
        for name in observer.CLI_WEB_CAPSULES:
            archive = self.add("setup/" + name + ".tar.gz", observer.cli_home_archive(self.root, self.manifest, mapping, name))
            self.manifest["holder"]["content"][self.manifest["files"][archive]["cid"]] = archive
            artifacts[name + ".tar.gz"] = archive
        artifacts.update({name: mapping["bin/" + name] for name in observer.CLI_NATIVE_SETUP})
        self.manifest["setup"] = {"artifacts": artifacts}
        components = observer.cli_json(self.root / self.manifest["publications"]["old"]["components"])
        components["schema"] = "elastos.components/v1"
        components["profiles"] = {"home": {"components": list(observer.CLI_SETUP_COMPONENTS)}}
        for name, artifact in zip(observer.CLI_SETUP_COMPONENTS, observer.CLI_SETUP_ARTIFACTS):
            binding = self.manifest["files"][artifacts[artifact]]
            target = "capsules/" + name if name in observer.CLI_WEB_CAPSULES else "bin/" + name
            selected = {"release_path": artifact, "install_path": target, "cid": binding["cid"],
                        "checksum": "sha256:" + binding["sha256"], "size": binding["bytes"]}
            if name in observer.CLI_WEB_CAPSULES:
                selected["extract_path"] = name
                components["capsules"][name] = {**entries[name], "cid": binding["cid"],
                    "sha256": "sha256:" + binding["sha256"], "size": binding["bytes"]}
            components["external"][name] = {"install_path": target, "platforms": {"darwin-arm64": selected}}
            if name == "did-provider":
                components["external"][name]["provider_runtime"] = observer.cli_json(support / "components.json")["external"][name]["provider_runtime"]
        if metadata_path is not None:
            qualified = observer.cli_json(support / "components.json")
            descriptor = qualified["external"]["localhost-provider"]
            selected = observer.cli_localhost_metadata_info(descriptor, "darwin-arm64")
            expected = observer.cli_localhost_metadata_files(metadata_path.read_bytes(), selected)
            relative = self.add("setup/" + observer.CLI_LOCALHOST_METADATA, metadata_path.read_bytes())
            self.manifest["holder"]["content"][self.manifest["files"][relative]["cid"]] = relative
            selected["cid"] = self.manifest["files"][relative]["cid"]
            components["external"]["localhost-provider"]["capsule_metadata"] = descriptor["capsule_metadata"]
            self.manifest["setup"]["artifacts"][observer.CLI_LOCALHOST_METADATA] = relative
            self.manifest["setup"]["localhost_metadata"] = {"artifact": observer.CLI_LOCALHOST_METADATA, "files": sorted(expected)}
            for target, (raw, mode) in expected.items():
                relative = self.add("setup/" + target, raw, mode)
                mapping[target] = relative
                self.manifest["consumer"]["files"][target] = relative
                self.manifest["holder"]["content"][self.manifest["files"][relative]["cid"]] = relative
        relative = self.add("components.json", components)
        binding = self.manifest["files"][relative]
        self.manifest["holder"]["content"][binding["cid"]] = relative
        future = copy.deepcopy(components)
        future["external"][observer.CLI_FUTURE_COMPONENT] = {
            "install_path": "tools/update-hop-future", "platforms": {"darwin-arm64": {"strategy": observer.CLI_FUTURE_KIND}}}
        future_relative = self.add(observer.CLI_INSTALLER_CASE + "/components.json", future)
        self.manifest["holder"]["content"][self.manifest["files"][future_relative]["cid"]] = future_relative
        for phase, publication in self.manifest["publications"].items():
            phase_binding = binding
            if phase == observer.CLI_INSTALLER_CASE:
                publication["components"], phase_binding = future_relative, self.manifest["files"][future_relative]
            release = observer.cli_json(self.root / publication["release"])
            selected = next(iter(release["payload"]["platforms"].values()))
            selected["components"] = {"cid": phase_binding["cid"], "sha256": phase_binding["sha256"], "size": phase_binding["bytes"]}
            publication["release"] = self.add(phase + "/release.json", release)
            head = observer.cli_json(self.root / publication["head"])
            head["payload"].update(latest_release_cid=self.manifest["files"][publication["release"]]["cid"],
                                   release_sha256=self.manifest["files"][publication["release"]]["sha256"])
            publication["head"] = self.add(phase + "/head.json", head)
            publication["receipt"] = self.add(phase + "/receipt.json", {
                "last_head_cid": self.manifest["files"][publication["head"]]["cid"],
                "last_release_cid": self.manifest["files"][publication["release"]]["cid"]}, cid=False)
            for key in ("head", "release"):
                self.manifest["holder"]["content"][self.manifest["files"][publication[key]]["cid"]] = publication[key]
        self.manifest["preserve"]["support"] = ["capsules", *("bin/" + name for name in observer.CLI_NATIVE_SETUP), "fixture-tools"]
        if initial_home:
            self.manifest["initial_home"] = {"entrypoint": "capsules/home/browser/index.html", "files": sorted(mapping)}
        self.manifest["holder"]["content"] = {cid: relative for cid, relative in self.manifest["holder"]["content"].items()
                                              if self.manifest["files"][relative].get("cid") == cid}
        # The signed components name this artifact. The holder must serve those bytes.
        self.manifest["holder"]["files"][observer.CLI_DATA + "/bin/ipfs-provider"] = mapping["bin/ipfs-provider"]
        self.freeze()

    def test_setup_archive_and_artifact_closure_are_deterministic_and_admitted(self):
        self.setup_fixture()
        self.admit()
        mapping = observer.cli_admit_setup(self.root, self.manifest)
        archive = self.root / self.manifest["setup"]["artifacts"]["home.tar.gz"]
        self.assertEqual(archive.read_bytes(), observer.cli_home_archive(self.root, self.manifest, mapping))
        self.assertEqual(archive.read_bytes()[4:8], b"\0" * 4)
        with observer.tarfile.open(archive, "r:gz") as package:
            members = package.getmembers()
            expected = {"home/" + target.removeprefix("capsules/home/"): relative
                        for target, relative in mapping.items() if target.startswith("capsules/home/")}
            self.assertEqual([member.name for member in members], sorted(expected))
            for member in members:
                self.assertTrue(member.isfile())
                self.assertEqual((member.uid, member.gid, member.mtime), (0, 0, 0))
                self.assertEqual(package.extractfile(member).read(), (self.root / expected[member.name]).read_bytes())

    def test_did_helper_manifest_is_pinned_home_support_after_setup(self):
        self.setup_fixture(initial_home=True)
        mapping = observer.cli_admit_setup(self.root, self.manifest)
        observer.cli_admit_home_support(self.root, self.manifest)
        target = "capsules/did-provider/capsule.json"
        self.assertIn("bin/did-provider", mapping)
        self.assertNotIn(target, mapping)
        self.assertIn(target, self.manifest["consumer"]["files"])
        self.assertIn(target, self.manifest["initial_home"]["files"])
        installed = self.root / "installed-support"
        installed.mkdir()
        observer.cli_copy(self.root, self.manifest,
                          {target: self.manifest["consumer"]["files"][target]}, installed)
        self.assertEqual(observer.digest(installed / target),
                         self.manifest["files"][self.manifest["consumer"]["files"][target]]["sha256"])
        missing = copy.deepcopy(self.manifest)
        del missing["consumer"]["files"][target]
        with self.assertRaisesRegex(ValueError, "DID helper manifest is absent"):
            observer.cli_admit_setup(self.root, missing)

    def test_cli_initial_home_admission_requires_did_manifest_mapping(self):
        self.setup_fixture(initial_home=True)
        target = "capsules/did-provider/capsule.json"
        missing = copy.deepcopy(self.manifest)
        del missing["consumer"]["files"][target]
        with self.assertRaisesRegex(ValueError, "installed DID helper manifest is absent from Home support"):
            observer.cli_admit_home_support(self.root, missing)

    def test_cli_old_support_view_never_inherits_new_did_manifest(self):
        target = "capsules/did-provider/capsule.json"
        manifest = {
            "consumer": {"files": {
                target: "new-did",
                "capsules/home/browser/index.html": "new-home",
                "state/value": "shared",
            }},
            "previous": {
                "setup": {"artifacts": {}},
                "support": {"capsules/home/browser/index.html": "old-home"},
                "qualified_capsules": "old-qualified-capsules",
            },
            "publications": {"old": {"release": "old-release"}},
        }
        old = observer.cli_support_view(manifest, "old")
        self.assertNotIn(target, old["consumer"]["files"])
        self.assertEqual(old["consumer"]["files"]["capsules/home/browser/index.html"], "old-home")
        self.assertEqual(old["consumer"]["files"]["state/value"], "shared")

        manifest["previous"]["support"][target] = "old-did"
        old = observer.cli_support_view(manifest, "old")
        self.assertEqual(old["consumer"]["files"][target], "old-did")

    def test_setup_admission_refuses_incomplete_or_unmodeled_artifacts(self):
        self.setup_fixture()
        components_path = self.root / self.manifest["publications"]["old"]["components"]
        original = components_path.read_bytes()
        for fault in ("empty profile", "missing artifact", "blank release path", "artifact hash", "capsule metadata", "archive bytes", "holder route"):
            with self.subTest(fault=fault):
                manifest = json.loads(json.dumps(self.manifest))
                components = json.loads(original)
                if fault == "empty profile":
                    components["profiles"]["home"]["components"] = []
                elif fault == "missing artifact":
                    del manifest["setup"]["artifacts"]["kubo"]
                elif fault == "blank release path":
                    components["external"]["kubo"]["platforms"]["darwin-arm64"]["release_path"] = ""
                elif fault == "artifact hash":
                    components["external"]["kubo"]["platforms"]["darwin-arm64"]["checksum"] = "sha256:" + "0" * 64
                elif fault == "capsule metadata":
                    components["external"]["localhost-provider"]["capsule_metadata"] = {"platforms": {}}
                elif fault == "holder route":
                    binding = manifest["files"][manifest["setup"]["artifacts"]["kubo"]]
                    del manifest["holder"]["content"][binding["cid"]]
                else:
                    manifest["setup"]["artifacts"]["home.tar.gz"] = manifest["setup"]["artifacts"]["kubo"]
                observer.write(components_path, components)
                with self.assertRaises(ValueError):
                    observer.cli_admit_setup(self.root, manifest)
        components_path.write_bytes(original)

    def test_generator_requires_qualified_localhost_metadata_before_signing_or_mutation(self):
        support = self.qualified_home_support()
        archive = self.qualified_localhost_metadata(support)
        generated = self.root / "generated"
        runtime = self.root / "retained-runtime"
        runtime.write_bytes(b"prior Runtime remains")
        before = runtime.read_bytes()
        original = archive.read_bytes()
        for fault in ("absent", "tampered", "wrong size"):
            with self.subTest(fault=fault):
                registry = observer.cli_json(support / "components.json")
                registry["external"]["localhost-provider"]["capsule_metadata"]["platforms"]["*"]["size"] = len(original) + int(fault == "wrong size")
                observer.write(support / "components.json", registry)
                archive.write_bytes(original + (b"tampered" if fault == "tampered" else b""))
                with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true"}), \
                     patch.object(observer.sys, "platform", "darwin"), patch.object(observer.platform, "machine", return_value="arm64"), \
                     patch.object(observer.subprocess, "run") as command, self.assertRaises(ValueError):
                    observer.cli_generate_hop(generated, runtime, runtime, runtime, runtime, support, self.root / "previous",
                                             localhost_metadata=None if fault == "absent" else archive)
                command.assert_not_called()
                self.assertFalse(generated.exists())
                self.assertEqual(runtime.read_bytes(), before)

    def test_localhost_metadata_archive_refuses_traversal_links_modes_and_incomplete_entries(self):
        support = self.qualified_home_support()
        for fault in ("traversal", "link", "hard link", "unsafe mode", "missing manifest", "missing icon",
                      "entry count", "oversized member", "invalid tar"):
            with self.subTest(fault=fault):
                archive = self.qualified_localhost_metadata(support, fault)
                descriptor = observer.cli_json(support / "components.json")["external"]["localhost-provider"]
                selected = observer.cli_localhost_metadata_info(descriptor, "darwin-arm64")
                with self.assertRaises(ValueError):
                    observer.cli_localhost_metadata_files(archive.read_bytes(), selected)

    def test_localhost_metadata_platform_selection_matches_runtime_exact_alias_and_wildcard(self):
        support = self.qualified_home_support()
        self.qualified_localhost_metadata(support)
        descriptor = observer.cli_json(support / "components.json")["external"]["localhost-provider"]
        binding = descriptor["capsule_metadata"]["platforms"]["*"]
        for platform_name, keys, expected in (
                ("darwin-amd64", ("darwin-amd64", "*"), "darwin-amd64"),
                ("darwin-amd64", ("x86_64-darwin", "*"), "*"),
                ("darwin-arm64", ("darwin-arm64", "aarch64-darwin", "*"), "darwin-arm64"),
                ("darwin-arm64", ("aarch64-darwin", "*"), "aarch64-darwin"),
                ("aarch64-darwin", ("darwin-arm64", "*"), "darwin-arm64"),
                ("darwin-arm64", ("*",), "*")):
            with self.subTest(platform=platform_name, keys=keys):
                platforms = {key: {**binding, "note": key} for key in keys}
                descriptor["capsule_metadata"]["platforms"] = platforms
                self.assertIs(observer.cli_localhost_metadata_info(descriptor, platform_name), platforms[expected])
        descriptor["capsule_metadata"]["platforms"] = {"x86_64-darwin": binding}
        with self.assertRaisesRegex(ValueError, "archive binding differs"):
            observer.cli_localhost_metadata_info(descriptor, "darwin-amd64")

    def test_localhost_metadata_setup_admission_requires_artifact_route_and_complete_outputs(self):
        self.setup_fixture(initial_home=True, metadata=True)
        self.admit()
        for fault in ("missing artifact", "missing route", "missing icon", "output hash", "output mode"):
            with self.subTest(fault=fault):
                manifest = json.loads(json.dumps(self.manifest))
                artifact = manifest["setup"]["artifacts"][observer.CLI_LOCALHOST_METADATA]
                icon = "capsules/localhost-provider/icons/icon-256.png"
                if fault == "missing artifact":
                    del manifest["setup"]["artifacts"][observer.CLI_LOCALHOST_METADATA]
                elif fault == "missing route":
                    del manifest["holder"]["content"][manifest["files"][artifact]["cid"]]
                elif fault == "missing icon":
                    del manifest["consumer"]["files"][icon]
                elif fault == "output hash":
                    manifest["files"][manifest["consumer"]["files"][icon]]["sha256"] = "0" * 64
                else:
                    manifest["files"][manifest["consumer"]["files"][icon]]["mode"] = 0o644
                with self.assertRaises(ValueError):
                    observer.cli_admit_setup(self.root, manifest)

    def test_qualified_source_kubo_metadata_is_omitted_from_fixed_setup_fixture(self):
        support = self.qualified_home_support()
        registry = observer.cli_json(support / "components.json")
        registry["external"]["kubo"]["capsule_metadata"] = {"platforms": {"darwin-arm64": {
            "release_path": "kubo-capsule.tar.gz", "install_path": "capsules/kubo"}}}
        observer.write(support / "components.json", registry)
        observer.cli_qualified_home(support, "darwin-arm64")
        self.setup_fixture(support=support)
        components = observer.cli_json(self.root / self.manifest["publications"]["old"]["components"])
        self.assertTrue(all("capsule_metadata" not in components["external"][name]
                            for name in observer.CLI_SETUP_COMPONENTS))
        observer.cli_admit_setup(self.root, self.manifest)

    def test_real_runtime_requires_setup_closure_while_self_tests_still_run_setup(self):
        manifest = json.loads(json.dumps(self.manifest))
        manifest["proof_kind"] = "real-runtime"
        with self.assertRaisesRegex(ValueError, "requires signed setup artifacts"):
            observer.cli_admit_setup(self.root, manifest)
        code, calls, result = self.fake_run()
        self.assertEqual(code, 0, result)
        self.assertTrue(any(argv[1:] == ["setup"] for argv, _ in calls))
        self.assertTrue(all(receipt["status"] == "passed" for receipt in result["setup"].values()))

    def test_runner_setup_precedes_verification_and_every_baseline_seed(self):
        self.setup_fixture(initial_home=True, metadata=True)
        with patch.object(observer, "cli_initial_home", return_value={"status": "passed"}):
            code, calls, result = self.fake_run()
        self.assertEqual(code, 0, result)
        self.assertEqual(len(result["setup"]), 2 + len(observer.CLI_REFUSALS) + 1)
        for home in ("cli", "initial-home", *("m2-" + case for case in (*observer.CLI_REFUSALS, observer.CLI_INSTALLER_CASE))):
            commands = [argv for argv, env in calls if Path(env["HOME"]).name == home]
            install = next(index for index, argv in enumerate(commands) if argv[0] == "/bin/bash")
            setup = next(index for index, argv in enumerate(commands) if argv[1:] == ["setup"])
            version = next(index for index, argv in enumerate(commands) if argv[1:] == ["--version"])
            self.assertLess(install, setup)
            self.assertLess(setup, version)
        self.assertTrue(result["cleanup"]["passed"])
        self.assertEqual(result["transport"]["m2_http_fallback_requests"], 0)
        self.assertFalse(any(argv[1:] == ["home", "--browser"] for argv, _ in calls))

    def test_runner_setup_failure_keeps_receipt_stops_before_update_and_cleans(self):
        self.setup_fixture()
        roots_at_setup = {}
        spawn = observer.CliProcesses.spawn
        def observe(manager, argv, *args):
            if argv[1:] == ["setup"]:
                roots_at_setup.update(manager.roots)
            return spawn(manager, argv, *args)
        with patch.object(observer.CliProcesses, "spawn", observe):
            code, calls, result = self.fake_run(setup_exit=7)
        self.assertEqual(code, 1)
        self.assertIn("installed setup failed; command exit 7", result["failure"])
        self.assertEqual(result["setup"]["m1-setup"]["exit"], 7)
        self.assertTrue(all(str(self.root / "results/homes/cli" / observer.CLI_DATA / ("bin/" + name)) in roots_at_setup
                            for name in observer.CLI_SETUP_COMPONENTS if name not in observer.CLI_WEB_CAPSULES))
        self.assertFalse(any(argv[1] == "update" for argv, _ in calls))
        self.assertTrue(result["cleanup"]["passed"])

    def test_runner_refuses_missing_corrupt_or_unsafe_setup_outputs_before_preservation(self):
        self.setup_fixture(metadata=True)
        original_root = self.root
        for action, relative in (("omit", "components.json"), ("omit", "model-catalog.json"),
                                 ("omit", "bin/kubo"), ("corrupt", "capsules/home/browser/index.html"),
                                 ("mode", "bin/ipfs-provider"), ("mode", "capsules/home/.elastos-cid"),
                                 ("omit", "capsules/localhost-provider/capsule.json"),
                                 ("omit", "capsules/localhost-provider/icons/icon-256.png"),
                                 ("corrupt", "capsules/localhost-provider/.elastos-cid"),
                                 ("corrupt", "capsules/localhost-provider/.elastos-artifact-sha256"),
                                 ("prefix", "capsules/localhost-provider/.elastos-cid"),
                                 ("mode", "capsules/localhost-provider/icons/icon-32.png")):
            with self.subTest(action=action, relative=relative):
                code, calls, result = self.fake_run(setup_fault=(action, relative))
                self.assertEqual(code, 1, result)
                self.assertFalse(any(argv[1] == "update" for argv, _ in calls))
                self.assertFalse((self.root / "results/homes/cli" / observer.CLI_DATA / "state/value").exists())
                self.assertTrue(result["cleanup"]["passed"], result["cleanup"])
                self.assertEqual((self.root / "results/homes/cli/.local/bin/elastos").read_bytes(), b"old")
                shutil.rmtree(original_root / "results")

    def test_setup_cache_accepts_legacy_prefixed_archive_receipt(self):
        # Homes set up by earlier releases keep `sha256:`-prefixed archive receipts.
        self.setup_fixture(metadata=True)
        code, _, result = self.fake_run(setup_fault=("prefix", "capsules/localhost-provider/.elastos-artifact-sha256"))
        self.assertEqual(code, 0, result)

    def test_prepare_preservation_copies_cannot_mask_setup_support(self):
        self.setup_fixture(metadata=True)
        copy = observer.cli_copy
        copied = []
        def observe(root, manifest, mapping, destination):
            if destination == self.root / "results/homes/cli" / observer.CLI_DATA:
                copied.extend(mapping)
                self.assertFalse(set(mapping) & set(observer.cli_setup_files(manifest)))
            return copy(root, manifest, mapping, destination)
        with patch.object(observer, "cli_copy", observe):
            code, _, result = self.fake_run()
        self.assertEqual(code, 0, result)
        self.assertIn("state/value", copied)
        self.assertIn(observer.CLI_OPENER, copied)
        self.assertIn("capsules/did-provider/capsule.json", copied)

    def test_prepare_refuses_setup_support_drift_before_copying_sentinels(self):
        self.setup_fixture()
        verify, checks = observer.cli_verify_setup_support, []
        def observe(root, manifest, home_path):
            if home_path.name == "cli":
                checks.append(home_path)
                if len(checks) == 2:
                    (home_path / observer.CLI_DATA / "capsules/home/browser/index.html").write_bytes(b"drift after setup check")
            return verify(root, manifest, home_path)
        with patch.object(observer, "cli_verify_setup_support", observe):
            code, calls, result = self.fake_run()
        self.assertEqual(code, 1, result)
        self.assertIn("installed setup support differs", result["failure"])
        self.assertFalse((self.root / "results/homes/cli" / observer.CLI_DATA / "state/value").exists())
        self.assertFalse(any(argv[1] == "update" for argv, _ in calls))
        self.assertTrue(result["cleanup"]["passed"], result["cleanup"])

    def initial_home_fixture(self, home_url="http://localhost:8090/home/"):
        support = self.qualified_home_support()
        entry, paths, _ = observer.cli_qualified_home(support, "darwin-arm64")
        mapping = {}
        did_paths = [support / "capsules/did-provider/capsule.json"] if observer.CLI_DID_SETUP else []
        for path in [*(support / "bin" / name for name in observer.CLI_NATIVE_SETUP), *paths, *did_paths]:
            target = path.relative_to(support).as_posix()
            mapping[target] = self.add("initial/" + target, path.read_bytes(), 0o755 if target.startswith("bin/") else 0o600)
        mapping[observer.CLI_OPENER] = self.add("initial/opener", b"fixture no-op utility", 0o700)
        self.manifest["consumer"]["files"].update(mapping)
        for relative in mapping.values():
            self.manifest["holder"]["content"][self.manifest["files"][relative]["cid"]] = relative
        self.manifest["initial_home"] = {"entrypoint": "capsules/home/browser/index.html", "files": sorted(mapping)}
        self.manifest["preserve"]["support"] = ["capsules", *("bin/" + name for name in observer.CLI_NATIVE_SETUP), "fixture-tools"]
        components_path = self.root / self.manifest["publications"]["old"]["components"]
        components = observer.cli_json(components_path)
        components["capsules"]["home"] = entry
        qualified = observer.cli_json(support / "components.json")
        components["external"]["home"] = qualified["external"]["home"]
        for name in observer.CLI_NATIVE_SETUP:
            native = self.manifest["files"][mapping["bin/" + name]]
            selected = {"checksum": "sha256:" + native["sha256"], "cid": native["cid"], "size": native["bytes"], "install_path": "bin/" + name}
            components["external"][name] = {**qualified["external"][name], "platforms": {"darwin-arm64": selected}}
        observer.write(components_path, components)
        home = self.root / "initial-home"
        home.mkdir()
        directory = home / observer.CLI_DATA
        directory.mkdir(parents=True)
        observer.cli_copy(self.root, self.manifest, self.manifest["consumer"]["files"], directory)
        binary = home / ".local/bin/elastos"
        binary.parent.mkdir(parents=True)
        binary.write_bytes((self.root / self.manifest["publications"]["old"]["binary"]).read_bytes())
        binary.chmod(0o755)
        for name, key in (("components.json", "components"), ("model-catalog.json", "catalogue")):
            (directory / name).write_bytes((self.root / self.manifest["publications"]["old"][key]).read_bytes())
        sources = {"default_source": "default", "sources": [{"name": "default", "publisher_dids": [self.manifest["signer_did"]],
                   "channel": "canary", "installed_version": self.manifest["old"]["version"], "install_path": str(binary)}]}
        observer.write(directory / "sources.json", sources)
        self.installed_metadata_fixture(home, consumed=False)
        self.installed_metadata_fixture(home)
        key = directory / "identity/device.key"
        key.parent.mkdir()
        key.write_bytes(b"isolated fixture identity")
        controller_directory = directory / "update-controller"
        controller_directory.mkdir()
        controller = controller_directory / "runtime"
        controller.write_bytes(binary.read_bytes())
        controller.chmod(0o700)
        encode = lambda value: base64.b64encode(os.fsencode(value)).decode()
        launch = {"args": [encode("home"), encode("--browser")], "environment": [], "cwd": encode(home)}
        receipt = {"schema": "elastos.update-controller/v1", "data_dir": str(directory), "binary": str(binary), "controller": str(controller),
                   "controller_sha256": observer.digest(binary), "signed_controller_release": base64.b64encode(
                       (self.root / self.manifest["publications"]["old"]["release"]).read_bytes()).decode(),
                   "trusted_source": sources["sources"][0], "launch": launch,
                   "launch_sha256": hashlib.sha256(json.dumps(launch, separators=(",", ":")).encode()).hexdigest()}
        identities = {45001: {"pid": 45001, "parent": os.getpid(), "group": 45001, "start": "macos:100:12"},
                      45002: {"pid": 45002, "parent": 45001, "group": 45002, "start": "macos:101:34"}}
        status = {"id": None, "phase": "ready", "current_version": self.manifest["old"]["version"], "new_version": None,
                  "message": "ready fixture", "controller_pid": 45001, "controller_start": identities[45001]["start"],
                  "host_pid": 45002, "generation": "a" * 32}
        coords = {"api_url": "http://127.0.0.1:60123", "attach_secret": "b" * 64, "pid": 45002, "runtime_kind": "gateway",
                  "binary_sha256": observer.digest(binary), "generation": status["generation"], "home_url": home_url}
        lock = {"pid": 45002, "role": "gateway", "addr": "localhost:8090", "generation": status["generation"]}
        for path, value in ((controller_directory / "receipt.json", receipt), (controller_directory / "status.json", status),
                            (directory / "gateway-runtime-coords.json", coords), (directory / "host-process.lock", lock)):
            observer.write(path, value)
            path.chmod(0o600)
        (controller_directory / "controller.lock").write_bytes(b"")
        (controller_directory / "controller.lock").chmod(0o600)
        process = SimpleNamespace(pid=45001, returncode=None, poll=lambda: None)
        executables = {45001: str(controller), 45002: str(binary)}
        def response(url, limit, payload=None, token=None):
            if url.endswith("/api/auth/attach"):
                self.assertEqual(payload, {"secret": "b" * 64, "scope": "client"})
                return b'{"token":"private fixture token","session_type":"capsule"}'
            if url.endswith("/api/health"):
                self.assertEqual(token, "private fixture token")
                return json.dumps({"version": self.manifest["old"]["version"]}).encode()
            self.assertEqual(url, home_url)
            return (directory / self.manifest["initial_home"]["entrypoint"]).read_bytes()
        return home, directory, process, status, identities, executables, response

    def test_initial_home_matches_signed_controller_live_generation_and_private_attach(self):
        home, directory, process, status, identities, executables, response = self.initial_home_fixture("http://[::1]:8090/home/")
        observer.cli_admit_home_support(self.root, self.manifest)
        manager = SimpleNamespace(roots={}, providers={}, observe_providers=unittest.mock.Mock())
        with patch.object(observer, "cli_process_identity", side_effect=identities.get), \
             patch.object(observer, "cli_process_executable", side_effect=executables.get), \
             patch.object(observer, "cli_home_response", side_effect=response), patch.object(observer, "lock_state", return_value="held"):
            proof = observer.cli_observe_initial_home(manager, self.manifest, home, process, status)
            approved = dict(status, id="approved", new_version=self.manifest["new"]["version"])
            stage = directory / ".tmpfixture"
            for phase in ("downloading", "verifying"):
                def updates():
                    yield from (status, dict(approved, phase="staging"), dict(approved, phase=phase))
                    (stage / "bin").mkdir(parents=True)
                    (stage / "bin/ipfs-provider").write_bytes(b"incomplete")
                    yield dict(approved, phase=phase)
                    shutil.copyfile(directory / "bin/ipfs-provider", stage / "bin/ipfs-provider")
                    yield from [dict(approved, phase=phase)] * 2
                with patch.object(observer, "cli_private_json", side_effect=updates()), patch.object(observer.time, "sleep"):
                    stop = unittest.mock.Mock(return_value=0)
                    result = observer.cli_interrupt_update(process, directory, self.manifest, stop)
                    stop.assert_called_once_with()
                    self.assertTrue((stage / "bin/ipfs-provider").is_file(), "stopped before support staging")
                    self.assertEqual(result, ("approved", stage, phase, "bin/ipfs-provider"))
                shutil.rmtree(stage)
            with patch.object(observer, "cli_private_json", return_value=dict(approved, phase="restarting")), self.assertRaises(ValueError):
                observer.cli_interrupt_update(process, directory, self.manifest, lambda: 0)
            restored = dict(approved, phase="restored")
            with self.assertRaises(ValueError):
                observer.cli_observe_initial_home(manager, self.manifest, home, process, restored)
            observer.cli_observe_initial_home(manager, self.manifest, home, process, restored, recovery_id=approved["id"])
        self.assertTrue(proof["authenticated_health"])
        self.assertEqual(proof["home_url"], "http://[::1]:8090/home/")
        self.assertEqual(proof["host"], identities[45002])
        self.assertEqual(proof["home_sha256"], observer.digest(directory / self.manifest["initial_home"]["entrypoint"]))
        self.assertEqual(manager.observe_providers.call_args.args, (identities[45002]["pid"],))
        self.assertNotIn("attach_secret", json.dumps(proof))
        self.assertNotIn("private fixture token", json.dumps(proof))

    def test_initial_home_cleanup_tracks_orphan_gateway_by_birth(self):
        home, _, process, status, identities, executables, response = self.initial_home_fixture()
        host = identities[status["host_pid"]]
        pid = host["pid"]
        for image in ("/proc/self/fd/9", "/tmp/elastos-exec-AbC123/executable"):
            for outcome in ("exited", "survived", "reused"):
                manager = observer.CliProcesses(self.root)
                rows = []
                with self.subTest(image=image, outcome=outcome), \
                     patch.object(observer, "cli_process_identity", side_effect=identities.get), \
                     patch.object(observer, "cli_process_executable", side_effect=executables.get), \
                     patch.object(observer, "cli_home_response", side_effect=response), \
                     patch.object(observer, "lock_state", return_value="held"), \
                     patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
                     patch.object(observer.os, "killpg") as groups, patch.object(observer.os, "kill") as signals, \
                     patch.object(observer.time, "sleep"):
                    observer.cli_observe_initial_home(manager, self.manifest, home, process, status)
                    rows.append({"pid": pid, "parent": 1, "group": pid, "command": image + " home --browser"})
                    orphan = dict(host, parent=1)
                    if outcome == "reused":
                        orphan["start"] = "different"
                    if outcome == "exited":
                        groups.side_effect = lambda *args: rows.clear()
                    with patch.dict(identities, {pid: orphan}):
                        result = manager.cleanup()
                    if outcome == "reused":
                        groups.assert_not_called()
                        signals.assert_not_called()
                        self.assertIn({"pid": pid, "reason": "process identity changed"}, result["ended"])
                    else:
                        groups.assert_any_call(pid, observer.signal.SIGTERM)
                    if outcome == "survived":
                        groups.assert_called_with(pid, observer.signal.SIGKILL)
                        self.assertEqual(result["remaining_pids"], [pid])
                        self.assertEqual(result["errors"], ["owned fixture process remains"])
                    else:
                        self.assertEqual(result["remaining_pids"], [])
                        self.assertEqual(result["errors"], [])

    def test_initial_home_probe_binds_the_no_open_choice(self):
        home, directory, process, status, identities, executables, response = self.initial_home_fixture()
        path = directory / "update-controller/receipt.json"
        receipt = observer.cli_private_json(path)
        receipt["launch"]["args"].append(base64.b64encode(b"--no-open").decode())
        receipt["launch_sha256"] = hashlib.sha256(json.dumps(
            {key: receipt["launch"][key] for key in ("args", "environment", "cwd")},
            separators=(",", ":")).encode()).hexdigest()
        observer.write(path, receipt)
        with patch.object(observer, "cli_process_identity", side_effect=identities.get), \
             patch.object(observer, "cli_process_executable", side_effect=executables.get), \
             patch.object(observer, "cli_home_response", side_effect=response), patch.object(observer, "lock_state", return_value="held"):
            # The option stays in the existing args field and is bound by the launch hash.
            manager = SimpleNamespace(roots={}, providers={}, observe_providers=unittest.mock.Mock())
            proof = observer.cli_observe_initial_home(manager, self.manifest, home, process, status, no_open=True)
            self.assertTrue(proof["authenticated_health"])
            with self.assertRaisesRegex(ValueError, "launch receipt differs"):
                observer.cli_observe_initial_home(SimpleNamespace(roots={}), self.manifest,
                                                  home, process, status)

    def test_initial_home_admission_requires_signed_native_support_and_preservation(self):
        self.initial_home_fixture()
        observer.cli_admit_home_support(self.root, self.manifest)
        for target in ("bin/ipfs-provider", "bin/kubo"):
            for refusal in ("missing", "substituted", "nonexecutable", "unpreserved"):
                with self.subTest(target=target, refusal=refusal):
                    changed = json.loads(json.dumps(self.manifest))
                    if refusal == "missing":
                        del changed["consumer"]["files"][target]
                        changed["initial_home"]["files"].remove(target)
                    elif refusal == "substituted":
                        changed["consumer"]["files"][target] = changed["consumer"]["files"]["bin/localhost-provider"]
                    elif refusal == "nonexecutable":
                        changed["files"][changed["consumer"]["files"][target]]["mode"] = 0o600
                    else:
                        changed["preserve"]["support"].remove(target)
                    with self.assertRaisesRegex(ValueError, "support.*incomplete|signed native Home support"):
                        observer.cli_admit_home_support(self.root, changed)

    def test_home_qualification_and_admission_match_activation_resolution_and_refusals(self):
        self.initial_home_fixture()
        for scope, path in (("qualified", self.root / "support/components.json"),
                            ("signed", self.root / self.manifest["publications"]["old"]["components"])):
            original = path.read_bytes()
            for case, accepted in (("missing", False), ("substituted", False), ("wrong component path", False),
                                   ("wrong selected path", False), ("missing platform", False),
                                   ("alias conflicts with wildcard", False), ("alias precedes wildcard", True),
                                   ("direct precedes alias", True), ("direct refusal precedes alias", False),
                                   ("null path uses component", True), ("empty path", False)):
                with self.subTest(scope=scope, case=case):
                    registry = json.loads(original)
                    if case == "missing":
                        del registry["external"]["home"]
                    elif case == "substituted":
                        registry["external"]["home"] = registry["external"]["localhost-provider"]
                    elif case == "wrong component path":
                        registry["external"]["home"]["install_path"] = "capsules/sibling"
                        del registry["external"]["home"]["platforms"]["*"]["install_path"]
                    elif case == "wrong selected path":
                        registry["external"]["home"]["platforms"]["*"]["install_path"] = "capsules/sibling"
                    elif case == "missing platform":
                        registry["external"]["home"]["platforms"] = {}
                    else:
                        platforms = registry["external"]["home"]["platforms"]
                        if case == "alias conflicts with wildcard":
                            platforms["aarch64-darwin"] = {"install_path": "capsules/sibling"}
                        elif case == "alias precedes wildcard":
                            platforms["aarch64-darwin"] = {"install_path": "capsules/home"}
                            platforms["*"]["install_path"] = "capsules/sibling"
                        elif case == "direct precedes alias":
                            platforms["darwin-arm64"] = {"install_path": "capsules/home"}
                            platforms["aarch64-darwin"] = {"install_path": "capsules/sibling"}
                        elif case == "direct refusal precedes alias":
                            platforms["darwin-arm64"] = {"install_path": "capsules/sibling"}
                            platforms["aarch64-darwin"] = {"install_path": "capsules/home"}
                        else:
                            platforms["*"]["install_path"] = None if case == "null path uses component" else ""
                    observer.write(path, registry)
                    def admit():
                        if scope == "qualified":
                            return observer.cli_qualified_home(self.root / "support", "darwin-arm64")
                        return observer.cli_admit_home_support(self.root, self.manifest)
                    if accepted:
                        admit()
                    else:
                        with self.assertRaisesRegex(ValueError, "Home activation binding"):
                            admit()
            path.write_bytes(original)
        observer.cli_admit_home_support(self.root, self.manifest)

    def test_v3_update_preserves_keys_records_and_staged_bundles(self):
        home, directory, *_ = self.initial_home_fixture()
        self.manifest["preserve"]["support"] = ["fixture-tools"]
        for relative in ("ElastOS/System/Auth/recovery-archive.key.enc", "ElastOS/SystemServices/Wallet/wallet-key.hex",
                         "ElastOS/SystemServices/Wallet/wallet-key.enc",
                         "ElastOS/System/Auth/bundle-revocations.json", "ElastOS/System/Auth/agent-records.json",
                         "capsules/by-cid/example/nested/note: 🐚"):
            with self.subTest(relative=relative):
                path = directory / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"original")
                before = observer.cli_home_snapshot(self.manifest, home)
                path.write_bytes(b"changed")
                self.assertNotEqual(observer.cli_home_snapshot(self.manifest, home), before)
                path.write_bytes(b"original")
                self.assertEqual(observer.cli_home_snapshot(self.manifest, home), before)
                path.unlink()
                self.assertNotEqual(observer.cli_home_snapshot(self.manifest, home), before)

    def test_signed_worker_is_required_only_on_the_new_side(self):
        worker = "elastos-component-worker"
        root = Path(__file__).resolve().parents[1]
        self.assertIn(worker, observer.cli_json(root / "elastos/trusted-code.json")["host_programs"])
        self.assertIn(worker, observer.CLI_NATIVE_SETUP)
        old = {"external": {name: {} for name in observer.CLI_PREVIOUS_COMPONENTS if name != worker}}
        self.assertNotIn(worker, observer.cli_previous_components(old))
        old["external"][worker] = {}
        self.assertIn(worker, observer.cli_previous_components(old))

    def test_the_old_helper_comes_from_the_published_release_only(self):
        self.assertEqual(observer.CLI_PREVIOUS_ONLY, ("shell",))
        self.assertFalse(set(observer.CLI_PREVIOUS_ONLY) & set(observer.CLI_SETUP_COMPONENTS))
        published = {"external": {name: {} for name in observer.CLI_PREVIOUS_COMPONENTS}}
        self.assertNotIn("shell", observer.cli_previous_components(published))
        published["external"]["shell"] = {}
        self.assertIn("shell", observer.cli_previous_components(published))
        # The desktop's package of before, which has a page.
        self.assertFalse(set(observer.CLI_PREVIOUS_PAGES) & {*observer.CLI_SETUP_COMPONENTS, *observer.cli_json(
            Path(__file__).resolve().parents[1] / "components.json")["external"]})
        self.assertNotIn("home-gui", observer.cli_previous_components(published))
        published["external"]["home-gui"] = {}
        self.assertIn("home-gui", observer.cli_previous_components(published))

    def test_the_journeys_releases_bring_the_desktop_that_home_draws(self):
        root = Path(__file__).resolve().parents[1]
        profile = observer.cli_json(root / "components.json")["profiles"]["home"]["components"]
        packages = [observer.cli_json(path) for name in profile for path in [root / "capsules" / name / "capsule.json"] if path.is_file()]
        desktops = [one["name"] for one in packages if "elastos.shell.gui" in [row["id"] for row in one.get("interfaces", [])]]
        self.assertEqual(desktops, ["home-desk"])
        for name in desktops:
            self.assertIn(name, observer.CLI_SETUP_COMPONENTS)
            self.assertIn(name, observer.CLI_SEALED_CAPSULES)
            self.assertIn(name, observer.CLI_OPTIONAL_ON_PREVIOUS)  # no release before this source has it

    def test_a_home_after_the_first_update_is_asked_for_the_old_helper(self):
        home = self.root / "after-update"
        program = home / observer.CLI_DATA / "bin/shell"
        program.parent.mkdir(parents=True)
        self.assertEqual(observer.cli_old_helpers(home), [])
        program.write_bytes(b"the helper of 2.0.2")
        self.assertEqual(observer.cli_old_helpers(home), ["shell"])
        program.unlink()
        program.symlink_to(home / "nowhere")  # also a name that leads nowhere is something left behind
        self.assertEqual(observer.cli_old_helpers(home), ["shell"])

    def test_live_hop_requires_all_five_v3_paths_before_crash(self):
        home, directory, *_ = self.initial_home_fixture()
        self.manifest["preserve"]["support"] = ["fixture-tools"]
        paths = [directory / name for name in observer.CLI_V3_DATA]
        paths[-1] /= "example/browser/note: 🐚"
        for path in paths:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture")
        def snapshot():
            return observer.cli_home_snapshot(self.manifest, home)["preserved"]["data"]
        before = snapshot()
        for key in observer.CLI_V3_DATA[:2]:
            before.pop(key)
        # The passphrase replaces the open wallet key, exactly once.
        with self.assertRaisesRegex(ValueError, "open wallet key"):
            observer.cli_check_v3_data(dict(before), snapshot(), cutover=True)
        opened = directory / observer.CLI_OPEN_WALLET_KEY
        opened.write_bytes(b"fixture")
        before[observer.CLI_OPEN_WALLET_KEY] = snapshot()[observer.CLI_OPEN_WALLET_KEY]
        with self.assertRaisesRegex(ValueError, "open wallet key"):
            observer.cli_check_v3_data(dict(before), snapshot(), cutover=True)
        opened.unlink()
        with self.assertRaisesRegex(ValueError, "^Home lost or changed v3 update data$"):
            observer.cli_check_v3_data(dict(before), snapshot())
        observer.cli_check_v3_data(before, snapshot(), cutover=True)
        self.assertEqual(before, snapshot())
        opened.write_bytes(b"fixture")
        with self.assertRaisesRegex(ValueError, "open wallet key"):
            observer.cli_check_v3_data(before, snapshot())
        opened.unlink()
        for path in paths:
            for fault in ("changed", "empty", "absent"):
                with self.subTest(path=path, fault=fault):
                    if fault == "absent":
                        path.unlink()
                    else:
                        path.write_bytes(b"changed" if fault == "changed" else b"")
                    with self.assertRaisesRegex(ValueError, "^Home lost or changed v3 update data$"):
                        observer.cli_check_v3_data(before if fault == "changed" else snapshot(), snapshot())
                    path.write_bytes(b"fixture")
        self.assertEqual(observer.cli_check_v3_data(before, snapshot()), list(observer.CLI_V3_DATA))
        incomplete = dict(before)
        incomplete.pop(observer.CLI_ARCHIVE_KEY)
        incomplete.pop(observer.CLI_V3_DATA[2])
        with self.assertRaisesRegex(ValueError, "^Home lost or changed v3 update data$"):
            observer.cli_check_v3_data(incomplete, snapshot(), cutover=True)
        self.assertNotIn(observer.CLI_ARCHIVE_KEY, incomplete)

    def test_initial_home_snapshot_preserves_ipfs_provider_and_kubo_bytes(self):
        home, directory, _, _, _, _, _ = self.initial_home_fixture()
        before = observer.cli_home_snapshot(self.manifest, home)
        for target in ("bin/ipfs-provider", "bin/kubo"):
            with self.subTest(target=target):
                path = directory / target
                original = path.read_bytes()
                self.assertEqual(before["preserved"]["support"][target], {".": observer.digest(path)})
                path.write_bytes(b"changed signed support")
                self.assertNotEqual(observer.cli_home_snapshot(self.manifest, home), before)
                path.write_bytes(original)

    @contextlib.contextmanager
    def private_exec_copy(self, root, suffix, content=b"old"):
        directory = root / ("elastos-exec-" + suffix)
        directory.mkdir(mode=0o700, parents=True)
        image = directory / "executable"
        image.write_bytes(content)
        image.chmod(0o500)
        lock = directory / ".exec-copy.lock"
        with lock.open("xb") as stream:
            lock.chmod(0o600)
            observer.fcntl.flock(stream, observer.fcntl.LOCK_SH | observer.fcntl.LOCK_NB)
            yield image, stream

    def test_initial_home_accepts_held_macos_controller_and_host_copies(self):
        home, _, process, status, identities, _, response = self.initial_home_fixture()
        manager = SimpleNamespace(roots={}, providers={}, observe_providers=unittest.mock.Mock())
        root = self.root / "Temp space: 🍎"
        alias = self.root / "alias"
        alias.symlink_to(root)
        with self.private_exec_copy(root, "Aa1bB2") as (controller, _), \
             self.private_exec_copy(root, "Xx8yY9") as (host, _), \
             patch.object(sys, "platform", "darwin"), patch.object(tempfile, "gettempdir", return_value=str(alias)), \
             patch.object(observer, "cli_process_identity", side_effect=identities.get), \
             patch.object(observer, "cli_process_executable", side_effect={45001: str(controller), 45002: str(host)}.get), \
             patch.object(observer, "cli_census", return_value=[]), patch.object(observer, "lock_state", return_value="held"), \
             patch.object(observer, "cli_home_response", side_effect=response):
            proof = observer.cli_observe_initial_home(manager, self.manifest, home, process, status)
        self.assertTrue(proof["authenticated_health"])
        self.assertEqual(manager.providers, {45002: identities[45002]["start"]})
        manager.observe_providers.assert_called_once_with(45002)

    def test_a_journey_can_have_a_temporary_folder_of_its_own(self):
        self.assertNotIn("TMPDIR", observer.cli_environment(self.root))
        with patch.object(observer, "CLI_OWN_TEMP", str(self.root)):
            self.assertEqual(observer.cli_environment(self.root)["TMPDIR"], str(self.root))
            self.assertEqual(observer.cli_home_temp_dir(), self.root.resolve())

    def test_only_an_older_updater_may_miss_the_lock_of_its_copy(self):
        """2.0.2 does not know the lock, so it cannot hold it when a newer Home starts it from a private copy."""
        knows, older = b"new .exec-copy.lock", b"old"
        with patch.object(sys, "platform", "darwin"), patch.object(tempfile, "gettempdir", return_value=str(self.root)):
            for number, (content, handed_over, held, change, matches) in enumerate((
                    (older, True, False, None, True), (older, True, True, None, True), (knows, True, True, None, True),
                    (older, False, False, None, False), (knows, True, False, None, False),
                    (older, True, False, "bytes", False), (older, True, False, "mode", False))):
                with self.subTest(number=number), self.private_exec_copy(self.root, f"Cop{number:03d}", content) as (image, lock):
                    binding = {"bytes": len(content), "sha256": hashlib.sha256(content if change != "bytes" else b"bad").hexdigest()}
                    if change == "mode":
                        image.chmod(0o700)
                    if not held:
                        observer.fcntl.flock(lock, observer.fcntl.LOCK_UN)
                    with patch.object(observer, "cli_process_executable", return_value=str(image)):
                        self.assertEqual(observer.cli_executable_matches(1, "/elsewhere", binding, handed_over=handed_over), matches)

    def test_initial_home_refuses_invalid_private_copy_before_attach(self):
        home, _, process, status, identities, installed, _ = self.initial_home_fixture()
        manager = SimpleNamespace(roots={}, providers={}, observe_providers=unittest.mock.Mock())
        paths = dict(installed)

        def refused(pid, path):
            paths[pid] = str(path)
            with self.assertRaisesRegex(ValueError, "^controller or owned Home child identity differs: ") as error:
                observer.cli_observe_initial_home(manager, self.manifest, home, process, status)
            self.assertNotIn(str(self.root), str(error.exception))
            detail = json.loads(str(error.exception).split(": ", 1)[1])
            self.assertEqual(detail["executable_matches"], {"controller": pid != 45001, "host": pid != 45002})
            paths[pid] = installed[pid]

        with patch.object(sys, "platform", "darwin"), patch.object(tempfile, "gettempdir", return_value=str(self.root)), \
             patch.object(observer, "cli_process_identity", side_effect=identities.get), \
             patch.object(observer, "cli_process_executable", side_effect=paths.get), \
             patch.object(observer, "cli_census", return_value=[]), patch.object(observer, "cli_home_response") as attach:
            with self.private_exec_copy(self.root, "ABC123", b"bad") as (image, _):
                refused(45001, image)
                refused(45002, image)
            with self.private_exec_copy(self.root, "abc124", b"old!") as (image, _):
                refused(45002, image)
            with self.private_exec_copy(self.root / "foreign", "AbC125") as (image, _):
                refused(45002, image)
                link = self.root / image.parent.name
                link.symlink_to(image.parent)
                refused(45002, link / image.name)
            for suffix in ("", "12345", "1234567", "abc_12", "é12345", "abc?12", "abc#12"):
                with self.subTest(suffix=suffix), self.private_exec_copy(self.root, suffix) as (image, _):
                    refused(45002, image)
            with self.private_exec_copy(self.root, "AbC126") as (image, stream):
                lock = Path(stream.name)
                with patch.object(sys, "platform", "linux"):
                    refused(45002, image)
                with patch.object(observer, "cli_process_executable", side_effect=[ValueError("private"), str(image)]):
                    refused(45001, installed[45001])
                binding = self.manifest["files"][self.manifest["publications"]["old"]["binary"]]
                with patch.dict(binding, bytes=image.stat().st_size - 1):
                    refused(45002, image)
                for path in ("", "::1", "EXECUTABLE", "Executable", "executables", "execUtable",
                             "executable?", "executable#", "/executable", "./executable", "../elastos-exec-AbC126/executable"):
                    refused(45002, str(image.parent) + "/" + path)
                for path, mode in ((image.parent, 0o755), (image, 0o700), (lock, 0o644)):
                    original = path.stat().st_mode
                    path.chmod(mode)
                    refused(45002, image)
                    path.chmod(original)
                real_fstat = os.fstat
                for path in (image.parent, image, lock):
                    def foreign_owner(fd):
                        info = real_fstat(fd)
                        if info.st_ino == path.stat().st_ino:
                            return SimpleNamespace(st_uid=info.st_uid + 1, st_mode=info.st_mode,
                                                   st_nlink=info.st_nlink, st_size=info.st_size,
                                                   st_ino=info.st_ino, st_dev=info.st_dev)
                        return info
                    with self.subTest(owner=path.name), patch.object(os, "fstat", side_effect=foreign_owner):
                        refused(45002, image)
                real_flock = observer.fcntl.flock
                def replace_during_probe(fd, flags):
                    replacement = image.with_suffix(".replacement")
                    shutil.copy(image, replacement)
                    replacement.replace(image)
                    return real_flock(fd, flags)
                with patch.object(observer.fcntl, "flock", side_effect=replace_during_probe):
                    refused(45002, image)
                def grow_during_probe(fd, flags):
                    image.chmod(0o700)
                    image.write_bytes(b"old!")
                    image.chmod(0o500)
                    return real_flock(fd, flags)
                with patch.object(observer.fcntl, "flock", side_effect=grow_during_probe):
                    refused(45002, image)
                image.chmod(0o700)
                image.write_bytes(b"old")
                image.chmod(0o500)
                for path in (image, lock):
                    other = path.with_suffix(".other")
                    os.link(path, other)
                    refused(45002, image)
                    path.unlink()
                    path.symlink_to(other)
                    refused(45002, image)
                    path.unlink()
                    other.rename(path)
                observer.fcntl.flock(stream, observer.fcntl.LOCK_UN)
                refused(45002, image)
                lock.unlink()
                refused(45002, image)
            attach.assert_not_called()
            manager.observe_providers.assert_not_called()
            self.assertEqual(manager.providers, {})
            self.assertEqual(manager.roots, {})

    def test_system_restarts_match_each_macos_copy_to_its_release(self):
        home, directory, _, _, identities, installed, _ = self.initial_home_fixture()
        binary = Path(installed[45002])
        self.manifest["next"] = {"version": "3.0.1"}
        self.manifest["publications"]["next"] = {"binary": self.add("next-bin", b"next")}
        runtime_log = directory / "update-controller/runtime.log"
        runtime_log.touch()
        stage = self.root / "home-system"
        def browser_poll():
            for marker, name in (("controller-updated", "updated"), ("controller-next-updated", "post-update-item")):
                if (stage / (marker + ".json")).exists() and not (stage / (name + ".json")).exists():
                    observer.write(stage / (name + ".json"), {})
        browser = SimpleNamespace(poll=browser_poll)
        crashes = unittest.mock.Mock()
        def spawn(*args):
            for name in ("up-to-date", "new-offer", "data-rollback", "retry-offer", "data-cutover", "looked-cutover", "looked-next",
                         "updater-offer", "updater-from-before",
                         "refused", "installer-required", "tampered-offer", "installer-offer",
                         "next-offer", "next-updated"):
                observer.write(stage / (name + ".json"), {})
            return browser
        manager = SimpleNamespace(output=self.root, roots={}, spawn=spawn, observe_providers=unittest.mock.Mock(),
                                  command=unittest.mock.Mock(return_value={"exit": 0}),
                                  text=unittest.mock.Mock(return_value="elastos " + self.manifest["new"]["version"] + "\n"))
        def observe(release):
            if release in ("cutover", "next"):
                binary.write_bytes(b"new" if release == "cutover" else b"next")
                runtime_log.write_text("did-provider capsule from fixture")
        keys = directory / "ElastOS/System/Auth"
        keys.mkdir(parents=True, exist_ok=True)
        (keys / "recovery-archive.key.enc").write_text("{}")
        updaters = [self.manifest["files"][self.manifest["publications"]["old"]["binary"]]["sha256"]]
        def fresh_start():
            updaters.append(self.manifest["files"][self.manifest["publications"]["new"]["binary"]]["sha256"])
        def record(path):
            if path.name == "receipt.json":
                return {"controller_sha256": updaters[-1]}
            if path.name != "status.json":
                return {"pid": 45002, "generation": "same"}
            return next(records)
        first = {"phase": "updated", "current_version": self.manifest["new"]["version"], "host_pid": 45002}
        second = {"phase": "updated", "current_version": "3.0.1", "host_pid": 45002}
        records = iter([dict(first, phase="restarting"), dict(first, current_version="old"), first, first, first,
                        {"phase": "failed"}, {"phase": "failed", "message": observer.CLI_INSTALL_COMMAND},
                        first, second, second])
        ticks = []
        def advance(_):
            ticks.append(None)
            self.assertLessEqual(len(ticks), 5, "browser never received the controller result")
        with self.private_exec_copy(self.root, "new123", b"new") as (new, _), \
             patch.object(observer.time, "sleep", side_effect=advance), \
             self.private_exec_copy(self.root, "nxt123", b"next") as (following, _), \
             patch.object(sys, "platform", "darwin"), patch.object(tempfile, "gettempdir", return_value=str(self.root)), \
             patch.dict(os.environ, PLAYWRIGHT_BROWSERS_PATH="fixture"), patch.object(shutil, "which", return_value="node"), \
             patch.object(observer, "cli_process_identity", side_effect=identities.get), \
             patch.object(observer, "cli_process_executable", side_effect=[str(new), str(following)]) as samples, \
             patch.object(observer, "cli_private_json", side_effect=record), patch.object(observer, "cli_verify_setup_support"), \
             patch.object(observer, "cli_home_snapshot", return_value={}), patch.object(observer, "files", return_value={}), \
             patch.object(observer, "cli_install_gateway"), patch.object(observer, "source_for_home", side_effect=lambda home:
                 {"installed_version": self.manifest[binary.read_text()]["version"]}):
            proof, _ = observer.cli_home_system_journey(manager, self.manifest, home, lambda phase: None,
                                                        self.root, observe, lambda: None, crashes, fresh_start=fresh_start)
        self.assertEqual(len(updaters), 2)
        self.assertEqual(proof["updater_from_before"],
                         {"update_kept_back": True, "keys_unchanged": True, "replaced_by_fresh_start": True})
        crashes.assert_called_once_with(unittest.mock.ANY)
        manager.command.assert_called_once_with([str(binary), "--version"], unittest.mock.ANY, home, "cutover-version")
        manager.text.assert_called_once_with("cutover-version")
        self.assertEqual(proof["host"], identities[45002])
        self.assertEqual(len(ticks), 5)
        self.assertEqual(samples.call_args_list, [unittest.mock.call(45002)] * 2)

    def test_system_controller_deadline_reports_both_versions_before_cutover(self):
        self.check_controller_deadline(f"ready {self.manifest['old']['version']}")

    def test_system_controller_deadline_reports_missing_status_before_cutover(self):
        self.check_controller_deadline("status absent", missing=True)

    def test_system_controller_rejects_invalid_status_before_cutover(self):
        self.check_controller_deadline("invalid status", invalid="{")

    def test_system_controller_rejects_incomplete_status_before_cutover(self):
        self.check_controller_deadline("invalid status", invalid='{"phase":"updated"}')

    def test_system_controller_rejects_non_object_status_before_cutover(self):
        self.check_controller_deadline("invalid status", invalid="[]")

    def check_controller_deadline(self, expected, *, missing=False, invalid=None):
        home, data, *_ = self.initial_home_fixture()
        if missing:
            (data / "update-controller/status.json").unlink()
        if invalid is not None:
            (data / "update-controller/status.json").write_text(invalid)
        self.manifest["next"] = {"version": "3.0.1"}
        self.manifest["publications"]["next"] = {"binary": self.add("next-bin", b"next")}
        (data / "update-controller/runtime.log").touch()
        stage = self.root / "home-system"
        now = 0
        def spawn(*args):
            for name in ("up-to-date", "new-offer", "data-rollback", "retry-offer"):
                observer.write(stage / (name + ".json"), {})
            return SimpleNamespace(poll=lambda: None)
        def expire(_):
            nonlocal now
            self.assertEqual(now, 0)
            now = 481
        manager = SimpleNamespace(output=self.root, roots={}, spawn=spawn)
        observations = []
        with patch.dict(os.environ, PLAYWRIGHT_BROWSERS_PATH="fixture"), \
             patch.object(shutil, "which", return_value="node"), \
             patch.object(observer.time, "monotonic", side_effect=lambda: now), \
             patch.object(observer.time, "sleep", side_effect=expire), self.assertRaises(ValueError) as error:
            observer.cli_home_system_journey(manager, self.manifest, home, lambda phase: None,
                                             self.root, observations.append, lambda: None, lambda reached: None)
        self.assertIn(f"expected controller updated {self.manifest['new']['version']}, observed "
                      f"{expected}, browser stage updated absent or stopped", str(error.exception))
        self.assertEqual(now, 0 if invalid is not None else 481)
        self.assertEqual(observations, ["before", "rollback"])
        self.assertFalse((stage / "controller-updated.json").exists())

    def test_initial_home_names_a_system_error_without_its_path(self):
        home, _, _, _, _, _, _ = self.initial_home_fixture()

        def spawn(*_):
            raise OSError(errno.EMFILE, os.strerror(errno.EMFILE), str(home))

        with patch.object(observer, "cli_port_released"), self.assertRaises(ValueError) as refused:
            observer.cli_initial_home(SimpleNamespace(roots={}, spawn=spawn), self.manifest, home)
        said = str(refused.exception)
        self.assertRegex(said, rf"^fixture operation failed \(OSError EMFILE, {os.strerror(errno.EMFILE)}, in .*, "
                               r"steps cli_initial_home:\d+ > start:\d+\); controller exit None$")
        self.assertNotIn(str(home), said)

    def test_initial_home_reports_wrong_parent_before_stop(self):
        home, directory, process, _, identities, _, _ = self.initial_home_fixture()
        identities[45002]["parent"] = 999
        rows = [*identities.values(), {"pid": 45003, "parent": 45002, "group": 45003, "command": "private args"},
                {"pid": 45004, "parent": 1, "group": 45004, "command": "unrelated"}]
        process.wait = unittest.mock.Mock(return_value=0)
        manager = SimpleNamespace(roots={}, spawn=lambda *args: process, signal_process=unittest.mock.Mock())

        def census():
            manager.signal_process.assert_not_called()
            return rows

        with patch.object(observer, "cli_process_identity", side_effect=identities.get) as sample, \
             patch.object(observer, "cli_port_released"), patch.object(observer, "cli_census", side_effect=census), \
             patch.object(observer.time, "time_ns", side_effect=[101, 102, 103]), \
             self.assertRaises(ValueError) as refused:
            observer.cli_initial_home(manager, self.manifest, home)
        self.assertEqual(sample.call_args_list, [unittest.mock.call(45001), unittest.mock.call(45002)])
        self.assertNotIn(str(directory / "update-controller/runtime"), manager.roots)
        manager.signal_process.assert_called_once_with(45001, observer.signal.SIGTERM, group=True)
        process.wait.assert_called_once_with(timeout=35)
        prefix = "controller or owned Home child identity differs: "
        self.assertTrue(str(refused.exception).startswith(prefix), str(refused.exception))
        message, cleanup = str(refused.exception).rsplit("; ", 1)
        self.assertEqual(cleanup, "controller exit 0")
        detail = json.loads(message[len(prefix):])
        self.assertEqual(detail["expected"], {"controller_pid": 45001, "controller_start": "macos:100:12",
                                              "controller_group": 45001, "host_pid": 45002,
                                              "host_parent": 45001, "host_group": 45002})
        self.assertEqual(detail["controller"], identities[45001])
        self.assertEqual(detail["host"], identities[45002])
        self.assertEqual(detail["executable_matches"], {"controller": None, "host": None})
        self.assertEqual((detail["release"], detail["phase"]), ("old", "ready"))
        self.assertEqual(detail["sample_ns"], {"controller": 101, "host": 102, "tree": 103})
        self.assertEqual(detail["tree"], [{k: row[k] for k in ("pid", "parent", "group")} for row in rows[:3]])
        self.assertNotIn("private args", str(refused.exception))
        self.assertEqual(detail["omitted"], 0)

    def test_initial_home_identity_refusal_survives_census_failure(self):
        home, _, process, status, identities, executables, _ = self.initial_home_fixture()
        for fault in ("controller absent", "host absent", "controller group", "host group", "controller pid",
                      "controller start", "controller executable", "host executable", "private status", "private pid"):
            with self.subTest(fault=fault):
                live, paths, reported = copy.deepcopy(identities), dict(executables), dict(status, phase="restored")
                if fault.endswith("absent"):
                    del live[45001 if fault.startswith("controller") else 45002]
                elif fault.endswith("group"):
                    live[45001 if fault.startswith("controller") else 45002]["group"] = 999
                elif fault.endswith("executable"):
                    paths[45001 if fault.startswith("controller") else 45002] = "/private/foreign"
                elif fault == "controller pid":
                    reported["controller_pid"] = 999
                elif fault == "private pid":
                    reported["controller_pid"] = "private text"
                    reported["phase"] = "private phase"
                else:
                    reported["controller_start"] = "macos:2:3" if fault == "controller start" else "private text"
                with patch.object(observer, "cli_process_identity", side_effect=live.get), \
                     patch.object(observer, "cli_process_executable", side_effect=paths.get), \
                     patch.object(observer, "cli_census", side_effect=subprocess.TimeoutExpired("private args", 5)), \
                     self.assertRaisesRegex(ValueError, "^controller or owned Home child identity differs: ") as refused:
                    observer.cli_observe_initial_home(SimpleNamespace(roots={}), self.manifest, home, process, reported,
                                                      recovery_id="approved")
                self.assertNotIn("private", str(refused.exception))
                detail = json.loads(str(refused.exception).split(": ", 1)[1])
                self.assertEqual(detail["tree"], "unavailable")
                self.assertEqual(detail["phase"], "other" if fault == "private pid" else "restored")
                self.assertEqual(detail["controller"], live.get(45001))
                self.assertEqual(detail["host"], live.get(45002))
                self.assertEqual(detail["expected"]["controller_start"],
                                 "invalid" if fault == "private status" else reported["controller_start"])
                self.assertEqual(detail["expected"]["controller_pid"],
                                 "invalid" if fault == "private pid" else reported["controller_pid"])
                if fault.endswith("executable"):
                    self.assertEqual(detail["executable_matches"], {"controller": False, "host": True}
                                     if fault == "controller executable" else {"controller": True, "host": False})

    def test_initial_home_bounds_identity_failure_tree(self):
        home, _, process, status, identities, _, _ = self.initial_home_fixture()
        status["controller_start"] = "linux:01234567-89ab-cdef-0123-456789abcdef:123"
        rows = [*identities.values(), *({"pid": n, "parent": n - 1, "group": 45002} for n in range(45003, 45034))]
        with patch.object(observer, "cli_process_identity", side_effect=identities.get), \
             patch.object(observer, "cli_census", return_value=rows), \
             self.assertRaisesRegex(ValueError, "^controller or owned Home child identity differs: ") as refused:
            observer.cli_observe_initial_home(SimpleNamespace(roots={}), self.manifest, home, process, status)
        detail = json.loads(str(refused.exception).split(": ", 1)[1])
        self.assertEqual(detail["expected"]["controller_start"], status["controller_start"])
        self.assertEqual([row["pid"] for row in detail["tree"]], list(range(45001, 45033)))
        self.assertEqual(detail["omitted"], 1)

    def test_initial_home_refuses_substituted_signed_receipt_or_child_generation(self):
        home, directory, process, status, identities, executables, response = self.initial_home_fixture()
        receipt_path = directory / "update-controller/receipt.json"
        receipt = observer.read(receipt_path)
        coords_path = directory / "gateway-runtime-coords.json"
        coords = observer.read(coords_path)
        for refusal in ("signed release", "launch intent", "executable", "parent", "birth", "generation", "served bytes"):
            with self.subTest(refusal=refusal):
                changed_receipt, changed_status, changed_coords = (json.loads(json.dumps(value)) for value in (receipt, status, coords))
                changed_identities = {key: dict(value) for key, value in identities.items()}
                changed_executables = dict(executables)
                if refusal == "signed release":
                    changed_receipt["signed_controller_release"] = base64.b64encode(b"foreign release").decode()
                elif refusal == "launch intent":
                    changed_receipt["launch"]["args"] = [base64.b64encode(b"serve").decode()]
                elif refusal == "executable":
                    changed_executables[45001] = str(home / ".local/bin/elastos")
                elif refusal == "parent":
                    changed_identities[45002]["parent"] = 999
                elif refusal == "birth":
                    changed_status["controller_start"] = "macos:2:3"
                elif refusal == "generation":
                    changed_coords["generation"] = "c" * 32
                observer.write(receipt_path, changed_receipt)
                observer.write(coords_path, changed_coords)
                def reply(url, *args, **kwargs):
                    return b"foreign Home" if refusal == "served bytes" and url.endswith("/home/") else response(url, *args, **kwargs)
                with patch.object(observer, "cli_process_identity", side_effect=changed_identities.get), \
                     patch.object(observer, "cli_process_executable", side_effect=changed_executables.get), \
                     patch.object(observer, "cli_home_response", side_effect=reply), patch.object(observer, "lock_state", return_value="held"), \
                     self.assertRaises(ValueError):
                    observer.cli_observe_initial_home(SimpleNamespace(roots={}), self.manifest, home, process, changed_status)

    def test_qualified_home_refuses_unpinned_or_escaping_support_before_signing(self):
        support = self.qualified_home_support()
        provider = support / "bin/localhost-provider"
        provider.write_bytes(b"substituted provider")
        with self.assertRaisesRegex(ValueError, "provider binding"):
            observer.cli_qualified_home(support, "darwin-arm64")
        provider.write_bytes(b"localhost-provider")
        extra = support / "capsules/home/browser/uninventoried.js"
        extra.write_bytes(b"unqualified script")
        with self.assertRaisesRegex(ValueError, "asset closure"):
            observer.cli_qualified_home(support, "darwin-arm64")
        extra.unlink()
        extra.symlink_to(self.root / "manifest.json")
        with self.assertRaisesRegex(ValueError, "symlink|escapes"):
            observer.cli_qualified_home(support, "darwin-arm64")

    def test_initial_home_owner_stop_preserves_data_and_proves_all_owned_absence(self):
        home, directory, process, status, identities, executables, response = self.initial_home_fixture()
        shutil.rmtree(directory / "installation")
        running = True
        captured = []
        process.poll = lambda: None if running else 0
        def wait(timeout):
            self.assertEqual(timeout, 35)
            process.returncode = 0
            return 0
        process.wait = wait
        def stop(pid, sig):
            nonlocal running
            self.assertEqual((pid, sig), (45001, observer.signal.SIGTERM))
            running = False
            (directory / "gateway-runtime-coords.json").unlink()
        def spawn(argv, env, cwd, label):
            captured.append((argv, env, cwd, label))
            self.installed_metadata_fixture(home)
            return process
        manager = SimpleNamespace(roots={}, providers={}, spawn=spawn, observe_providers=unittest.mock.Mock(),
                                  signal_process=lambda pid, sig, group=False: observer.os.killpg(pid, sig))
        real_observe = observer.cli_observe_initial_home
        def observe(*args):
            with patch.object(observer, "lock_state", return_value="held"):
                return real_observe(*args)
        with patch.object(observer, "cli_process_identity", side_effect=lambda pid: identities.get(pid) if running else None), \
             patch.object(observer, "cli_process_executable", side_effect=executables.get), \
             patch.object(observer, "cli_home_response", side_effect=response), patch.object(observer, "cli_observe_initial_home", side_effect=observe), \
             patch.object(observer, "cli_port_released") as ports, patch.object(observer, "cli_census", return_value=[]), \
             patch.object(observer, "lock_state", return_value="released"), patch.object(observer.os, "killpg", side_effect=stop):
            proof = observer.cli_initial_home(manager, self.manifest, home, {"status": "failed"})
        self.assertEqual(proof["status"], "passed")
        self.assertTrue(proof["cleanup"]["reaped"] and proof["cleanup"]["data_preserved"])
        self.assertTrue(proof["desktop_opener"]["suppressed"])
        self.assertEqual(ports.call_count, 5)
        argv, env, cwd, label = captured[0]
        self.assertEqual(argv[1:], ["home", "--browser"])
        self.assertEqual(env["PATH"].split(":")[0], str(directory / "fixture-tools"))
        self.assertEqual(env["ELASTOS_CARRIER_MDNS"], "0")
        if sys.platform == "darwin":
            self.assertEqual(env.get("TMPDIR"), str(Path(tempfile.gettempdir()).resolve()))

    def test_initial_home_refuses_foreign_consumed_authority_before_spawn(self):
        home, directory, _, _, _, _, _ = self.initial_home_fixture()
        self.installed_metadata_fixture(home, "new")
        manager = SimpleNamespace(roots={}, spawn=unittest.mock.Mock())
        with self.assertRaisesRegex(ValueError, "installed metadata differs from signed old release"):
            observer.cli_initial_home(manager, self.manifest, home)
        manager.spawn.assert_not_called()
        shutil.rmtree(directory / "installation")
        (directory / observer.CLI_PUBLISHER / "release.json").write_bytes(b"substituted legacy release")
        with self.assertRaisesRegex(ValueError, "legacy metadata differs from signed old release"):
            observer.cli_initial_home(manager, self.manifest, home)
        manager.spawn.assert_not_called()

    def test_published_home_needs_its_own_disk_reserve_before_it_starts(self):
        # The published release starts Home without its update controller unless its Runtime
        # copy and receipt fit with a fixed 2 GiB kept free, whatever the volume size; the
        # journey refuses plainly instead of waiting for a controller that never comes.
        home, _, _, _, _, _, _ = self.initial_home_fixture()
        manifest = {**self.manifest, "previous": {}}
        enough = (home / ".local/bin/elastos").stat().st_size + 256 * 1024 + 2 * 1024**3
        for total in (8 * 1024**3, 1000 * 1024**3):
            for free, refused in ((enough - 1, True), (enough, False)):
                with self.subTest(total=total, free=free):
                    manager = SimpleNamespace(roots={}, spawn=unittest.mock.Mock(side_effect=RuntimeError("spawned")))
                    with patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=total, free=free)), \
                         patch.object(observer, "cli_port_released"), \
                         self.assertRaisesRegex(Exception, "plus its 2 GB reserve" if refused else "spawned"):
                        observer.cli_initial_home(manager, manifest, home)
                    self.assertEqual(manager.spawn.called, not refused)

    def test_initial_home_failure_paths_stop_owner_and_retain_refusals(self):
        home, directory, _, status, identities, _, _ = self.initial_home_fixture()
        coords_path = directory / "gateway-runtime-coords.json"
        coords = observer.read(coords_path)
        sentinel = directory / "state/value"
        original = sentinel.read_bytes()
        for refusal in ("readiness", "readiness nonzero CI", "readiness nonzero operator", "readiness nonzero local", "readiness missing CI log",
                        "owned group", "held lock", "listener", "user data", "live metadata", "shutdown metadata", "publisher"):
            with self.subTest(refusal=refusal):
                running = True
                observer.write(coords_path, coords)
                coords_path.chmod(0o600)
                sentinel.write_bytes(original)
                self.installed_metadata_fixture(home)
                self.installed_metadata_fixture(home, consumed=False)
                process = SimpleNamespace(pid=45001, returncode=None, poll=lambda: None if running else 0)
                def wait(timeout):
                    process.returncode = 1 if "nonzero" in refusal else 0
                    return process.returncode
                process.wait = wait
                def stop(pid, sig):
                    nonlocal running
                    self.assertEqual((pid, sig), (45001, observer.signal.SIGTERM))
                    running = False
                    coords_path.unlink()
                    if refusal == "user data":
                        sentinel.write_bytes(b"changed user data")
                    if refusal == "shutdown metadata":
                        (directory / "installation/release.json").write_bytes(b"changed consumed release")
                    if refusal == "publisher":
                        (directory / observer.CLI_PUBLISHER / "release.json").write_bytes(b"changed publication")
                def observe(*args):
                    if refusal.startswith("readiness"):
                        raise ValueError("injected initial readiness refusal")
                    if refusal == "live metadata":
                        (directory / "installation/release.json").write_bytes(b"changed consumed release")
                    return {"status": "passed", "controller": identities[45001], "host": identities[45002],
                            "home_url": coords["home_url"], "api_url": coords["api_url"]}
                def port(value):
                    if refusal == "listener" and not running:
                        raise ValueError("initial Home listener survives shutdown")
                manager = SimpleNamespace(roots={}, spawn=lambda *args: process,
                                          signal_process=lambda pid, sig, group=False: observer.os.killpg(pid, sig))
                manifest = dict(self.manifest)
                evidence = {}
                if "nonzero" in refusal:
                    manager.output = self.root
                    (self.root / "initial-home-start.stdout").write_bytes(b"fixture Home output")
                    (self.root / "initial-home-start.stderr").write_text("x" * 5000 + "\nprivate controller cause")
                    manifest["proof_scope"] = "ci-rehearsal" if refusal.endswith("CI") else "local-rehearsal" if refusal.endswith("local") else "production-positive"
                if "missing" in refusal:
                    manager.output = self.root
                    for stream in ("stdout", "stderr"):
                        (self.root / ("initial-home-start." + stream)).unlink(missing_ok=True)
                with patch.object(observer, "cli_observe_initial_home", side_effect=observe), \
                     patch.object(observer, "cli_process_identity", return_value=None), patch.object(observer, "cli_port_released", side_effect=port), \
                     patch.object(observer, "lock_state", return_value="held" if refusal == "held lock" else "released"), \
                     patch.object(observer, "cli_census", return_value=[{"group": 45002}] if refusal == "owned group" else []), \
                     patch.object(observer.os, "killpg", side_effect=stop) as killed, self.assertRaises(ValueError) as raised:
                    observer.cli_initial_home(manager, manifest, home, evidence)
                self.assertFalse(running)
                self.assertEqual(process.returncode, 1 if "nonzero" in refusal else 0)
                if refusal.startswith("readiness"):
                    self.assertTrue(str(raised.exception).startswith("injected initial readiness refusal"))
                if "nonzero" in refusal:
                    self.assertIn("controller exit 1", str(raised.exception))
                    self.assertEqual("private controller cause" in str(raised.exception), refusal.endswith("CI"))
                    self.assertLess(len(str(raised.exception)), 1200)
                    for stream in ("stdout", "stderr"):
                        self.assertEqual(evidence["controller_" + stream + "_sha256"],
                                         observer.digest(self.root / ("initial-home-start." + stream)))
                if "missing" in refusal:
                    self.assertIn("CI controller diagnostic is unavailable", str(raised.exception))
                killed.assert_called_once()

    def test_private_json_reopens_replaced_checkpoints_at_most_three_times(self):
        real_fstat = os.fstat
        replacement = self.root / "next.tmp"
        for relative in ("update-controller/status.json", ".elastos.update-journal.json"):
            path = self.root / relative
            path.parent.mkdir(exist_ok=True)
            for changes, mode in ((2, 0o600), (3, 0o600), (1, 0o644)):
                self.write_private(path, {"version": 0})

                def publish(fd):
                    if checked.call_count <= changes:
                        self.write_private(replacement, {"version": checked.call_count})
                        replacement.chmod(mode)
                        replacement.replace(path)
                    return real_fstat(fd)

                with self.subTest(path=relative, changes=changes, mode=mode), patch.object(os, "fstat", side_effect=publish) as checked:
                    if changes == 2:
                        self.assertEqual(observer.cli_private_json(path), {"version": 2})
                    else:
                        with self.assertRaisesRegex(ValueError, "ownership"):
                            observer.cli_private_json(path)
                    self.assertEqual(checked.call_count, min(changes + 1, 3))

    def test_a_replaced_record_is_read_as_soon_as_its_name_leads_to_the_new_file(self):
        directory = self.root / "update-controller"
        directory.mkdir()
        path, replacement = directory / "status.json", directory / "next.tmp"
        self.write_private(path, {"version": 1})
        self.write_private(replacement, {"version": 2})
        retired = os.open(path, os.O_RDONLY)
        self.addCleanup(os.close, retired)
        replacement.replace(path)
        old, real_open, real_lstat = os.fstat(retired), os.open, os.lstat
        self.assertEqual(old.st_nlink, 0)
        # What Linux does for a moment after a rename: the name still leads to the retired file.
        for moment in (1, 5, None):
            looks = []

            def over():
                return moment is not None and len(looks) >= moment

            def look(name):
                looks.append(name)
                return real_lstat(name) if over() else old

            clock = iter(range(1000)) if moment is None else None
            with self.subTest(moment=moment), patch.object(observer.os, "lstat", side_effect=look), \
                    patch.object(observer.os, "open", side_effect=lambda *args: real_open(*args) if over() else os.dup(retired)) as opened, \
                    patch.object(observer.time, "monotonic", side_effect=clock.__next__ if clock else observer.time.monotonic):
                if moment is None:
                    with self.assertRaisesRegex(ValueError, "ownership"):
                        observer.cli_private_json(path)
                else:
                    self.assertEqual(observer.cli_private_json(path), {"version": 2})
                self.assertEqual(opened.call_count, 3 if moment is None else 2)

    def test_controller_replaces_status_between_open_and_fstat(self):
        directory = self.root / "update-controller"
        directory.mkdir()
        path = directory / "status.json"
        replacement = directory / "next.tmp"
        real_open = os.open

        def open_during_publish(*args):
            descriptor = real_open(*args)
            if replacement.exists():
                replacement.replace(path)
                self.assertEqual(os.fstat(descriptor).st_nlink, 0)
            return descriptor

        for mode in (0o600, 0o644):
            with self.subTest(mode=mode):
                path.write_text('{"phase":"ready"}')
                path.chmod(0o600)
                replacement.write_text('{"phase":"downloading"}')
                replacement.chmod(mode)
                with patch.object(observer.os, "open", side_effect=open_during_publish) as opened:
                    if mode == 0o600:
                        self.assertEqual(observer.cli_private_json(path), {"phase": "downloading"})
                    else:
                        with self.assertRaisesRegex(ValueError, "ownership"):
                            observer.cli_private_json(path)
                    self.assertEqual(opened.call_count, 2)

    def test_private_json_refuses_replaced_non_checkpoint_without_retry(self):
        real_fstat = os.fstat
        for relative in ("status.json", "update-controller/active-request.json", "host-process.lock",
                         "update-controller/STATUS.JSON", "update-controller/Status.json",
                         "update-controllers/status.json", "updateController/status.json",
                         ".elastos.update-journals.json", ".elastos.updateJournal.json",
                         ".elastos.update-journal.json?", ".elastos.update-journal.json#"):
            path = self.root / relative
            path.parent.mkdir(exist_ok=True)
            self.write_private(path, {"version": 0})
            replacement = self.root / "next.tmp"
            self.write_private(replacement, {"version": 1})

            def publish(fd):
                if replacement.exists():
                    replacement.replace(path)
                return real_fstat(fd)

            with self.subTest(path=relative), patch.object(os, "fstat", side_effect=publish) as checked:
                with self.assertRaisesRegex(ValueError, "^private Home record ownership or bound differs$"):
                    observer.cli_private_json(path, private=relative != "host-process.lock")
                self.assertEqual(checked.call_count, 1)

    def test_crash_poll_reopens_a_replaced_journal_twice_and_skips_retirement(self):
        path = self.root / ".elastos.update-journal.json"
        real_open = os.open
        def replace(*args):
            fd = real_open(*args)
            if not replacements:
                return fd
            mode = replacements.pop()
            if mode:
                temp = path.with_suffix(".tmp")
                temp.write_text('{"restart":{"phase":"candidate_running"}}')
                temp.chmod(mode)
                temp.replace(path)
            else:
                path.unlink()
            return fd
        for modes in ([0o600], [0o644], [0o600] * 3, [None]):
            replacements = modes.copy()
            path.write_text('{"restart":{"phase":"stale"}}')
            path.chmod(0o600)
            with self.subTest(modes=modes), patch.object(observer.os, "open", side_effect=replace) as opened:
                if modes == [None]:
                    self.assertEqual(observer.cli_restart_record(path), {})
                elif modes == [0o600]:
                    self.assertEqual(observer.cli_private_json(path)["restart"], {"phase": "candidate_running"})
                else:
                    with self.assertRaisesRegex(ValueError, "^private Home record ownership or bound differs$"):
                        observer.cli_private_json(path)
                self.assertEqual(opened.call_count, 3 if len(modes) == 3 else 2)
        self.assertEqual(observer.cli_restart_record(path), {})
        path.write_text('{"restart":{"phase":"candidate_running"}}')
        path.chmod(0o600)
        self.assertEqual(observer.cli_restart_record(path), {"phase": "candidate_running"})
        path.write_bytes(b" " * 65537)
        with self.assertRaisesRegex(ValueError, "^private Home record ownership or bound differs$"):
            observer.cli_restart_record(path)
        path.unlink()
        path.symlink_to(self.root / "missing")
        with self.assertRaises(OSError):
            observer.cli_restart_record(path)
        path.unlink()
        for name in (".ELASTOS.UPDATE-JOURNAL.JSON", ".elastos.update-Journal.json", ".elastos.update-journals.json",
                     "updateJournal.json", ".elastos.update-journal.json?", ".elastos.update-journal.json#",
                     "last-rollback.json", "receipt.json"):
            path = self.root / name
            path.write_text("{}")
            path.chmod(0o600)
            replacements = [0o600]
            with self.subTest(name=name), patch.object(observer.os, "open", side_effect=replace) as opened:
                with self.assertRaisesRegex(ValueError, "^private Home record ownership or bound differs$"):
                    observer.cli_private_json(path)
                self.assertEqual(opened.call_count, 1)
            path.unlink()

    def test_crash_signal_requires_the_same_live_journal_until_deadline(self):
        binary = self.root / "elastos"
        binary.write_bytes(b"fixture")
        phase = observer.CLI_SYSTEM_PHASE
        manifest = {phase: {"version": "3.0.1"}, "new": {"version": "3.0.0"},
                    "publications": {phase: {"binary": "runtime"}}, "files": {"runtime": {"sha256": observer.digest(binary)}}}
        plan = {"candidate_version": "3.0.1", "previous_version": "3.0.0"}
        record = {"phase": "candidate_running", "plan": plan, "pid": 43, "process_start": "born"}
        owner = SimpleNamespace(pid=42, poll=lambda: None)
        child = {"pid": 43, "parent": 42, "group": 43, "start": "born"}
        for case in ("missing", "replaced", "late", "wrong child", "gone", "running"):
            last = {"missing": {}, "replaced": dict(record, phase="candidate_ready")}.get(case, record)
            times = [0, 1, 2, 421 if case == "late" else 3, 421]
            identity = dict(child, parent=99) if case == "wrong child" else child
            with self.subTest(case=case), patch.object(observer, "cli_restart_record", side_effect=[{}, record, last]), \
                    patch.object(observer, "cli_process_identity", return_value=identity), \
                    patch.object(observer, "cli_executable_matches", return_value=True), \
                    patch.object(observer.time, "sleep"), patch.object(observer.time, "monotonic", side_effect=times), \
                    patch.object(observer.CliProcesses, "signal_process", return_value=case != "gone") as signal:
                args = observer.CliProcesses(self.root), manifest, binary, owner, owner
                if case == "running":
                    self.assertEqual(observer.cli_crash_candidate(*args)[0], plan)
                    signal.assert_called_once_with(43, observer.signal.SIGKILL, start="born", group=True)
                else:
                    error = {"wrong child": "candidate differs from the signed update",
                             "gone": "candidate ended or changed before the crash test"}.get(case, "signed update did not start a candidate")
                    with self.assertRaisesRegex(ValueError, "^" + error + "$"):
                        observer.cli_crash_candidate(*args)
                    self.assertEqual(signal.call_count, int(case == "gone"))

    def test_initial_home_response_and_private_records_keep_their_bounds(self):
        with patch.object(observer.urllib.request, "build_opener") as opener:
            reply = opener.return_value.open.return_value.__enter__.return_value
            reply.status = 200
            reply.read.return_value = b"too large"
            with self.assertRaisesRegex(ValueError, "exceeds its bound"):
                observer.cli_home_response("http://127.0.0.1:8090/home/", 2)
            reply.read.assert_called_once_with(3)
            # The failure names the request that Home left without an answer.
            # Python before 3.10 ends such a request with its socket's own error.
            timed_out = [TimeoutError("timed out"), observer.socket.timeout("timed out")]
            for late in timed_out + [observer.urllib.error.URLError(error) for error in timed_out]:
                opener.return_value.open.side_effect = late
                with self.assertRaisesRegex(ValueError, "^Home did not answer /home/ within 2 s$"):
                    observer.cli_home_response("http://127.0.0.1:8090/home/", 2)
            opener.return_value.open.side_effect = ConnectionRefusedError("refused")
            with self.assertRaises(ConnectionRefusedError):
                observer.cli_home_response("http://127.0.0.1:8090/home/", 2)
            self.assertEqual({call.kwargs["timeout"] for call in opener.return_value.open.call_args_list}, {2})
        path = self.root / "private-home-record"
        path.write_bytes(b'{"pid":1,"pid":2}')
        path.chmod(0o600)
        with self.assertRaisesRegex(ValueError, "repeats a field"):
            observer.cli_private_json(path)
        path.write_bytes(b'{"pid":1}')
        path.chmod(0o644)
        with self.assertRaisesRegex(ValueError, "ownership"):
            observer.cli_private_json(path)
        # The host lock follows the person's umask: 0644 is read, group write is refused.
        self.assertEqual(observer.cli_private_json(path, private=False), {"pid": 1})
        path.chmod(0o664)
        with self.assertRaisesRegex(ValueError, "ownership"):
            observer.cli_private_json(path, private=False)
        for value in ("http://localhost:8090/home/", "http://127.0.0.1:8090/home/", "http://[::1]:8090/home/"):
            with self.subTest(accepted=value):
                self.assertEqual(observer.cli_home_base(value, public=True).port, 8090)
        for value in ("https://localhost:8090/home/", "http://example.test:8090/home/", "http://localhost:8090/home/?secret=x",
                      "http://[::1]:8091/home/", "http://[::1]:8090/", "http://[::1]:8090/home/#fragment",
                      "http://owner@[::1]:8090/home/", "http://[::2]:8090/home/"):
            with self.assertRaises(ValueError):
                observer.cli_home_base(value, public=True)

    def test_linux_202_hop_packages_and_admits_both_engines(self):
        recipes = Path(observer.__file__).with_name("release-upstream-recipes.json")
        read = observer.cli_json
        recipe = next(row for row in read(recipes)["recipes"]
                      if row["component"] == "llama-server" and row["platform"] == "linux-amd64")
        archive = self.root / "engine.tar.gz"
        license_text = b"fixture licence"
        recipe["license"]["files"][0]["source"]["checksum"] = "sha256:" + hashlib.sha256(license_text).hexdigest()

        def bundle(program):
            with tarfile.open(archive, "w:gz") as packed:
                for name, raw, mode in (("llama-server", program, 0o755), ("LICENSE", license_text, 0o644)):
                    member = tarfile.TarInfo(recipe["root"] + "/" + name)
                    member.size, member.mode = len(raw), mode
                    packed.addfile(member, io.BytesIO(raw))
            recipe["source"]["checksum"] = "sha256:" + observer.digest(archive)

        def inputs(path):
            return {"recipes": [copy.deepcopy(recipe)]} if path == recipes else read(path)

        with patch.dict(os.environ, V3_ENGINE_ARCHIVE=str(archive)), patch.object(observer, "cli_json", inputs):
            bundle(b"old")
            old = observer.cli_engine_package(self.root)
            bundle(b"new")
            generated, manifest = self.assert_generated_signed_fixture(target_version="3.0.0", engine=old)
            archive.write_bytes(b"wrong engine")
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                observer.cli_engine_package(self.root / "bad")

        for view in observer.cli_support_views(manifest):
            side = view["support_of"]
            artifacts = view["setup"]["artifacts"]
            relative = artifacts[observer.CLI_ENGINE_ARCHIVE]
            path = generated / view["publications"][side]["components"]
            components = read(path)
            row = components["external"]["llama-server"]["platforms"]["linux-amd64"]
            self.assertEqual(row["executable_checksum"], "sha256:" + hashlib.sha256(side.encode()).hexdigest())
            self.assertEqual(row["checksum"], "sha256:" + observer.digest(generated / relative))
            self.assertNotIn("llama-server", components["profiles"]["home"]["components"])
            with patch.dict(row, release_path="other.tar.gz"), self.assertRaisesRegex(ValueError, "signed engine archive differs"):
                observer.write(path, components)
                observer.cli_admit_setup(generated, view)
            observer.write(path, components)
            with patch.dict(artifacts), self.assertRaisesRegex(ValueError, "setup artifact closure"):
                del artifacts[observer.CLI_ENGINE_ARCHIVE]
                observer.cli_admit_setup(generated, view)
            for record, key, value in ((manifest["files"][relative], "sha256", "0" * 64),
                                       (manifest["files"][relative], "bytes", 1),
                                       (manifest["holder"]["content"], row["cid"], "other")):
                with self.subTest(side=side, key=key), patch.dict(record, {key: value}), \
                        self.assertRaisesRegex(ValueError, "signed engine archive differs"):
                    observer.cli_admit_setup(generated, view)

    def test_generator_uses_explicit_disposable_keys_and_real_signature_admission(self):
        self.assert_generated_signed_fixture()

    def test_local_generator_binds_reference_and_keeps_key_support_and_signature_gates(self):
        self.assert_generated_signed_fixture("local-rehearsal:" + "a" * 40 + ":UP-03-test")

    def test_a_handed_on_bundle_cid_is_used_and_cargo_is_not_asked(self):
        self.assert_generated_signed_fixture(ready_helper=True)

    def test_generator_preserves_qualified_localhost_metadata_archive_and_complete_setup_closure(self):
        self.assert_generated_signed_fixture(metadata=True)

    def test_local_build_receipt_is_refused_by_ci_generation_and_keys_are_removed(self):
        self.assert_generated_signed_fixture(foreign_build=True)

    def v3_start(self):
        pin = observer.cli_previous_pin()
        # Once the live pin reaches v3, keep testing the historical jump from a supported fixture.
        if observer.cli_version_order(pin["version"]) >= observer.cli_version_order("3.0.0"):
            pin["version"] = observer.CLI_SYSTEM_INSTALLS_CHANGED_SUPPORT
        path = self.root / "v3-pin.json"
        observer.write(path, pin)
        override = patch.object(observer, "CLI_PREVIOUS_PIN", path)
        override.start()
        self.addCleanup(override.stop)
        return pin["version"]

    def test_v3_generation_and_admission_bind_the_target_to_the_build(self):
        generated, manifest = self.assert_generated_signed_fixture(target_version="3.0.0")
        old = observer.cli_support_view(manifest, "old")["consumer"]["files"]
        for path in observer.CLI_V3_DATA[:2]:  # Home locks its own keys after cutover.
            self.assertNotIn(path, old)
        self.assertRegex((generated / old[observer.CLI_OPEN_WALLET_KEY]).read_text(), r"\A[0-9a-f]{64}\n\Z")
        for path in (observer.CLI_OPEN_WALLET_KEY, *observer.CLI_V3_DATA[2:4]):
            self.assertIn(path, old)
            self.assertGreater((generated / old[path]).stat().st_size, 0)
        bundle = "capsules/by-cid/bafyearlierapp"
        for file in ("capsule.json", "asks-nothing.component.wasm"):
            self.assertIn(bundle + "/" + file, old)
        self.assertEqual(observer.cli_json(generated / old[bundle + "/capsule.json"])["name"], "earlier-app")
        self.assertEqual(observer.cli_json(generated / old[bundle + ".sig.json"])["signer_did"], manifest["signer_did"])
        self.assertEqual(manifest["target_version"], "3.0.0")
        self.assertEqual(manifest["next"]["version"], "3.0.1")
        config = observer.cli_json(generated / "fixture.json")
        config["immutable"]["sha256"] = observer.digest(generated / "manifest.json")
        observer.write(generated / "fixture.json", config)
        with patch.dict(observer.os.environ, {"ELASTOS_CI_FIXTURE_MANIFEST_SHA256": config["immutable"]["sha256"],
                                              "ELASTOS_CI_FIXTURE_REFERENCE": ""}):
            for operation, args in (("inspect", []), ("run", [str(self.root / "unused")])):
                argv = ["observer", operation, str(generated / "fixture.json"), *args, "--target-version", "3.0.1"]
                with self.subTest(operation=operation), patch.object(observer.sys, "argv", argv), patch.object(observer.os, "umask"), \
                        patch.object(observer.signal, "signal"), contextlib.redirect_stderr(io.StringIO()) as error:
                    self.assertEqual(observer.main(), 2)
                    self.assertIn("configured hop target version differs", error.getvalue())
        for fault in ("signed head", "missing", "manifest", "build"):
            changed = copy.deepcopy(manifest)
            if fault == "signed head":
                changed["publications"]["unsigned-rollback"]["head"] = manifest["publications"]["old"]["head"]
            elif fault == "build":
                path = generated / manifest["build"]
                observer.write(path, {**observer.cli_json(path), "target_version": "2.0.3"})
                changed["files"][manifest["build"]].update(sha256=observer.digest(path), bytes=path.stat().st_size)
            elif fault == "missing":
                del changed["target_version"]
            else:
                changed["target_version"] = "3.0.1"
            observer.write(generated / "manifest.json", changed)
            sha = config["immutable"]["sha256"] = observer.digest(generated / "manifest.json")
            with self.subTest(fault=fault), patch.dict(observer.os.environ, {
                    "ELASTOS_CI_FIXTURE_MANIFEST_SHA256": sha, "ELASTOS_CI_FIXTURE_REFERENCE": ""}), \
                    self.assertRaisesRegex(ValueError, "unsigned rollback" if fault == "signed head" else "target version"):
                observer.cli_admit(config)

    def assert_generated_signed_fixture(self, local_rehearsal=None, foreign_build=False, metadata=False, target_version=None,
                                        ready_helper=False, engine=None):
        platform = "linux-amd64" if engine else "darwin-arm64"
        system, machine = ("linux", "x86_64") if engine else ("darwin", "arm64")
        spec = importlib.util.spec_from_file_location("fixture_records_test", Path(__file__).with_name("release-fixture-records.py"))
        records_module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(records_module)
        helper = self.root / "bundle-cid-unit-fixture"
        helper.write_text("#!/bin/sh\nprintf '%s\\n' '" + ("b" + base64.b32encode(b"\x01\x55\x12\x20" + hashlib.sha256(b"folder").digest()).decode().lower().rstrip("=")) + "'\n")
        helper.chmod(0o700)
        records_module.bundle_helper = lambda: helper
        if ready_helper:  # as on a machine that only tries programs: no crates, so Cargo builds nothing there
            records_module.bundle_helper = lambda: self.fail("Cargo was asked for a program that was handed on")
            stage = patch.object(records_module, "stage_bundle_helper", side_effect=lambda source: Path(shutil.copy2(source, self.root / "staged")))
            staged = stage.start()
            self.addCleanup(stage.stop)
            self.addCleanup(lambda: staged.assert_called_once_with(helper))
        context = patch.object(observer, "fixture_records_module", return_value=records_module, create=True)
        context.start()
        self.addCleanup(context.stop)

        # Fake command delivery exercises generation; existing RFC 8032 test
        # signing supplies valid signatures to the actual installer verifier.
        # This proves observer admission only, and reports harness-self-test.
        native = self.root / "native"
        if engine:
            native.write_bytes(b"\x7fELF\x02\x01" + bytes(10) + b"\x02\x00\x3e\x00")
        else:
            native.write_bytes(b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16)
        next_runtime = self.root / "next-runtime"
        next_runtime.write_bytes(native.read_bytes() + b"next version")
        system_runtime = self.root / "system-runtime"
        system_runtime.write_bytes(native.read_bytes() + b"System-applied version")
        build_receipt = self.root / "build-receipt.json"
        source = {"commit": "a" * 40, "tree": "a" * 40}
        old, new, following = (self.v3_start(), target_version, "3.0.1") if target_version else ("0.7.1", "0.7.2", "0.7.3")
        if engine:
            old = "2.0.2"
        previous, published_source = self.previous_release(native, old, engine)
        observer.write(build_receipt, {"schema": "elastos.update-hop.build/v1", "source": source, "target_version": new,
            "command": list(observer.CLI_BUILD_COMMAND),
            "status": "passed", "cleanup": {"passed": True}, **{name: {"source": binary_source, "version": version,
            "sha256": observer.digest(path), "version_environment": environment} for name, path, version, binary_source, environment in (
                ("old", native, old, published_source, None), ("new", next_runtime, new, source, new),
                ("next", system_runtime, following, source, following))}})
        if local_rehearsal is not None or foreign_build:
            build = observer.cli_json(build_receipt)
            build.update(proof_scope="local-rehearsal", reference=local_rehearsal or "local-rehearsal:" + "a" * 40 + ":UP-03-test")
            observer.write(build_receipt, build)
        support = self.qualified_home_support(platform=platform)
        metadata_path = self.qualified_localhost_metadata(support) if metadata else None
        generated = self.root / "generated"
        real_run, key_paths = observer.subprocess.run, []
        def command(argv, **kwargs):
            versions = {name: f"elastos {version}\n".encode() for name, version in
                        (("elastos", old), ("elastos-next", new), ("elastos-system", following))}
            if Path(argv[0]).name in versions:
                if argv[1] == "--version":
                    return subprocess.CompletedProcess(argv, 0, versions[Path(argv[0]).name], b"")
                if argv[1] == "stage-bundle":
                    self.assertEqual(sorted(path.name for path in Path(argv[2]).iterdir()), ["asks-nothing.component.wasm", "capsule.json"])
                    return subprocess.CompletedProcess(argv, 0, b'{"cid":"bafyearlierapp"}', b"")
                self.assertEqual(argv[1], "sign-payload")
                key = Path(argv[argv.index("--key") + 1])
                key_paths.append(key)
                self.assertEqual(key.stat().st_mode & 0o777, 0o600)
                domain = argv[argv.index("--domain") + 1]
                if domain == "elastos.capsule.bundle.v1":
                    self.assertEqual(kwargs["input"], b"bafyearlierapp")
                    payload = kwargs["input"].decode()  # Only the mock signer accepts JSON here.
                else:
                    payload = json.loads(kwargs["input"])
                signed = signing_fixture.sign_envelope(payload, domain, bytes.fromhex(key.read_text()))
                return subprocess.CompletedProcess(argv, 0, json.dumps({field: signed[field] for field in ("signature", "signer_did")}).encode(), b"")
            if Path(argv[0]).name == "kubo":
                repo = Path(kwargs["env"]["IPFS_PATH"])
                if argv[1] == "init":
                    (repo / "blocks").mkdir(parents=True)
                    return subprocess.CompletedProcess(argv, 0, b"", b"")
                if "-r" in argv:
                    folder = Path(argv[-1])
                    one = [word for word in argv[:-1] if word != "-r"]
                    lines = [f"added {command([*one, str(path)], **kwargs).stdout.decode().strip()} {folder.name}/{path.name}\n"
                             for path in sorted(folder.iterdir())]
                    return subprocess.CompletedProcess(argv, 0, "".join([*lines, f"added bafyfolder {folder.name}\n"]).encode(), b"")
                raw = Path(argv[-1]).read_bytes()
                codec, block = 0x55, raw
                if "--raw-leaves=false" in argv:
                    def varint(value):
                        result = bytearray()
                        while value >= 128:
                            result.append((value & 127) | 128)
                            value >>= 7
                        return bytes(result + bytes([value]))
                    unixfs = b"\x08\x02\x12" + varint(len(raw)) + raw + b"\x18" + varint(len(raw))
                    codec, block = 0x70, b"\x0a" + varint(len(unixfs)) + unixfs
                cid = "b" + base64.b32encode(bytes([1, codec, 0x12, 0x20]) + hashlib.sha256(block).digest()).decode().lower().rstrip("=")
                (repo / "blocks" / cid).write_bytes(block)
                return subprocess.CompletedProcess(argv, 0, (cid + "\n").encode(), b"")
            return real_run(argv, **kwargs)
        environment = {"CI": "true", "GITHUB_ACTIONS": "true", "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "1"}
        if local_rehearsal is not None:
            environment.update(CI="", GITHUB_ACTIONS="", ELASTOS_CI_FIXTURE_REFERENCE="", ELASTOS_CI_FIXTURE_SCOPE="")
        def git(argv, **kwargs):
            return "" if argv[1] == "status" else "a" * 40 + "\n"
        with patch.dict(observer.os.environ, environment), \
             patch.object(observer.sys, "platform", system), patch.object(observer.platform, "machine", return_value=machine), \
             patch.object(observer.subprocess, "run", side_effect=command), patch.object(observer.subprocess, "check_output", side_effect=git):
            if foreign_build:
                with self.assertRaisesRegex(ValueError, "hop build proof scope differs"):
                    observer.cli_generate_hop(generated, native, next_runtime, system_runtime, build_receipt, support, previous)
                self.assertTrue(key_paths)
                self.assertTrue(all(not path.exists() for path in key_paths))
                self.assertFalse((generated / "generator").exists())
                return
            receipt = observer.cli_generate_hop(generated, native, next_runtime, system_runtime, build_receipt, support, previous,
                                                local_rehearsal, metadata_path, target_version=target_version,
                                                **({"bundle_cid": helper} if ready_helper else {}))
        self.assertEqual(receipt["proof_scope"], "local-rehearsal" if local_rehearsal is not None else "ci-rehearsal")
        if local_rehearsal is not None:
            self.assertEqual(receipt["reference"], local_rehearsal)
        self.assertTrue(receipt["keys_removed"])
        self.assertTrue(key_paths)
        self.assertTrue(all(not path.exists() for path in key_paths))
        self.assertFalse((generated / "generator").exists())
        generated_manifest = observer.cli_json(generated / "manifest.json")
        for phase, publication in generated_manifest["publications"].items():
            if phase in ("old", "unsigned-rollback"):
                continue
            release = observer.cli_json(generated / publication["release"])
            components = observer.cli_json(generated / publication["components"])
            actual = release["payload"]["capsule_records_v2"]
            expected = records_module.signer().capsule_record_payloads(
                components, release["signer_did"], release["payload"]["version"])
            self.assertEqual([record["payload"] for record in actual], list(expected))
            self.assertEqual([record["payload"] for record in release["payload"]["capsule_records"]],
                             [records_module.signer().v1_capsule_record_payload(payload) for payload in expected])
            self.assertTrue(actual)
            # As a real release: both apps for agents are in it with their mark, and the publisher says that an agent may run as them.
            said = release["payload"]["agent_apps"]
            self.assertEqual([app["payload"] for app in said],
                             list(records_module.signer().agent_app_payloads(components, expected, release["signer_did"])))
            self.assertEqual([app["payload"]["name"] for app in said], ["agent-host", "helper"])
            for record in actual:
                self.assertEqual(record["signer_did"], release["signer_did"])
                self.assertEqual(record["payload"]["schema"], "elastos.capsule.record/v2")
                self.assertTrue(record["payload"]["bundle_cid"])
        observer.cli_admit_model_fixture(generated, generated_manifest)
        model_fixture = generated_manifest["model_fixture"]
        if local_rehearsal is not None:
            self.assertTrue((generated / model_fixture["files"]["PROVENANCE.md"]).read_text().startswith("Owned local rehearsal fixture"))
            config_path = generated / generated_manifest["consumer"]["files"]["config/fixture.json"]
            self.assertEqual(observer.cli_json(config_path)["owner"], "isolated local rehearsal")
        catalogue_path = generated / generated_manifest["publications"]["old"]["catalogue"]
        original_catalogue = catalogue_path.read_bytes()
        for refusal in ("empty entries", "missing publication time", "closure digest", "missing package file", "holder CID"):
            with self.subTest(model_refusal=refusal):
                changed = json.loads(json.dumps(generated_manifest))
                catalogue = json.loads(original_catalogue)
                if refusal == "empty entries":
                    catalogue["payload"]["entries"] = []
                elif refusal == "missing publication time":
                    del catalogue["payload"]["published_at"]
                elif refusal == "closure digest":
                    catalogue["payload"]["entries"][0]["object_manifest"]["content_digest"] = "sha256:" + "0" * 64
                elif refusal == "missing package file":
                    del changed["model_fixture"]["files"]["LICENSE"]
                else:
                    cid = changed["files"][model_fixture["package"]]["cid"]
                    del changed["holder"]["content"][cid]
                observer.write(catalogue_path, catalogue)
                with self.assertRaises(ValueError):
                    observer.cli_admit_model_fixture(generated, changed)
        catalogue_path.write_bytes(original_catalogue)
        self.assertEqual(set(generated_manifest["publications"]), {*observer.CLI_PHASES, observer.CLI_SYSTEM_PHASE, "unsigned-rollback"})
        unsigned = generated_manifest["publications"]["unsigned-rollback"]
        pinned = generated_manifest["publications"]["old"]
        for key in ("head", "release"):
            envelope = observer.cli_json(generated / unsigned[key])
            self.assertEqual(set(envelope), {"payload"})
            self.assertEqual(envelope["payload"]["version"], old)
            cid = generated_manifest["files"][unsigned[key]]["cid"]
            self.assertEqual(generated_manifest["holder"]["content"][cid], unsigned[key])
            observer.cli_metadata_cid(cid, (generated / unsigned[key]).read_bytes())
        self.assertEqual(observer.cli_json(generated / unsigned["release"])["payload"],
                         observer.cli_json(generated / pinned["release"])["payload"])
        self.assertFalse(observer.cli_release_binds_holder(generated, generated_manifest, "unsigned-rollback",
                         observer.digest(generated / pinned["binary"]), observer.digest(generated / pinned["components"])))
        components = observer.cli_json(generated / generated_manifest["publications"]["new"]["components"])
        qualified = observer.cli_json(support / "components.json")
        if metadata:
            selected = observer.cli_localhost_metadata_info(components["external"]["localhost-provider"], platform)
            original = observer.cli_localhost_metadata_info(qualified["external"]["localhost-provider"], platform)
            self.assertEqual({key: value for key, value in selected.items() if key not in ("cid", "bundle_cid")}, original)
            relative = generated_manifest["setup"]["artifacts"][observer.CLI_LOCALHOST_METADATA]
            self.assertEqual((generated / relative).read_bytes(), metadata_path.read_bytes())
            expected = observer.cli_localhost_metadata_files(metadata_path.read_bytes(), original)
            self.assertEqual(generated_manifest["setup"]["localhost_metadata"]["files"], sorted(expected))
            self.assertEqual({target: generated_manifest["files"][generated_manifest["consumer"]["files"][target]]["mode"]
                              for target in expected}, {target: 0o600 for target in expected})
        # Home answers "Home target not found" for WalletConnect without a project number that fits the package's program.
        program = observer.CLI_CONNECTOR.replace("connector.json", "reown-appkit.js")
        source = Path(observer.__file__).resolve().parents[1]
        for release, reviewed in (("new", source / program), ("old", previous / "support" / program)):
            relative = observer.cli_support_view(generated_manifest, release)["setup"]["artifacts"]["wallet-walletconnect.tar.gz"]
            with observer.tarfile.open(generated / relative) as archive:
                member = archive.getmember(observer.CLI_CONNECTOR.removeprefix("capsules/"))
                connector = json.loads(archive.extractfile(member).read())
                self.assertEqual(program.removeprefix("capsules/") in archive.getnames(), release == "old", release)
            self.assertEqual(connector, {"schema": "elastos.walletconnect.connector/v1", "project_id": "published-project",
                "sdk_package": "@walletconnect/ethereum-provider", "sdk_version": "2.23.9",
                "sdk_sha256": observer.digest(reviewed)}, release)
        consumer_data = generated / "copied-consumer" / observer.CLI_DATA
        observer.cli_copy(generated, generated_manifest, generated_manifest["consumer"]["files"], consumer_data)
        self.assertEqual(components["external"]["home"]["platforms"][platform]["release_path"], "home.tar.gz")
        # Published like a release: an empty capsules map, so `update` cannot evict a refreshed capsule.
        self.assertEqual(components["capsules"], {})
        entries = observer.cli_capsule_entries(generated, generated_manifest, components)
        home_activation = observer.cli_home_activation_descriptor(components, platform)
        active_home = consumer_data / home_activation["platforms"][platform]["install_path"]
        self.assertTrue(active_home.is_dir())
        copied_home = observer.cli_json(active_home / "capsule.json")
        self.assertEqual(copied_home["name"], "home")
        self.assertEqual(observer.digest(active_home / copied_home["entrypoint"]),
                         entries["home"]["entrypoint_sha256"].removeprefix("sha256:"))
        for name in ("ipfs-provider", "kubo", "localhost-provider"):
            target = "bin/" + name
            relative = generated_manifest["consumer"]["files"][target]
            binding = generated_manifest["files"][relative]
            if name != "localhost-provider":
                self.assertEqual(generated_manifest["holder"]["files"][observer.CLI_DATA + "/" + target], relative)
            self.assertEqual(observer.digest(consumer_data / target), binding["sha256"])
            self.assertTrue((consumer_data / target).stat().st_mode & 0o111)
            self.assertIn(target, observer.cli_setup_files(generated_manifest))
            selected = components["external"][name]["platforms"][platform]
            self.assertEqual(selected["checksum"], "sha256:" + binding["sha256"])
            self.assertEqual(selected["size"], binding["bytes"])
            self.assertEqual(selected["cid"], binding["cid"])
            if "provider_runtime" in qualified["external"][name]:
                self.assertEqual(components["external"][name]["provider_runtime"], qualified["external"][name]["provider_runtime"])
        package_fields = {"cid", "sha256", "size"}
        self.assertEqual({key: value for key, value in entries["home"].items() if key not in package_fields},
                         {key: value for key, value in qualified["capsules"]["home"].items() if key not in package_fields})
        for view in observer.cli_support_views(generated_manifest):
            observer.cli_admit_setup(generated, view)
        self.assertEqual(components["profiles"]["home"]["components"], list(observer.CLI_SETUP_COMPONENTS))
        # A release lists custody outside the Home profile; Home must start without it (#238).
        custody = components["external"]["custody-provider"]["platforms"][platform]
        self.assertNotIn("custody-provider", components["profiles"]["home"]["components"])
        self.assertEqual(custody["checksum"], "sha256:" + observer.digest(support / "bin/custody-provider"))
        self.assertNotIn(custody["cid"], generated_manifest["holder"]["content"])
        self.assertNotIn("bin/custody-provider", generated_manifest["consumer"]["files"])
        old_view = observer.cli_support_view(generated_manifest, "old")
        self.assertTrue(all(generated_manifest["files"][old_view["consumer"]["files"][target]].get("cid")
                            for target in generated_manifest["initial_home"]["files"]))
        native = generated_manifest["files"][generated_manifest["consumer"]["files"]["bin/localhost-provider"]]
        self.assertEqual(components["external"]["localhost-provider"]["platforms"][platform]["cid"], native["cid"])
        # Old is the published release: its Runtime, source, support bytes and installer source.
        publications = generated_manifest["publications"]
        old_components = observer.cli_json(generated / publications["old"]["components"])
        for name in ("helper", "agent-host"):
            self.assertNotIn(name, [*old_components["external"], *old_components["profiles"]["home"]["components"]])
        # Everybody who has the published release has its old helper, and the release after it does not know that program.
        for name in observer.CLI_PREVIOUS_ONLY:
            target = "bin/" + name
            self.assertIn(name, old_components["external"])
            self.assertIn(name, old_components["profiles"]["home"]["components"])
            self.assertEqual(generated_manifest["files"][old_view["consumer"]["files"][target]]["sha256"],
                             observer.digest(previous / "support/bin" / name))
            self.assertIn(target, observer.cli_setup_files(old_view))
            self.assertNotIn(name, [*components["external"], *components["profiles"]["home"]["components"]])
            self.assertNotIn(target, generated_manifest["consumer"]["files"])
        for name in observer.CLI_PREVIOUS_PAGES:
            target = "capsules/" + name + "/browser/index.html"
            self.assertIn(name, old_components["external"])
            self.assertIn(name, old_components["profiles"]["home"]["components"])
            self.assertIn(target, observer.cli_setup_files(old_view))
            self.assertNotIn(name, [*components["external"], *components["profiles"]["home"]["components"]])
            self.assertFalse([file for file in generated_manifest["consumer"]["files"] if file.startswith("capsules/" + name + "/")])
        for name in ("ipfs-provider", "localhost-provider", *observer.CLI_PROTECTED_PROVIDERS):
            self.assertEqual(old_components["external"][name]["platforms"][platform]["checksum"],
                             "sha256:" + observer.digest(previous / "support/bin" / name))
            self.assertNotEqual(old_components["external"][name], components["external"][name])
        self.assertEqual(old_view["consumer"]["files"]["capsules/home/browser/index.html"],
                         generated_manifest["previous"]["support"]["capsules/home/browser/index.html"])
        self.assertEqual(generated_manifest["old"]["source"], published_source)
        self.assertEqual(observer.cli_json(generated / publications["old"]["release"])["payload"]["source"], published_source)
        self.assertEqual(generated_manifest["files"][publications["old"]["binary"]]["sha256"], observer.digest(previous / "elastos"))
        self.assertEqual(observer.cli_installer_metadata(generated / generated_manifest["previous"]["installer"], {}),
                         [generated_manifest["signer_did"], ""])
        # Refusals claim the release after new, so an installed new release must refuse them.
        self.assertEqual({observer.cli_json(generated / publications[case]["release"])["payload"]["version"]
                          for case in observer.CLI_REFUSALS}, {following})
        self.assertNotEqual(generated_manifest["signer_did"], observer.cli_json(generated / generated_manifest["publications"]["wrong-signer-head"]["head"])["signer_did"])
        generated_manifest["proof_kind"] = "harness-self-test"
        observer.write(generated / "manifest.json", generated_manifest)
        config = observer.cli_json(generated / "fixture.json")
        config["immutable"]["sha256"] = observer.digest(generated / "manifest.json")
        admission_environment = {"ELASTOS_CI_FIXTURE_MANIFEST_SHA256": config["immutable"]["sha256"], "ELASTOS_CI_FIXTURE_REFERENCE": ""}
        if local_rehearsal is not None:
            admission_environment.update(CI="", GITHUB_ACTIONS="", ELASTOS_CI_FIXTURE_SCOPE="")
        with patch.dict(observer.os.environ, admission_environment), patch.object(observer.sys, "platform", system), \
             patch.object(observer.subprocess, "check_output", side_effect=git):
            self.assertEqual(observer.cli_admit(config, local_rehearsal)["proof_kind"], "harness-self-test")
        return generated, generated_manifest

    def test_cross_version_admission_requires_the_pinned_release_on_the_old_side(self):
        generated, manifest = self.assert_generated_signed_fixture()
        observer.cli_admit_previous(generated, manifest, {})
        def same_build_old(changed):
            changed["publications"]["old"]["binary"] = changed["publications"]["new"]["binary"]
        def same_source_old(changed):
            changed["old"]["source"] = changed["source"]
        def new_support_as_old(changed):
            changed["previous"]["support"]["bin/ipfs-provider"] = changed["consumer"]["files"]["bin/ipfs-provider"]
        def skipped_release(changed):
            changed["new"]["version"] = "0.7.3"
        def new_components_as_old(changed):
            changed["publications"]["old"]["components"] = changed["publications"]["new"]["components"]
        def new_build_as_system_release(changed):
            changed["publications"]["next"]["binary"] = changed["publications"]["new"]["binary"]
        def system_release_skips_one(changed):
            changed["next"]["version"] = "0.7.4"
        for change in (same_build_old, same_source_old, new_support_as_old, skipped_release, new_components_as_old,
                       new_build_as_system_release, system_release_skips_one):
            with self.subTest(change=change.__name__):
                changed = json.loads(json.dumps(manifest))
                change(changed)
                with self.assertRaises(ValueError):
                    observer.cli_admit_previous(generated, changed, {})

        # Retained v1 fixtures predate both target fields.
        del manifest["target_version"]
        path = generated / manifest["build"]
        build = observer.cli_json(path)
        del build["target_version"]
        observer.write(path, build)
        manifest["files"][manifest["build"]].update(sha256=observer.digest(path), bytes=path.stat().st_size)
        observer.cli_admit_previous(generated, manifest, {})
        with patch.dict(observer.os.environ, {"ELASTOS_UPDATE_HOP_TARGET_VERSION": manifest["new"]["version"]}), \
                self.assertRaisesRegex(ValueError, "target version"):
            observer.cli_admit_previous(generated, manifest, {})

    def test_run_names_a_missing_field_on_stderr_and_leaves_no_result(self):
        # A truncated pin used to raise KeyError, so `run` exited 2 with "required fixture field
        # missing" and no field name; check-result then failed on an absent result.json. This is
        # the real cross-version `run` admission: everything else in the fixture and pin is valid.
        generated, _ = self.assert_generated_signed_fixture()
        pin_path, pin = self.root / "previous-pin.json", observer.cli_json(self.root / "previous-pin.json")
        output = generated / "results"
        observer.write(pin_path, {key: value for key, value in pin.items() if key != "head_cid"})
        argv = ["observer", "run", str(generated / "fixture.json"), str(output)]
        config = observer.cli_json(generated / "fixture.json")
        config["immutable"]["sha256"] = observer.digest(generated / "manifest.json")
        observer.write(generated / "fixture.json", config)
        observer.os.environ["ELASTOS_CI_FIXTURE_MANIFEST_SHA256"] = config["immutable"]["sha256"]
        with patch.object(observer, "CLI_PREVIOUS_PIN", pin_path), patch.object(observer.sys, "argv", argv), \
             patch.object(observer.os, "umask"), patch.object(observer.signal, "signal"), \
             patch.object(observer.sys, "platform", "darwin"), patch.object(observer.platform, "machine", return_value="arm64"), \
             contextlib.redirect_stderr(io.StringIO()) as stderr:
            self.assertEqual(observer.main(), 2)
        self.assertEqual(json.loads(stderr.getvalue()), {"status": "unavailable", "reason": "previous release pin lacks head_cid"})
        self.assertFalse(output.exists())
        self.assertEqual(observer.read(pin_path), {key: value for key, value in pin.items() if key != "head_cid"})

    def test_hop_target_requires_a_newer_semantic_version(self):
        for target in ("", "v3.0.0", "3.0", "03.0.0", "3.0.0-rc.01", "3.0.0-foo.1",
                       "3.0.0-rc.1.2", "3.0.0-alpha", "1.2.2", "1.2.3-rc.1", "1.2.3", "1.2.3+build"):
            with self.subTest(target=target), patch.dict(observer.os.environ, {"ELASTOS_UPDATE_HOP_TARGET_VERSION": target}), \
                    self.assertRaises(ValueError):
                observer.cli_next_version("1.2.3")
        self.assertEqual(observer.cli_next_version("1.2.3"), "1.2.4")
        self.assertEqual(observer.cli_next_version("1.2.4"), "1.2.5")
        self.assertEqual(observer.cli_next_version("1.2.3", "1.2.10"), "1.2.10")
        with patch.dict(observer.os.environ, {"ELASTOS_UPDATE_HOP_TARGET_VERSION": "3.0.0"}):
            with self.assertRaisesRegex(ValueError, "configured hop target version differs"):
                observer.cli_next_version("1.2.3", "1.2.4")

    def test_stable_hop_uses_only_the_fixed_release_and_leaves_the_regular_pin_alone(self):
        stable = Path(observer.__file__).with_name("update-hop-stable-release.json")
        regular = observer.cli_previous_pin()
        argv = ["observer", "fetch-previous-release", "cache", "previous", "--from-stable"]
        with patch.object(observer.sys, "argv", argv), patch.object(observer.os, "umask"), \
                patch.object(observer.signal, "signal"), contextlib.redirect_stdout(io.StringIO()) as out, \
                contextlib.redirect_stderr(io.StringIO()) as err, \
                patch.object(observer, "cli_fetch_previous_release", side_effect=lambda *_: observer.cli_previous_pin()) as fetch:
            self.assertEqual(observer.main(), 0, err.getvalue())
            self.assertEqual(json.loads(out.getvalue()), observer.cli_previous_pin(stable))
            self.assertEqual(observer.cli_previous_pin(), regular)
            with patch.dict(os.environ, {observer.CLI_PIN_ENV: str(observer.CLI_PREVIOUS_PIN)}):
                self.assertEqual(observer.main(), 2)
                self.assertIn("conflicting", err.getvalue())
            fetch.assert_called_once()
            argv[1] = "pin-previous-release"
            with patch.object(observer, "cli_pin_previous_release") as write:
                self.assertEqual(observer.main(), 2)
                write.assert_not_called()

    def test_target_version_flag_selects_the_hop_and_rejects_unrelated_operations(self):
        common = ["--target-version", "3.0.0", "--runtime", "old", "--previous", "previous"]
        extra = ["--next-runtime", "new", "--system-runtime", "next", "--build-receipt", "build", "--support-home", "home"]
        for operation, function, options in (("build-ci-hop", "cli_build_hop", common),
                                             ("generate-ci-hop", "cli_generate_hop", common + extra)):
            with self.subTest(operation=operation), patch.object(observer.sys, "argv", ["observer", operation, "root", *options]), \
                    patch.object(observer, function, return_value={}) as call, patch.object(observer.os, "umask"), \
                    patch.object(observer.signal, "signal"), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(observer.main(), 0)
                self.assertEqual(call.call_args.args[-1], "3.0.0")
        with patch.object(observer.sys, "argv", ["observer", "compare", "file", "--target-version", "3.0.0"]), \
                patch.object(observer.os, "umask"), patch.object(observer.signal, "signal"), contextlib.redirect_stderr(io.StringIO()) as error:
            self.assertEqual(observer.main(), 2)
            self.assertIn("target version applies only", error.getvalue())

    def test_next_release_advances_the_last_prerelease_field_or_the_patch(self):
        for version, expected in (("0.8.0-alpha.6", "0.8.0-alpha.7"), ("0.7.1", "0.7.2"), ("1.2.3-rc.9", "1.2.3-rc.10")):
            self.assertEqual(observer.cli_next_version(version), expected)
        for version in ("0.8.0-dev", "0.8", "v0.8.0"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                observer.cli_next_version(version)

    def test_previous_release_admits_only_the_maintainer_signed_bytes_the_pin_names(self):
        runtime = self.root / "runtime"
        runtime.write_bytes(b"published Runtime")
        previous, source = self.previous_release(runtime, "0.8.0-alpha.6")
        pin = observer.cli_previous_pin()
        self.assertEqual(observer.cli_previous_release(previous / "release.json", pin)["source"], source)
        tampered = observer.cli_json(previous / "release.json")
        tampered["payload"]["version"] = "0.8.0-alpha.7"
        observer.write(self.root / "tampered-release.json", tampered)
        for fault, path, changes in (("bytes", self.root / "tampered-release.json", {}),
                                     ("signer", previous / "release.json", {"signer_did": public_did(b"\x01" * 32)}),
                                     ("version", previous / "release.json", {"version": "0.8.0-alpha.5"})):
            with self.subTest(fault=fault), self.assertRaises(ValueError):
                observer.cli_previous_release(path, {**pin, **changes})

    def test_previous_release_fetch_refuses_bytes_that_differ_from_their_signed_hash(self):
        runtime = self.root / "runtime"
        runtime.write_bytes(b"published Runtime")
        previous, _ = self.previous_release(runtime)
        pin = observer.cli_previous_pin()
        release = "/ipfs/" + pin["release_cid"]
        served = {release: (previous / "release.json").read_bytes(), "/ipfs/Qmbinary": b"substituted Runtime bytes"}
        reads = []
        def origin(path, limit):
            reads.append(path)
            return served[path]
        cache = self.root / "cache"
        with patch.object(observer, "cli_origin_bytes", side_effect=origin), patch.object(observer.sys, "platform", "darwin"), \
             patch.object(observer.platform, "machine", return_value="arm64"):
            for attempt in ("first", "cached"):
                with self.subTest(attempt=attempt), self.assertRaisesRegex(ValueError, "elastos differs from its signed hash"):
                    observer.cli_fetch_previous_release(cache, self.root / ("fetched-" + attempt))
        # Only the signed release metadata was cached, and the second fetch read it from the cache.
        self.assertEqual([path.name for path in cache.iterdir()], [pin["release_sha256"]])
        self.assertEqual(reads, [release, "/ipfs/Qmbinary", "/ipfs/Qmbinary"])

    def test_previous_release_fetch_falls_back_to_artifacts_on_ipfs_404_for_binary_only(self):
        runtime = self.root / "runtime"
        runtime.write_bytes(b"published Runtime")
        previous, _ = self.previous_release(runtime)
        pin = observer.cli_previous_pin()
        release_path = "/ipfs/" + pin["release_cid"]
        served = {
            release_path: (previous / "release.json").read_bytes(),
            "/ipfs/Qmcomponents": (previous / "components.json").read_bytes(),
            "/artifacts/elastos-aarch64-darwin": runtime.read_bytes(),
        }
        # Re-hash the test components bytes in the signed envelope if needed; read actual file hashes from release.json.
        release_payload = observer.cli_json(previous / "release.json")["payload"]
        comp_path = "/ipfs/" + release_payload["platforms"]["aarch64-darwin"]["components"]["cid"]
        bin_cid = release_payload["platforms"]["aarch64-darwin"]["binary"]["cid"]
        bin_ipfs = "/ipfs/" + bin_cid
        served[comp_path] = (previous / "components.json").read_bytes()
        for desc in observer.cli_json(previous / "components.json")["external"].values():
            sel = desc["platforms"]["darwin-arm64"]
            served["/ipfs/" + sel["cid"]] = (previous / "support" / "bin" / sel["release_path"].split("-")[0]).read_bytes() if (previous / "support" / "bin" / sel["release_path"].split("-")[0]).exists() else b""
        reads = []

        def origin(path, limit):
            reads.append(path)
            if path == bin_ipfs:
                raise urllib.error.HTTPError(path, 404, "Not Found", {}, io.BytesIO())
            return served[path]

        cache = self.root / "cache"
        with patch.object(observer, "cli_url_bytes", side_effect=urllib.error.HTTPError("github", 404, "Not Found", {}, io.BytesIO())), \
             patch.object(observer, "cli_origin_bytes", side_effect=origin), patch.object(observer.sys, "platform", "darwin"), \
             patch.object(observer.platform, "machine", return_value="arm64"), \
             patch.object(observer, "cli_previous_layout", return_value={"ok": True}):
            out = self.root / "fetched"
            res = observer.cli_fetch_previous_release(cache, out)
            self.assertEqual(res, {"ok": True})
            self.assertEqual((out / "elastos").read_bytes(), b"published Runtime")
        self.assertIn(bin_ipfs, reads)
        self.assertIn("/artifacts/elastos-aarch64-darwin", reads)
        # Wrong bytes on /artifacts fallback must still be refused by the signed SHA-256 check.
        served["/artifacts/elastos-aarch64-darwin"] = b"tampered fallback"
        with patch.object(observer, "cli_url_bytes", side_effect=urllib.error.HTTPError("github", 404, "Not Found", {}, io.BytesIO())), \
             patch.object(observer, "cli_origin_bytes", side_effect=origin), patch.object(observer.sys, "platform", "darwin"), \
             patch.object(observer.platform, "machine", return_value="arm64"):
            with self.assertRaisesRegex(ValueError, "elastos differs from its signed hash"):
                observer.cli_fetch_previous_release(self.root / "cache-tampered", self.root / "fetched-tampered")

    def test_previous_release_fetch_uses_bounded_github_asset_after_ipfs_404(self):
        runtime = self.root / "runtime"
        signed = b"published Runtime"
        runtime.write_bytes(signed)
        previous, _ = self.previous_release(runtime)
        pin = observer.cli_previous_pin()
        release = observer.cli_json(previous / "release.json")["payload"]
        binary = release["platforms"]["aarch64-darwin"]["binary"]
        components = release["platforms"]["aarch64-darwin"]["components"]
        github = "/releases/download/v" + release["version"] + "/elastos-aarch64-darwin"
        fallback = "/artifacts/elastos-aarch64-darwin"
        reads = []
        state = {"fault": "ok"}

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                reads.append(self.path)
                fault = state["fault"]
                status, body = 200, signed
                headers = {}
                if self.path == "/ipfs/" + pin["release_cid"]:
                    body = (previous / "release.json").read_bytes()
                elif self.path == "/ipfs/" + components["cid"]:
                    body = (previous / "components.json").read_bytes()
                elif self.path == "/ipfs/" + binary["cid"]:
                    status, body = (503 if fault == "ipfs-error" else 404), b""
                elif self.path == github:
                    status, body = (404 if fault.startswith("github-404") else 503 if fault == "github-error" else 302), b""
                    headers["Location"] = "/asset"
                elif self.path == fallback:
                    body = signed if fault == "github-404" else signed + b"stale current release"
                elif self.path == "/asset":
                    if fault == "hash":
                        body = b"x" * len(signed)
                    elif fault in ("length", "chunked"):
                        body = signed + b"oversized"
                    elif fault == "truncated":
                        body = signed[:-1]
                        headers["Content-Length"] = str(len(signed))
                    if fault == "chunked":
                        headers["Transfer-Encoding"] = "chunked"
                else:
                    status, body = 404, b""
                self.send_response(status)
                if "Transfer-Encoding" not in headers:
                    headers.setdefault("Content-Length", str(len(body)))
                headers["Connection"] = "close"
                for key, value in headers.items():
                    self.send_header(key, value)
                self.end_headers()
                if headers.get("Transfer-Encoding") == "chunked":
                    self.wfile.write(f"{len(body):x}\r\n".encode() + body + b"\r\n0\r\n\r\n")
                else:
                    self.wfile.write(body)
                self.close_connection = True

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        origin = "http://127.0.0.1:" + str(server.server_port)
        try:
            with patch.object(observer, "CLI_PREVIOUS_ORIGIN", origin), \
                 patch.object(observer, "CLI_PREVIOUS_ASSETS_ORIGIN", origin + "/releases/download"), \
                 patch.object(observer, "cli_host_platform", return_value="aarch64-darwin"), \
                 patch.object(observer.time, "sleep"), \
                 patch.object(observer, "cli_previous_layout", return_value={"ok": True}):
                for fault in ("ok", "hash", "length", "chunked", "truncated", "github-404", "github-404-stale", "ipfs-error", "github-error"):
                    with self.subTest(fault=fault):
                        state["fault"] = fault
                        reads.clear()
                        cache, output = self.root / ("cache-" + fault), self.root / ("fetch-" + fault)
                        if fault in ("ok", "github-404"):
                            observer.cli_fetch_previous_release(cache, output)
                            self.assertEqual((output / "elastos").read_bytes(), signed)
                        else:
                            error = urllib.error.HTTPError if fault in ("ipfs-error", "github-error") else ValueError
                            with self.assertRaises(error) as caught:
                                observer.cli_fetch_previous_release(cache, output)
                            if fault in ("length", "chunked", "github-404-stale"):
                                self.assertIn(str(len(signed)) + "-byte bound", str(caught.exception))
                                self.assertIn("elastos-aarch64-darwin", str(caught.exception))
                            self.assertFalse((cache / binary["sha256"]).exists())
                            self.assertFalse(list(cache.glob("*.partial")))
                            self.assertFalse((output / "elastos").exists())
                        if fault.startswith("github-404"):
                            self.assertIn(fallback, reads)
                        else:
                            self.assertNotIn(fallback, reads)
                        if fault == "ipfs-error":
                            self.assertNotIn(github, reads)
                        else:
                            self.assertIn(github, reads)
                        if fault == "ok":
                            self.assertIn("/asset", reads)
                        # Only a busy server and an answer that ends early are read again.
                        for path, repeated in (("/ipfs/" + binary["cid"], "ipfs-error"), (github, "github-error"), ("/asset", "truncated")):
                            if path in reads:
                                self.assertEqual(reads.count(path), 5 if fault in (repeated, "truncated") and path != "/ipfs/" + binary["cid"]
                                                 or fault == repeated else 1, (fault, path))
        finally:
            server.shutdown()
            server.server_close()
            thread.join()

    def test_previous_release_url_refuses_unsafe_redirects_and_protocol_failures(self):
        for target in ("http://127.0.0.1/asset", "file:///tmp/asset", "https://user:secret@example.com/asset"):
            error = urllib.error.HTTPError("https://example.com", 302, "redirect", {"Location": target}, io.BytesIO())
            with self.subTest(target=target), patch.object(observer.urllib.request, "build_opener") as build:
                build.return_value.open.side_effect = error
                with self.assertRaises(ValueError):
                    observer.cli_url_bytes("https://example.com/asset", 16)
                self.assertTrue(error.closed)
                self.assertEqual(build.return_value.open.call_count, 1)
        with patch.object(observer.urllib.request, "build_opener") as build:
            build.return_value.open.side_effect = lambda *args, **kwargs: (_ for _ in ()).throw(
                urllib.error.HTTPError("https://example.com", 302, "redirect", {"Location": "/again"}, io.BytesIO()))
            with self.assertRaisesRegex(ValueError, "redirect"):
                observer.cli_url_bytes("https://example.com/asset", 16)
            self.assertEqual(build.return_value.open.call_count, 6)
        with patch.object(observer.urllib.request, "build_opener") as build:
            build.return_value.open.side_effect = http.client.IncompleteRead(b"short", 20)
            with self.assertRaises(ValueError):
                observer.cli_url_bytes("https://example.com/asset", 16)

    def test_previous_release_github_failures_preserve_signed_admission_and_cache(self):
        runtime = self.root / "runtime"
        signed = b"published Runtime"
        runtime.write_bytes(signed)
        previous, _ = self.previous_release(runtime)
        pin = observer.cli_previous_pin()
        release = observer.cli_json(previous / "release.json")["payload"]
        artifacts = release["platforms"]["aarch64-darwin"]
        reads = []

        def origin(path, limit):
            reads.append(path)
            if path == "/ipfs/" + pin["release_cid"]:
                return (previous / "release.json").read_bytes()
            if path == "/ipfs/" + artifacts["components"]["cid"]:
                return (previous / "components.json").read_bytes()
            raise urllib.error.HTTPError(path, 404, "missing", {}, io.BytesIO())

        original_write = Path.write_bytes

        def failed_write(path, raw):
            original_write(path, raw)
            if path.name.endswith(".partial"):
                raise OSError("planted write failure")

        for fault in ("ok", "hash", "bound", "http-error", "write-error"):
            cache, output = self.root / ("cache-" + fault), self.root / ("output-" + fault)
            effect = {"ok": signed, "hash": b"x" * len(signed), "bound": ValueError("planted bound failure"),
                      "http-error": urllib.error.HTTPError("github", 503, "unavailable", {}, io.BytesIO()),
                      "write-error": signed}[fault]
            with self.subTest(fault=fault), patch.object(observer, "cli_origin_bytes", side_effect=origin), \
                 patch.object(observer, "cli_url_bytes", side_effect=effect if isinstance(effect, Exception) else None,
                              return_value=effect) as github, \
                 patch.object(observer, "cli_host_platform", return_value="aarch64-darwin"), \
                 patch.object(observer.time, "sleep"), \
                 patch.object(observer, "cli_previous_layout", return_value={"ok": True}):
                if fault == "ok":
                    observer.cli_fetch_previous_release(cache, output)
                    self.assertEqual((output / "elastos").read_bytes(), signed)
                else:
                    error = OSError if fault in ("http-error", "write-error") else ValueError
                    # Cache metadata first, then plant a failure after a partial artifact write.
                    if fault == "write-error":
                        cache.mkdir()
                        (cache / pin["release_sha256"]).write_bytes((previous / "release.json").read_bytes())
                    with patch.object(Path, "write_bytes", failed_write if fault == "write-error" else original_write):
                        with self.assertRaises(error):
                            observer.cli_fetch_previous_release(cache, output)
                    self.assertFalse((cache / artifacts["binary"]["sha256"]).exists())
                    self.assertFalse(list(cache.glob("*.partial")))
                # A busy server is asked five times. Wrong bytes and every other fault end it at once.
                self.assertEqual(github.call_args_list, [call(
                    observer.CLI_PREVIOUS_ASSETS_ORIGIN + "/v" + release["version"] + "/elastos-aarch64-darwin",
                    len(signed), item="elastos-aarch64-darwin")] * (5 if fault == "http-error" else 1))
                self.assertFalse(any(path.startswith("/artifacts/") for path in reads))

    def test_previous_release_download_is_read_again_only_after_a_broken_connection(self):
        def answer(body, length=None):
            response = io.BytesIO(body)
            response.status, response.headers = 200, {"Content-Length": str(len(body) if length is None else length)}
            return response

        def status(code):
            return urllib.error.HTTPError("https://example.com", code, "answer", {}, io.BytesIO())

        # A reset while the body is read, a body that ends early, a reset at the start, a timeout, a busy server.
        torn = answer(b"signed")
        torn.read = Mock(side_effect=ConnectionResetError("reset by peer"))
        for name, broken in (("reset", torn), ("early end", answer(b"sig", 6)), ("incomplete", http.client.IncompleteRead(b"s", 5)),
                             ("refused", urllib.error.URLError(ConnectionResetError("reset by peer"))),
                             ("timeout", TimeoutError("timed out")), ("busy", status(503))):
            with self.subTest(broken=name), patch.object(observer.urllib.request, "build_opener") as build, \
                 patch.object(observer.time, "sleep") as sleep:
                build.return_value.open.side_effect = [broken, answer(b"signed")]
                self.assertEqual(observer.cli_origin_bytes("/asset", 6), b"signed")
                self.assertEqual((build.return_value.open.call_count, sleep.call_args_list), (2, [call(5)]))
        with patch.object(observer.urllib.request, "build_opener") as build, patch.object(observer.time, "sleep") as sleep:
            build.return_value.open.side_effect = ConnectionResetError("reset by peer")
            with contextlib.redirect_stderr(io.StringIO()) as log, self.assertRaises(ConnectionResetError):
                observer.cli_origin_bytes("/asset", 6)
            # Every failure names its address, the last one too.
            self.assertEqual(log.getvalue().count(observer.CLI_PREVIOUS_ORIGIN + "/asset: try "), 5)
            self.assertEqual((build.return_value.open.call_count, sleep.call_count), (5, 4))
        for name, refused in (("missing", status(404)), ("forbidden", status(403)), ("too long", answer(b"too long")),
                              ("certificate", urllib.error.URLError("[SSL: CERTIFICATE_VERIFY_FAILED]"))):
            with self.subTest(refused=name), patch.object(observer.urllib.request, "build_opener") as build, \
                 patch.object(observer.time, "sleep") as sleep:
                build.return_value.open.side_effect = [refused, answer(b"signed")]
                with self.assertRaises((OSError, ValueError)):
                    observer.cli_origin_bytes("/asset", 6)
                self.assertEqual((build.return_value.open.call_count, sleep.call_count), (1, 0))

    def test_previous_release_url_checks_response_bounds_and_closes_streams(self):
        for fault, body, headers, status, message in (
                ("ok", b"signed", {"Content-Length": "6"}, 200, None),
                ("unknown-length", b"signed", {}, 200, None),
                ("length", b"signed", {"Content-Length": "7"}, 200, "asset exceeds its 6-byte bound"),
                ("stream", b"too long", {}, 200, "asset exceeds its 6-byte bound"),
                ("truncated", b"short", {"Content-Length": "6"}, 200, "truncated"),
                ("invalid-length", b"signed", {"Content-Length": "-1"}, 200, "Content-Length"),
                ("encoded", b"signed", {"Content-Encoding": "gzip"}, 200, "unencoded HTTP 200"),
                ("status", b"signed", {}, 206, "HTTP 200")):
            response = io.BytesIO(body)
            response.status, response.headers = status, headers
            with self.subTest(fault=fault), patch.object(observer.urllib.request, "build_opener") as build:
                build.return_value.open.return_value = response
                if message:
                    with self.assertRaisesRegex(ValueError, message):
                        observer.cli_url_bytes("https://example.com/asset", 6, item="asset")
                else:
                    self.assertEqual(observer.cli_url_bytes("https://example.com/asset", 6), body)
                self.assertTrue(response.closed)

    def test_previous_release_url_allows_https_asset_redirect_and_closes_errors(self):
        redirect = urllib.error.HTTPError("https://github.com", 302, "redirect",
                                         {"Location": "https://release-assets.githubusercontent.com/asset"}, io.BytesIO())
        response = io.BytesIO(b"signed")
        response.status, response.headers = 200, {"Content-Length": "6"}
        with patch.object(observer.urllib.request, "build_opener") as build:
            build.return_value.open.side_effect = [redirect, response]
            self.assertEqual(observer.cli_url_bytes("https://github.com/asset", 6), b"signed")
            self.assertEqual(build.return_value.open.call_args.args[0].full_url,
                             "https://release-assets.githubusercontent.com/asset")
        self.assertTrue(redirect.closed)
        self.assertTrue(response.closed)
        for code in (404, 503):
            error = urllib.error.HTTPError("https://github.com", code, "error", {}, io.BytesIO())
            with self.subTest(code=code), patch.object(observer.urllib.request, "build_opener") as build:
                build.return_value.open.side_effect = error
                with self.assertRaises(urllib.error.HTTPError):
                    observer.cli_url_bytes("https://github.com/asset", 6)
                self.assertTrue(error.closed)

    def test_rollback_release_snapshot_ignores_live_writes_but_detects_release_changes(self):
        with tempfile.TemporaryDirectory(dir=self.root) as temporary:
            home = Path(temporary)
            data = home / observer.CLI_DATA
            release_files = (home / ".local/bin/elastos", data / "components.json", data / "sources.json",
                             data / "model-catalog.json", data / "installation/release.json",
                             data / observer.CLI_PUBLISHER / "release-head.json", data / "releases/cids.json",
                             data / "capsules/system/index.html", data / "bin/localhost-provider",
                             home / ".local/bin/.elastos.update-rollback/runtime_binary")
            live_files = (data / "update-controller/runtime.log", data / "state/background.json")
            for path in (*release_files, *live_files):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"original")

            before = observer.cli_rollback_release_snapshot(home)
            for path in live_files:
                path.write_bytes(b"background write")
            self.assertEqual(observer.cli_rollback_release_snapshot(home), before)

            for path in release_files:
                with self.subTest(path=path.relative_to(home)):
                    replacement = path.with_suffix(".replacement")
                    replacement.write_bytes(b"wrong release")
                    replacement.replace(path)
                    try:
                        self.assertNotEqual(observer.cli_rollback_release_snapshot(home), before)
                    finally:
                        path.write_bytes(b"original")
                    self.assertEqual(observer.cli_rollback_release_snapshot(home), before)

            journal = home / ".local/bin/.elastos.update-journal.json"
            journal.write_bytes(b"unexpected journal")
            self.assertNotEqual(observer.cli_rollback_release_snapshot(home), before)
            journal.unlink()
            self.assertEqual(observer.cli_rollback_release_snapshot(home), before)

    # What the pretend Home's one account comes to; its fields are in the page test below.
    # The two messages that the page test writes, as its stand-in for Chat numbers them.
    MESSAGES = hashlib.sha256(json.dumps([[2, "Owner", "First message before the update.", 1700000000],
                                          [3, "Owner", "Second message, with \u00fcml\u00e4uts and \u4f60\u597d.", 1700000000]],
                                         ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()
    CONTACT = "c" * 64  # update-hop-kept.test.mjs has the contact and the apps; the page test has a stand-in for them.
    # update-hop-made.test.mjs has what the person made; the page test has a stand-in for it.
    MADE = {name + "_sha256": str(at) * 64 for at, name in enumerate(("talk", "published", "large_file", "photo", "linked_wallet"))}
    WALLET_ACCOUNT = hashlib.sha256(b'[["wallet:one","eip155:20","0xowner",5]]').hexdigest()
    # The one chat that the page test saves: its id, its title, and who said what.
    def hop_result(self, pinned="0.8.0-alpha.8", new="0.8.0-alpha.9", following="0.8.0-alpha.10", platform="x86_64-linux", staging="restored",
                   rehearsal=False):
        """A good result with every record a run writes, spelled out here and not taken
        from the checker's description. Shapes and texts follow real passing receipts."""
        # Only the default increment has no recorded target; it starts from its own pin.
        target = {} if new == observer.cli_advance_version(pinned) else {"target_version": new}
        pin = observer.cli_previous_pin()
        if not target:
            pin["version"] = pinned
            path = self.root / "hop-pin.json"
            path.write_text(json.dumps(pin))
            override = patch.object(observer, "CLI_PREVIOUS_PIN", path)
            override.start()
            self.addCleanup(override.stop)
        refused = ("wrong-signer-head", "wrong-signer-release", "tampered-binary", "wrong-platform", "wrong-version")
        seeds, linux = (*refused, "unknown-kind"), platform.endswith("-linux")
        setups = {"m1-setup": "old", "contact-setup": "old", "crash-setup": "old", "initial-home-setup": "old",
                  **{"seed-setup-" + case: "new" for case in seeds}, **({"ubuntu-setup": "new"} if linux else {})}
        engine = pinned == "2.0.2" and platform == "x86_64-linux"
        if engine:
            setups["engine-setup"] = "old"
        locked = [*setups, "m1-install", "m1-version", "main-identity", "contact-install", "contact-version", "contact-identity",
                  "crash-install", "crash-version", "crash-identity",
                  "initial-home-install", "initial-home-version", "initial-home-identity", "m2-check", "m2-apply", "m2-version", "m2-repeat",
                  "m2-repeat-noop", "m2-check-wrong-signer-head", "m2-check-wrong-signer-release", *("m2-" + case for case in seeds),
                  *("seed-" + case for case in seeds), *("seed-version-" + case for case in seeds), *("seed-" + case + "-identity" for case in seeds),
                  *(("ubuntu-install", "ubuntu-version", "ubuntu-identity", "ubuntu-update", "ubuntu-updated-version") if linux else ())]
        if engine:
            locked.extend(("engine-install", "engine-recovery"))
        ones = [*("m1-" + case for case in refused), *("m2-" + case for case in seeds), "m2-check-wrong-signer-head", "m2-check-wrong-signer-release",
                "undo-plain-update", "undo-closed-home", "undo-pre-records", "undo-unsigned-rollback", "v3-bundle-untrusted", "v3-bundle-changed"]
        killed = ["rollback-home-start", "staging-restored", "cli-interrupt"]
        others = ["holder-kubo-init", "holder-identity", "holder-2", "holder-9", "cli-crash-home", "cli-system", "cli-restored", "previous-did",
                  "contact-authority", "contact-bootstrap", "contact-network", "contact-first-start", "contact-home", "contact-person",
                  "initial-home-start", "fresh-home-start", "home-system", "cold-restored", "cutover-version", "undo-rollback", "undo-version", "undo-home-start",
                  "v3-did", "v3-bundle-sign", "v3-trust-mode", "v3-bundle-stage", "v3-bundle-run", "v3-lock-status", *(("ubuntu-home",) if linux else ())]
        if engine:
            others.append("engine-home")
        labels = list(dict.fromkeys((*locked, *ones, *killed, *others)))
        pids = {label: 1000 + index for index, label in enumerate(labels)}

        def owned(names, first=None):
            return [{"label": label, "pid": pids[label] if first is None else first + index,
                     "exit": 1 if label in ones else -9 if label in killed else 0} for index, label in enumerate(names)]

        def reply(label, **fields):
            return {"exit": 1 if label in ones else 0, "timed_out": False, "pid": pids[label], "elapsed_ms": 5,
                    "stdout_sha256": "1" * 64, "stderr_sha256": "2" * 64, **fields}

        def refusal(label, case):
            boundary = {"tampered-binary": "SHA-256", "wrong-platform": "platform", "wrong-version": "version", "unknown-kind": "installer"}
            return reply(label, status="passed", preserved=True, boundary=boundary.get(case, "sign"))

        def process(pid, parent):
            return {"pid": pid, "group": pid, "parent": parent,
                    "start": ("linux:c6077142-e9b7-4fa1-9665-5bb0eca05245:26" if linux else "macos:1797854639:26") + str(pid)}
        # Which process each Home's lock names: the installer's child, then the update of that Home.
        holders = {label: 66 for label in ("m1-install", "m1-setup", "m1-version", "main-identity", "m2-check")}
        if engine:
            holders.update({"engine-install": 67, "engine-setup": 67, "engine-recovery": 68})
        for index, home in enumerate(("crash", "initial-home", "ubuntu", "contact")):
            holders.update({home + "-" + step: 70 + index for step in ("install", "setup", "version", "identity")})
        for index, case in enumerate(seeds):
            holders.update(dict.fromkeys(("seed-" + case, "seed-setup-" + case, "seed-version-" + case, "seed-" + case + "-identity",
                                          "m2-" + case, "m2-check-" + case), 80 + index))
        holders.update(dict.fromkeys(("m2-apply", "m2-version", "m2-repeat", "m2-repeat-noop"), pids["m2-apply"]))
        if linux:
            holders.update(dict.fromkeys(("ubuntu-update", "ubuntu-updated-version"), pids["ubuntu-update"]))
        reference = "local-rehearsal:" + "a" * 40 + ":evening" if rehearsal else "ci-rehearsal:50967319788:1"
        work = "/Users/runner/work/_temp/source-home-macos-"

        def stage(current, offer="", changes="", status="An update is available. Home will restart after your approval.", same=False):
            return {"shown": True, "frame": True, "offer": bool(offer), "can_apply": bool(offer), "changes": changes, "current_version": current,
                    "installed_version": current, "new_version": offer, "same_window": same, "status": status}
        installer = (f"ElastOS {following} needs the install command once; this Home cannot apply it itself. "
                     "Your current version is unchanged. Run this once: curl -fsSL 'https://publisher.invalid/install.sh' | bash")
        mismatch = ("The downloaded update did not match what the publisher signed. Your current version is unchanged. Select Update again.")
        warning = "elastos::server_infra: webspace-provider binary is not installed; WebSpace roots will fail closed"
        source, earlier = {"commit": "a" * 40, "tree": "b" * 40}, {"commit": "c" * 40, "tree": "d" * 40}
        gone = [{"pid": 77, "reason": "gone, zombie or not owned"}]
        command = list(observer.CLI_BUILD_COMMAND)
        flags = {"same_passkey": True, "same_principal": True, "recovery_binding_matches": True, "root_encrypted": True, "guests_allowed": True, "sentinels_match": True,
                 "app_yes_works": True, "app_no_refuses": True, "apps_ask_nothing_again": True, "linked_wallet_signs_in": True}
        document = hashlib.sha256(b"My Home upgrade document.\n").hexdigest()
        data = {name: {**flags, "localhost_file_sha256": document, "wallet_account_sha256": self.WALLET_ACCOUNT, "messages_sha256": self.MESSAGES, "contact_sha256": self.CONTACT, "theme": "auto", "revision": 1, **self.MADE,
                       "browser_offered": observer.cli_component_platform(platform) in observer.CLI_BROWSER_MACHINES} for name in ("before", "rollback", "cutover", "next", "undo")}
        data["undo"].update(theme="light", revision=2)
        data["localhost_file_sha256_matches"] = True
        crash = {"snapshot_sha256_matches": True, "user_data_preserved": True,
                 "cutover": {"version": new, "user_data_preserved": True, "clean_teardown": True}}
        for case, phase, group, recovery in (("staging", "downloading", "controller-group", staging),
                                             ("automatic", "candidate_running", "candidate", "restored"),
                                             ("cold", "candidate_running", "controller-group", "retained-controller"),
                                             ("cli", "staging", "cli-group", "itself")):
            crash[case] = {"phase": phase, "sigkill": group, "recovery": recovery, "version": pinned, "snapshot_sha256": "a" * 64,
                           "restored_sha256": "a" * 64, "snapshot_sha256_matches": True, "user_data_preserved": True}
        if observer.cli_version_order(pinned) == observer.cli_version_order("2.0.2"):
            crash["staging"]["journal_phase"] = "staging"
        crash["cli"].update(clean_teardown=True)
        older = {"version": pinned, "release_files_unchanged": True, "home_kept": True}
        app, v3_data = "bafybeifixture", ["ElastOS/System/Auth/recovery-archive.key.enc", "ElastOS/SystemServices/Wallet/wallet-key.enc",
                                          "ElastOS/System/Auth/bundle-revocations.json", "ElastOS/System/Auth/agent-records.json", "capsules/by-cid"]
        kept_keys = ("This Home cannot go back from {} to {} with Undo. That version cannot open keys protected by a Home passphrase, "
                     "so your private files and wallet would not open. Nothing was changed. "
                     "(update required: this Home's release predates signed capsule records)")
        controller = pids["cold-restored"]
        home = {
            "status": "passed", "proof_scope": "installed-initial-home", "support_scope": "frozen-source-home", "authenticated_health": True,
            "home_url": "http://localhost:8090/home/", "api_url": "http://127.0.0.1:35139", "generation": "f" * 32,
            "controller": process(pids["initial-home-start"], 1), "host": process(5001, pids["initial-home-start"]), "controller_sha256": "a" * 64,
            "controller_receipt_sha256": "3" * 64, "gateway_coords_sha256": "4" * 64, "home_sha256": "5" * 64, "controller_stdout_sha256": "6" * 64,
            "controller_stderr_sha256": "7" * 64, "controller_exit": 0,
            "desktop_opener": {"suppressed": True, "sha256": "8" * 64, "manual_ux": "requires operator acceptance"},
            "cleanup": {"controller_exit": 0, "reaped": True, "groups_absent": True, "ports_released": True, "locks_released": True,
                        "coordinates_removed": True, "data_preserved": True},
            "contact_message": {"delivered": True, "answered": True, "document_received": True},
            "seen_by_person": {step: {"desk": True, "phone": True} for step in ("offer", "done", "photo", "screens")}, "user_data_zero_loss": data, "interruption": {"phase": "downloading", "staged": "bin/wallet-provider", "cleaned": True},
            "post_update_rollback": {"event": "update.rollback.automatic", "from": following, "to": new, "elapsed_ms": 1000,
                                     "authenticated_health": True, "preserved": True, "v3_paths": v3_data},
            "v3_migration": {
                "admission": {"cid": app, "untrusted_refused": "publisher_not_approved", "changed_refused": "bundle_signature_names_another_cid",
                              "accepted": True, "kept_after_rollback": True},
                "key_custody": {"did_unchanged": True, "device_key_private": True, "locked": False, "kek_backend": "passphrase-argon2id"},
                "workers": {"did_provider_started": True, "component_worker_installed": True, "component_worker_ready": True},
                "app_kit": {"signed_app_ended": "ok", "library_document_stages": ["before", "cutover", "next", "rollback", "undo"]}},
            "system": {
                "did_provider_started": True, "host": process(5003, pids["fresh-home-start"]), "provider_warnings": {"before": [warning], "after": [warning], "new": []},
                "published_system": {"phase": "updated", "from": pinned, "to": new, "host": process(5002, controller)},
                "updater_from_before": {"update_kept_back": True, "keys_unchanged": True, "replaced_by_fresh_start": True},
                "installer_required": {"phase": "failed", "home_kept": True, "support_unchanged": True, "message": installer},
                "stages": {
                    "up-to-date": stage(pinned, status="Home is up to date."), "new-offer": stage(pinned, new, "Fixture new"),
                    "retry-offer": stage(pinned, new, "Fixture new", "The previous Runtime is ready. Check the update and approve it again."),
                    "updated": stage(new, status=f"Updated to {new}. Reload Home to finish."),
                    "updater-offer": stage(new, following, "Fixture tampered-binary"),
                    "updater-from-before": stage(new, following, "Fixture tampered-binary", "Home has a passphrase now, so its updater needs a fresh start. Stop Home and start it again, then select Update.", True),
                    "tampered-offer": stage(new, following, "Fixture tampered-binary"),
                    "refused": stage(new, following, "Fixture tampered-binary", mismatch, True),
                    "installer-offer": stage(new, following, "Fixture unknown-kind"),
                    "installer-required": stage(new, following, "Fixture unknown-kind", installer, True),
                    "next-offer": stage(new, following, "Fixture next"),
                    "next-updated": stage(following, status=f"Updated to {following}. Reload Home to finish."),
                    "post-update-item": {"theme": "light", "revision": 2}}},
            "undo": {
                "status": "passed", "version": new, "from": following, "head_cid": "bafybeinew", "rollback": reply("undo-rollback"),
                "refused_plain_update": reply("undo-plain-update", boundary="older than installed release"),
                "refused_closed_home": reply("undo-closed-home", version=pinned, head_cid="bafybeipublished", home_files_unchanged=True,
                                             boundary=kept_keys.format(following, pinned)),
                "refused_pre_records": reply("undo-pre-records", **older, head_cid="bafybeipublished", boundary=kept_keys.format(new, pinned)),
                "refused_unsigned_rollback": reply("undo-unsigned-rollback", **older, head_cid="bafybeiunsigned", boundary="Missing signer_did in envelope"),
                "readiness": {"generation": "9" * 32, "controller_sha256": "b" * 64, "authenticated_health": True},
                "user_data": {"before_update": sorted(["capsules/sentinel", "config", "fixture-tools", "state", *v3_data]),
                              "after_update": ["state/written-after-update", "capsules/by-cid/" + app]},
                "account": {"written": {"theme": "light", "revision": 2}, "after_undo": {"theme": "light", "revision": 2, "same_account": True}}}}
        # The lock of a Home that 2.0.2 set up does not say when its program was born, until the first update.
        since_2_0_2 = ("m2-check", "m2-apply", "m2-version", "m2-repeat", "m2-repeat-noop")
        early = observer.cli_version_order(pinned) <= observer.cli_version_order("2.0.2")
        born = lambda label: {} if early and (label in since_2_0_2 or not label.startswith(("m2-", "seed-", "ubuntu-", "engine-recovery"))) \
            else {"process_birth": "linux:0b107-dd2a:24703471"}
        return {
            "schema": "elastos.update-hop.result/v1", "status": "passed", "platform": platform, **target, "mode": "cli-install-update",
            "proof_kind": "real-runtime", "proof_scope": "local-rehearsal" if rehearsal else "ci-rehearsal", "signer_did": "did:key:z6MksYrZzad7EnByyws8hXBqPEvE3apwtqpj15dwebAymbZd",
            "approval": "https://github.com/Elacity/elastos-runtime/issues/89#issuecomment-5972959202", "channel": "canary", "source": source,
            "reference": reference, "retrieval_reference": "", "started_at": "2026-12-22T04:39:26.303533+00:00",
            "manifest_sha256": "e" * 64, "candidate_support": ["bin/wallet-provider", "capsules/library/browser/index.html"],
            "previous_release": {"version": pinned, "release_cid": pin["release_cid"], "release_sha256": pin["release_sha256"],
                                 "old_helpers": ["shell"]},
            "old": {"version": pinned, "source": earlier, "binary_sha256": "a" * 64, "version_environment": None},
            "new": {"version": new, "source": source, "binary_sha256": "b" * 64, "version_environment": new},
            "build": {"schema": "elastos.update-hop.build/v1", "source": source, "command": command, "status": "passed", **target,
                      **({"proof_scope": "local-rehearsal", "reference": reference} if rehearsal else {}),
                      **({} if linux or rehearsal else {"intermediates": {"directory": work + "build", "initially_absent": True,
                                                                          "target_directory": work + "target", "source": source}}),
                      "cleanup": {"passed": True, "errors": [], "remaining_pids": [], "ended": gone, "owned_processes": owned(
                          ("old-version", "build-next", "new-version", "build-system", "next-version"), 500)},
                      "old": {"version": pinned, "sha256": "a" * 64, "source": earlier, "release_sha256": pin["release_sha256"], "version_environment": None},
                      "new": {"version": new, "sha256": "b" * 64, "source": source, "version_environment": new},
                      "next": {"version": following, "sha256": "c" * 64, "source": source, "version_environment": following}},
            "setup": {label: reply(label, status="passed", release=release) for label, release in setups.items()},
            "coordination": {**{label: {"addr": "offline", "pid": holders[label], "role": "principal-root-upgrade", "status": "released", **born(label)} for label in locked},
                             **{"m1-" + case: {"status": "absent"} for case in refused}},
            "transport": {"m2_http_fallback_requests": 0, "installer_bootstrap_closed": True, "bootstrap_errors": 0},
            "holder_output": [{"label": label, "clean": True, "stdout_sha256": "1" * 64, "stderr_sha256": "2" * 64} for label in ("holder-2", "holder-9")],
            "crash_rollback": crash, "cleanup": {"passed": True, "errors": [], "remaining_pids": [], "ended": gone, "owned_processes": owned(labels)},
            "paths": {
                "m1-install": {"status": "passed", "checks": {"positive": reply("m1-install", status="passed"), "initial-home": home,
                                                               **({"engine-recovery": reply("engine-recovery", status="passed",
                                                                   before="3" * 64, after="4" * 64, document_sha256=observer.CLI_DOCUMENT_SHA256,
                                                                   home_exit=0, home={"generation": "7" * 32, "authenticated_health": True,
                                                                                      "no_open": True})} if engine else {}),
                                                               **{case: refusal("m1-" + case, case) for case in refused}}},
                "m2-discovery": {"status": "passed", "checks": {
                    "check": reply("m2-check", status="passed"), "apply": reply("m2-apply", status="passed", old_helpers_left=["shell"]),
                    "repeat": reply("m2-repeat", status="passed", custody_additions=[
                        "capsules/.archives/" + "7" * 64, "capsules/.install-cids.lock", "capsules/.library.elastos-install-cid",
                        "capsules/install-cids.json"]),
                    "repeat-noop": reply("m2-repeat-noop", status="passed"), **{case: refusal("m2-" + case, case) for case in seeds},
                    "wrong-signer-head-check": refusal("m2-check-wrong-signer-head", "wrong-signer-head"),
                    "wrong-signer-release-check": refusal("m2-check-wrong-signer-release", "wrong-signer-release"),
                    **({"ubuntu-umask-002": {"status": "passed", "umask": "002", "group_writable": [".local", ".local/bin", ".local/share"],
                                             "home": {"generation": "8" * 32, "authenticated_health": True, "no_open": True}, "home_exit": 0,
                                             "update": {"from": new, "to": following}}} if linux else {})}}}}

    def test_check_result_requires_the_build_record_and_the_command_line_update(self):
        result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        self.assertEqual(observer.cli_check_result(result, "x86_64-linux")["status"], "passed")
        for build in (None, {}, {**result["build"], "status": "failed"}):
            with self.subTest(build=build), self.assertRaises(ValueError):
                observer.cli_check_result({**result, "build": build}, "x86_64-linux")
        checks = result["paths"]["m2-discovery"]["checks"]
        for case in ("apply", "repeat", "repeat-noop"):
            for row in (None, {"status": "failed", "exit": 0}, {"status": "passed", "exit": 1}):
                with self.subTest(case=case, row=row), patch.dict(checks, {case: row}), \
                        self.assertRaisesRegex(ValueError, "command-line update did not"):
                    observer.cli_check_result(result, "x86_64-linux")

    def never_ready_result(self):
        result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1", platform="aarch64-linux", rehearsal=True)
        source = result["build"]["source"]
        result["build"][observer.CLI_NEVER_READY] = {"version": "3.0.1", "sha256": "d" * 64, "source": source,
                                                     "version_environment": "3.0.1", "planted": list(observer.CLI_NEVER_READY_PLANT)}
        rows = result["build"]["cleanup"]["owned_processes"]
        rows += [{"label": label, "pid": 900 + index, "exit": 0} for index, label in enumerate(("build-never-ready", "never-ready-version"))]
        home = result["paths"]["m1-install"]["checks"]["initial-home"]
        offer = home["system"]["stages"]["next-offer"]
        said = {**offer, "changes": "Fixture never-ready", "same_window": False, "status":
                "The updated Home could not start. Your previous release is ready. Check the update again."}
        home["never_ready"] = {**home["post_update_rollback"], "elapsed_ms": 128_000, "system": said}
        home["never_ready_first"] = {"from": "3.0.1", "to": self.v3_start(), "elapsed_ms": 131_000, "authenticated_health": True, "preserved": True,
                                     "system": {**said, "current_version": self.v3_start(), "installed_version": self.v3_start(),
                                                "status": observer.cli_never_ready_status(self.v3_start())}}
        return result

    def test_check_result_knows_which_locks_say_when_their_program_was_born(self):
        stable = str(Path(observer.__file__).with_name("update-hop-stable-release.json"))
        for pin, silent in (("", ()), (stable, ("m1-install", "m2-apply"))):
            with self.subTest(pin), patch.dict(os.environ, {observer.CLI_PIN_ENV: pin}):
                good = self.hop_result(self.v3_start(), "3.0.0", "3.0.1", platform="aarch64-linux",
                                       staging="itself" if pin == stable else "retained-controller", rehearsal=True)
                observer.cli_check_result(good, "aarch64-linux")
                for label in ("m1-install", "m2-apply", "seed-version-tampered-binary"):
                    bad = copy.deepcopy(good)
                    lock = bad["coordination"][label]
                    self.assertEqual("process_birth" not in lock, label in silent)
                    lock.pop("process_birth", None) or lock.update(process_birth="1:2")
                    with self.assertRaisesRegex(ValueError, f"coordination.{label}.process_birth"):
                        observer.cli_check_result(bad, "aarch64-linux")

    def test_check_result_holds_a_run_to_the_release_that_never_becomes_ready(self):
        good = self.never_ready_result()
        self.assertEqual(observer.cli_check_result(good, "aarch64-linux")["proof_scope"], "local-rehearsal")
        # Without the second broken release a result is good only for whoever asked for one, and then it may not have two.
        once = copy.deepcopy(good)
        del once["paths"]["m1-install"]["checks"]["initial-home"]["never_ready"]
        with self.assertRaisesRegex(ValueError, "never_ready"):
            observer.cli_check_result(once, "aarch64-linux")
        with patch.dict(os.environ, {observer.CLI_BROKEN_ONCE_ENV: "old"}):
            observer.cli_check_result(once, "aarch64-linux")
            with self.assertRaisesRegex(ValueError, "never_ready"):
                observer.cli_check_result(good, "aarch64-linux")
        text = json.dumps(good)
        def home(result):
            return result["paths"]["m1-install"]["checks"]["initial-home"]
        for name, change in (
            ("the built release was never tried", lambda result: home(result).pop("never_ready")),
            ("the published release never met it", lambda result: home(result).pop("never_ready_first")),
            ("the published release stayed broken", lambda result: home(result)["never_ready_first"].update(to="3.0.1")),
            ("an undescribed release was tried", lambda result: result["build"].pop("never-ready")),
            ("the program is an ordinary one", lambda result: result["build"]["never-ready"].update(sha256="c" * 64)),
            ("another fault was planted", lambda result: result["build"]["never-ready"].update(planted=["a", "b", "c"])),
            ("Home came back before the updater gave up", lambda result: home(result)["never_ready"].update(elapsed_ms=2_000)),
            ("Home stayed on the broken release", lambda result: home(result)["never_ready"].update(to="3.0.1")),
            ("data changed", lambda result: home(result)["never_ready"].update(preserved=False)),
            ("System said something else", lambda result: home(result)["never_ready"]["system"].update(status="Home is up to date.")),
        ):
            changed = json.loads(text)
            change(changed)
            with self.subTest(name=name), self.assertRaises(ValueError):
                observer.cli_check_result(changed, "aarch64-linux")

    def test_a_local_result_never_passes_where_ci_runs(self):
        path = self.root / "local-result.json"
        path.write_text(json.dumps(self.never_ready_result()))
        for hosted, code in (("", 0), ("true", 2)):
            with self.subTest(hosted=hosted), patch.object(observer.sys, "argv", ["observer", "check-result", str(path)]), \
                 patch.dict(observer.os.environ, {"CI": hosted, "GITHUB_ACTIONS": hosted}), patch.object(observer, "cli_host_platform", return_value="aarch64-linux"), \
                 patch.object(observer.os, "umask"), patch.object(observer.signal, "signal"), \
                 contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as stderr:
                self.assertEqual(observer.main(), code, stderr.getvalue())
            self.assertEqual("not CI's own result" in stderr.getvalue(), bool(hosted))

    def test_a_result_says_who_built_the_programs(self):
        result = self.never_ready_result()
        build = result["build"]
        build["built_by"] = observer.CLI_BUILT_BY
        built = [row for row in build["cleanup"]["owned_processes"] if row["label"].startswith("build-")]
        self.assertTrue(built)
        with self.assertRaises(ValueError):  # they were built before, so the harness built nothing
            observer.cli_check_result(result, "aarch64-linux")
        build["cleanup"]["owned_processes"] = [row for row in build["cleanup"]["owned_processes"] if row not in built]
        observer.cli_check_result(result, "aarch64-linux")
        build["command"] = observer.cli_build_commands("aarch64-linux")[1]
        observer.cli_check_result(result, "aarch64-linux")
        for command in ([*observer.CLI_BUILD_COMMAND, "--features", "more"], observer.cli_build_commands("x86_64-linux")[1]):
            build["command"] = command
            with self.assertRaises(ValueError):
                observer.cli_check_result(result, "aarch64-linux")

    def test_people_is_a_page_before_the_update_and_a_program_after_it(self):
        support, published = self.qualified_home_support(), self.qualified_home_support(self.root / "published-support", b"old ")
        for folder, old, found in ((support, False, ("people.component.wasm", False)), (published, True, ("browser/index.html", True))):
            entry, _, _ = observer.cli_qualified_home(folder, "darwin-arm64", "people", old)
            self.assertEqual((entry["entrypoint"], bool(entry["browser_assets"])), found)
            with self.assertRaisesRegex(ValueError, "entrypoint differs"):
                observer.cli_qualified_home(folder, "darwin-arm64", "people", not old)

    def test_the_planted_fault_lives_only_in_a_copy(self):
        name, before, planted = observer.CLI_NEVER_READY_PLANT
        product = Path(observer.__file__).resolve().parents[1] / name
        kept = product.read_bytes()
        copy = observer.cli_planted_source(self.root)
        committed = subprocess.check_output(["git", "show", "HEAD:" + name], cwd=product.parent).decode()
        self.assertEqual((copy / name).read_text(), committed.replace(before, planted + before))
        self.assertNotIn(planted, committed)
        self.assertEqual(product.read_bytes(), kept)

    def test_a_record_without_contents_still_tells_a_clean_source(self):
        tree = self.root / "sent"
        git = lambda *args: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-C", str(tree), *args],
                                           check=True, capture_output=True, text=True).stdout
        tree.mkdir()
        (tree / "real").write_text("a")
        (tree / "link").symlink_to("real")
        git("init", "-q")
        git("add", ".")
        git("commit", "-qm", "saved")
        # In a local run git knows the hash of the link's target and not the target.
        listed = git("ls-files", "-s", "link").split()[1]
        (tree / ".git/objects" / listed[:2] / listed[2:]).unlink()
        (tree / ".git/index").unlink()
        git("read-tree", "HEAD")
        self.assertEqual(git("status", "--porcelain"), " M link\n")  # what git itself says
        self.assertEqual(observer.cli_source_changes(tree), [])
        (tree / "link").unlink()
        (tree / "link").symlink_to("other")
        self.assertEqual(observer.cli_source_changes(tree), [" M link"])
        (tree / "new").touch()
        self.assertEqual(observer.cli_source_changes(tree), [" M link", "?? new"])

    # All that may differ between good runs without the checker seeing it. These texts only have
    # to say something, and Home itself may restore these two windows.
    FREE_LEAVES = {("system", "stages", stage, "status") for stage in ("new-offer", "retry-offer", "updater-offer", "tampered-offer", "refused", "installer-offer", "next-offer")} | {
        ("system", "stages", stage, "same_window") for stage in ("updated", "next-updated")}
    # These lists are as long as the run or the release makes them; each row is still checked.
    FREE_ROWS = {("cleanup.ended", "[]"), ("cleanup.ended.0", "left out"),
                 ("build.cleanup.ended", "[]"), ("build.cleanup.ended.0", "left out"),
                 *(("paths.m1-install.checks.initial-home.system.provider_warnings." + row, what) for row, what in (
                     ("before", "unknown row"), ("after", "[]"), ("after.0", "left out")))}

    def test_check_result_refuses_a_change_of_any_single_leaf(self):
        """Every leaf of a good result, changed once and by itself, makes it a bad result. So
        does every record or field that is missing, and one that nobody described."""
        for writer in ({"platform": "aarch64-linux"}, {"platform": "aarch64-darwin"}, {"staging": "itself"}, {"rehearsal": True},
                       {"platform": "aarch64-darwin", "rehearsal": True}):
            other = self.hop_result(self.v3_start(), "3.0.0", "3.0.1", **writer)
            with self.subTest(writer=writer):
                self.assertEqual(observer.cli_check_result(other, other["platform"])["status"], "passed")
                other["build"]["note"] = "nobody described this"
                with self.assertRaisesRegex(ValueError, "build.note is unknown"):
                    observer.cli_check_result(other, other["platform"])
        good = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        self.assertEqual(observer.cli_check_result(good, "x86_64-linux")["status"], "passed")
        text = json.dumps(good)

        def nodes(value, path=()):
            yield path, value
            for key, child in value.items() if isinstance(value, dict) else enumerate(value) if isinstance(value, list) else ():
                yield from nodes(child, (*path, key))

        def refused(path, change, what):
            changed = json.loads(text)
            parent = changed
            for key in path[:-1]:
                parent = parent[key]
            change(parent, path[-1])
            try:
                observer.cli_check_result(changed, "x86_64-linux")
            except ValueError:
                return True
            accepted.append((".".join(map(str, path)), what))
            return False

        def put(value):
            return lambda parent, key: parent.__setitem__(key, value)

        accepted, leaves, free = [], 0, set()
        for path, value in list(nodes(good)):
            if not path:
                continue
            refused(path, lambda parent, key: parent.__delitem__(key), "left out")
            for other in (None, [], {}, "", -1):
                if type(other) is not type(value) or other != value:
                    refused(path, put(other), other)
            if isinstance(value, dict):
                refused((*path, "note"), put("nobody described this"), "unknown field")
                continue
            if isinstance(value, list):
                refused(path, lambda parent, key: parent[key].append("nobody described this"), "unknown row")
                continue
            leaves += 1
            # The same kind with another value, and Python's equal value of another kind.
            similar = {bool: [lambda: not value, lambda: int(value)], int: [lambda: value + 0.0, lambda: str(value), lambda: -value - 7],
                       str: [lambda: value + "?", lambda: value.upper() + "!"], type(None): [lambda: False, lambda: "None"]}[type(value)]
            for index, other in enumerate(similar):
                if path[-4:] in self.FREE_LEAVES and index == 0 or path[-4:] in self.FREE_LEAVES and isinstance(value, str):
                    free.add(path[-4:])
                    continue
                refused(path, put(other()), other())
        self.assertGreater(leaves, 1000)
        self.assertEqual(free, self.FREE_LEAVES)
        self.assertEqual({(path, str(what)) for path, what in accepted}, self.FREE_ROWS)

    def test_check_result_ties_the_records_of_one_run_together(self):
        """Walk the checker's own table. A field that must equal others gets another value that is
        valid by itself; a field that must differ gets the value of another record. The table
        alone catches each one, and the verdict is a refusal."""
        for platform in ("x86_64-linux", "aarch64-darwin"):
            good = self.hop_result(self.v3_start(), "3.0.0", "3.0.1", platform=platform)
            text = json.dumps(good)

            def refused(path, value, name):
                changed = json.loads(text)
                folder, _, key = path.rpartition(".")
                row = observer.cli_at(changed, folder) if folder else changed
                self.assertNotEqual(row[key], value)
                row[key] = value
                described = observer.cli_good_result(changed, "3.0.0", "3.0.1")
                with self.subTest(platform=platform, path=path, tie=name):
                    # Valid by itself, but for the rules that compare two fields in place.
                    self.assertLessEqual({entry.split(" is not ")[1] for entry in observer.cli_differences(changed, described)}, {"a later revision"})
                    self.assertTrue(any(broken.startswith(name + " ") for broken in observer.cli_broken_ties(changed)))
                    with self.assertRaises(ValueError):
                        observer.cli_check_result(changed, platform)
            equal, different = observer.cli_ties(good)
            self.assertGreater(len(equal), 40)
            for name, paths in equal:
                self.assertGreater(len(paths), 1, name)
                for path in paths:
                    value = observer.cli_at(good, path)
                    refused(path, value + 100000 if isinstance(value, int) else {"commit": "f" * 40, "tree": "f" * 40} if isinstance(value, dict)
                            else [] if isinstance(value, list) else "f" * 64 if len(value) == 64
                            else value + ("other" if value.startswith("baf") else "-other"), name)
            for name, paths in different:
                self.assertGreater(len(paths), 1, name)
                for path in paths:
                    for other in paths:
                        if other != path:
                            refused(path, observer.cli_at(good, other), name)

    def test_check_result_refuses_values_that_only_their_own_record_can_judge(self):
        good = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        text = json.dumps(good)
        stages, repeat = "~.system.stages.", "paths.m2-discovery.checks.repeat"
        additions = good["paths"]["m2-discovery"]["checks"]["repeat"]["custody_additions"]
        for changes in (
                {repeat: {"custody_additions": sorted([*additions, "capsules/sentinel/data"])}},
                {repeat: {"custody_additions": [entry.replace(".library.", ".sentinel.") for entry in additions]}},
                {repeat: {"custody_additions": additions[1:]}},
                {"paths.m2-discovery.checks.apply": {"old_helpers_left": ["shell", "another"]}},
                {stages + "updated": {"status": "Home is up to date.", "same_window": True}},
                {stages + "next-updated": {"status": "Home is up to date.", "same_window": True}},
                {stages + "updated": {"status": "Updated to 3.0.1. Reload Home to finish."}},
                {"~.undo.user_data": {"after_update": ["state/written-after-update", "capsules/by-cid/bafybeiother"]}},
                {"~.interruption": {"staged": "bin/other"}}, {"~.system.provider_warnings": {"after": ["a new warning"]}},
                {"cleanup.owned_processes.@m2-wrong-version": {"exit": 101}, "paths.m2-discovery.checks.wrong-version": {"exit": 101}},
                {"cleanup.owned_processes.@cli-interrupt": {"exit": 0}}, {"cleanup.owned_processes.@ubuntu-home": {"exit": -9}},
                {"cleanup.owned_processes.@home-system": {"label": "another"}}, {"setup.m1-setup": {"timed_out": True}},
                {"previous_release": {"release_cid": "bafyother"}}, {"build.old": {"release_sha256": "9" * 64}}):
            changed = json.loads(text)
            for path, fields in changes.items():
                row = observer.cli_at(changed, path)
                self.assertLessEqual(set(fields), set(row))
                row.update(fields)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                observer.cli_check_result(changed, "x86_64-linux")
        # A new System window may say only that Home is up to date.
        changed = json.loads(text)
        observer.cli_at(changed, stages + "updated")["status"] = "Home is up to date."
        self.assertEqual(observer.cli_check_result(changed, "x86_64-linux")["status"], "passed")

    def test_check_result_requires_crash_rollback(self):
        result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        result["target_version"] = "3.0.0"

        def check():
            return observer.cli_check_result(result, "x86_64-linux")

        def require_field(row, key, path):
            value = row[key]
            with self.subTest(missing=path), patch.dict(row), self.assertRaises(ValueError):
                del row[key]
                check()
            with self.subTest(false=path), patch.dict(row, {key: False}), self.assertRaises(ValueError):
                check()
            if isinstance(value, dict):
                for child in list(value):
                    require_field(value, child, path + "." + child)

        self.assertEqual(check()["status"], "passed")
        for key in ("crash_rollback", "cleanup"):
            require_field(result, key, key)
        with patch.dict(result["cleanup"], remaining_pids=[51]), self.assertRaisesRegex(ValueError, "processes"):
            check()
        proof = result["crash_rollback"]
        for name in ("staging", "automatic", "cold", "cli"):
            for field in ("snapshot_sha256", "restored_sha256"):
                with self.subTest(case=name, field=field), patch.dict(proof[name], {field: "b" * 64}), \
                     self.assertRaisesRegex(ValueError, "invalid crash rollback"):
                    check()
            if name != "cli":
                with self.subTest(baseline=name), patch.dict(proof[name], snapshot_sha256="b" * 64,
                        restored_sha256="b" * 64), self.assertRaisesRegex(ValueError, "System rollback baseline"):
                    check()
        for staging in ("retained-controller", "itself"):
            result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1", staging=staging)
            self.assertEqual(check()["status"], "passed")
        # A command that the person has to know is no repair.
        for name in ("staging", "cli"):
            with self.subTest(by_hand=name), patch.dict(result["crash_rollback"][name], recovery="offline"), \
                 self.assertRaisesRegex(ValueError, "invalid crash rollback: " + name):
                check()

    def test_engine_recovery_runs_the_full_installer_over_the_old_engine(self):
        self.run_engine_recovery()

    def test_engine_recovery_refuses_incomplete_installs_and_data_loss(self):
        for fault, reason in (
            ("old install", "previous install failed"), ("new install", "install command failed"),
            *((name, "wrong " + name) for name in ("binary", "components", "catalogue")),
            ("mode", "differs from its receipt"), ("receipt", "differs from its receipt"),
            ("published", "not the published engine"), ("executable", "wrong replacement executable"),
            ("unchanged", "did not replace"), ("document", "changed the document"),
            ("start", "did not start"), ("stop", "did not stop cleanly"),
        ):
            with self.subTest(fault=fault), self.assertRaisesRegex(ValueError, reason):
                self.run_engine_recovery(fault)

    def run_engine_recovery(self, fault=None):
        home = self.root / (fault or "engine")
        self.manifest.update(platform="x86_64-linux", old={"version": "2.0.2"})
        data = home / observer.CLI_DATA
        folder = data / "libexec/llama.cpp/b10516/linux-amd64"
        engine = folder / "llama-server"
        phases = []

        def put(side):
            folder.mkdir(parents=True, exist_ok=True)
            folder.chmod(0o700)
            engine.write_text("old" if fault == "unchanged" else side)
            engine.chmod(0o700)
            checksum = "sha256:" + observer.digest(engine)
            row = dict(cid=side, release_path=observer.CLI_ENGINE_ARCHIVE, size=3, checksum=checksum,
                       executable_checksum=checksum, install_path=folder.relative_to(data).as_posix(), binary_path=engine.name)
            component = {"version": "b10516", "platforms": {"linux-amd64": row}}
            if side == "new" and fault == "executable":
                row["executable_checksum"] = "sha256:" + "0" * 64
            publication = self.manifest["publications"][side]
            publication["components"] = self.add(side + "/components.json", {"external": {"llama-server": component}})
            for name, target in (("binary", home / ".local/bin/elastos"), ("components", data / "components.json"),
                                 ("catalogue", data / "model-catalog.json")):
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(self.root / publication[name], target)
                if side == "new" and fault == name:
                    target.write_bytes(b"changed")
            if side == "new" and fault == "receipt":
                checksum = "sha256:" + "0" * 64
            observer.write(folder / ".elastos-engine.json", dict(archive_sha256=checksum, platform="linux-amd64",
                           version="b10516", entries=[dict(path=engine.name, sha256=checksum)]))
            folder.chmod(0o700 if side == "new" and fault == "mode" else 0o500)

        def setup(path, label, side, *, extra):
            self.assertEqual((path, side, extra), (home, "old", ["--profile", "home", "--with", "llama-server"]))
            put(side)
            self.addCleanup(folder.chmod, 0o700)
            self.manifest.update(previous={"published_components": self.manifest["publications"]["old"]["components"]},
                                 initial_home={})
            if fault == "published":
                published = observer.cli_json(data / "components.json")
                published["external"]["llama-server"]["platforms"]["linux-amd64"]["checksum"] = "sha256:" + "0" * 64
                self.manifest["previous"]["published_components"] = self.add("published.json", published)

        def install(path, label, side, *, with_setup=False):
            self.assertEqual((path, phases[-1], with_setup), (home, side, side == "new"))
            if side == "new":
                self.assertEqual(engine.read_text(), "old")
                self.assertEqual(folder.stat().st_mode & 0o777, 0o500)
                put(side)
            return {"exit": int(fault == side + " install")}

        steps = SimpleNamespace(phase=phases.append, setup=setup, install=install)
        def spawn(argv, env, cwd, label, umask):
            self.assertEqual((label, argv[1:]), ("engine-home", ["home", "--browser", "--no-open"]))
            self.assertEqual(engine.read_text(), "new")
            if fault == "document":
                (data / "state/engine-document.txt").write_bytes(b"changed")
            (data / "update-controller").mkdir()
            observer.cli_write_private(data / "update-controller/status.json", b'{"phase":"ready","controller_pid":42}')
            return SimpleNamespace(pid=42, poll=lambda: None, wait=lambda timeout: int(fault == "stop"))

        processes = SimpleNamespace(roots={}, text=lambda *_: "", spawn=spawn, signal_process=Mock())
        ready = {"generation": "7" * 32, "authenticated_health": fault != "start"}
        with patch.object(observer, "cli_observe_initial_home", return_value=ready) as observe, \
                patch.object(observer, "cli_verify_setup_support", wraps=observer.cli_verify_setup_support) as verify:
            result = observer.cli_engine_recovery(processes, self.root, self.manifest, home, steps)
        verify.assert_called_once_with(self.root, observer.cli_support_view(self.manifest, "new"), home)
        observe.assert_called_once()
        processes.signal_process.assert_called_once_with(42, observer.signal.SIGTERM, group=True)
        self.assertEqual(result["home"]["generation"], ready["generation"])
        self.assertEqual(phases, ["old", "new"])
        self.assertEqual(result["after"], hashlib.sha256(b"new").hexdigest())

    def test_linux_amd64_from_202_needs_installer_recovery_with_an_existing_engine(self):
        stable = Path(observer.__file__).with_name("update-hop-stable-release.json")
        with patch.dict(os.environ, {observer.CLI_PIN_ENV: str(stable)}):
            result = self.hop_result("2.0.2", "3.0.0", "3.0.1", "x86_64-linux", "itself")
            checks = result["paths"]["m1-install"]["checks"]
            locks = result["coordination"]
            with patch.dict(locks["engine-recovery"], pid=locks["engine-install"]["pid"]), \
                    self.assertRaisesRegex(ValueError, "the locks of the Homes"):
                observer.cli_check_result(result, "x86_64-linux")
            row = checks.pop("engine-recovery")
            with self.assertRaisesRegex(ValueError, "engine-recovery"):
                observer.cli_check_result(result, "x86_64-linux")
            checks["engine-recovery"] = dict(row, after=row["before"])
            with self.assertRaisesRegex(ValueError, "the two engines"):
                observer.cli_check_result(result, "x86_64-linux")

    def test_system_staging_requires_the_pinned_recovery_route(self):
        stable = Path(observer.__file__).with_name("update-hop-stable-release.json")
        with patch.dict(os.environ, {observer.CLI_PIN_ENV: str(stable)}):
            for platform in ("x86_64-linux", "aarch64-linux", "aarch64-darwin"):
                with self.subTest(platform=platform):
                    good = self.hop_result("2.0.2", "3.0.0", "3.0.1", platform, "itself")
                    self.assertEqual(observer.cli_check_result(good, platform)["status"], "passed")
                    row = good["crash_rollback"]["staging"]
                    for wrong in ({"recovery": "restored"}, {"recovery": "offline"},
                                  {"journal_phase": "candidate_pending"}, {"journal_phase": None}):
                        with patch.dict(row, wrong), self.assertRaisesRegex(ValueError, "staging"):
                            observer.cli_check_result(good, platform)
                    handoff = self.hop_result("2.0.2", "3.0.0", "3.0.1", platform, "retained-controller")
                    with self.assertRaisesRegex(ValueError, "invalid crash rollback: staging"):
                        observer.cli_check_result(handoff, platform)

    def crash_fixture(self, home):
        data, binary = home / observer.CLI_DATA, home / ".local/bin/elastos"
        paths = dict(runtime_binary=binary, components=data / "components.json", sources=data / "sources.json",
                     release_head=data / "installation/release-head.json", release_manifest=data / "installation/release.json")
        support = data / "capsules/library/document"
        for path in (*paths.values(), support):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"old")
        old = observer.digest(binary)
        new = self.manifest["files"][self.manifest["publications"]["new"]["binary"]]["sha256"]
        manifest = {"proof_kind": "harness-self-test", "old": {"version": "2.0.2", "binary_sha256": old},
                    "new": {"version": "3.0.0", "binary_sha256": new},
                    "files": self.manifest["files"], "publications": self.manifest["publications"]}
        record = {"schema": "elastos.install-transaction/v3", "transaction_id": "a" * 32,
                  "data_dir": str(data), "binary_basename": "elastos", "phase": "staging",
                  "entries": [{"id": key, "original_sha256": old, "staged_sha256": new} for key in paths]}
        return manifest, paths, support, binary.parent / ".elastos.update-journal.json", record

    def write_private(self, path, value):
        observer.write(path, value)
        path.chmod(0o600)

    def cli_crash_fixture(self):
        home, manager, session = self.root, unittest.mock.Mock(), unittest.mock.Mock(cli_only=True)
        manifest, paths, support, journal, record = self.crash_fixture(home)

        def spawn(argv, *args):
            self.assertEqual(argv, [str(paths["runtime_binary"]), "update", "--yes"])
            self.write_private(journal, record)
            return unittest.mock.Mock(pid=51, **{"poll.return_value": None, "wait.return_value": -9})
        def publish(name):
            # The new release repairs while no publisher answers.
            if name is None and session.repairs:
                journal.unlink(missing_ok=True)
                if session.damaged:
                    session.damaged.write_bytes(b"changed")

        session.damaged, session.repairs = None, True
        manager.spawn.side_effect = spawn
        session.stop.return_value, session.publish.side_effect = 0, publish
        session.stages, session.start.return_value = home, {"generation": "restored"}
        return manager, manifest, session, (*paths.values(), support), journal, record

    def test_cli_crash_compares_restored_bytes_before_reopening_home(self):
        manager, manifest, session, paths, _, _ = self.cli_crash_fixture()
        with patch.object(observer, "cli_home_snapshot", return_value={}):
            for damaged in paths:
                session.damaged = damaged
                with self.subTest(file=damaged.name), self.assertRaisesRegex(ValueError, "release or support checksums"):
                    observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)
                manager.signal_process.assert_called_with(51, observer.signal.SIGKILL, group=True)
                session.start.assert_not_called()
                damaged.write_bytes(b"old")
            session.damaged = None
            row = observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)["cli"]
            self.assertEqual(row["snapshot_sha256"], row["restored_sha256"])
            self.assertEqual(row["recovery"], "itself")
            session.command.assert_not_called()
            session.start.assert_called_once_with("cli-restored", "old")
            session.observe_data.assert_called_once_with("cli")

    def test_cli_crash_of_202_needs_the_repair_of_the_new_release(self):
        manager, manifest, session, paths, journal, _ = self.cli_crash_fixture()
        kept = paths[0].parent / ".elastos.first-update"
        elapsed = 0

        def sleep(seconds):
            nonlocal elapsed
            elapsed += seconds
            if session.repairs and elapsed > 1:
                kept.unlink(missing_ok=True)

        with patch.object(observer, "cli_home_snapshot", return_value={}), \
             patch.object(observer.time, "monotonic", side_effect=lambda: elapsed), \
             patch.object(observer.time, "sleep", side_effect=sleep):
            session.repairs = False
            with self.assertRaisesRegex(ValueError, "did not repair the interrupted update"):
                observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)
            self.assertTrue(90 <= elapsed < 91)
            session.start.assert_not_called()
            journal.unlink()
            # It is done when its own program is gone too.
            session.repairs, elapsed = True, 0
            kept.write_bytes(b"new")
            observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)
            self.assertGreater(elapsed, 1)

    def test_a_snapshot_waits_until_the_new_release_has_tidied(self):
        """Home's keeper of the first update works on after the old command has said that it is done. Nothing of it may stay,
        and a file that goes away under a snapshot is named."""
        home = self.root / "tidied"
        kept = observer.cli_kept_for_a_cut(home)
        source = (Path(__file__).resolve().parents[1] / "elastos/crates/elastos-server/src/first_update.rs").read_text()
        for name, path in zip(("PROGRAM", "NOTE", "PARTS"), kept):
            self.assertEqual(re.findall(rf'^const {name}: &str = "(.+)";', source, re.M), [path.name])
        observer.cli_tidied(home)
        for path in kept:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("kept")
            elapsed = 0

            def sleep(seconds, goes=path):
                nonlocal elapsed
                elapsed += seconds
                if elapsed > 80:
                    goes.unlink(missing_ok=True)

            with patch.object(observer.time, "monotonic", side_effect=lambda: elapsed), patch.object(observer.time, "sleep", side_effect=sleep):
                observer.cli_tidied(home)
                self.assertGreater(elapsed, 80, path.name)
                path.write_text("kept")
                with patch.object(observer.time, "sleep", side_effect=lambda seconds: sleep(seconds, self.root / "other")), \
                     self.assertRaisesRegex(ValueError, "did not remove what it kept .*" + re.escape(path.name)):
                    elapsed = 0
                    observer.cli_tidied(home)
            path.unlink()
        lost = home / "data/one"
        lost.parent.mkdir()
        lost.write_text("1")
        with patch.object(observer, "digest", side_effect=FileNotFoundError(2, "gone", str(lost))), \
             self.assertRaisesRegex(ValueError, "lost a file while it read it: data/one$"):
            observer.files(home)

    def test_the_new_release_repairs_for_the_versions_that_the_product_names(self):
        """Its keeper holds the installation for a moment after the updater is gone. A journey that starts the Home of
        before in that moment reads "another writer owns the installation lock"."""
        source = (Path(__file__).resolve().parents[1] / "elastos/crates/elastos-server/src/first_update.rs").read_text()
        self.assertEqual(re.findall(r"before\.is_some_and\(\|it\| it\.major < (\d+)\)", source), ["3"])
        for old, repairs in (("2.0.2", True), ("2.1.0-rc.4", True), ("2.9.9", True), ("3.0.0-rc.1", False), ("3.0.1", False)):
            self.assertIs(observer.cli_new_release_repairs(old), repairs, old)
        manager, manifest, session, _, journal, _ = self.cli_crash_fixture()
        manifest["old"]["version"] = "2.1.0-rc.4"
        session.start.side_effect = lambda *_: self.assertFalse(journal.exists()) or {"generation": "restored"}
        with patch.object(observer, "cli_home_snapshot", return_value={}):
            row = observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)["cli"]
        self.assertEqual(row["recovery"], "itself")

    def test_cli_crash_from_3_0_is_finished_by_the_start_of_home(self):
        manager, manifest, session, _, journal, _ = self.cli_crash_fixture()
        manifest["old"]["version"], manifest["new"]["version"] = "3.0.0", "3.0.1"

        def start(*args):
            self.assertTrue(journal.exists())
            journal.unlink()
            return {"generation": "restored"}

        session.start.side_effect = start
        with patch.object(observer, "cli_home_snapshot", return_value={}):
            row = observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)["cli"]
            self.assertEqual(row["recovery"], "home-start")
            session.publish.assert_not_called()
            session.start.side_effect = None
            with self.assertRaisesRegex(ValueError, "pending work"):
                observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)

    def test_cli_crash_allows_progress_only_within_the_same_transaction(self):
        manager, manifest, session, _, journal, record = self.cli_crash_fixture()

        def kill(*args, **kwargs):
            if stopped is None:
                journal.unlink()
            else:
                self.write_private(journal, stopped)
            return True

        manager.signal_process.side_effect = kill
        with patch.object(observer, "cli_home_snapshot", return_value={}):
            for phase in ("staging", "prepared", "committing"):
                stopped = dict(record, phase=phase, support=[{"path": "capsules/library"}])
                with self.subTest(advance=phase):
                    row = observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)["cli"]
                    self.assertEqual(row["phase"], phase)
            # The new release can be at work, or have finished, before the first look.
            for stopped in (dict(record, phase="recovering"), None):
                with self.subTest(repaired=stopped):
                    row = observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)["cli"]
                    self.assertEqual((row["phase"], row["recovery"]), ("staging", "itself"))
            manifest["old"]["version"], manifest["new"]["version"] = "3.0.0", "3.0.1"
            session.reset_mock(side_effect=False)
            record["support"] = [{"path": "capsules/library"}]
            changed = copy.deepcopy(record["entries"])
            changed[1]["staged_sha256"] = "c" * 64
            for change in ({"transaction_id": "c" * 32}, {"entries": changed}, {"data_dir": "other"},
                           {"binary_basename": "other"}, {"schema": "other"}, {"phase": "committed"},
                           {"restart": {"phase": "candidate_pending"}}, {"support": []}, {"phase": "recovering"}, None):
                stopped = dict(record, **change) if change else None
                with self.subTest(change=change), self.assertRaisesRegex(ValueError, "CLI"):
                    observer.cli_crash_rollback_journey(manager, manifest, self.root, self.root, session)
                journal.unlink(missing_ok=True)
                session.start.assert_not_called()

    def run_system_crashes(self, staging="staging", fault=None, check_providers=False, *,
                           versions=("2.0.2", "3.0.0"), executable=None, census=None,
                           check_staging=False):
        with tempfile.TemporaryDirectory(dir=self.root) as directory:
            home = Path(directory)
            manifest, paths, support, journal, record = self.crash_fixture(home)
            manifest["old"]["version"], manifest["new"]["version"] = versions
            legacy = versions[0].startswith("2.")  # the new release repairs, as first_update.rs says
            data = home / observer.CLI_DATA
            controller = data / "update-controller"
            controller.mkdir()
            active = controller / "active-request.json"
            manager = unittest.mock.Mock(providers={51: "controller"})
            gateway = {"pid": 52, "group": 52, "start": "gateway"}
            session = unittest.mock.Mock(cli_only=False, stages=home, identities=[gateway.copy()])
            binary = paths["runtime_binary"]
            original = binary.read_bytes()
            child = {"pid": 53, "group": 53, "parent": 51, "start": "candidate"}
            if fault == "automatic birth":
                child["start"] = "other"
            cases = iter(("staging", "automatic", "cold"))
            backups = set()
            plan = {"previous_version": versions[0], "candidate_version": versions[1],
                    "controller_sha256": manifest["old"]["binary_sha256"]}
            entries = [{"path": "capsules/library", "original": {}}, {"path": "tools", "original": None}]

            def restart_journal(phase, restart):
                self.write_private(journal, dict(record, schema="elastos.install-transaction/v4",
                                                 phase=phase, restart=restart, support=entries))

            def current():
                name = next(cases)
                plan["request_id"] = name
                self.write_private(active, {"id": name})
                if name == "staging":
                    if fault == "restart already planned":
                        restart_journal("prepared", {"phase": "candidate_pending", "plan": plan})
                    elif fault != "download only":
                        self.write_private(journal, record)
                    self.write_private(controller / "status.json", {
                        "phase": "downloading", "id": name, "controller_pid": 51, "controller_start": "controller",
                        "current_version": versions[0], "new_version": versions[1], "host_pid": 52})
                else:
                    if name == "cold":
                        for key, path in paths.items():
                            backup = path.parent / ".elastos.update-rollback" / key
                            backup.parent.mkdir(exist_ok=True)
                            backups.add(backup.parent)
                            shutil.copy2(path, backup)
                            if fault == "cold release" and key == "runtime_binary":
                                backup.write_bytes(b"wrong")
                    if fault != name + " old binary":
                        shutil.copyfile(self.root / manifest["publications"]["new"]["binary"], binary)
                    restart = {"phase": "candidate_running", "pid": 53, "process_start": "candidate", "plan": plan}
                    restart_journal("committed", restart)
                return unittest.mock.Mock(pid=51, **{"poll.return_value": None, "wait.return_value": -9})

            def kill(pid, sig, start=None, group=False):
                name = plan["request_id"]
                self.assertEqual(sig, observer.signal.SIGKILL)
                if check_providers and name in ("automatic", "cold"):
                    manager.observe_providers.assert_called_once_with(child["pid"])
                    manager.observe_providers.reset_mock()
                if name == "automatic":
                    self.assertEqual((pid, start, group), (53, "candidate", False))
                    return fault != "automatic kill"
                self.assertEqual((pid, group), (51, True))
                if name == "staging":
                    if check_staging:
                        self.assertEqual(manager.providers.get(gateway["pid"]), gateway["start"])
                    if staging is None:
                        journal.unlink(missing_ok=True)
                    elif staging in ("staging", "prepared"):
                        stopped = dict(record, phase=staging)
                        if fault == "another transaction":
                            stopped["transaction_id"] = "b" * 32
                        self.write_private(journal, stopped)
                    elif staging:
                        restart_plan = dict(plan, request_id="other") if fault == "restart request" else plan
                        restart_journal("prepared", {"phase": staging, "plan": restart_plan})
                    if fault == "staging request":
                        status = observer.cli_private_json(controller / "status.json")
                        self.write_private(controller / "status.json", dict(status, id="other"))
                else:
                    saved = data / ".elastos.update-support"
                    backups.add(saved)
                    shutil.copytree(support.parent, saved / "rollback-0")
                    if fault == "cold support":
                        (saved / "rollback-0/document").write_bytes(b"wrong")
                return True

            def publish(name):
                self.assertTrue(legacy)
                self.assertEqual(plan["request_id"], "staging")
                self.assertEqual(journal.exists(), name is None and staging is not None)
                if fault != "no repair":
                    journal.unlink(missing_ok=True)

            def ready(release, request):
                self.assertEqual((release, request), ("old", plan["request_id"]))
                if request == "staging":
                    # Once the restart is planned, the controller of before goes on with it.
                    self.assertEqual(journal.exists(), staging is not None and (not legacy or staging == "candidate_pending"))
                elif request == "cold":
                    shutil.copy2(binary.parent / ".elastos.update-rollback/runtime_binary", binary)
                else:
                    binary.write_bytes(original)
                if request != "automatic" or fault not in ("late unlink", "stuck request"):
                    active.unlink()
                journal.unlink(missing_ok=True)
                for path in backups:
                    shutil.rmtree(path)
                return {"generation": request}

            def text(label, *args):
                return "" if fault == label else "Finishing the interrupted Home restart."

            manager.signal_process.side_effect, manager.text.side_effect = kill, text
            session.current.side_effect, session.publish.side_effect = current, publish
            session.wait_ready.side_effect = ready
            session.start.side_effect = lambda label, *args: ready(*args)
            elapsed = 0

            def sleep(seconds):
                nonlocal elapsed
                elapsed += seconds
                if fault == "group timeout":
                    self.assertLessEqual(elapsed, 35)
                elif fault == "no repair":
                    self.assertLessEqual(elapsed, 90.1)
                else:
                    self.assertLessEqual(elapsed, 5.01)
                if fault == "late unlink" and elapsed >= .1:
                    active.unlink()

            with patch.object(observer, "cli_home_snapshot", return_value={}), \
                 patch.object(observer.time, "monotonic", side_effect=lambda: elapsed), \
                 patch.object(observer.time, "sleep", side_effect=sleep) as pauses, \
                 patch.object(observer, "cli_census", side_effect=census, return_value=[]), \
                 patch.object(observer, "cli_process_identity", return_value=child), \
                 patch.object(observer, "cli_process_executable", side_effect=executable,
                              return_value=str(paths["runtime_binary"])):
                try:
                    proof = observer.cli_crash_rollback_journey(manager, manifest, home, self.root, session)
                except ValueError:
                    if executable is not None:
                        manager.observe_providers.assert_not_called()
                        manager.signal_process.assert_called_once_with(51, observer.signal.SIGKILL, group=True)
                        self.assertEqual(session.identities, [gateway])
                    if fault in ("automatic old binary", "cold old binary"):
                        prior = int(fault == "cold old binary")
                        self.assertEqual(manager.signal_process.call_count, 1 + prior)
                        self.assertEqual(manager.observe_providers.call_count, prior)
                        self.assertEqual(session.identities, [gateway] + [child] * prior)
                    if fault == "restart already planned":
                        manager.signal_process.assert_not_called()
                    if fault == "group timeout":
                        self.assertEqual(elapsed, 35)
                        session.start.assert_not_called()
                    raise
            call = unittest.mock.call
            if census is not None:
                self.assertEqual(pauses.call_args_list, [call(.05), call(.05)])
            self.assertEqual(session.start.call_args_list, [call("staging-restored", "old", "staging"),
                                                           call("cold-restored", "old", "cold")])
            session.wait_ready.assert_called_once_with("old", "automatic")
            self.assertEqual(session.observe_data.call_args_list, [call("staging"), call("automatic"), call("cold")])
            session.command.assert_not_called()
            repaired = proof["staging"]["recovery"] == "itself"
            self.assertTrue(legacy or not repaired)
            self.assertEqual(session.publish.call_args_list, [call(None), call("new")] if repaired else [])
            return proof

    def test_system_crash_registers_staging_gateway_before_kill(self):
        self.run_system_crashes(check_staging=True)

    def test_system_crash_refuses_old_installed_candidate_before_signal(self):
        for platform in ("linux", "darwin"):
            with patch.object(sys, "platform", platform):
                self.run_system_crashes()
                for name in ("automatic", "cold"):
                    with self.subTest(platform=platform, name=name), \
                         self.assertRaisesRegex(ValueError, "^installed candidate Runtime hash differs$"):
                        self.run_system_crashes(fault=name + " old binary")

    def test_system_crash_verifies_macos_candidate_copy(self):
        with patch.object(sys, "platform", "darwin"), patch.object(observer, "cli_home_temp_dir", return_value=self.root), \
             self.private_exec_copy(self.root, "AbC123", b"new") as (image, _), \
             self.private_exec_copy(self.root, "XyZ456", b"old") as (wrong, _):
            sample = unittest.mock.Mock(return_value=str(image))
            self.run_system_crashes(executable=sample)
            self.assertEqual(sample.call_args_list, [unittest.mock.call(53), unittest.mock.call(53)])
            with self.assertRaisesRegex(ValueError, "^candidate birth or restart phase changed$"):
                self.run_system_crashes(executable=[str(wrong)])

    def test_system_crash_refuses_vanished_candidate_before_signal(self):
        for error in (FileNotFoundError(), ValueError("fixture executable kernel path is incomplete")):
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, "^candidate birth or restart phase changed$"):
                self.run_system_crashes(executable=error)

    def test_regular_hop_still_checks_the_download_before_a_journal_exists(self):
        versions = ("2.1.0-rc.4", "3.0.0")
        proof = self.run_system_crashes(None, "download only", versions=versions)
        self.assertEqual(proof["staging"]["recovery"], "restored")
        self.assertNotIn("journal_phase", proof["staging"])
        proof = self.run_system_crashes("candidate_pending", versions=versions)
        self.assertEqual(proof["staging"]["recovery"], "retained-controller")
        with self.assertRaisesRegex(ValueError, "staging restart plan"):
            self.run_system_crashes("candidate_pending", "restart request", versions=versions)
        with self.assertRaisesRegex(ValueError, "retained controller"):
            self.run_system_crashes("candidate_pending", "staging-restored", versions=versions)

    def test_system_crash_routes_pre_restart_by_previous_version(self):
        for phase in ("staging", "prepared"):
            with self.subTest(phase=phase):
                for before in ("2.0.2+build.1", "2.1.0-rc.4"):
                    legacy = self.run_system_crashes(phase, versions=(before, "3.0.0"))
                    self.assertEqual(legacy["staging"]["recovery"], "itself")
                newer = self.run_system_crashes(phase, versions=("3.0.0", "3.0.1"))
                self.assertEqual(newer["staging"]["recovery"], "retained-controller")
        with self.assertRaisesRegex(ValueError, "^Home skipped retained controller handoff$"):
            self.run_system_crashes("prepared", "staging-restored", versions=("3.0.0", "3.0.1"))

    def test_system_crash_spaces_group_exit_polls(self):
        self.run_system_crashes(census=[[{"group": 52}], [], [{"group": 53}], []])

    def test_system_crash_bounds_group_exit_wait(self):
        with self.assertRaisesRegex(ValueError, "^owned Home child survived controller death$"):
            self.run_system_crashes(fault="group timeout", census=[[{"group": 52}]] * 701)

    def test_system_crash_observes_candidate_providers_before_each_kill(self):
        self.run_system_crashes(check_providers=True)

    def test_automatic_recovery_waits_for_request_removal_with_a_deadline(self):
        self.run_system_crashes(fault="late unlink")
        with self.assertRaisesRegex(ValueError, "pending work"):
            self.run_system_crashes(fault="stuck request")

    def test_system_crash_routes_by_journal_after_kill(self):
        # None: the new release was quicker than this look.
        for phase in (None, *observer.CLI_BEFORE_RESTART):
            with self.subTest(phase=phase):
                proof = self.run_system_crashes(phase)
                self.assertEqual(proof["staging"]["recovery"], "itself")
                self.assertEqual(proof["staging"]["journal_phase"], "staging")
                self.assertEqual(proof["automatic"]["recovery"], "restored")
                self.assertEqual(proof["cold"]["recovery"], "retained-controller")

    def test_system_crash_rejects_invalid_recovery(self):
        for fault, message in (("staging request", "missed download"), ("automatic birth", "candidate birth"),
                               ("automatic kill", "candidate exited"), ("cold release", "rollback hash"),
                               ("cold support", "staged support"), ("cold-restored", "retained controller")):
            with self.subTest(fault=fault), self.assertRaisesRegex(ValueError, message):
                self.run_system_crashes(fault=fault)
        with self.assertRaisesRegex(ValueError, "retained controller"):
            self.run_system_crashes("staging", "staging-restored", versions=("3.0.0", "3.0.1"))
        for phase in observer.CLI_BEFORE_RESTART:
            with self.assertRaisesRegex(ValueError, "did not repair the interrupted update"):
                self.run_system_crashes(phase, "no repair")
        with self.assertRaisesRegex(ValueError, "missed pre-restart staging journal"):
            self.run_system_crashes(fault="restart already planned")
        for phase, fault in (("prepared", "another transaction"),
                             ("candidate_pending", None), ("candidate_pending", "restart request")):
            with self.subTest(phase=phase, fault=fault), self.assertRaisesRegex(ValueError, "staging"):
                self.run_system_crashes(phase, fault)
        with self.assertRaisesRegex(ValueError, "staging"):
            self.run_system_crashes("candidate_running")

    def test_post_update_rollback_requires_health_preservation_and_a_prompt_return(self):
        for key, wrong in (("event", "manual"), ("from", "wrong"), ("to", "wrong"), ("elapsed_ms", 60001),
                           ("elapsed_ms", -1), ("elapsed_ms", True), ("authenticated_health", False), ("preserved", False),
                           ("v3_paths", list(observer.CLI_V3_DATA[:-1]))):
            result = self.hop_result()
            row = result["paths"]["m1-install"]["checks"]["initial-home"]["post_update_rollback"]
            row["elapsed_ms"] = 60000
            self.assertEqual(observer.cli_check_result(result, result["platform"])["status"], "passed")
            row[key] = wrong
            with self.subTest(key=key, wrong=wrong), self.assertRaisesRegex(ValueError, "automatic rollback proof differs"):
                observer.cli_check_result(result, result["platform"])

    def test_check_result_requires_v3_protections_after_the_upgrade(self):
        result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        result["target_version"] = "3.0.0"

        def check():
            return observer.cli_check_result(result, "x86_64-linux")

        self.assertEqual(check()["status"], "passed")
        home = result["paths"]["m1-install"]["checks"]["initial-home"]
        proof = home["v3_migration"]
        with patch.dict(home), self.assertRaisesRegex(ValueError, "v3 protections"):
            del home["v3_migration"]
            check()
        for group, fields in proof.items():
            with self.subTest(missing=group), patch.dict(proof), self.assertRaisesRegex(ValueError, "v3 protections"):
                del proof[group]
                check()
            for field, value in list(fields.items()):
                wrong = not value if isinstance(value, bool) else None
                with self.subTest(wrong=group + "." + field), patch.dict(fields, {field: wrong}), \
                     self.assertRaisesRegex(ValueError, "v3 protections"):
                    check()

    def v3_protection_fixture(self, answers):
        """The commands an upgraded Home answers, with one answer replaced per test."""
        home, directory, *_ = self.initial_home_fixture()
        worker = directory / "bin/elastos-component-worker"
        self.manifest["preserve"]["support"] = ["fixture-tools"]
        config, store = directory / "config.toml", directory / observer.CLI_BUNDLE_STORE
        (store / "earlier").mkdir(parents=True)
        (store / "earlier/capsule.json").write_text("staged before the update")
        did = "did:key:z" + observer.cli_base58(b"\xed\x01" + b"k" * 32)
        # The words of the command itself, so the journey and the command cannot part.
        repo = Path(observer.__file__).resolve().parents[1]
        source = (repo / "elastos/crates/elastos-server/src/ask_publisher.rs").read_text()
        name = re.search(r'^fn sentence.*?say!\("server\.([^"]+)"\),\s*did = short_key\(did\)', source, re.M | re.S)[1]
        sentence = json.loads((repo / "words/en/server.json").read_text())["server." + name]
        self.assertIn("(key {did})", sentence)
        (directory / "identity/device.key").chmod(0o600)
        worker.write_text("""#!/bin/sh
read line; [ "$line" = '{"op":"launch_verified"}' ] || exit 1
echo '{"ready":true}'
""")
        worker.chmod(0o755)
        calls = []

        def command(label, args):
            calls.append((label, args, config.read_text() if config.exists() else ""))
            reply = {"exit": 0, "timed_out": False}
            if label == "v3-bundle-sign":
                Path(args[-1]).write_text("{}")
                out = json.dumps({"cid": "bafyfixture", "signer_did": did, "fingerprint": "87cb-1b77"})
            elif label == "v3-trust-mode":
                config.write_text("dev_mode = false\n")
                out = "Set dev_mode in " + str(config)
            elif label == "v3-bundle-stage":
                (store / "bafyfixture").mkdir(parents=True)
                (store / "bafyfixture/capsule.json").write_text("{}")
                (store / "bafyfixture.sig.json").write_text("{}")
                out = json.dumps({"cid": "bafyfixture", "signer_did": did, "files_written": True})
            elif label == "v3-bundle-run":
                out = json.dumps({"cid": "bafyfixture", "ended": "ok"})
            elif label == "v3-bundle-untrusted":
                # The command asks the running Home itself, as an asker of its own.
                observer.cli_publisher_ask(self.publisher.url, "request", {
                    "requester_secret": "of the command", "did": did, "app_name": "asks-nothing"})
                reply["exit"], out = 1, "Error: " + sentence.replace("{did}", "87cb-1b77")
            elif label == "v3-bundle-changed":
                reply["exit"], out = 1, "Error: bundle_signature_names_another_cid: changed"
            else:
                out = {"v3-did": "did:key:zowner"}[label]
            if label in answers:
                reply["exit"], out = answers[label]
            texts[label] = out
            return reply
        texts = {}
        self.publisher = self.publisher_home()
        manager = SimpleNamespace(output=self.root, text=lambda label, stream="stdout": texts[label])
        return home, directory, worker, manager, command, calls

    def publisher_home(self):
        """Home's side of the question about a publisher (gateway_home_publisher_trust.rs): one question for each
        publisher, and the answer only for the asker whose secret came first."""
        home = SimpleNamespace(asked=[], approves=True, questions={})

        class Home(observer.http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                route = self.path.rsplit("/", 1)[1]
                home.asked.append((route, body, self.headers["Origin"]))
                if route == "request":
                    home.questions.setdefault(body["did"], body["requester_secret"])
                    status, answer = 200, {"request_id": body["did"]}
                elif home.questions.get(body["request_id"]) == body["requester_secret"]:
                    status, answer = 200, {"approved": home.approves}
                else:
                    status, answer = 403, {"error": "publisher request unavailable"}
                raw = json.dumps(answer).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def log_message(self, *_):
                pass

        server = observer.http.server.HTTPServer(("127.0.0.1", 0), Home)
        observer.threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        home.origin = "http://127.0.0.1:" + str(server.server_address[1])
        home.url = home.origin + "/home/"
        return home

    def v3_protections(self, manager, home, command, before):
        """The journey's order: signed and refused, approved, taken while Home is stopped, run while it is open."""
        manager.output = Path(tempfile.mkdtemp(dir=self.root))
        signed = observer.cli_sign_app(manager, self.manifest, home, command, self.publisher.url)
        proof = observer.cli_v3_protections(manager, self.manifest, home, command, before, "did:key:zowner", signed)
        proof["app_kit"]["signed_app_ended"] = observer.cli_run_signed_app(manager, self.manifest, command, signed.named)
        return proof

    def test_v3_protections_stage_one_signed_app_and_refuse_the_others(self):
        home, directory, _, manager, command, calls = self.v3_protection_fixture({})
        before = observer.cli_home_snapshot(self.manifest, home)
        proof = self.v3_protections(manager, home, command, before)
        self.assertEqual(proof["admission"], {"cid": "bafyfixture", "untrusted_refused": "publisher_not_approved",
                                              "changed_refused": "bundle_signature_names_another_cid", "accepted": True})
        self.assertEqual(proof["app_kit"], {"signed_app_ended": "ok"})
        # The next rollback must keep the staged app: the baseline now names its files.
        self.assertIn(observer.CLI_BUNDLE_STORE, before["preserved"]["data"])
        self.assertEqual(observer.cli_home_snapshot(self.manifest, home), before)
        (directory / observer.CLI_BUNDLE_STORE / "bafyfixture/capsule.json").write_text("changed")
        self.assertNotEqual(observer.cli_home_snapshot(self.manifest, home), before)
        labels = [label for label, *_ in calls]
        self.assertLess(labels.index("v3-bundle-untrusted"), labels.index("v3-trust-mode"))
        # No line in the settings lets the app in: that is the owner's approval alone.
        self.assertFalse([text for *_, text in calls if "trusted_keys" in text])

    def test_the_owner_approves_the_publisher_of_the_signed_app(self):
        """The runner asks a running Home, the owner approves on the page, and Home confirms it to the asker."""
        home, _, _, manager, command, _ = self.v3_protection_fixture({})

        def ask(answers=True):
            manager.output = Path(tempfile.mkdtemp(dir=self.root))
            self.publisher.questions.clear()
            self.publisher.asked.clear()
            signed = observer.cli_sign_app(manager, self.manifest, home, command, self.publisher.url)
            stages = Path(tempfile.mkdtemp(dir=self.root))

            def poll():
                if answers and (stages / "publisher-request.json").exists():
                    self.assertEqual(observer.cli_json(stages / "publisher-request.json"), {"fingerprint": "87cb-1b77"})
                    (stages / "publisher-approved.json").write_text("{}")
                return None if answers else 1
            observer.cli_publisher_approval(self.publisher.url, stages, SimpleNamespace(poll=poll), signed)
            return signed

        signed = ask()
        (first, request, sent), (second, other, _), (then, claim, _) = self.publisher.asked
        self.assertEqual((first, second, then, sent), ("request", "request", "claim", self.publisher.origin))
        self.assertEqual((request["did"], request["app_name"]), (signed.named["signer_did"], "asks-nothing"))
        self.assertNotEqual(other["requester_secret"], request["requester_secret"])
        self.assertEqual(claim, {"request_id": request["did"], "requester_secret": request["requester_secret"]})
        self.publisher.approves = False
        with self.assertRaisesRegex(ValueError, "did not confirm the owner's approval"):
            ask()
        with self.assertRaisesRegex(ValueError, "could not approve the publisher"):
            ask(answers=False)

    def test_v3_protections_refuse_a_home_without_them(self):
        for label, answer, message in (
                ("v3-bundle-untrusted", (0, "{}"), "untrusted"),
                ("v3-bundle-untrusted", (1, "Error: disk full"), "untrusted"),
                ("v3-bundle-untrusted", (1, "Error: Start Home first."), "untrusted"),
                ("v3-bundle-untrusted", (1, "Error: " + observer.CLI_UNTRUSTED_SAYS.format(key="0000-0000")), "untrusted"),
                ("v3-bundle-changed", (0, "{}"), "changed"),
                ("v3-bundle-stage", (1, "Error: refused"), "accept the signed app"),
                ("v3-bundle-run", (1, "Error: refused"), "run the signed app"),
                ("v3-bundle-run", (0, '{"cid":"bafyfixture","ended":"failed"}'), "end well"),
                ("v3-did", (0, "did:key:zother"), "identity"),
                ("earlier app", None, "changed another app")):
            with self.subTest(label=label, answer=answer):
                self.setUp()
                home, _, _, manager, command, _ = self.v3_protection_fixture({label: answer} if answer else {})
                before = observer.cli_home_snapshot(self.manifest, home)
                if answer is None:
                    earlier, run = home / observer.CLI_DATA / observer.CLI_BUNDLE_STORE / "earlier/capsule.json", command
                    def command(name, args):
                        if name == "v3-bundle-stage":
                            earlier.write_text("changed")
                        return run(name, args)
                with self.assertRaisesRegex(ValueError, message):
                    self.v3_protections(manager, home, command, before)

    def test_v3_protections_require_a_private_device_key_and_the_signed_worker(self):
        home, directory, worker, manager, command, _ = self.v3_protection_fixture({})
        before = observer.cli_home_snapshot(self.manifest, home)
        (directory / "identity/device.key").chmod(0o644)
        with self.assertRaisesRegex(ValueError, "device key"):
            self.v3_protections(manager, home, command, before)
        (directory / "identity/device.key").chmod(0o600)
        # A worker that is installed but cannot start is not a worker.
        for broken in ("#!/bin/sh\nexit 0\n", "#!/bin/sh\necho '{\"ready\":false}'\n", "#!/bin/sh\necho '{\"ready\":true}'; exit 1\n"):
            worker.write_text(broken)
            with self.subTest(broken=broken), self.assertRaisesRegex(ValueError, "component worker did not start"):
                self.v3_protections(manager, home, command, before)
        worker.unlink()
        with self.assertRaisesRegex(ValueError, "component worker"):
            self.v3_protections(manager, home, command, before)

    def test_check_result_requires_unsigned_rollback_refusal_after_cutover(self):
        result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        result["target_version"] = "3.0.0"
        self.assertEqual(observer.cli_check_result(result, "x86_64-linux")["status"], "passed")
        for change in (None, {"exit": 0}, {"exit": True}, {"timed_out": True}, {"version": "3.0.0"},
                       {"boundary": "busy"}, {"release_files_unchanged": False}, {"home_kept": False}):
            changed = copy.deepcopy(result)
            undo = changed["paths"]["m1-install"]["checks"]["initial-home"]["undo"]
            if change is None:
                del undo["refused_unsigned_rollback"]
            else:
                undo["refused_unsigned_rollback"].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                observer.cli_check_result(changed, "x86_64-linux")

    def test_user_data_sentinels_match_the_original_fixture(self):
        root, manifest = self.assert_generated_signed_fixture()
        directory = root / "copied-consumer" / observer.CLI_DATA
        observer.cli_check_sentinels(manifest, directory)
        for name in ("config/fixture.json", "state/sentinel", "capsules/sentinel/data"):
            path = directory / name
            original = path.read_bytes()
            path.write_bytes(b"changed")
            with self.subTest(name=name), self.assertRaises(ValueError):
                observer.cli_check_sentinels(manifest, directory)
            path.write_bytes(original)

    def test_check_result_requires_user_data_zero_loss(self):
        result = dict(self.hop_result(self.v3_start(), "3.0.0", "3.0.1"), target_version="3.0.0")
        home = result["paths"]["m1-install"]["checks"]["initial-home"]
        stages = home["system"]["stages"]
        proof = home.pop("user_data_zero_loss", {})
        def refused(case):
            with self.subTest(case=case), self.assertRaises(ValueError):
                observer.cli_check_result(result, "x86_64-linux")
        refused("missing")
        home["user_data_zero_loss"] = dict(proof, localhost_file_sha256_matches=False)
        refused("file changed")
        home["user_data_zero_loss"] = proof
        for obj, key in [(stages, "retry-offer"), (home, "interruption"), *((proof, k) for k in proof)]:
            with patch.dict(obj):
                del obj[key]
                refused(key)
        self.assertEqual(observer.cli_check_result(result, "x86_64-linux")["status"], "passed")
        for stage in ("before", "rollback", "cutover", "next", "undo"):
            for field in proof[stage]:
                value = {"theme": "dark", "revision": 3, "localhost_file_sha256": "b" * 64, "browser_offered": True}.get(field, False)
                with patch.dict(proof[stage], {field: value}):
                    refused((stage, field))

    def test_check_result_rejects_a_staged_prefix_that_is_not_an_inventory_file(self):
        result = self.hop_result()
        home = result["paths"]["m1-install"]["checks"]["initial-home"]
        for staged in ("bin/wallet-provider-missing", "capsules/library/", "capsules/library/.",
                       "capsules/library/browser", "capsules/library/nonexistent", "capsules/library/browser/./index.html"):
            with self.subTest(staged=staged):
                home["interruption"]["staged"] = staged
                with self.assertRaisesRegex(ValueError, "support staging"):
                    observer.cli_check_result(result, "x86_64-linux")
        for staged in ("bin/wallet-provider", "capsules/library/browser/index.html"):
            home["interruption"]["staged"] = staged
            self.assertEqual(observer.cli_check_result(result, "x86_64-linux")["status"], "passed")
            with patch.dict(result, candidate_support=[name for name in result["candidate_support"] if name != staged]), \
                    self.assertRaisesRegex(ValueError, "support staging"):
                observer.cli_check_result(result, "x86_64-linux")

    def test_v202_controller_can_stage_candidate_provider_metadata(self):
        root, manifest = self.assert_generated_signed_fixture(target_version="3.0.0")
        for release in ("old", "new"):
            registry = observer.cli_json(root / manifest["publications"][release]["components"])
            self.assertLessEqual({"library", "browser", *observer.CLI_DATA_PROVIDERS},
                                 set(registry["profiles"]["home"]["components"]) & registry["external"].keys())
            media = {"media-viewer", "gba-emulator", "gba-nonogram"}
            selected = set(registry["profiles"]["home"]["components"])
            self.assertEqual(selected & media, media if release == "new" else set())
            self.assertNotIn("gba-ucity", selected)
        support = observer.cli_candidate_support(manifest)
        for name in media:
            self.assertIn(f"capsules/{name}/{observer.cli_entrypoint(name)}", support)
        # 3.0 opens an app only when the release has everything that its manifest names (judge_installed_closure in setup.rs).
        for name in observer.CLI_WEB_CAPSULES:
            # A release takes the sealed app, which lies one folder deeper (resolve_capsule_dir in publish-release.sh).
            place = Path(__file__).resolve().parents[1] / "capsules" / name
            folder = next(folder for folder in (place / "sealed", place / "app", place) if (folder / "capsule.json").is_file())
            card = json.loads((folder / "capsule.json").read_text())
            self.assertLessEqual({row["name"] for row in card.get("requires") or []}, registry["external"].keys(), name)
        # The receipt lists the files of every app folder that the release ships: an update keeps one archive for each.
        shipped = {place.split("/")[1] for component in registry["external"].values()
                   for part in (component, component.get("capsule_metadata") or {}) for info in part.get("platforms", {}).values()
                   for place in [info.get("install_path", part.get("install_path", ""))] if place.startswith("capsules/")}
        self.assertIn("did-provider", shipped)
        self.assertEqual({path.split("/")[1] for path in observer.cli_candidate_support(manifest) if path.startswith("capsules/")}, shipped)
        # The Home that serves the releases has ipfs-provider as the release ships it, or it could not start it.
        packed = manifest["files"][manifest["setup"]["artifacts"]["ipfs-provider.tar.gz"]]
        self.assertEqual({target.removeprefix(observer.CLI_DATA + "/") for target in manifest["holder"]["files"] if "/capsules/" in target},
                         {path for path in observer.cli_candidate_support(manifest) if path.startswith("capsules/ipfs-provider/")}
                         | {"capsules/ipfs-provider/" + name for name in observer.CLI_HOME_CACHE} | {"capsules/.archives/" + packed["sha256"]})
        # As release-platform-input.py wants it: beside each helper of the release lie its manifest and its icons.
        repo = Path(__file__).resolve().parents[1]
        listed = observer.cli_json(repo / "components.json")["external"]
        helpers = {name for name in registry["external"] if name in listed
                   and listed[name].get("provider_runtime", {"runtime_only": True}).get("runtime_only") is not True}
        self.assertLessEqual({"did-provider", "ipfs-provider", "localhost-provider", "object-provider"}, helpers)
        for name in sorted(helpers):
            self.assertIn("capsule_metadata", registry["external"][name], name)
            info = registry["external"][name]["capsule_metadata"]["platforms"]["darwin-arm64"]
            source = next(folder / name for folder in (repo / "capsules", repo / "elastos/capsules") if (folder / name).is_dir())
            with observer.tarfile.open(root / manifest["setup"]["artifacts"][info["release_path"]]) as archive:
                # Setup keeps an archive's own rights where the person's umask allows them, and the journey expects these.
                self.assertEqual({member.mode for member in archive if member.isfile()}, {0o600}, name)
                raw = archive.extractfile(name + "/capsule.json").read()
                for file in ("capsule.json", *(f"icons/icon-{size}.png" for size in (32, 64, 128, 256))):
                    self.assertEqual(archive.extractfile(name + "/" + file).read(), (source / file).read_bytes(), name + "/" + file)
                # v2.0.2 setup.rs:2017,4183 parses ProviderAuthority (manifest.rs:955) before transaction.prepare.
                self.assertEqual(set(json.loads(raw)["authority"]), {"reason", "capabilities", "audit_events"},
                                 f"v2.0.2 rejects {name} authority before cutover")

    def test_the_page_is_told_of_a_release_when_it_can_be_had(self):
        """The time in which System has to offer a release begins with this file."""
        told, seen = self.root / "published.json", []

        def publish(phase):
            seen.append((phase, observer.cli_json(told)["publication"] if told.exists() else "nothing yet"))
            if phase == "broken":
                raise ValueError("the publisher did not start")

        published = observer.cli_publish_and_tell(publish, self.root)
        for phase in ("new", None, "next"):
            published(phase)
            self.assertEqual(observer.cli_json(told), {"publication": phase})
        with self.assertRaisesRegex(ValueError, "did not start"):
            published("broken")
        self.assertEqual(observer.cli_json(told), {"publication": "next"})
        self.assertEqual(seen, [("new", "nothing yet"), (None, "new"), ("next", None), ("broken", "next")])

    def test_system_reads_the_original_document_after_each_restart(self):
        source = Path(__file__).with_name("home-passkey-virtual-auth-smoke.mjs").read_text()
        # The smoke helper keeps details on the error. Node 26 appends extra arguments to the message.
        smoke_assert, = re.findall(r"^function assert\(.*?^}", source, re.M | re.S)
        functions, = re.findall(r"// #region system-update-journey(.*?)// #endregion system-update-journey", source, re.S)
        # The words of an offer that the smoke waits for, as it imports them.
        seen = Path(__file__).with_name("lib").joinpath("update-hop-seen.mjs").read_text()
        available, = re.findall(r"^export (const AVAILABLE = .*\n)", seen, re.M)
        # The right of an app, wherever Home gives it, as the journeys read it.
        place = Path(__file__).with_name("lib").joinpath("home-place.mjs").read_text()
        given, = re.findall(r"^export (const launchToken = .*?;\n)", place, re.M | re.S)
        # The stand-in below answers with the words of Home's card, so they must be the words that Home shows.
        repo = Path(__file__).resolve().parents[1]
        card = (repo / "capsules/home/browser/home-publisher-trust.js").read_text()
        said = json.loads((repo / "words/en/home.json").read_text())
        for name, words in (("publisher_key_fingerprint", "Publisher key: {fingerprint}"), ("trust_publisher", "Trust publisher"),
                            ("publisher_approved_use_undo_approval_to", "Publisher approved. ")):
            self.assertIn(f'say("home.{name}"', card)
            self.assertTrue(said["home." + name].startswith(words), said["home." + name])
        note = json.loads((repo / "words/en/server.json").read_text())["server.home_is_newer_than_this_page_reload_it"]
        self.assertIn(f'export const UPDATED = "{note}";', (repo / "scripts/lib/update-hop-windows.mjs").read_text())
        windows = (repo / "scripts/lib/update-hop-windows.mjs").as_uri()
        fixture = (repo / "scripts/lib/update-hop-window-fixture.mjs").as_uri()
        script = (f'import {{ windowsOfToday, restored, readWindows }} from "{windows}";\n'
                  f'import {{ fixtureWindows, previousDesktop }} from "{fixture}";\n') + available + given + r"""
import check from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
let SYSTEM_UPDATE_CURRENT = "2.0.2";
const SYSTEM_UPDATE_NEW = "3.0.0", SYSTEM_UPDATE_NEXT = "3.0.1";
const request_id = "a".repeat(32);
const HOME_PASSPHRASE = "the phrase of the page test", HOME_URL = "http://localhost:8090/home/";
const launchTokenFromRoute = route => new URLSearchParams(route.split("#")[1]).get("home_token");
// Like the real one: the owner of an updated Home answers "Later" once, on a page that asks.
const openHomeKeys = async () => { if (newPage && !phrase) later++; };
const openInstalledHomeKeys = async (_, action, timeout, passphrase) => {
  check.deepEqual([action, passphrase], ["Unlock Home", phrase]);
  check(locked && newPage, "no passphrase question on this page");
  check(reloaded, "the owner did not load the page after the restart");
  if (corrupt === "unlock") throw new Error("the passphrase question stayed");
  unlocks++;
  locked = false;
};
const SYSTEM_UPDATE_DIR = ".", SYSTEM_UPDATE_INSTALL_COMMAND = "install", join = (_, file) => file;
const passkey = { proof_binding_id: "proof", principal_id: "owner" }, root = "localhost://Users/a";
let now, approvals, opens, verified, readyAt, dropAt, stage, nextFrom = 4;
const missing = () => states[0] === null && approvals === dropAt;
const performance = {now: () => now};
Date.now = performance.now;
const delay = async ms => { now += ms; };
const currentPasskey = () => {
  check(!locked, "asked a locked Home for its passkeys");
  if (missing()) {
    verified = true;
    if (corrupt === "changed_owner") return {...passkey, principal_id: "other"};
    if (corrupt === "changed_key") return {...passkey, proof_binding_id: "other"};
  }
  if (opens && corrupt === "after_open") return {...passkey, proof_binding_id: "other"};
  return reads === 1 ? {...passkey, [corrupt]: "changed"} : passkey;
};
// Two pages that never let a question end: one loads itself again each time, one gives no answer.
const endless = () => ["reloads", "never_answers"].includes(corrupt);
const endedByLoad = () =>
  new Error("page.evaluate: Execution context was destroyed, most likely because of a navigation");
// The page loads itself again under the look. This load is not counted yet.
const loadUnderTheLook = () => { [cutLook, loading, uncounted] = [false, true, 2]; };
const refreshCurrentHomeToken = () => {
  if (cutOff) {
    loadUnderTheLook();
    cutOff = corrupt === "reloads";
    throw endedByLoad();
  }
  check(!(missing() && ["signed_out", "locked"].includes(corrupt)), "refreshed before signed Home");
  return { ok: !(missing() && corrupt === "refresh_failed"), homeToken: "home" };
};
const markers = [], waitForJourneyEvidence = async (read, predicate, label, limit) => {
  for (const end = now + limit; label.startsWith("publish ") && !predicate(await read()) && now < end;) await delay(200);
  check(predicate(await read()), label);
};
// The runner needs longer for each release than System has to offer it: until then only the one before can be had.
const RUNNER_WORKS = 200_000;
let slowRunner = false, publication, publishes;
const runner = () => {
  const next = states[0]?.changes?.replace("Fixture ", "");
  if (!next || next === publication) return publishes = undefined;
  publishes ??= now + (slowRunner ? RUNNER_WORKS : 0);
  if (now >= publishes) publication = next;
};
const existsSync = name => {
  if (name === "published.json") return true;
  // Home has restarted when the runner says so, and is locked if it has a passphrase.
  if (name.startsWith("restart-") && phrase) [locked, reloaded] = [corrupt !== "stays_open", false];
  if (name === "restart-undo.json") pending = "undo";
  if (name.startsWith("controller-never-ready")) {
    // Home was started again under its open page: System stands in the same frame, at its first section.
    if (!anew.has(name + phrase)) {
      freshSystem();
    }
    anew.add(name + phrase);
    // The runner has checked the Home that came back by itself. With a passphrase it is locked, as after any start.
    if (phrase && !returned) [returned, locked, reloaded] = [true, true, false];
    return true;
  }
  if (!name.startsWith("controller-")) return Boolean(markers.push(name));
  // Without a passphrase System reloads Home itself, sometimes one poll after the controller is ready.
  if (name === "controller-next-updated.json" && !phrase
      && (corrupt !== "lost_after_reload" || now > readyAt)) delete document.windowsBefore;
  if (name === "controller-next-updated.json" && approvals >= nextFrom && phrase && !nextLocked) {
    pending = "next";
    [nextLocked, locked, reloaded] = [true, true, false];
    // The page finds Home locked and loads itself again, at any moment.
    [loading, cutLook, cutOff, aborted] = [true, true, true, true];
  }
  return name === (approvals >= nextFrom ? "controller-next-updated.json" : "controller-updated.json")
    && (approvals !== dropAt || now >= readyAt);
};
const waitForSignedHome = async (_, timeout) => {
  if (locked) throw new Error("a locked Home shows no desktop");
  if (missing() && ["signed_out", "locked"].includes(corrupt)) {
    throw new Error(`page.waitForFunction: Timeout ${timeout}ms exceeded.`);
  }
  // Only the last look at Home takes long: System has shown the new release by then.
  if (corrupt === "slow_verify" && approvals === dropAt && !files[stage] && shownState.status === "Home is up to date.") now += 1001;
};
const location = globalThis.location = {hash: "#home_token=library"};
const moved = () => (missing() && corrupt === "moved") || (opens && corrupt === "moved_after_open") ||
  (approvals === dropAt && (corrupt === "moved_reload" || corrupt === "moved_restored"));
const homeUrl = "http://localhost:8090/home/#home_token=fixture";
const otherUrl = "http://localhost:8090/home/#home_token=changed";
const page = { url: () => moved() ? otherUrl : homeUrl,
  screenshot: async () => {}, reload: async () => {
    reloaded = finishing = true; newPage ||= "updated.json" in files;
    freshSystem();
    delete document.windowsBefore;
    if (!aborted) return;
    aborted = false;
    throw new Error("page.reload: net::ERR_ABORTED; maybe frame was detached?");
  },
  on: (event, listener) => {
    check(["framenavigated", "response", "requestfailed"].includes(event), event);
    if (event === "framenavigated") navigated = listener;
  },
  mainFrame: () => page, evaluate: async (ask, mode) => {
    if (ask === readOlderPage) {
      check(!newPage && approvals && "leaves" !== ends.at(-1), "asked today's page whether it is from before the update");
      return ask();
    }
    if (ask === windowsOfToday) {
      check(newPage, "asked the page before the update for today's windows");
      if (mode === "mark" || !document.windowsBefore) windows = fixtureWindows(false, !files["updated.json"]);
      if (missing() && corrupt === "next_window_gone") windows.length = 1;
      if (corrupt === "lost_after_reload" && approvals === dropAt && !files[stage] && !document.windowsBefore) windows.length = 1;
      if (pending === "undo" && corrupt === "undo_moved") windows[0].x++;
      if (pending === "cutover" && corrupt === "first_empty") windows[0].holder = null;
      document.querySelectorAll = () => windows;
      const answer = ask(mode);
      if (mode === "restore" && answer?.length === 2 && answer[0].x === 0) pending = null;
      return answer;
    }
    const question = String(ask).includes("#home-keys");
    if (question && cutLook) {
      loadUnderTheLook();
      throw endedByLoad();
    }
    // The same load ends the first question about it too. The new page answers the next one.
    if (corrupt === "never_answers") check((now += 1000) < 100_000, "asked without end");
    if (uncounted && (corrupt === "never_answers" || --uncounted)) throw endedByLoad();
    // Each load of a page that never stands still takes a second.
    if (loading && corrupt === "reloads") check((now += 1000) < 100_000, "loaded without end");
    if (loading) navigated(page);
    return question ? newPage && !loading : homeUrl;
  },
  waitForFunction: async ready => {
    for (const one of windows) one.getAnimations = () => [];
    check(ready());
  },
  waitForLoadState: async state => { check.equal(state, "domcontentloaded"); loading = false; },
  locator(selector) {
    if (selector === "#home-keys") return {count: async () => {
      // Playwright's count() gives no error when a load ends it. It says 0.
      if (cutLook) loadUnderTheLook();
      return newPage && !loading ? 1 : 0;
    }};
    if (selector === "#home-publisher-trust-dismiss") return {click: async () => { trusted.push("closed"); }};
    if (selector === "#home-publisher-trust-prompt") return {
      getByText: text => ({waitFor: async () => {
        check(!locked, "a locked Home shows no publisher");
        if (text.startsWith("Publisher key: ")) check.equal(text, `Publisher key: ${corrupt === "publisher" ? "other" : "87cb-1b77"}`);
        else check.deepEqual([text, trusted], ["Publisher approved.", ["asked"]]);
      }}),
      getByRole: (role, {name}) => ({click: async () => {
        check.deepEqual([role, name], ["button", "Trust publisher"]);
        trusted = ["asked"];
      }})};
    check.equal(selector, `#home-cli-mint-prompt[data-request-id="${request_id}"] #home-cli-mint-approve`);
    return {click: async () => { approved = true; }};
  },
  waitForResponse: async predicate => {
    check(predicate({url: () => "http://localhost:8090/api/home/cli-mint/approve"}));
    return {ok: () => corrupt !== "approval"};
  } };
const offer = (changes, current_version = "3.0.0", new_version = "3.0.1") =>
  ({ shown: true, can_apply: true, offer: true, status: AVAILABLE, changes: "Fixture " + changes, current_version, new_version });
const updated = installed_version => ({ shown: true, installed_version, current_version: installed_version,
  same_window: false, status: `Updated to ${installed_version}. Reload Home to finish.` });
const kept = { shown: true, same_window: true, can_apply: true, installed_version: "3.0.0", current_version: "3.0.0" };
function journeyStates() {
  const first = offer("new", SYSTEM_UPDATE_CURRENT, "3.0.0");
  return [{shown:true, installed_version:SYSTEM_UPDATE_CURRENT, status:"Home is up to date."}, first, first, updated("3.0.0"),
    offer("tampered-binary"), {...kept, status:"refused"}, offer("unknown-kind"), {...kept, status:"install"},
    offer("next"), updated("3.0.1"), offer("next")];
}
// Home keeps the update from the published updater once it has a passphrase.
const updaterStates = () => [offer("tampered-binary"), {...kept, status: "Stop Home and start it again, then select Update."}];
let navigated, loading = false, cutLook = false, cutOff = false, uncounted = 0, aborted = false;
let locked = false, wallets = 0, late = 0, finishing = false, newPage = false, reloaded = false, nextLocked = false, later = 0, refusals = 0;
let states, doc, appearance, reads, writes, corrupt, rows, recoveryExports, phrase, approved, unlocks, guests = false, returned = false, messages = [];
const readSystemUpdateState = () => {
  check(!locked, "read System of a locked Home");
  runner();
  if (publishes !== undefined && now < publishes) return shownState;
  return shownState = states.length === 1 ? states[0] : states.shift();
};
// A page that loads again has lost its windows before its load is counted.
// System's page stands here as in the released Home that is updated; where it stands in Home's own page is openSystemPage's work.
const openSystemPage = async () => {
  if (corrupt === "lost_after_reload" && approvals === dropAt && document.windowsBefore) return;
  if (approvals === dropAt && !files[stage] && corrupt === "slow_mount") {
    if (now === readyAt) throw endedByLoad();
    if (now < readyAt + 7000) return;
  }
  return capsuleFrameForTarget();
};
// The desktop of the page before the update, whose windows the journey marks when the person approves.
let windows, pending;
globalThis.document = {
  getElementById: id => ({checkVisibility: () => ({"home-update-bar": corrupt !== "no_line", "active-shell-frame": corrupt !== "desk_gone"})[id]}),
};
const olderDesktop = previousDesktop(() => corrupt, () => newPage);
// One frame, as Playwright gives it: the same object for each page that is loaded into it, and without a mark. What the
// journey notes on `window` is gone with the page. Only the new page begins at the first section.
let atAbout = false;
const freshSystem = () => { [atAbout, globalThis.window] = [false, {}]; };
freshSystem();
const anew = new Set();
const systemFrame = {
  waitForFunction: async ready => { document.readyState = "complete"; check(ready()); },
  locator: selector => selector === "#runtime-update-apply"
    ? {click: async () => {
      check(atAbout, "pressed Update in another section");
      approvals++;
      // System goes to its first section by itself, in the same page, whose address changes with it.
      if (corrupt === "left_about" && newPage) {
        atAbout = false;
        navigated(systemFrame);
      }
    }}
    : selector === "#runtime-update" ? {isVisible: async () => atAbout}
    : {waitFor: async () => check.equal(selector, 'button[data-settings="about"]'), isVisible: async () => true,
      click: async () => { check.equal(selector, 'button[data-settings="about"]'); atAbout = true; }},
  evaluate: async (fn, given) => fn(given)};
const capsuleFrameForTarget = (_, target) => target === "home-gui" ? olderDesktop : missing() || loading ? null : systemFrame;
const openDesktopAppWindow = async (_, target) => {
  check(!pending, "opened " + target + " before comparing windows at " + pending);
  if (target === "system" && away) {
    away = false;
    backs.push(publication);
  }
  if (target === "system" && approvals === dropAt && !files[stage]) {
    check(missing(), "opened System while its frame was already present");
    check(verified && now >= readyAt, "opened System before the controller and account were ready");
    check.equal(++opens, 1);
    if (corrupt === "slow_open") now = dropAt === 5 ? 150001 : 300001;
    if (corrupt !== "absent") states.shift();
  }
  return {evaluate: (fn, args) => fn(args)};
};
// update-hop-kept.test.mjs tests this for real; here only that every step asks it, with an app that Home opened.
const NOT_OFFERED = "Home target not found";
const keptByUpdates = ({folder, request}) => ({
  contact: "Friend",
  check: async (name, launch) => {
    check.deepEqual([folder, request, locked, await launch("people")], ["contact", appRequest, false, "chat"]);
    if (corrupt === "contact_lost" && rows.before) throw new Error(`Home lost the contact at ${name}`);
    return {contact_sha256: "c".repeat(64), app_yes_works: true, app_no_refuses: true, apps_ask_nothing_again: true, browser_offered: false};
  },
  message: async (launch, {link}) => { check.deepEqual([await launch("chat-room"), link], ["chat", "elastos://made"]); return {delivered: true, answered: true}; },
});
// update-hop-made.test.mjs and update-hop-seen.test.mjs test these two for real; here only that every step asks them, and
// that the journey goes on in System afterwards: the card is still there when a look at it is over.
const reloadUpdatedHome = async current => {
  check(current === page && !newPage && !("updated.json" in files) && !rows.cutover, "Reload needs the original page after the update");
  ends.push("reload");
  pending = "cutover";
  await current.reload();
  newPage = true;
};
const madeBeforeUpdates = () => ({
  walletAddress: "0xlinked", shared: () => ({link: "elastos://made"}),
  check: async (name, launch, about) => {
    check.deepEqual([locked, await launch("library"), about], [false, "chat", {root, account: "owner", homeToken: "home"}]);
    if (corrupt === "document_lost" && rows.before) throw new Error(`Library lost the publication of the person's document at ${name}`);
    return {...Object.fromEntries(["talk", "published", "large_file", "photo", "linked_wallet"].map((what, at) => [what + "_sha256", String(at).repeat(64)])),
      linked_wallet_signs_in: true};
  },
});
const seenByPerson = ({ version }) => {
  check.equal(version, SYSTEM_UPDATE_NEW);
  const again = () => { check(!locked, "looked at a locked Home"); states.unshift(shownState); };
  const look = what => async (...about) => { check(!locked, "looked at a locked Home"); looked.push([what, ...about]); };
  return {offer: async (...about) => { looked.push(["offer", ...about]); again(); }, hold: async () => {},
    // Without it the next release is not offered: System keeps the answer from before while it stays open.
    away: async () => { check(!locked, "put System of a locked Home away"); aways.push(states[0].changes); away = true; },
    leaves: async () => { ends.push("leaves"); },
    left: async token => { check(!locked && newPage && !rows.cutover); ends.push("left " + token); },
    originals: async (name, messages) => {
      check.deepEqual(messages, ["First message before the update.", "Second message, with ümläuts and 你好."]);
      await look("originals")(name);
    },
    done: look("done"), photo: look("photo"), screens: look("screens")};
};
let looked = [], aways = [], backs = [], ends = [], away = false, shownState;
process.env.HOME_VIRTUAL_AUTH_UPDATE_CONTACT = "contact";
let trusted = [];
const readFileSync = name => {
  if (name === "published.json") {
    runner();
    return JSON.stringify({publication});
  }
  check.equal(name, "publisher-request.json");
  return JSON.stringify({fingerprint: "87cb-1b77"});
};
const files = {}, writeFileSync = (name, text) => { files[name] = text; };
const renameSync = (tmp, name) => {
  if (name.startsWith("data-")) rows[name.slice(5,-5)] = JSON.parse(files[tmp]);
  if (name === "updated.json" || name === "next-updated.json") files[name] = files[tmp];
};
function browserApi(_, token, path, opts) {
  if (path === "/api/auth/home/lock-status") return {ok: true, status: 200, body: {locked}};
  if (locked) {
    check.equal(path, "/api/apps/home/summary");
    refusals++;
    return corrupt === "summary_open" ? {ok: true, status: 200, body: {}} : {ok: false, status: 423, body: {code: "home_locked"}};
  }
  // Home answers 200 also when the app did not start. Then there is no opening, and the answer says why.
  if (path === "/api/apps/home/launch" && opts.body.target === "people" && rows.rollback && launchFailures[corrupt]) {
    return {ok: true, status: 200, body: {target: "people", route: "", attach_kind: "component", viewer: null, ...launchFailures[corrupt]}};
  }
  if (path === "/api/apps/home/launch") {
    const app = opts.body.target;
    check(["chat-room", "people", "library"].includes(app), "another app was opened: " + app);
    return {ok: true, status: 200, body: {route: `/apps/${app}/#home_token=chat`}};
  }
  if (opts) appearance = {theme: opts.body.theme, revision: (appearance?.revision ?? 0) + 1};
  // The export restores Profile coverage, as the Recovery Kit hand-off does.
  // A status read after that export no longer shows the planted loss.
  const lostProfile = corrupt === "profile_coverage" && rows.before && recoveryExports < 2;
  const actions = lostProfile ? ["download_recovery_kit_with_profile"] : [];
  return {ok: true, body: opts ? appearance : {appearance, principal_id: "owner", localhost_root: root,
    protection_configured: true, root_encrypted: !(corrupt === "encryption" && rows.before),
    recovery_configured: true, recovery_download_available: true, required_actions: actions}};
}
// A Home that starts after an update first looks through its programs. System gets no summary before the end of that look,
// shows that, and loads its page when it is over. Until then every question for the summary is too early.
const systemHasLoaded = async () => { finishing = false; };
let hasKit = false;
async function checkSystemRecoveryExport(_, frame, user, bind, {hasTheFile = false} = {}) {
  recoveryExports += 1;
  hasKit = hasTheFile;
  const expected = {principal_id: user.principal_id, localhost_root: root};
  let recoveryPhrase = "phrase-kept-in-memory";
  if (rows.before && corrupt === "phrase") recoveryPhrase = undefined;
  if (rows.before && corrupt === "phrase_changed") recoveryPhrase = "phrase-removed";
  const bundle = {...expected, schema: "elastos.full-recovery-bundle/v1", included: {data_kit: true, people_identity: true},
    data_kit: {...expected, schema: "elastos.recovery-kit/v1", data_key_id: "key",
      protector_id: "protector:recovery:owner", recovery_phrase: recoveryPhrase,
      salt: "s".repeat(43), nonce: "n".repeat(16),
      encrypted_root_descriptor: "aes-256-gcm:v1:" + "d".repeat(16) + ":" + "c".repeat(64),
      wrapped_data_key: "wrapped-key-kept-in-memory"},
    people_identity: {schema: "elastos.people.recovery-identity/v1", profile_authority_bundle: {
      schema: "elastos.profile-authority-bundle/v1", profile_signing_seed_hex: "a".repeat(64),
      signed_profile: {signature: "b".repeat(128),
        payload: {profile_did: corrupt === "profile" && reads === 2 ? "did:key:zother" : "did:key:zowner"}}}}};
  if (rows.rollback && !rows.cutover) {
    for (const field of ["salt", "nonce", "encrypted_root_descriptor", "signature"]) {
      const owner = field === "signature" ? bundle.people_identity.profile_authority_bundle.signed_profile : bundle.data_kit;
      if (corrupt === field) delete owner[field];
      if (corrupt === field + "_changed") owner[field] = owner[field].slice(0, -1) + "0";
    }
  }
  await readRecoveryExportDownload({createReadStream: () => [Buffer.from(JSON.stringify(bundle))]}, expected, bind);
  return {download_deleted: true, virtual_step_up_checked: true};
}
async function fetch(path, options) {
  if (path === "http://localhost:8090/api/apps/system/wallet/managed") {
    check.deepEqual([options.method, options.redirect, options.headers.origin, options.headers["sec-fetch-site"]],
      ["POST", "error", "null", "cross-site"]);
    check.equal(options.headers["x-elastos-home-token"], "library");
    check.deepEqual(JSON.parse(options.body), {chain_namespace: "eip155:20"});
    if (locked && corrupt !== "wallet_open") return Response.json({code: "home_locked"}, {status: 423});
    wallets++;
    // A Home that answers only when it is asked again did not have its wallet at once.
    // Its first answer is right in everything but its status, so only the look at the status can refuse it.
    const cutover = rows.rollback && !rows.cutover;
    if (cutover && corrupt === "wallet_refused_cutover") {
      return new Response("The file of Jo at /home/jo_ann/a_file cannot be read: wallet_store_changed", {status: 500});
    }
    const status = corrupt === (cutover ? "wallet_late_cutover" : rows.before ? "wallet_late" : "wallet_late_first") && !late++ ? 503 : 200;
    const account = {account_id: "wallet:one", chain_namespace: "eip155:20", address: "0xowner", linked_at: 5};
    if (rows.before && corrupt === "wallet_changed") account.address = "0xother";
    const second = rows.before && corrupt === "wallet_second" ? [{...account, address: "0xother"}] : [];
    // Since 2.1.0-rc.4 a new owner has a second row for the same key. The order of the rows says nothing.
    const base = {...account, account_id: "wallet:base", chain_namespace: "eip155:8453"};
    if (rows.before && corrupt === "wallet_base_changed") base.linked_at = 6;
    if (rows.before && corrupt === "wallet_base_moved") base.address = "0xother";
    const gone = corrupt === "wallet_base_never" || rows.before && corrupt === "wallet_base_lost";
    if (corrupt === "wallet_early" || SYSTEM_UPDATE_CURRENT !== "2.0.2" && !gone) second.unshift(base);
    // The wallet of another program that the person linked stands beside Home's own.
    const linked = {...account, account_id: "wallet:linked", address: "0xLinked", connector_id: "wallet-metamask"};
    // Rows that Home itself does not vouch for are no answer, however right they look.
    const closed = rows.before && corrupt === "wallet_closed" || cutover && corrupt === "wallet_closed_cutover";
    return Response.json({available: !closed, accounts: [...second, account, ...(rows.before ? [linked] : [])]}, {status});
  }
  if (path === "http://localhost:8090/api/apps/system/access/guest-registration") {
    guests = JSON.parse(options.body).enabled;
    return Response.json({guest_registration_enabled: guests});
  }
  if (path.startsWith("http://localhost:8090/api/apps/chat-room/")) {
    check.equal(options.headers["x-elastos-home-token"], "chat");
    const sent = JSON.parse(options.body);
    if (path.endsWith("/session/start") && !messages.length) messages.push({seq: 1, body: "You are here"});
    if (path.endsWith("/objects/send")) {
      messages.push({seq: messages.length + 1, sender: "Owner", body: sent.body, created_at: 1700000000});
      return Response.json(messages.at(-1));
    }
    const lost = rows.before && corrupt === "message_lost" ? 2 : 0;
    const changed = rows.before && corrupt === "message_changed" ? messages.map(row => ({...row, body: "other"})) : messages;
    return Response.json(path.endsWith("/poll") ? {objects: changed.slice(lost)} : {});
  }
  if (path === "http://localhost:8090/api/apps/system/summary") {
    if (finishing || rows.before && corrupt === "no_summary") return new Response("Home is finishing the update.", {status: 503});
    return Response.json({access: {guest_registration_enabled: guests && !(rows.before && corrupt === "guests_lost")}});
  }
  if (String(path).startsWith("http://localhost:8090/api/")) {
    check.equal(options.redirect, "error");
    const body = JSON.parse(options.body);
    if (path.endsWith("/request")) {
      check.deepEqual(body.change, {keys: {wrap_keys: {without_recovery_kit: false, recovery_kit_saved: true}}});
      if (corrupt === "request") return new Response("", {status: 403});
      return Response.json({request_id: corrupt === "id" ? "A".repeat(32) : request_id,
        status: corrupt === "pending" ? "cancelled" : "pending"});
    }
    check(approved);
    if (path.endsWith("/claim")) {
      check.equal(body.request_id, request_id);
      return Response.json({request_id: corrupt === "claim" ? "b".repeat(32) : request_id,
        status: corrupt === "delivery" ? "pending" : "delivered", grant: corrupt === "grant" ? "" : "fixture-grant"});
    }
    check(path.endsWith("/wrap-keys"));
    check.equal(options.headers["x-elastos-home-token"], "fixture-grant");
    check.equal(body.recovery_kit_saved, true);
    // Home sets no passphrase before the owner has said that they have the file of the new kit.
    if (!hasKit) return new Response("", {status: 428});
    [phrase, locked] = [body.passphrase, true];
    return Response.json({locked: corrupt !== "wrap", kek_backend: "passphrase-argon2id"});
  }
  check.equal(new URL(path, "http://localhost").searchParams.get("uri"), root + "/Documents/upgrade.txt");
  if (options.method === "PUT") {
    [doc, writes] = [options.body, writes + 1];
    return Response.json({status: "ok"});
  }
  check(path.startsWith("/api/provider/object/download/raw?"));
  return new Response(++reads === corrupt ? "changed" : doc);
}
const registration = /^Home did not register the terminal request$/;
const delivery = /^Home did not deliver the approved terminal grant$/;
const empty = () => ({schema: "elastos.assistant.workspace/v2", revision: 0, document: {}, migration_revision: "sources", legacy: {}});
// scripts/update-hop-made.test.mjs loses, changes and hides the talk that Assistant saved.
// The reason is told, and nothing else of its text: not the folder, not the name, not the file.
const launchFailures = {
  app_refused: {launch_status: "failed", launch_detail: 'runtime launch failed (400 Bad Request): {"error":"app_not_prepared: /home/jo_ann/a_file of jo.ann stopped"}'},
  app_unanswered: {launch_status: "unconfirmed", launch_detail: "launch_unconfirmed"},
  no_runtime: {launch_status: "failed", launch_detail: "managed local runtime could not start"}};
const notOpened = (launch_status, why) => 'Home did not open people at cutover, seen ' + JSON.stringify({status: 200,
  attach_kind: "component", launch_status, why, held: ["attach_kind", "launch_detail", "launch_status", "target"]});
const walletSeen = (name, chains, addresses, available, status = 200) => `Home did not show its own wallet accounts at ${name}, seen `
  + JSON.stringify({status, available, chains, addresses});
// The update that stays: the wallet is there at once in the new release too, whichever release the Home began with.
const walletAtCutover = chains => ({wallet_late_cutover: walletSeen("cutover", chains, 1, true, 503),
  wallet_closed_cutover: walletSeen("cutover", chains, 1, false),
  wallet_refused_cutover: 'Home did not show its own wallet accounts at cutover, seen {"status":500,'
    + '"why":"The file of * at * cannot be read: wallet_store_changed","chains":[],"addresses":0}'});
// What only a Home that began with 2.1.0-rc.4 can lose.
const twoRows = {...walletAtCutover(["eip155:20", "eip155:8453"]), wallet_base_never: walletSeen("before", ["eip155:20"], 1, true), wallet_base_lost: walletSeen("rollback", ["eip155:20"], 1, true),
  wallet_base_moved: walletSeen("rollback", ["eip155:20", "eip155:8453"], 2, true), wallet_base_changed: /^Home changed the wallet account at rollback$/};
const failures = {...walletAtCutover(["eip155:20"]), left_about: /^System did not ask for a fresh start of Home within 150s, observed {"frame":false}$/, app_refused: notOpened("failed", ["runtime launch failed (400", "app_not_prepared"]),
  app_unanswered: notOpened("unconfirmed", ["launch_unconfirmed"]),
  no_runtime: notOpened("failed", ["managed local runtime could not start"]), contact_lost: /^Home lost the contact at rollback$/, document_lost: /^Library lost the publication of the person's document at rollback$/, message_lost: /^Chat did not show the person's two messages at rollback$/,
  message_changed: /^Chat changed the person's messages at rollback$/, guests_lost: /^Home lost the owner's permission for guests at rollback$/,
  no_summary: 'Home gave System no summary at rollback, seen {"status":503}', wallet_changed: /^Home changed the wallet account at rollback$/,
  wallet_early: walletSeen("before", ["eip155:20", "eip155:8453"], 1, true),
  wallet_closed: walletSeen("rollback", ["eip155:20"], 1, false),
  wallet_late: walletSeen("rollback", ["eip155:20"], 1, true, 503), wallet_late_first: walletSeen("before", ["eip155:20"], 1, true, 503),
  wallet_second: walletSeen("rollback", ["eip155:20", "eip155:20"], 2, true),
  wallet_open: /^a locked Home did not refuse its wallet$/, wrap: /^Home did not wrap its recovery key$/, unlock: /^the passphrase question stayed$/,
  stays_open: /^Home did not refuse its apps before the owner unlocked it at fresh-start$/,
  reloads: /^the page of a locked Home loaded itself again and again for 60s$/,
  never_answers: /^page\.evaluate: Execution context was destroyed/,
  publisher: /87cb-1b77/,
  first_empty: /System did not reconnect.*windows_before/, undo_moved: /restore.*windows.*undo/,
  summary_open: /^Home did not refuse its apps before the owner unlocked it at cutover$/,
  old_words: /^System did not offer the next signed version within 150s, .*"status":"install"/,
  request: /^Home refused home\/cli-mint\/request$/, approval: /^Home refused the terminal approval$/,
  id: registration, pending: registration, claim: delivery, delivery, grant: delivery,
  profile: /authority changed/, proof_binding_id: /changed account/, principal_id: /changed account/,
  encryption: /lost protected storage/, profile_coverage: /Profile coverage/, phrase: /recovery phrase/,
  phrase_changed: /authority changed/, salt: /salt/, nonce: /nonce/, encrypted_root_descriptor: /root descriptor/,
  signature: /Profile signature/, salt_changed: /authority changed at cutover/, nonce_changed: /authority changed at cutover/,
  encrypted_root_descriptor_changed: /authority changed at cutover/, signature_changed: /authority changed at cutover/};
for ([SYSTEM_UPDATE_CURRENT, corrupt] of [...[null, 2, ...Object.keys(twoRows)].map(name => ["2.1.0-rc.4", name]),
  ...[null, 0, 2, 3, 4, 5, 6, ...Object.keys(failures)].map(name => ["2.0.2", name])]) {
  [now, approvals, opens, verified, readyAt] = [0, 0, 0, false, 0];
  const retry = corrupt !== null;
  [late, finishing, slowRunner, publication, publishes] = [0, false, !endless(), undefined, undefined];
  process.env.HOME_VIRTUAL_AUTH_UPDATE_ROLLBACK = retry ? "1" : "0";
  process.env.HOME_VIRTUAL_AUTH_CRASH_ROLLBACK = retry ? "1" : "0";
  [phrase, approved, unlocks, locked, wallets, guests, messages] = [null, false, 0, false, 0, false, []];
  [newPage, reloaded, nextLocked, later, refusals, trusted] = [false, false, false, 0, 0, []];
  [reads, writes, rows, appearance, doc, recoveryExports] = [0, 0, {}, null, null, 0];
  [loading, cutOff, uncounted, aborted] = [false, false, 0, false];
  states = journeyStates();
  if (!retry) states.splice(2, 1);
  else states.splice(4, 0, ...updaterStates());
  // The next release is there, and the card still says why the one before it did not work.
  if (corrupt === "old_words") states.splice(-3, 3, {...offer("next"), status: "install"});
  delete files["updated.json"];
  [looked, aways, backs, ends, away, pending] = [[], [], [], [], false, null];
  freshSystem();
  const run = checkSystemUpdate(page, passkey);
  if (corrupt) {
    await check.rejects(run, {message: (SYSTEM_UPDATE_CURRENT === "2.0.2" ? failures : twoRows)[corrupt] ?? /document changed/});
    check(!endless() || now < 100_000, "the journey asked a page without end");
  }
  else {
    await run;
    check.deepEqual([reads, writes, "rollback" in rows], [retry ? 6 : 4, 1, retry]);
    // The passphrase, the fresh start, the next update, Undo and the crash each leave Home locked. It gives nothing first.
    check.deepEqual([unlocks, refusals, later > 0], retry ? [5, 5, true] : [0, 0, true]);
    check.equal(wallets, retry ? 12 : 8);
    check.deepEqual([loading, cutLook, cutOff, uncounted, aborted], [false, false, false, 0, false]);
    if (retry) check(phrase && !JSON.stringify(rows).includes(phrase));
    check.deepEqual(trusted, retry ? ["asked", "closed"] : []);
    // Each offer is read before the person approves it, the next one with a phone, and the things are looked at after both
    // updates and after Undo.
    const looks = (name, theme, last) => [
      ["originals", name], ["photo", name, ["desk"], name === "undo"], ["photo", name, ["phone"], last],
      ["screens", name, ["phone", "desk"], {contact: "Friend", wallet: "0xlinked", theme}, last]];
    check.deepEqual(looked, [["offer", "new-offer", "3.0.0", "Fixture new", undefined], ["done", "cutover", "3.0.0", "desk"],
      ...looks("cutover", "auto", false),
      ...(retry ? [["offer", "updater-offer", "3.0.1", "Fixture tampered-binary", {own: true, last: "desk"}]] : []),
      ["offer", "next", "3.0.1", "Fixture next", {own: true, sizes: ["phone"], last: "phone"}], ["done", "next", "3.0.1", "phone"],
      ...looks("next", "light", true), ...looks("undo", "light", true)]);
    check.deepEqual(aways, ["Fixture tampered-binary", "Fixture unknown-kind", "Fixture next", ...(retry ? ["Fixture next"] : [])]);
    // System is opened again only when the next release is out.
    check.deepEqual(backs, aways.map(changes => changes.replace("Fixture ", "")));
    check.deepEqual(ends, ["leaves", "reload", "left home"]);
    if (retry) console.log(JSON.stringify(rows));
  }
}
process.env.HOME_VIRTUAL_AUTH_CRASH_ROLLBACK = "0";
slowRunner = false;
// System may reload, be restored by the shell, or disappear before the first sample.
for (const next of [false, true]) {
  dropAt = next ? 5 : 2;
  stage = next ? "next-updated.json" : "updated.json";
  const version = next ? "3.0.1" : "3.0.0";
  const timeout = next ? 150000 : 300000;
  const movedError = {message: "Home moved away during the update", details: {
    expected_url_sha256: createHash("sha256").update(homeUrl).digest("hex"),
    observed_url_sha256: createHash("sha256").update(otherUrl).digest("hex"),
  }};
  const unsigned = {message: "page.waitForFunction: Timeout 60000ms exceeded."};
  const lostWindow = /System did not reconnect.*"windows":null,"windows_before":\[\{"target":"people".*"target":"system","kind":"settings"/;
  const beforeOpen = {
    changed_owner: /binding match true, principal match false/,
    changed_key: /binding match false, principal match true/,
    signed_out: unsigned,
    locked: unsigned,
    refresh_failed: next ? /Home session did not survive the System update/ : /Home lost the account after cutover/,
    moved: movedError,
    moved_reload: movedError,
    moved_restored: movedError,
    ...(next ? {next_window_gone: lostWindow, lost_after_reload: lostWindow} : {}),
    ...(next ? {} : {no_line: /System did not reconnect.*"line":false/}),
    ...(next ? {} : Object.fromEntries(["desk_gone", "windows_gone", "one_window_gone", "another_window", "windows_go_later", "windows_hidden", "empty_frame", "blank_page",
      "another_note", "note_elsewhere", "stays_loading"].map(name =>
      [name, /took the desktop of the open page away, or one of its windows/]))),
  };
  const afterOpen = {after_open: /binding match false, principal match true/, moved_after_open: movedError};
  for (corrupt of ["ok", "restored", "slow_verify", "slow_mount", ...(next ? [] : ["noted", "loads_again"]), ...Object.keys(beforeOpen), ...Object.keys(afterOpen), "late", "slow_open", "absent",
                   "old_runtime", "old_install", "old_window", "bad_status", "still_offered", "hidden"]) {
    [now, approvals, opens, verified, readyAt] = [0, 0, 0, false, corrupt === "late" ? timeout + 1 : 2000];
    [newPage, shownState, ends] = [false, undefined, []];
    freshSystem();
    // System matches one poll before expiry. Signed Home finishes 1 ms after it.
    if (corrupt === "slow_verify") readyAt = timeout - 1000;
    [reads, writes, rows, appearance, doc, recoveryExports, guests, messages] = [0, 0, {}, null, null, 0, false, []];
    const fresh = {...updated(version), status:"Home is up to date.", offer:false};
    if (corrupt === "old_runtime") fresh.current_version = "2.0.2";
    if (corrupt === "old_install") fresh.installed_version = "2.0.2";
    if (corrupt === "old_window") fresh.same_window = true;
    if (corrupt === "bad_status") fresh.status = "Update failed";
    if (corrupt === "still_offered") fresh.offer = true;
    if (corrupt === "hidden") fresh.shown = false;
    states = journeyStates();
    for (const name of ["updated.json", stage]) for (const end of ["", ".tmp"]) delete files[name + end];
    const index = next ? 9 : 3;
    const restored = ["restored", "moved_restored", "slow_verify", "slow_mount", "lost_after_reload"].includes(corrupt);
    if (restored) states[index] = fresh;
    else if (corrupt !== "moved_reload") states.splice(index, ["ok", "noted", "loads_again"].includes(corrupt) ? 1 : states.length, null, fresh);
    const run = checkSystemUpdate(page, passkey);
    if (["ok", "noted", "loads_again", "restored", "slow_verify", "slow_mount"].includes(corrupt)) {
      await check.doesNotReject(run);
      check.equal((await run).same_account, true);
      check.deepEqual(JSON.parse(files[stage]), fresh);
      check.equal(now, corrupt === "slow_verify" ? timeout + 1 : readyAt + ({slow_mount: 7000, loads_again: 600}[corrupt] ?? 0));
      check.deepEqual([opens, approvals, reads], [restored ? 0 : 1, 5, 5]);
    } else {
      const rejected = beforeOpen[corrupt] ?? afterOpen[corrupt];
      const observed = corrupt === "late" ? {controller:"pending"} : corrupt === "absent" ? {frame:false} : fresh;
      await check.rejects(run, rejected ?? {details: observed, message:
        `System did not reconnect, expected ${version} within ${timeout / 1000}s, observed ${JSON.stringify(observed)}`});
      check.equal(opens, beforeOpen[corrupt] || corrupt === "late" ? 0 : 1);
      check.equal(approvals, next ? 5 : 2);
      check.equal(next ? rows.next : rows.cutover, undefined);
      check.equal(files[stage + ".tmp"], undefined);
      check.equal(files[stage], undefined);
      if (!rejected) check.equal(now, corrupt === "slow_open" ? timeout + 1 : timeout);
    }
  }
}
const olderSays = "The update could not start. Your previous release is ready. Check the update again.";
const comesBack = olderSays + "\nThe updated Home could not start. Your previous release is ready. Check the update again.";
for (const [mode, neverReady] of [["cli", ""], ["system", ""], ["system", comesBack], ["system", "Another sentence."]]) {
  process.env.HOME_VIRTUAL_AUTH_UPDATE_NEVER_READY = neverReady;
  [returned, slowRunner, publication, publishes] = [false, true, undefined, undefined];
  delete files["updated.json"];
  freshSystem();
  anew.clear();
  markers.length = 0;
  // Three crash retries come before the first cutover.
  [nextFrom, dropAt] = [neverReady ? 8 : 7, null];
  [now, approvals, opens, verified, readyAt] = [0, 0, 0, false, 0];
  process.env.HOME_VIRTUAL_AUTH_CRASH = mode;
  process.env.HOME_VIRTUAL_AUTH_CRASH_ROLLBACK = "1";
  [phrase, approved, unlocks, locked, wallets, guests, messages] = [null, false, 0, false, 0, false, []];
  [newPage, reloaded, nextLocked, later, refusals] = [false, false, false, 0, 0];
  [reads, writes, rows, appearance, doc, recoveryExports, corrupt] = [0, 0, {}, null, null, 0, null];
  const first = offer("new", "2.0.2", "3.0.0");
  const broken = version => {
    const seen = offer("never-ready", version);
    return neverReady ? [seen, {...seen, installed_version: version, status: comesBack.split("\n")[Number(version !== "2.0.2")]}] : [];
  };
  states = [{shown:true, installed_version:"2.0.2", status:"Home is up to date."}, ...Array(5).fill(first), ...broken("2.0.2"),
    ...(neverReady ? [first] : []), updated("3.0.0"), ...updaterStates(), offer("tampered-binary"), {...kept, status:"refused"}, offer("unknown-kind"),
    {...kept, status:"install"}, offer("next"), updated("3.0.1"),
    ...broken("3.0.0"), offer("next")];
  [aways, backs, away] = [[], [], false];
  if (neverReady === "Another sentence.") {
    states.length = 8;
    await check.rejects(checkSystemUpdate(page, passkey), /System did not say that the release before is back/);
    check.equal(rows["never-ready-first"], undefined);
    continue;
  }
  await checkSystemUpdate(page, passkey);
  check.deepEqual(Object.keys(rows), mode === "cli" ? ["before", "cli"]
    : ["before", "rollback", "staging", "automatic", "cold", ...(neverReady ? ["never-ready-first"] : []), "cutover", "next", "undo",
      ...(neverReady ? ["never-ready"] : []), "crash"]);
  check.equal(writes, 1);
  check.deepEqual(backs, mode === "cli" ? []
    : ["tampered-binary", "unknown-kind", "next", ...(neverReady ? ["never-ready"] : []), "next"]);
  check.deepEqual([...new Set(markers)], mode === "cli" ? ["restart-cli.json"] :
    ["restart-rollback.json", "staging-ready.json", "restart-staging.json", "automatic-ready.json",
      "restart-automatic.json", "cold-ready.json", "restart-cold.json", "retry-ready.json", "restart-fresh-start.json", "publisher-request.json", "restart-undo.json", "restart-crash.json"]);
}
"""
        result = subprocess.run(["node", "--input-type=module"], input=smoke_assert + functions + script,
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        raw = result.stdout
        self.assertNotIn("phrase-kept-in-memory", raw)
        self.assertNotIn("phrase-removed", raw)
        self.assertNotIn("wrapped-key-kept-in-memory", raw)
        self.assertNotIn("protector:recovery:owner", raw)
        rows = json.loads(raw)
        self.assertIn("rollback", rows)
        self.assertEqual(rows.pop("crash"), rows["undo"])
        home = self.hop_result()["paths"]["m1-install"]["checks"]["initial-home"]
        proof = {k: dict(v, sentinels_match=True) for k, v in rows.items()} | {"localhost_file_sha256_matches": True}
        self.assertEqual(proof, home["user_data_zero_loss"])
        observer.cli_check_user_data(proof, home["system"]["stages"])

    def test_v3_target_selects_the_first_hop_and_checks_both_versions(self):
        with patch.dict(observer.os.environ, {"ELASTOS_UPDATE_HOP_TARGET_VERSION": "3.0.0"}):
            start = self.v3_start()
            self.assertEqual(observer.cli_next_version(start), "3.0.0")
            result = self.hop_result(start, "3.0.0", "3.0.1")
            verdict = observer.cli_check_result(result, "x86_64-linux")
            self.assertEqual(verdict["from"], start)
            self.assertEqual(verdict["to"], "3.0.0")
            self.assertEqual(verdict["next"], "3.0.1")
            with self.assertRaisesRegex(ValueError, "pinned starting version"):
                observer.cli_check_result(self.hop_result(observer.cli_advance_version(start), "3.0.0", "3.0.1"), "x86_64-linux")
            for new, following in (("2.0.3", "2.0.4"), ("3.0.0", "3.0.2")):
                with self.subTest(new=new, following=following), self.assertRaises(ValueError):
                    observer.cli_check_result(self.hop_result(start, new, following), "x86_64-linux")

    def test_legacy_result_requires_the_default_increments(self):
        result = self.hop_result()
        self.assertEqual(observer.cli_check_result(result, "x86_64-linux")["next"], "0.8.0-alpha.10")
        result["build"]["next"]["version_environment"] = "3.0.1"
        with self.assertRaisesRegex(ValueError, "compiled version"):
            observer.cli_check_result(result, "x86_64-linux")

    def test_result_checks_the_recorded_target_without_the_build_environment(self):
        result = self.hop_result(self.v3_start(), "3.0.0", "3.0.1")
        self.assertEqual(observer.cli_check_result(result, "x86_64-linux")["next"], "3.0.1")
        path = self.root / "result.json"
        observer.write(path, result)
        for target, code in (("3.0.0", 0), ("3.0.1", 2)):
            with patch.object(observer.sys, "argv", ["observer", "check-result", str(path), "--target-version", target]), \
                    patch.object(observer, "cli_host_platform", return_value="x86_64-linux"), patch.object(observer.os, "umask"), \
                    patch.object(observer.signal, "signal"), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(observer.main(), code)
        for field in ("target_version", "new", "next"):
            changed = copy.deepcopy(result)
            if field == "target_version":
                changed["build"][field] = "2.0.3"
            else:
                changed["build"][field]["version_environment"] = "3.0.2"
            with self.subTest(field=field), self.assertRaises(ValueError):
                observer.cli_check_result(changed, "x86_64-linux")

    def test_home_writes_down_the_start_of_the_did_helper_with_and_without_a_key_keeper(self):
        """The journey reads these words in Home's log. Without them it calls a helper that runs a missing one."""
        source = Path(__file__).resolve().parents[1] / "elastos/crates/elastos-server/src/server_infra"
        for file in (source.with_suffix(".rs"), source / "kept.rs"):
            with self.subTest(file.name):
                self.assertIn('tracing::info!("did-provider capsule from ', file.read_text())

    def test_the_journey_opens_system_again_once_the_next_release_is_out(self):
        root = Path(__file__).resolve().parents[1]
        home = (root / "elastos/crates/elastos-server/src/api/gateway_home_update.rs").read_text()
        kept = int(re.search(r"\nconst CHECK_CACHE_SECONDS: u64 = (\d+);", home)[1])
        # An answer from before a new opening is kept no longer than that.
        self.assertTrue("completed.check.is_some() && same_window && !self.inherited" in home)
        journey = (root / "scripts/home-passkey-virtual-auth-smoke.mjs").read_text()
        waits = int(re.search(r"const observe = async \(name, predicate, message, seconds = (\d+),", journey)[1])
        self.assertGreater(waits, 2 * kept)
        self.assertIn("await seen.away();\n    await publicationOut(publication);\n    await backToSystem();", journey)
        self.assertEqual(re.findall(r"await backToSystemLater\(([^)]*)\)", journey),
                         ['"never-ready"', '"tampered-binary"', '"unknown-kind"', '"next"', '"next"'])

    def test_many_support_files_go_into_kubo_in_one_call(self):
        def raw_cid(path):
            return "b" + base64.b32encode(bytes([1, 0x55, 0x12, 0x20]) + hashlib.sha256(path.read_bytes()).digest()).decode().lower().rstrip("=")
        scratch = self.root / "scratch"
        scratch.mkdir()
        files = [self.root / name for name in ("one", "two", ".three")]
        for path in files:
            path.write_bytes(path.name.encode())
        calls = []

        def kubo(change=lambda lines: lines):
            def execute(argv):
                calls.append(argv)
                folder = Path(argv[-1])
                lines = [f"added {raw_cid(path)} {folder.name}/{path.name}" for path in sorted(folder.iterdir(), reverse=True)]
                return "\n".join(change([*lines, f"added bafyfolder {folder.name}"])).encode()
            return execute
        self.assertEqual(observer.cli_raw_contents(kubo(), "kubo", scratch, files), [raw_cid(path) for path in files])
        self.assertEqual(len(calls), 1)
        self.assertIn("-r", calls[0])
        self.assertEqual(list(scratch.iterdir()), [])
        swapped = lambda lines: [f"added {raw_cid(files[1])} {line.split(' ')[2]}" for line in lines[:-1]] + lines[-1:]
        for change in (lambda lines: lines[1:], lambda lines: lines[:-1], lambda lines: [*lines, lines[0]],
                       lambda lines: ["other", *lines], swapped):
            with self.assertRaises(ValueError):
                observer.cli_raw_contents(kubo(change), "kubo", scratch, files)

    def test_a_lost_file_is_named_and_not_shown(self):
        before = {"data": {"a": ("1", 1), "b": ("2", 1)}, "sources": {"sources": [1]}}
        self.assertEqual(list(observer.cli_changed(before, json.loads(json.dumps(before)) | {"data": before["data"]})), [])
        after = {"data": {"a": ("3", 1), "c": ("4", 1)}, "sources": {"sources": [2]}}
        self.assertEqual(list(observer.cli_changed(before, after)),
                         ["data/a differs", "data/b is gone", "data/c is new", "sources/sources differs"])

    def test_only_the_helper_that_the_small_releases_leave_out_may_be_missing(self):
        """The line about the helper for blockchains is known. Any other one, and any other end of that one, counts."""
        said = ("\x1b[2m2026-12-28T22:17:18Z\x1b[0m \x1b[33m WARN\x1b[0m \x1b[2melastos_server::api::gateway::gateway_system_app\x1b[0m"
                "\x1b[2m:\x1b[0m a request of System failed \x1b[3mstatus\x1b[0m\x1b[2m=\x1b[0m502 Bad Gateway "
                "\x1b[3mwhy\x1b[0m\x1b[2m=\x1b[0mno provider for scheme: ")
        start = "2026-12-28T22:16:52Z  WARN elastos::server_infra: Skipping chain-provider due to verification failure: x"
        found = observer.cli_provider_warnings_text("\n".join((said + "chain", said + "wallet", said + "chain, x", start)))
        self.assertEqual([line.rsplit(": ", 1)[1] for line in found], ["x", "chain, x", "wallet"])
        self.assertNotIn("chain-provider", observer.CLI_NATIVE_SETUP)

    def test_check_result_requires_the_system_updates_refusals_no_new_provider_warnings_and_undo(self):
        result = self.hop_result
        linux = "x86_64-linux"
        verdict = observer.cli_check_result(result(), linux)
        self.assertEqual((verdict["from"], verdict["to"], verdict["next"]), ("0.8.0-alpha.8", "0.8.0-alpha.9", "0.8.0-alpha.10"))
        self.assertEqual((verdict["cli_installer_required"], verdict["system_installer_required"]), (observer.CLI_INSTALLER_CASE,) * 2)
        self.assertEqual(verdict["undo"], {"version": "0.8.0-alpha.9", "plain_update_refused": True,
                                          "pre_records_rollback_refused": "0.8.0-alpha.8", "unsigned_rollback_refused": "0.8.0-alpha.8"})
        # From 0.8.0-alpha.7 on, a published System installs changed support (#246), by version
        # precedence rather than text; an older pin cannot pass the journey at all.
        for pinned, new, following, installs in (("0.8.0-alpha.7", "0.8.0-alpha.8", "0.8.0-alpha.9", True),
                                                 ("0.8.0-alpha.10", "0.8.0-alpha.11", "0.8.0-alpha.12", True),
                                                 ("0.8.0", "0.8.1", "0.8.2", True),
                                                 ("0.8.0-alpha.6", "0.8.0-alpha.7", "0.8.0-alpha.8", False),
                                                 ("0.7.9", "0.7.10", "0.7.11", False)):
            with self.subTest(pinned=pinned):
                value = result(pinned, new, following)
                if installs:
                    self.assertEqual(observer.cli_check_result(value, linux)["from"], pinned)
                else:
                    with self.assertRaisesRegex(ValueError, "cannot install changed support from System"):
                        observer.cli_check_result(value, linux)
        # Only a Linux hop installs the default Ubuntu account layout.
        home = lambda value: value["paths"]["m1-install"]["checks"]["initial-home"]  # noqa: E731
        installer_status = home(result())["system"]["stages"]["installer-required"]["status"]
        mac = result(platform="aarch64-darwin")
        self.assertEqual(observer.cli_check_result(mac, "aarch64-darwin")["next"], "0.8.0-alpha.10")
        mac_skipped = json.loads(json.dumps(mac))
        home(mac_skipped)["system"]["did_provider_started"] = False
        with self.assertRaisesRegex(ValueError, "did not start the confined DID helper"):
            observer.cli_check_result(mac_skipped, "aarch64-darwin")

        # What alpha.6 recorded: its System refused changed support and kept Home, then its CLI
        # updated. For an alpha.8 pin that is a failure, whether recorded that way or as a restore.
        alpha6 = result()
        home(alpha6)["system"].pop("published_system")
        home(alpha6)["system"].update(frozen_support={"phase": "restored", "version": "0.8.0-alpha.8", "kept_home": True},
                                      cli_update={"status": "passed"})
        restored = result()
        home(restored)["system"]["published_system"].update(phase="restored", to="0.8.0-alpha.8")
        for value in (alpha6, restored):
            with self.assertRaisesRegex(ValueError, "System did not install the release with changed support"):
                observer.cli_check_result(value, linux)
        faults = {"failed run": lambda value: value.update(status="failed", failure="System did not update"),
                  "DID helper skipped": lambda value: home(value)["system"].update(did_provider_started=False),
                  "new provider warning": lambda value: home(value)["system"]["provider_warnings"].update(new=["provider refused"]),
                  "same-build hop": lambda value: value.pop("previous_release"),
                  "other old release": lambda value: value["old"].update(version="0.8.0-alpha.7"),
                  "no Undo": lambda value: home(value).pop("undo"),
                  "published System installed another release": lambda value: home(value)["system"]["published_system"].update(to="0.8.0-alpha.10"),
                  "Undo to another release": lambda value: home(value)["undo"].update(version="0.8.0-alpha.7"),
                  "Undo from another release": lambda value: home(value)["undo"].update(**{"from": "0.8.0-alpha.9"}),
                  "closed Home's refusal skipped": lambda value: home(value)["undo"].pop("refused_closed_home"),
                  "closed Home's rollback applied": lambda value: home(value)["undo"]["refused_closed_home"].update(exit=0),
                  "closed Home's files changed": lambda value: home(value)["undo"]["refused_closed_home"].update(home_files_unchanged=False),
                  "closed Home's refusal says something else": lambda value: home(value)["undo"]["refused_closed_home"].update(boundary="busy"),
                  "another wallet account after the update": lambda value: home(value)["user_data_zero_loss"]["next"].update(
                      wallet_account_sha256="c" * 64),
                  **{name + " after " + step: lambda value, key=key, step=step: home(value)["user_data_zero_loss"][step].update({key: "e" * 64})
                     for key, name in observer.CLI_MADE.items() for step in ("cutover", "next", "undo")},
                  "the linked wallet no longer signs in": lambda value: home(value)["user_data_zero_loss"]["next"].update(linked_wallet_signs_in=False),
                  "the contact did not get the document": lambda value: home(value)["contact_message"].pop("document_received"),
                  "nobody looked": lambda value: home(value).pop("seen_by_person"),
                  "nobody looked with a phone": lambda value: home(value)["seen_by_person"]["photo"].pop("phone"),
                  "a look that failed": lambda value: home(value)["seen_by_person"]["offer"].update(desk="the card does not say what is new"),
                  "Browser's answers of another machine": lambda value: [row.update(browser_offered=not row["browser_offered"])
                      for row in home(value)["user_data_zero_loss"].values() if isinstance(row, dict)],
                  "pre-records rollback skipped": lambda value: home(value)["undo"].pop("refused_pre_records"),
                  "pre-records rollback applied": lambda value: home(value)["undo"]["refused_pre_records"].update(exit=0),
                  "pre-records rollback timed out": lambda value: home(value)["undo"]["refused_pre_records"].update(timed_out=True),
                  "wrong refusal target": lambda value: home(value)["undo"]["refused_pre_records"].update(version="0.8.0-alpha.9"),
                  "wrong refusal message": lambda value: home(value)["undo"]["refused_pre_records"].update(boundary="busy"),
                  "pre-records rollback changed release files": lambda value: home(value)["undo"]["refused_pre_records"].update(release_files_unchanged=False),
                  "pre-records rollback restarted Home": lambda value: home(value)["undo"]["refused_pre_records"].update(home_kept=False),
                  "plain downgrade applied": lambda value: home(value)["undo"]["refused_plain_update"].update(exit=0),
                  "tampered offer applied": lambda value: home(value)["system"]["stages"]["refused"].update(current_version="0.8.0-alpha.10"),
                  "next release not applied": lambda value: home(value)["system"]["stages"]["next-updated"].update(current_version="0.8.0-alpha.9"),
                  "CLI refusal failed": lambda value: value["paths"]["m2-discovery"]["checks"]["wrong-platform"].update(status="failed"),
                  "install command case failed": lambda value: value["paths"]["m2-discovery"]["checks"][observer.CLI_INSTALLER_CASE].update(status="failed"),
                  "install command case missing": lambda value: value["paths"]["m2-discovery"]["checks"].pop(observer.CLI_INSTALLER_CASE),
                  **{f"the card at {name} says how an earlier update ended": lambda value, name=name:
                      home(value)["system"]["stages"][name].update(status=installer_status)
                      for name in ("updater-offer", "tampered-offer", "installer-offer", "next-offer")},
                  "System install command offer missing": lambda value: home(value)["system"]["stages"].pop("installer-offer"),
                  "System install command stage missing": lambda value: home(value)["system"]["stages"].pop("installer-required"),
                  "System install command evidence missing": lambda value: home(value)["system"].pop("installer_required"),
                  "System shows no install command": lambda value: home(value)["system"]["stages"]["installer-required"].update(
                      status="The update could not be completed. Your current version is unchanged. Select Update again."),
                  "System says not valid": lambda value: home(value)["system"]["stages"]["installer-required"].update(
                      status="This update was refused because the publisher's signed release is not valid for this Home. " + installer_status),
                  "System applied the unknown kind": lambda value: home(value)["system"]["stages"]["installer-required"].update(current_version="0.8.0-alpha.10"),
                  "controller did not fail": lambda value: home(value)["system"]["installer_required"].update(phase="updated"),
                  "Home restarted": lambda value: home(value)["system"]["installer_required"].update(home_kept=False),
                  "support changed": lambda value: home(value)["system"]["installer_required"].update(support_unchanged=False)}
        faults.update({
            "Ubuntu layout case missing": lambda value: value["paths"]["m2-discovery"]["checks"].pop(observer.CLI_UBUNTU_CASE),
            "Ubuntu layout case failed": lambda value: value["paths"]["m2-discovery"]["checks"][observer.CLI_UBUNTU_CASE].update(status="failed"),
            "Ubuntu layout updated elsewhere": lambda value: value["paths"]["m2-discovery"]["checks"][observer.CLI_UBUNTU_CASE]["update"].update(to="0.8.0-alpha.9"),
            # A Linux runner's result without its platform, or naming a Mac, cannot skip the Ubuntu case.
            "platform missing": lambda value: (value.pop("platform"), value["paths"]["m2-discovery"]["checks"].pop(observer.CLI_UBUNTU_CASE)),
            "platform untyped": lambda value: (value.update(platform=None), value["paths"]["m2-discovery"]["checks"].pop(observer.CLI_UBUNTU_CASE)),
            "Mac result on Linux": lambda value: (value.update(platform="aarch64-darwin"), value["paths"]["m2-discovery"]["checks"].pop(observer.CLI_UBUNTU_CASE))})
        for name, fault in faults.items():
            with self.subTest(fault=name), self.assertRaises(ValueError):
                value = result()
                fault(value)
                observer.cli_check_result(value, linux)
        # The verdict names this host's release platform; it does not trust the result's.
        with self.assertRaisesRegex(ValueError, "this host's release platform"):
            observer.cli_check_result(mac, linux)
        with patch.object(observer.sys, "argv", ["observer", "check-result", str(self.root / "result.json")]), \
             patch.object(observer, "cli_json", return_value=mac), patch.object(observer, "cli_host_platform", return_value=linux), \
             patch.object(observer.os, "umask"), patch.object(observer.signal, "signal"), contextlib.redirect_stderr(io.StringIO()) as stderr:
            self.assertNotEqual(observer.main(), 0)
        self.assertIn("this host's release platform", stderr.getvalue())

    def test_cli_processes_umask_reaches_only_the_child(self):
        output = self.root / "umask"
        output.mkdir()
        processes = observer.CliProcesses(output)
        inherited = os.umask(0o077)
        try:
            reply = processes.command(["/bin/sh", "-c", "umask"], {"PATH": "/usr/bin:/bin"}, output, "child", umask=0o002)
            self.assertEqual(os.umask(0o077), 0o077)
        finally:
            os.umask(inherited)
        self.assertEqual((reply["exit"], processes.text("child").strip()), (0, "0002"))

    def test_the_programs_of_a_whole_journey_fit_into_a_macs_open_files(self):
        # A journey starts more than 130 programs on Linux and more than 120 on a Mac, where one process may hold 256 files.
        output = self.root / "many"
        output.mkdir()
        processes = observer.CliProcesses(output)
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
        resource.setrlimit(resource.RLIMIT_NOFILE, (256, hard))
        try:
            for number in range(140):
                self.assertEqual(processes.command(["/bin/sh", "-c", "echo $0; echo $0 >&2", str(number)], {}, output,
                                                   f"program-{number}")["exit"], 0)
        finally:
            resource.setrlimit(resource.RLIMIT_NOFILE, (soft, hard))
        self.assertEqual({processes.text(f"program-{number}", stream).strip() == str(number)
                          for number in range(140) for stream in ("stdout", "stderr")}, {True})

    def test_ubuntu_layout_gives_umask_002_only_to_children_and_keeps_this_homes_data(self):
        manifest = {"files": {"opener": {"sha256": "o"}}, "consumer": {"files": {observer.CLI_OPENER: "opener"}},
                    "new": {"version": "0.8.0-alpha.9"}, observer.CLI_SYSTEM_PHASE: {"version": "0.8.0-alpha.10"}}
        state = {"preserved": {"identity": {"identity/device.key": {"sha256": "a"}}}, "data": {"state/value": {"sha256": "b"}}}

        def run(name, after):
            home = self.root / ("ubuntu-" + name)
            home.mkdir()
            umasks, order = {}, []
            process = SimpleNamespace(pid=4242, poll=lambda: None, wait=lambda timeout=None: order.append("home-closed") or 0)

            def spawn(argv, env, cwd, label, umask=-1):
                self.assertEqual(argv[1:], ["home", "--browser", "--no-open"])
                umasks[label] = umask
                return process

            status = home / observer.CLI_DATA / "update-controller/status.json"

            def child(label):
                def step(home_path, *args, umask=-1, **kwargs):
                    umasks[label] = umask
                    order.append(label)
                    if label == "install":
                        # The installer creates Home's data inside the fresh account's
                        # ~/.local on Linux, so it cannot exist before the layout is made.
                        status.parent.mkdir(parents=True)
                        status.write_text("{}")
                    return {"exit": 0}
                return step

            def verify(home_path, name, label, fresh):
                order.append(label)
                return after if name == observer.CLI_SYSTEM_PHASE else None

            steps = SimpleNamespace(phase=lambda name: order.append("phase-" + name), install=child("install"), setup=child("setup"),
                                    verify=verify, prepare=lambda *args: order.append("prepare"), command=child("update"))
            processes = SimpleNamespace(spawn=spawn, roots={},
                                        signal_process=lambda pid, sig, group=False: observer.os.killpg(pid, sig))
            evidence = {}

            def state_now(manifest_value, home_path, coordination=True):
                # The same Home's state, read after prepare and Home close and before the update;
                # the stopped gateway's lock is not an offline upgrade lock, so it is not admitted.
                self.assertEqual((home_path, "prepare" in order, order[-1], coordination), (home, True, "home-closed", False))
                return json.loads(json.dumps(state))
            with patch.object(observer, "cli_success", return_value=True), patch.object(observer, "cli_state", side_effect=state_now) as observed, \
                 patch.object(observer, "cli_private_json", return_value={"phase": "ready", "controller_pid": 4242}), \
                 patch.object(observer, "cli_observe_initial_home", return_value={"generation": 1, "authenticated_health": True}), \
                 patch.object(observer.os, "umask", side_effect=AssertionError("observer umask changed")), patch.object(observer.os, "killpg"):
                observer.cli_ubuntu_layout(processes, manifest, home, evidence, steps)
            observed.assert_called_once()
            return umasks, evidence

        umasks, evidence = run("same", state)
        self.assertEqual(umasks, {"install": 0o002, "setup": 0o002, "ubuntu-home": 0o002, "update": 0o002})
        self.assertEqual((evidence["status"], evidence["update"]["to"]), ("passed", "0.8.0-alpha.10"))
        for name, change in (("preserved", lambda value: value["preserved"]["identity"].update({"identity/device.key": None})),
                             ("data", lambda value: value["data"].update({"state/value": {"sha256": "c"}}))):
            changed = json.loads(json.dumps(state))
            change(changed)
            with self.subTest(changed=name), self.assertRaisesRegex(ValueError, "update changed preserved data"):
                run(name, changed)

    def test_generator_refuses_operator_or_non_ci_signing(self):
        with patch.dict(observer.os.environ, {"CI": "false", "GITHUB_ACTIONS": "false"}), self.assertRaisesRegex(ValueError, "native Mac or Linux CI"):
            observer.cli_generate_hop(self.root / "generated", *(self.root / "missing" for _ in range(4)), self.root, self.root / "missing")

    def test_hop_builder_preserves_n_and_compiles_n_plus_one_with_version_input(self):
        self.assert_hop_builder()

    def test_local_hop_builder_binds_clean_source_reference_and_native_versions(self):
        self.assert_hop_builder("local-rehearsal:" + "a" * 40 + ":UP-03-test")

    def test_hop_builder_compiles_the_target_then_its_patch(self):
        with patch.dict(observer.os.environ, {"ELASTOS_UPDATE_HOP_TARGET_VERSION": "3.0.0"}):
            self.assert_hop_builder(versions=(self.v3_start(), "3.0.0", "3.0.1"))

    def assert_hop_builder(self, local_rehearsal=None, versions=("0.8.0-alpha.6", "0.8.0-alpha.7", "0.8.0-alpha.8")):
        old, new, following = versions
        header = b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16
        published = self.root / "published-runtime"
        published.write_bytes(header + b"published")
        previous, published_source = self.previous_release(published, old)
        runtime = self.root / "built-runtime"
        runtime.write_bytes(header + b"N")
        destination = self.root / "build-inputs"
        calls = []
        def command(manager, argv, env, cwd, label, timeout):
            calls.append((argv, env, timeout))
            stdout = b""
            if label == "old-version":
                self.assertEqual(argv[0], str(destination / "elastos-old"))
                stdout = f"elastos {old}\n".encode()
            elif label in ("build-next", "build-system"):
                version = new if label == "build-next" else following
                self.assertEqual(env["ELASTOS_RELEASE_VERSION"], version)
                self.assertEqual(env, {**os.environ, "ELASTOS_RELEASE_VERSION": version})
                self.assertEqual(timeout, 1800)
                runtime.write_bytes(header + (b"N+1" if label == "build-next" else b"N+2"))
            else:
                stdout = f"elastos {new if label == 'new-version' else following}\n".encode()
            (destination / (label + ".stdout")).write_bytes(stdout)
            (destination / (label + ".stderr")).write_bytes(b"")
            return {"exit": 0}
        def git(argv, **kwargs):
            return "" if argv[1] == "status" else "a" * 40 + "\n"
        environment = {"CI": "true", "GITHUB_ACTIONS": "true",
                       "CARGO_TARGET_DIR": str(self.root / "fresh-target"),
                       "CARGO_BUILD_BUILD_DIR": str(self.root / "fresh-build"),
                       "CARGO_PROFILE_RELEASE_LTO": "false", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16",
                       "RUSTFLAGS": "-D warnings", "ELASTOS_RELEASE_VERSION": "0.7.1"}
        if local_rehearsal is not None:
            environment.update(CI="", GITHUB_ACTIONS="", ELASTOS_CI_FIXTURE_REFERENCE="", ELASTOS_CI_FIXTURE_SCOPE="")
        with patch.dict(observer.os.environ, environment), patch.object(observer.sys, "platform", "darwin"), \
             patch.object(observer.platform, "machine", return_value="arm64"), patch.object(observer.subprocess, "check_output", side_effect=git), \
             patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=100 * 1024**3, free=50 * 1024**3)), \
             patch.object(observer.CliProcesses, "command", command), patch.object(observer.CliProcesses, "cleanup", return_value={"errors": []}):
            receipt = observer.cli_build_hop(destination, runtime, previous, local_rehearsal)
        self.assertEqual(receipt["status"], "passed")
        self.assertEqual(observer.cli_json(destination / "build.json")["target_version"], new)
        # Old is the published release, not this source's build.
        self.assertEqual((destination / "elastos-old").read_bytes(), header + b"published")
        self.assertEqual((receipt["old"]["version"], receipt["old"]["source"]), (old, published_source))
        self.assertEqual((destination / "elastos-new").read_bytes(), header + b"N+1")
        self.assertEqual(receipt["new"]["version_environment"], new)
        self.assertEqual(receipt["new"]["sha256"], observer.digest(destination / "elastos-new"))
        # The release new's System applies is this source compiled again as the one after it.
        self.assertEqual((destination / "elastos-system").read_bytes(), header + b"N+2")
        self.assertEqual((receipt["next"]["version"], receipt["next"]["source"]), (following, receipt["new"]["source"]))
        self.assertEqual(receipt["next"]["sha256"], observer.digest(destination / "elastos-system"))
        self.assertEqual([argv for argv, _, _ in calls if argv == receipt["command"]], [receipt["command"]] * 2)
        if local_rehearsal is not None:
            self.assertEqual((receipt["proof_scope"], receipt["reference"]), ("local-rehearsal", local_rehearsal))

    def test_programs_that_were_built_before_are_taken_as_they_are(self):
        header = b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16
        published = self.root / "published-runtime"
        published.write_bytes(header + b"published")
        previous, _ = self.previous_release(published, "2.0.2")
        programs = {name: self.root / ("built-" + name) for name in ("new", observer.CLI_SYSTEM_PHASE, observer.CLI_NEVER_READY)}
        for name, path in programs.items():
            path.write_bytes(header + name.encode())
        says = {"old-version": "2.0.2", "new-version": "3.0.0"}
        for wrong, message in ((None, None), ("new-version", "new Runtime exact version or bytes differ")):
            destination, labels = self.root / ("inputs-" + str(wrong)), []

            def command(manager, argv, env, cwd, label, timeout):
                labels.append(label)
                version = "3.0.0-dev" if label == wrong else says.get(label, "3.0.1")
                (destination / (label + ".stdout")).write_text(f"elastos {version}\n")
                (destination / (label + ".stderr")).write_bytes(b"")
                return {"exit": 0}
            with self.subTest(wrong=wrong), patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true"}), \
                 patch.object(observer.sys, "platform", "darwin"), patch.object(observer.platform, "machine", return_value="arm64"), \
                 patch.object(observer.subprocess, "check_output", side_effect=lambda argv, **_: "" if argv[1] == "status" else "a" * 40 + "\n"), \
                 patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=100 * 1024**3, free=50 * 1024**3)), \
                 patch.object(observer.CliProcesses, "command", command), \
                 patch.object(observer.CliProcesses, "cleanup", return_value={"errors": []}), \
                 (self.assertRaisesRegex(ValueError, message) if wrong else contextlib.nullcontext()):
                receipt = observer.cli_build_hop(destination, None, previous, target_version="3.0.0", never_ready=True,
                                                 programs=programs, shipped=True)
            if wrong is None:
                self.assertEqual(labels, ["old-version", "new-version", "next-version", "never-ready-version"])  # nothing was compiled
                self.assertEqual(receipt["built_by"], observer.CLI_BUILT_BY)
                self.assertEqual(receipt["command"], observer.CLI_BUILD_COMMAND)  # a Mac's own target needs no name
                self.assertEqual([receipt[name]["sha256"] for name in programs], [observer.digest(path) for path in programs.values()])
                self.assertEqual(receipt[observer.CLI_NEVER_READY]["planted"], list(observer.CLI_NEVER_READY_PLANT))

    def test_a_program_that_the_updaters_of_people_refuse_is_no_later_release(self):
        """2.1 fetches no file over its limit, so the update would end before it began. A release has no names of functions in it."""
        common = (Path(__file__).parents[1] / "elastos/crates/elastos-common/src/lib.rs").read_text()
        self.assertIn("pub const MAX_WHOLE_CONTENT_BYTES: usize = 200 * 1024 * 1024;", common)
        self.assertEqual(observer.CLI_UPDATER_FILE_LIMIT, 200 * 1024 * 1024)
        for system in ("aarch64-darwin", "aarch64-linux", "x86_64-linux"):
            for command in observer.cli_build_commands(system):
                self.assertEqual(command[command.index("--"):], ["--", "-C", "strip=symbols"])
        header = b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16
        published = self.root / "published-runtime"
        published.write_bytes(header + b"published")
        previous, _ = self.previous_release(published, "2.0.2")
        programs = {name: self.root / ("built-" + name) for name in ("new", observer.CLI_SYSTEM_PHASE)}
        says = {"old-version": "2.0.2", "new-version": "3.0.0", "next-version": "3.0.1"}

        def command(manager, argv, env, cwd, label, timeout):
            (cwd / (label + ".stdout")).write_text(f"elastos {says[label]}\n")
            (cwd / (label + ".stderr")).write_bytes(b"")
            return {"exit": 0}
        for large in (None, *programs):
            for name, path in programs.items():
                path.write_bytes((header + name.encode()).ljust(64 + (name == large), b"."))
            destination = self.root / ("inputs-" + str(large))
            with self.subTest(large=large), patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true"}), \
                 patch.object(observer, "CLI_UPDATER_FILE_LIMIT", 64), patch.object(observer.sys, "platform", "darwin"), \
                 patch.object(observer.platform, "machine", return_value="arm64"), \
                 patch.object(observer.subprocess, "check_output", side_effect=lambda argv, **_: "" if argv[1] == "status" else "a" * 40 + "\n"), \
                 patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=100 * 1024**3, free=50 * 1024**3)), \
                 patch.object(observer.CliProcesses, "command", command), \
                 patch.object(observer.CliProcesses, "cleanup", return_value={"errors": []}):
                def build():
                    return observer.cli_build_hop(destination, None, previous, target_version="3.0.0", programs=programs)
                if large is None:
                    self.assertEqual(build()["status"], "passed")
                    continue
                with self.assertRaisesRegex(ValueError, f"^{large} Runtime has 65 bytes, and the updaters that people have refuse"):
                    build()

    def test_hop_builder_refuses_a_published_runtime_that_differs_from_its_pin_or_this_host(self):
        header = b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16
        published = self.root / "published-runtime"
        published.write_bytes(header + b"published")
        previous, _ = self.previous_release(published)
        for machine, substituted, message in (("arm64", True, "previous release Runtime differs from its signed hash"),
                                              ("x86_64", False, "previous release has no build for this host")):
            with self.subTest(machine=machine):
                (previous / "elastos").write_bytes(header + (b"substituted" if substituted else b"published"))
                with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true"}), patch.object(observer.sys, "platform", "darwin"), \
                     patch.object(observer.platform, "machine", return_value=machine), patch.object(observer.CliProcesses, "command") as command, \
                     patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=100 * 1024**3, free=50 * 1024**3)), \
                     self.assertRaisesRegex(ValueError, message):
                    observer.cli_build_hop(self.root / "build-inputs", published, previous)
                command.assert_not_called()
                self.assertFalse((self.root / "build-inputs").exists())

    def test_hop_builder_failed_compile_keeps_old_bytes_and_failed_cleanup_receipt(self):
        self.assert_hop_builder_failed_compile(False)

    def test_hop_builder_timed_out_compile_reports_limit_and_keeps_old_bytes(self):
        self.assert_hop_builder_failed_compile(True)

    def assert_hop_builder_failed_compile(self, timed_out):
        run_command = observer.CliProcesses.command
        runtime = self.root / "built-runtime"
        original = b"\xcf\xfa\xed\xfe" + (0x0100000c).to_bytes(4, "little") + b"\0" * 4 + (2).to_bytes(4, "little") + b"\0" * 16
        runtime.write_bytes(original)
        previous, _ = self.previous_release(runtime)
        destination = self.root / "build-inputs"
        def command(manager, argv, env, cwd, label, timeout):
            (destination / (label + ".stdout")).write_bytes(b"elastos 0.7.1\n" if label == "old-version" else b"")
            (destination / (label + ".stderr")).write_bytes(b"")
            if label == "old-version":
                return {"exit": 0}
            self.assertEqual(timeout, 1800)
            process = SimpleNamespace(pid=30000)
            waits = []
            def wait(timeout):
                waits.append(timeout)
                if timed_out and len(waits) == 1:
                    raise subprocess.TimeoutExpired(argv, timeout)
                return -observer.signal.SIGKILL if timed_out else 124
            process.wait = wait
            manager.providers[process.pid] = "fixture:30000"
            with patch.object(manager, "spawn", return_value=process), \
                 patch.object(observer, "cli_process_identity", return_value={"pid": 30000, "group": 30000, "start": "fixture:30000"}), \
                 patch.object(observer.os, "killpg") as kill:
                result = run_command(manager, argv, env, cwd, label, timeout)
            self.assertEqual(result["exit"], 124)
            self.assertEqual(result["timed_out"], timed_out)
            self.assertEqual(waits, [1800, 5] if timed_out else [1800])
            if timed_out:
                kill.assert_called_once_with(process.pid, observer.signal.SIGKILL)
            else:
                kill.assert_not_called()
            return result
        def git(argv, **kwargs):
            return "" if argv[1] == "status" else "a" * 40 + "\n"
        with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true"}), patch.object(observer.sys, "platform", "darwin"), \
             patch.object(observer.platform, "machine", return_value="arm64"), patch.object(observer.subprocess, "check_output", side_effect=git), \
             patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=100 * 1024**3, free=50 * 1024**3)), \
             patch.object(observer.CliProcesses, "command", command), patch.object(observer.CliProcesses, "cleanup", return_value={"errors": []}), \
             self.assertRaisesRegex(ValueError, "^new Runtime build timed out after 1800 s$" if timed_out else "^new Runtime build failed$"):
            observer.cli_build_hop(destination, runtime, previous)
        receipt = observer.cli_json(destination / "build.json")
        self.assertEqual(receipt["status"], "failed")
        self.assertTrue(receipt["cleanup"]["passed"])
        self.assertEqual((destination / "elastos-old").read_bytes(), original)
        self.assertFalse((destination / "elastos-new").exists())

    def test_hop_builder_low_space_refuses_before_commands_or_mutation(self):
        runtime = self.root / "built-runtime"
        original = b"retained old Runtime bytes"
        runtime.write_bytes(original)
        previous, _ = self.previous_release(runtime)
        before = runtime.stat()
        paths = set(self.root.iterdir())
        destination = self.root / "build-inputs"
        with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true"}), patch.object(observer.sys, "platform", "darwin"), \
             patch.object(observer.shutil, "disk_usage", return_value=SimpleNamespace(total=100 * 1024**3, free=4 * 1024**3 - 1)), \
             patch.object(observer.subprocess, "check_output") as git, patch.object(observer.CliProcesses, "command") as command, \
             patch.object(observer.CliProcesses, "cleanup") as cleanup, patch.object(observer.shutil, "copyfile") as copy, \
             patch.object(observer.Path, "mkdir") as mkdir, self.assertRaisesRegex(ValueError, "hop rebuild needs more free disk space"):
            observer.cli_build_hop(destination, runtime, previous)
        for action in (git, command, cleanup, copy, mkdir):
            action.assert_not_called()
        self.assertFalse(destination.exists())
        self.assertEqual(set(self.root.iterdir()), paths)
        self.assertEqual(runtime.read_bytes(), original)
        self.assertEqual((runtime.stat().st_ino, runtime.stat().st_mode), (before.st_ino, before.st_mode))

    def test_the_package_of_this_source_opens_wallet_connection_as_the_published_release_does(self):
        support = self.qualified_home_support()
        previous = self.qualified_home_support(self.root / "previous/support", b"published ")
        def packed(name):
            (self.root / name).mkdir()
            return observer.cli_release_connector(support, previous, self.root / name)
        taken = packed("taken")
        self.assertEqual(observer.cli_json(taken)["project_id"], "published-project")
        self.assertEqual([path.name for path in taken.parent.iterdir()], ["connector.json"])
        # A changed program of the source is refused by the release's own script.
        source = self.root / "source"
        vendor = (source / observer.CLI_CONNECTOR).parent
        shutil.copytree((Path(observer.__file__).resolve().parents[1] / observer.CLI_CONNECTOR).parent, vendor)
        (vendor / "reown-appkit.js").write_bytes(b"another program")
        (source / "scripts").mkdir()
        shutil.copyfile(Path(observer.__file__).with_name("stage-walletconnect-release.mjs"),
                        source / "scripts/stage-walletconnect-release.mjs")
        with patch.object(observer, "__file__", str(source / "scripts/update-hop-compare.py")), \
                self.assertRaisesRegex(ValueError, "the release's own script did not pack"):
            packed("changed")
        (previous / observer.CLI_CONNECTOR).unlink()
        with self.assertRaisesRegex(ValueError, "the published release has no project number"):
            packed("missing")
        # A source Home that its owner built with a number of their own keeps it.
        (support / observer.CLI_CONNECTOR).parent.mkdir()
        observer.write(support / observer.CLI_CONNECTOR, {"project_id": "of-the-owner"})
        self.assertIsNone(packed("own"))

    def test_generator_command_failure_removes_keys_and_repository(self):
        support = self.qualified_home_support()
        runtime = self.root / "runtime"
        runtime.write_bytes(b"Runtime command substitute")
        previous, _ = self.previous_release(runtime)
        generated = self.root / "generated"
        real_run = observer.subprocess.run
        def failed(argv, **kwargs):
            if argv[0] == "/bin/bash":
                return real_run(argv, **kwargs)
            self.assertTrue((generated / "generator/approved.key").is_file())
            self.assertTrue((generated / "generator/other.key").is_file())
            return subprocess.CompletedProcess(argv, 1, b"", b"private command error stays out of receipts")
        with patch.dict(observer.os.environ, {"CI": "true", "GITHUB_ACTIONS": "true", "GITHUB_RUN_ID": "123", "GITHUB_RUN_ATTEMPT": "1"}), \
             patch.object(observer.sys, "platform", "darwin"), patch.object(observer.platform, "machine", return_value="arm64"), \
             patch.object(observer.subprocess, "run", side_effect=failed), patch.object(observer.subprocess, "check_output", return_value="a" * 40 + "\n"), \
             self.assertRaisesRegex(ValueError, "disposable fixture command failed"):
            observer.cli_generate_hop(generated, runtime, runtime, runtime, runtime, support, previous)
        self.assertFalse((generated / "generator").exists())

    def fake_run(self, apply_stderr="", local_did=HOLDER_DID, bootstrap_fields=None, restart_fields=None,
                 cleanup_error=False, holder_stderr="", holder_shutdown_stderr="", http_fallback=False,
                 config_drift=False, user_data_drift=False, coordination_pid_drift=False, metadata_drift=None,
                 apply_exit=0, local_rehearsal=None, setup_exit=0, setup_fault=None):
        manifest, root, calls, processes = self.manifest, self.root, [], []
        self_test = self
        holder_data = root / "results/homes/holder" / observer.CLI_DATA
        bootstrap_calls = 0
        initial_holder_config = None
        def phase():
            actual = observer.digest(holder_data / observer.CLI_PUBLISHER / "release-head.json")
            return next(name for name, pub in manifest["publications"].items() if manifest["files"][pub["head"]]["sha256"] == actual)
        def copy_publication(home_path, name, first=False, gateway=""):
            pub = manifest["publications"][name]
            directory = home_path / observer.CLI_DATA
            directory.mkdir(parents=True, exist_ok=True)
            for key, target in (("binary", home_path / ".local/bin/elastos"), ("components", directory / "components.json"), ("catalogue", directory / "model-catalog.json")):
                if first and key != "binary":
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes((root / pub[key]).read_bytes())
            if first:
                self.installed_metadata_fixture(home_path, name, consumed="setup" in manifest)
                if metadata_drift == "legacy":
                    (directory / observer.CLI_PUBLISHER / "release.json").write_bytes(b"substituted legacy release")
                source = {"name": "default", "publisher_dids": [manifest["signer_did"]], "channel": "canary", "connect_ticket": public_ticket(),
                          "publisher_node_id": HOLDER_NODE, "install_path": str(home_path / ".local/bin/elastos"), "installed_version": manifest[name]["version"], "head_cid": "", "gateways": [gateway]}
                observer.write(directory / "sources.json", {"default_source": "default", "sources": [source]})
            else:
                self.installed_metadata_fixture(home_path, name)
                if metadata_drift == "consumed":
                    (directory / "installation/release.json").write_bytes(b"substituted consumed release")
                if metadata_drift == "publisher":
                    (directory / observer.CLI_PUBLISHER / "release.json").write_bytes(b"changed publication")
                sources = observer.read(directory / "sources.json")
                sources["sources"][0].update(installed_version=manifest[name]["version"], head_cid=manifest["files"][pub["head"]]["cid"])
                if metadata_drift == "head CID":
                    sources["sources"][0]["head_cid"] = manifest["files"][manifest["publications"]["old"]["head"]]["cid"]
                observer.write(directory / "sources.json", sources)
        class Process:
            def __init__(self, argv, **kwargs):
                nonlocal initial_holder_config
                self.argv, self.home = argv, Path(kwargs["cwd"])
                self.stderr = Path(kwargs["stderr"].name)  # a program keeps its own output, the tool closes its side
                self.pid, self.returncode = 20000 + len(processes), 0
                calls.append((argv, kwargs["env"]))
                processes.append(self)
                stdout, stderr = "", ""
                args = argv[1:]
                if args[0] == "gateway":
                    release_path = self.home / observer.CLI_DATA / "installation/release.json"
                    if not release_path.is_file():
                        raise ValueError("holder has no signed release for ipfs-provider")
                    signed = json.loads(release_path.read_bytes())
                    platform_info = signed["payload"]["platforms"][manifest["platform"]]
                    served = self.home / ".local/bin/elastos"
                    served_components = self.home / observer.CLI_DATA / "components.json"
                    if (platform_info["binary"]["sha256"] != observer.digest(served)
                            or platform_info["components"]["sha256"] != observer.digest(served_components)):
                        raise ValueError("holder signed release does not bind the Runtime and components it serves")
                    trusted = observer.read(self.home / observer.CLI_DATA / "sources.json")["sources"][0]
                    if (trusted["publisher_dids"] != [manifest["signer_did"]]
                            or trusted["install_path"] != str(served.resolve())):
                        raise ValueError("holder trusted source is not its signed release")
                    config = (holder_data / "config.toml").read_text()
                    # Model the actual public-bootstrap gate; mocks cannot supply it for free.
                    if 'gateway_public_publisher_bootstrap = true\n' not in config:
                        raise ValueError("public publisher bootstrap is disabled")
                    if initial_holder_config is None:
                        initial_holder_config = config
                    elif config != initial_holder_config:
                        raise ValueError("holder transport configuration changed")
                    self.returncode = None
                    stderr = holder_stderr
                    if config_drift:
                        (holder_data / "config.toml").write_text(config + "# changed\n")
                elif args[:2] == ["node", "info"]:
                    key = self.home / observer.CLI_DATA / "identity/device.key"
                    key.parent.mkdir(parents=True, exist_ok=True)
                    key.write_bytes(b"observer fake identity bytes only")
                    stdout = json.dumps({"did": local_did if self.home.name == "holder" else "did:key:consumer"})
                elif argv[0].endswith("/kubo"):
                    Path(kwargs["env"]["IPFS_PATH"]).mkdir(parents=True)
                elif args == ["setup"]:
                    directory = self.home / observer.CLI_DATA
                    self_test.assertFalse((directory / "components.json").exists())
                    self_test.assertFalse((directory / "model-catalog.json").exists())
                    stderr = "ElastOS fixture — setup for darwin-arm64\n"
                    if setup_exit:
                        self.returncode = setup_exit
                    else:
                        publication = manifest["publications"][phase()]
                        for filename, key in (("components.json", "components"), ("model-catalog.json", "catalogue")):
                            (directory / filename).write_bytes((root / publication[key]).read_bytes())
                        if "setup" in manifest:
                            observer.cli_admit_setup(root, manifest)
                            for artifact in manifest["setup"]["artifacts"]:
                                source = holder_data / observer.CLI_PUBLISHER / "artifacts" / artifact
                                if artifact.endswith(".tar.gz"):
                                    with observer.tarfile.open(fileobj=io.BytesIO(source.read_bytes()), mode="r:gz") as archive:
                                        for member in archive.getmembers():
                                            if member.isdir():
                                                continue
                                            target = directory / "capsules" / member.name
                                            target.parent.mkdir(parents=True, exist_ok=True)
                                            target.write_bytes(archive.extractfile(member).read())
                                            target.chmod(member.mode & ~0o077)
                                else:
                                    target = directory / "bin" / artifact
                                    target.parent.mkdir(parents=True, exist_ok=True)
                                    target.write_bytes(source.read_bytes())
                                    target.chmod(0o755)
                            capsules = observer.cli_json(directory / "components.json")["capsules"]
                            caches = [("capsules/" + name, (capsules[name]["cid"], capsules[name]["sha256"]))
                                      for name in observer.CLI_WEB_CAPSULES]
                            if "localhost_metadata" in manifest["setup"]:
                                components = observer.cli_json(directory / "components.json")
                                selected = observer.cli_localhost_metadata_info(components["external"]["localhost-provider"], "darwin-arm64")
                                caches.append(("capsules/localhost-provider", (selected["cid"], selected["checksum"])))
                            for folder, values in caches:
                                for filename, value in zip(observer.CLI_HOME_CACHE, values):
                                    target = directory / folder / filename
                                    target.write_text(value.removeprefix("sha256:") + "\n")
                                    target.chmod(0o600)
                        if setup_fault:
                            action, relative = setup_fault
                            target = directory / relative
                            if action == "omit":
                                target.unlink()
                            elif action == "mode":
                                target.chmod(0o777)
                            elif action == "prefix":
                                target.write_text("sha256:" + target.read_text())
                            else:
                                target.write_bytes(b"wrong setup output")
                elif argv[0] == "/bin/bash" or args[0] == "update":
                    name = phase()
                    if name == observer.CLI_INSTALLER_CASE:
                        self.returncode = 1
                        stdout = "Binary verified\nComponents verified"
                        stderr = ("Error: This release needs the install command once; this Home cannot apply it itself. "
                                  "Your current version is unchanged. Run this once: curl -fsSL '"
                                  + observer.CLI_INSTALL_GATEWAY + "/install.sh' | bash\nThis Runtime does not know: "
                                  + observer.CLI_FUTURE_COMPONENT)
                    elif name in observer.CLI_REFUSALS:
                        self.returncode = 1
                        if name == "tampered-binary":
                            stdout, stderr = "Downloading ElastOS for", "SHA-256 mismatch"
                        elif name == "wrong-platform":
                            stdout, stderr = "Fetching release:", "No release available for platform:" if argv[0] == "/bin/bash" else "No binary CID for platform"
                        elif name == "wrong-version":
                            stdout, stderr = "Downloading ElastOS for\nDownloading the update file list", "Downloaded binary version mismatch" if argv[0] == "/bin/bash" else "Installed binary version mismatch"
                        else:
                            stdout = "Fetching release:" if name == "wrong-signer-release" else "Checking for updates"
                            stderr = "Envelope signer differs from the pinned maintainer DID" if argv[0] == "/bin/bash" else "Signer DID mismatch"
                            if argv[0] == "/bin/bash" and name == "wrong-signer-release":
                                stdout = "Verifying release signature"
                        if argv[0] == "/bin/bash":
                            stdout = stdout.replace("Downloading ElastOS for", "Downloading binary").replace("Downloading the update file list", "Downloading components")
                    elif argv[0] == "/bin/bash":
                        copy_publication(self.home, name, first=True, gateway=kwargs["env"]["ELASTOS_PUBLISHER_GATEWAY"])
                        lock = self.home / observer.CLI_DATA / "host-process.lock"
                        observer.write(lock, {"pid": self.pid + 100000, "role": "principal-root-upgrade", "addr": "offline"})
                        lock.chmod(0o600)
                    elif args[-1] == "--check":
                        stdout = "Discovery: Carrier"
                    elif apply_exit:
                        self.returncode = apply_exit
                        stdout, stderr = "Discovery: Carrier", apply_stderr
                    else:
                        current = observer.read(self.home / observer.CLI_DATA / "sources.json")["sources"][0]["installed_version"]
                        if current == manifest["new"]["version"]:
                            stdout = "Installed release is up to date."
                        else:
                            copy_publication(self.home, "new")
                            observer.write(self.home / observer.CLI_DATA / "host-process.lock",
                                           {"pid": self.pid + int(coordination_pid_drift), "role": "principal-root-upgrade", "addr": "offline"})
                            if user_data_drift:
                                (self.home / observer.CLI_DATA / "state/value").write_bytes(b"unexpected user data change")
                            stdout, stderr = "Discovery: Carrier", apply_stderr
                    if http_fallback and args[0] == "update":
                        import http.client
                        gateway = observer.read(self.home / observer.CLI_DATA / "sources.json")["sources"][0]["gateways"][0]
                        connection = http.client.HTTPConnection(gateway.removeprefix("http://"), timeout=5)
                        connection.request("GET", "/release.json")
                        connection.getresponse().read()
                        connection.close()
                elif args == ["--version"]:
                    value = (self.home / ".local/bin/elastos").read_bytes()
                    stdout = "elastos " + manifest["old" if value == b"old" else "new"]["version"] + "\n"
                kwargs["stdout"].write(stdout.encode())
                kwargs["stderr"].write(stderr.encode())
                kwargs["stdout"].flush()
                kwargs["stderr"].flush()
            def poll(self):
                return self.returncode
            def wait(self, timeout=None):
                return self.returncode
        def stop(pid, sig):
            proc = next(proc for proc in processes if proc.pid == pid)
            if proc.argv[1] == "gateway" and holder_shutdown_stderr:
                with proc.stderr.open("ab") as own:
                    own.write(holder_shutdown_stderr.encode())
            proc.returncode = 0
        def census():
            if cleanup_error:
                raise OSError("fixture process census unavailable")
            return [{"pid": proc.pid, "parent": 0, "group": proc.pid, "command": " ".join(proc.argv)} for proc in processes if proc.poll() is None]
        def bootstrap_response(*args, **kwargs):
            nonlocal bootstrap_calls
            bootstrap_calls += 1
            fields = restart_fields if bootstrap_calls > 1 and restart_fields is not None else bootstrap_fields
            # gateway_room.rs deliberately omits DID on its public publisher response.
            return io.BytesIO(json.dumps({"schema": "elastos.carrier.bootstrap/v1", "transport": "carrier",
                                         "role": "publisher", "ticket": public_ticket(), "node_id": HOLDER_NODE,
                                         "generated_at": 1, **(fields or {})}).encode())
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.object(observer, "cli_admit", return_value=manifest))
            stack.enter_context(patch.object(observer.subprocess, "Popen", Process))
            stack.enter_context(patch.object(observer, "cli_census", side_effect=census))
            stack.enter_context(patch.object(observer, "cli_process_identity", new=cleanup_test_identity))
            stack.enter_context(patch.object(observer.os, "killpg", side_effect=stop))
            stack.enter_context(patch.object(observer.os, "kill", side_effect=stop))
            stack.enter_context(patch.object(observer.time, "sleep"))
            stack.enter_context(patch.object(observer, "health", side_effect=lambda _: any(proc.poll() is None for proc in processes)))
            stack.enter_context(patch.object(observer, "lock_state", side_effect=lambda _: "held" if any(proc.poll() is None for proc in processes) else "released"))
            opener = stack.enter_context(patch.object(observer.urllib.request, "build_opener"))
            opener.return_value.open.side_effect = bootstrap_response
            stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
            code = observer.cli_run(self.config, self.root / "results", local_rehearsal)
        return code, calls, observer.read(self.root / "results/result.json")

    def test_local_runner_keeps_full_hop_twelve_refusals_and_owned_cleanup(self):
        reference = self.local_fixture()
        self.manifest["initial_home"] = {"files": []}
        self.freeze()
        with self.local_environment(), patch.object(observer, "cli_initial_home", return_value={"status": "passed"}) as initial_home:
            code, calls, result = self.fake_run(local_rehearsal=reference)
        initial_home.assert_called_once()
        self.assertEqual(code, 0, result)
        self.assertEqual(result["paths"]["m1-install"]["checks"]["initial-home"]["status"], "passed")
        self.assertEqual((result["proof_scope"], result["reference"], result["retrieval_reference"]), ("local-rehearsal", reference, ""))
        self.assertEqual(len([argv for argv, _ in calls if argv[1:] == ["update", "--check"]]), 3)
        for path in result["paths"].values():
            for refusal in observer.CLI_REFUSALS:
                self.assertEqual(path["checks"][refusal]["status"], "passed")
        for refusal in ("wrong-signer-head-check", "wrong-signer-release-check"):
            self.assertEqual(result["paths"]["m2-discovery"]["checks"][refusal]["status"], "passed")
        self.assertTrue(result["cleanup"]["passed"])
        self.assertEqual(result["transport"]["m2_http_fallback_requests"], 0)

    def test_local_runner_keeps_failed_apply_detail_private(self):
        reference = self.local_fixture()
        stderr = "private local fixture error detail\n"
        with self.local_environment():
            code, _, result = self.fake_run(apply_exit=1, apply_stderr=stderr, local_rehearsal=reference)
        self.assertEqual(code, 1)
        self.assertEqual(result["failure"], "plain Carrier apply failed; command exit 1")
        self.assertNotIn("private local", json.dumps(result))
        self.assertEqual((self.root / "results/m2-apply.stderr").read_text(), stderr)
        self.assertEqual((self.root / "results").stat().st_mode & 0o777, 0o700)
        self.assertTrue(result["cleanup"]["passed"])

    def test_local_runner_source_change_fails_receipt_after_owned_cleanup(self):
        reference = self.local_fixture()
        with self.local_environment(), patch.object(observer, "cli_local_rehearsal", side_effect=ValueError("local rehearsal requires a clean admitted source")):
            code, _, result = self.fake_run(local_rehearsal=reference)
        self.assertEqual(code, 1)
        self.assertEqual(result["status"], "failed")
        self.assertIn("local rehearsal requires a clean admitted source", result["cleanup"]["errors"])
        self.assertFalse(result["cleanup"]["passed"])
        self.assertEqual(result["cleanup"]["remaining_pids"], [])

    def test_runner_registers_copied_native_support_before_initial_home_and_cleans_orphans(self):
        for name in ("ipfs-provider", "kubo"):
            target = "bin/" + name
            self.manifest["consumer"]["files"][target] = self.manifest["holder"]["files"][observer.CLI_DATA + "/" + target]
            self.manifest["preserve"]["support"].append(target)
        self.manifest["initial_home"] = {"files": []}
        self.freeze()
        owned_roots = {}
        def initial_home(manager, manifest, home, evidence, publish_next, root, recover=None):
            self.assertTrue(callable(recover))
            for name in ("ipfs-provider", "kubo"):
                target = "bin/" + name
                path = str(home / observer.CLI_DATA / target)
                expected = manifest["files"][manifest["consumer"]["files"][target]]["sha256"]
                self.assertEqual(manager.roots[path], {expected})
                self.assertEqual(observer.digest(Path(path)), expected)
                owned_roots[path] = manager.roots[path]
            return {**evidence, "status": "passed"}
        with patch.object(observer, "cli_initial_home", side_effect=initial_home) as initial:
            code, _, result = self.fake_run()
        self.assertEqual(code, 0, result)
        initial.assert_called_once()
        manager = observer.CliProcesses(self.root)
        manager.roots.update(owned_roots)
        rows = []
        for index, path in enumerate(owned_roots):
            pid = 32000 + index * 2
            rows.extend(({"pid": pid, "parent": 1, "group": pid, "command": path, "start": f"fixture:{pid}"},
                         {"pid": pid + 1, "parent": pid, "group": pid, "command": "/usr/bin/owned-child",
                          "start": f"fixture:{pid + 1}"}))
        expected_pids = {row["pid"] for row in rows}
        def identity(pid):
            # The fake census owns birth identities, including removal on exit.
            return next((dict(row) for row in rows if row["pid"] == pid), None)
        def stop(pid, sig):
            rows[:] = [row for row in rows if row["pid"] != pid]
        with patch.object(observer, "cli_census", side_effect=lambda: list(rows)), \
             patch.object(observer, "cli_process_identity", side_effect=identity), \
             patch.object(observer.os, "killpg"), \
             patch.object(observer.os, "kill", side_effect=stop) as pids, patch.object(observer.time, "sleep"):
            cleanup = manager.cleanup()
        self.assertEqual({call.args[0] for call in pids.call_args_list}, expected_pids)
        self.assertEqual(cleanup["remaining_pids"], [])
        self.assertFalse(cleanup["errors"])

    def test_actual_runner_orders_fresh_install_plain_check_apply_repeat_and_all_refusals(self):
        cleanup, running = observer.CliProcesses.cleanup, []
        def observed(manager, **options):
            running.extend(proc.pid for proc in manager.processes if proc.poll() is None)
            return cleanup(manager, **options)
        with patch.object(observer.CliProcesses, "cleanup", observed):
            code, calls, result = self.fake_run()
        self.assertEqual(code, 0, result)
        self.assertEqual(running, [], "a publisher that ran to the end was not stopped in order")
        self.assertEqual(result["proof_kind"], "harness-self-test")
        self.assertEqual(result["signer_did"], self.manifest["signer_did"])
        self.assertEqual(result["channel"], self.manifest["channel"])
        self.assertTrue(result["cleanup"]["passed"])
        self.assertTrue(all(entry["clean"] for entry in result["holder_output"]))
        self.assertEqual(result["transport"]["m2_http_fallback_requests"], 0)
        coordination = result["coordination"]
        self.assertNotEqual(coordination["m1-install"]["pid"], result["paths"]["m1-install"]["checks"]["positive"]["pid"])
        self.assertNotEqual(coordination["m1-install"]["pid"], coordination["m2-apply"]["pid"])
        self.assertEqual(coordination["m2-apply"]["pid"], result["paths"]["m2-discovery"]["checks"]["apply"]["pid"])
        self.assertEqual(coordination["m2-repeat"], coordination["m2-apply"])
        self.assertEqual(coordination["m2-repeat-noop"], coordination["m2-repeat"])
        holder_config = self.root / "results/homes/holder" / observer.CLI_DATA / "config.toml"
        self.assertRegex(holder_config.read_text(), r'^carrier_bind_addr = "127\.0\.0\.1:[1-9][0-9]*"\ngateway_public_publisher_bootstrap = true\nsame_computer_pipe = false\n$')
        self.assertEqual(holder_config.stat().st_mode & 0o777, 0o600)
        holder_identity = next(index for index, (argv, _) in enumerate(calls) if argv[1:] == ["node", "info", "--json"])
        first_gateway = next(index for index, (argv, _) in enumerate(calls) if argv[1] == "gateway")
        self.assertLess(holder_identity, first_gateway)
        updates = [argv[1:] for argv, _ in calls if argv[1] == "update"]
        self.assertEqual(updates, [["update", "--check"], ["update"], ["update"], ["update"], ["update", "--check"], ["update"], ["update", "--check"], ["update"], *([["update"]] * 4)])
        self.assertTrue(all("XDG_DATA_HOME" not in env for _, env in calls))
        self.assertTrue(all("--gateway" not in argv and "source" not in argv for argv, _ in calls))
        for selector in ("m1-install", "m2-discovery"):
            self.assertTrue(set(observer.CLI_REFUSALS) <= set(result["paths"][selector]["checks"]))
        self.assertNotIn(observer.CLI_INSTALLER_CASE, result["paths"]["m1-install"]["checks"])
        installer = result["paths"]["m2-discovery"]["checks"][observer.CLI_INSTALLER_CASE]
        self.assertEqual((installer["status"], installer["boundary"]), ("passed", "installer"))
        self.assertEqual(observer.source_for_home(self.root / "results/homes/m2-unknown-kind")["gateways"][-1], observer.CLI_INSTALL_GATEWAY)

    def test_runner_rejects_changed_user_data_despite_valid_coordination(self):
        code, _, result = self.fake_run(user_data_drift=True)
        self.assertEqual(code, 1)
        self.assertIn("config/data/support preservation differs", result["failure"])
        apply = result["paths"]["m2-discovery"]["checks"]["apply"]
        self.assertEqual((apply["status"], apply["exit"]), ("failed", 0))
        self.assertEqual(apply["stderr_sha256"], hashlib.sha256(b"").hexdigest())
        self.assertTrue(result["cleanup"]["passed"])

    def test_runner_rejects_substituted_legacy_metadata_before_update(self):
        code, calls, result = self.fake_run(metadata_drift="legacy")
        self.assertEqual(code, 1)
        self.assertIn("legacy installed metadata hash differs", result["failure"])
        self.assertFalse(any(argv[1] == "update" for argv, _ in calls))
        self.assertTrue(result["cleanup"]["passed"])

    def test_runner_rejects_substituted_consumed_metadata_after_apply(self):
        code, _, result = self.fake_run(metadata_drift="consumed")
        self.assertEqual(code, 1)
        self.assertIn("installed consumed metadata hash differs", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_runner_rejects_consumed_head_cid_mismatch(self):
        code, _, result = self.fake_run(metadata_drift="head CID")
        self.assertEqual(code, 1)
        self.assertIn("installed consumed head CID differs", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_runner_rejects_publisher_changes_after_apply(self):
        code, _, result = self.fake_run(metadata_drift="publisher")
        self.assertEqual(code, 1)
        self.assertIn("config/data/support preservation differs", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_runner_rejects_coordination_pid_unbound_to_apply_command(self):
        code, _, result = self.fake_run(coordination_pid_drift=True)
        self.assertEqual(code, 1)
        self.assertIn("coordination PID differs", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_holder_identity_mismatch_stops_before_install_and_cleans_up(self):
        code, calls, result = self.fake_run(bootstrap_fields={"node_id": "f" * 64})
        self.assertEqual(code, 1)
        self.assertFalse(any(argv[0] == "/bin/bash" for argv, _ in calls))
        self.assertIn("transport identity", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_malformed_local_did_stops_before_gateway_and_cleans_up(self):
        code, calls, result = self.fake_run(local_did="did:key:holder")
        self.assertEqual(code, 1)
        self.assertFalse(any(argv[0] == "/bin/bash" or argv[1] == "gateway" for argv, _ in calls))
        self.assertIn("canonical Ed25519", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_release_signer_cannot_be_the_owned_holder_identity(self):
        self.manifest["signer_did"] = HOLDER_DID
        self.freeze()
        code, calls, result = self.fake_run()
        self.assertEqual(code, 1)
        self.assertFalse(any(argv[0] == "/bin/bash" or argv[1] == "gateway" for argv, _ in calls))
        self.assertIn("holder and signer identities coincide", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_holder_node_drift_stops_after_install_before_update_and_cleans_up(self):
        code, calls, result = self.fake_run(restart_fields={"node_id": "f" * 64, "ticket": public_ticket("f" * 64)})
        self.assertEqual(code, 1)
        self.assertTrue(any(argv[0] == "/bin/bash" for argv, _ in calls))
        self.assertFalse(any(argv[1] == "update" for argv, _ in calls))
        self.assertIn("transport identity", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_malformed_holder_ticket_after_restart_stops_before_update_and_cleans_up(self):
        code, calls, result = self.fake_run(restart_fields={"ticket": ""})
        self.assertEqual(code, 1)
        self.assertFalse(any(argv[1] == "update" for argv, _ in calls))
        self.assertIn("ticket encoding", result["failure"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_holder_config_drift_cannot_pass_cleanup(self):
        code, _, result = self.fake_run(config_drift=True)
        self.assertEqual(code, 1)
        self.assertFalse(result["cleanup"]["passed"])
        self.assertIn("holder transport configuration changed", result["cleanup"]["errors"])

    def test_fixture_cannot_override_observer_owned_holder_transport(self):
        relative = self.add("holder-config.toml", b'carrier_bind_addr = "0.0.0.0:4433"\n')
        self.manifest["holder"]["files"][observer.CLI_DATA + "/config.toml"] = relative
        self.freeze()
        code, calls, result = self.fake_run()
        self.assertEqual(code, 1)
        self.assertIn("transport configuration", result["failure"])
        self.assertFalse(any(argv[0] == "/bin/bash" or argv[1] == "gateway" for argv, _ in calls))
        self.assertTrue(result["cleanup"]["passed"])

    def test_zero_exit_with_endpoint_drop_and_cleanup_failure_cannot_pass(self):
        self.positive()
        code, _, result = self.fake_run(apply_stderr="ERROR ungraceful endpoint drop")
        self.assertEqual(code, 1)
        self.assertIn("Carrier apply failed", result["failure"])
        apply = result["paths"]["m2-discovery"]["checks"]["apply"]
        self.assertEqual((apply["status"], apply["exit"]), ("failed", 0))
        self.assertEqual(apply["stderr_sha256"], hashlib.sha256(b"ERROR ungraceful endpoint drop").hexdigest())

    def test_failed_apply_retains_exact_reply_and_bounded_ci_diagnostic(self):
        stderr = "discarded prefix\n" + "x" * 5000 + "\n\x1b[31mError: fixture apply refusal\x1b[0m\n"
        code, calls, result = self.fake_run(apply_exit=1, apply_stderr=stderr)
        self.assertEqual(code, 1)
        checks = result["paths"]["m2-discovery"]["checks"]
        self.assertEqual(set(checks), {"check", "apply"})
        self.assertEqual(checks["check"]["status"], "passed")
        apply = checks["apply"]
        self.assertEqual((apply["status"], apply["exit"]), ("failed", 1))
        owned = next(row for row in result["cleanup"]["owned_processes"] if row["pid"] == apply["pid"])
        self.assertEqual(owned["exit"], 1)
        self.assertGreaterEqual(apply["elapsed_ms"], 0)
        self.assertEqual(apply["stdout_sha256"], hashlib.sha256(b"Discovery: Carrier").hexdigest())
        self.assertEqual(apply["stderr_sha256"], hashlib.sha256(stderr.encode()).hexdigest())
        self.assertTrue(result["failure"].startswith("plain Carrier apply failed; command exit 1; CI m2-apply stderr: "))
        self.assertTrue(result["failure"].endswith("Error: fixture apply refusal"))
        self.assertNotIn("discarded prefix", result["failure"])
        self.assertNotIn("\x1b", result["failure"])
        self.assertLessEqual(len(result["failure"].split("; CI m2-apply stderr: ", 1)[1]), 1024)
        self.assertEqual([argv[1:] for argv, _ in calls if argv[1] == "update"], [["update", "--check"], ["update"]])
        self.assertEqual(observer.digest(self.root / "results/homes/cli/.local/bin/elastos"),
                         self.manifest["files"][self.manifest["publications"]["old"]["binary"]]["sha256"])
        self.assertTrue(result["cleanup"]["passed"])
        self.assertEqual(result["transport"]["m2_http_fallback_requests"], 0)

    def test_repeat_custody_uses_release_archives_and_exact_ledger(self):
        home = self.root / "consumer"
        directory = home / observer.CLI_DATA
        external, records, expected, ledger = {}, [], {}, {}
        for name, metadata in (("home", False), ("localhost-provider", True)):
            folder = directory / "capsules" / name
            folder.mkdir(parents=True)
            sha = hashlib.sha256(name.encode()).hexdigest()
            bundle_cid = "bundle-" + name
            info = {"install_path": "capsules/" + name, "checksum": "sha256:" + sha,
                    "cid": "archive-" + name, "bundle_cid": bundle_cid, "release_path": name + ".tar.gz"}
            descriptor = {"platforms": {"darwin-arm64": info}}
            external[name] = {"install_path": "bin/" + name, "capsule_metadata": descriptor} if metadata else descriptor
            records.append({"payload": {"name": name, "sha256": sha, "cid": info["cid"],
                                        "bundle_cid": bundle_cid, "release_path": info["release_path"]}})
            expected["capsules/.archives/" + sha] = sha
            expected["capsules/." + name + ".elastos-install-cid"] = hashlib.sha256((bundle_cid + "\n").encode()).hexdigest()
            ledger[str(folder.resolve())] = bundle_cid
        # Native support is outside archive and install-CID custody.
        external["native"] = {"install_path": "bin/native", "platforms": {"*": {"cid": "native"}}}
        pub = self.manifest["publications"]["new"]
        pub["components"] = self.add("repeat-components", {"external": external})
        pub["release"] = self.add("repeat-release", {"payload": {"capsule_records_v2": records}})
        expected["capsules/.install-cids.lock"] = hashlib.sha256(b"").hexdigest()
        expected["capsules/install-cids.json"] = hashlib.sha256(json.dumps(ledger, indent=2, sort_keys=True).encode()).hexdigest()
        self.assertEqual(observer.cli_repeat_custody(self.root, self.manifest, home), expected)
        before = {"user-data": "unchanged", "capsules/home/capsule.json": "same"}
        after = before | expected
        self.assertEqual(observer.cli_verify_repeat_custody(before, after, expected), sorted(expected))
        self.assertEqual(observer.cli_verify_repeat_custody(after, after, expected), [])
        # Exact snapshots admit neither missing custody nor unrelated changes.
        for path in expected:
            with self.subTest(missing=path):
                missing = dict(after)
                del missing[path]
                with self.assertRaisesRegex(ValueError, "beyond the release custody"):
                    observer.cli_verify_repeat_custody(before, missing, expected)
        for path in ("user-data", "capsules/home/capsule.json", "capsules/.archives/unexpected", "capsules/install-cids.json"):
            with self.subTest(changed=path), self.assertRaisesRegex(ValueError, "beyond the release custody"):
                observer.cli_verify_repeat_custody(before, after | {path: "changed"}, expected)
        with self.assertRaisesRegex(ValueError, "custody differs before"):
            observer.cli_verify_repeat_custody(before | {"capsules/install-cids.json": "wrong"}, after, expected)
        records[0]["payload"]["sha256"] = "0" * 64
        pub["release"] = self.add("bad-repeat-release", {"payload": {"capsule_records_v2": records}})
        with self.assertRaisesRegex(ValueError, "record differs"):
            observer.cli_repeat_custody(self.root, self.manifest, home)

    def test_second_repeat_refuses_support_fetch_even_with_unchanged_files(self):
        observer.cli_repeat_did_not_fetch("Discovery: Carrier\nFetching release: cid\nInstalled release is up to date.")
        for text in ("Resolving home from elastos://cid...", "Trying elastos://cid via trusted source over Carrier...",
                     "Downloading home", "Repaired installed support from this release: home"):
            with self.subTest(text=text), self.assertRaisesRegex(ValueError, "second repeat fetched"):
                observer.cli_repeat_did_not_fetch(text)

    def test_a_press_that_ran_out_of_time_is_not_reported_as_lost_data(self):
        told = self.root / "home-system.stderr"
        for text, at in (("FAIL the person at a desk (done): locator.click: Timeout 60000ms exceeded.", "the person at a desk (done)"),
                         ("Error: locator.click: Timeout 60000ms exceeded.", "Timeout 60000ms exceeded")):
            told.write_text(text)
            said = observer.cli_not_compared(told, "data-cutover")
            self.assertTrue(said.startswith("nobody compared what Home kept (data-cutover)") and said.endswith(at), said)
            self.assertEqual(observer.cli_not_compared(told, "looked-cutover"), "")
        # What was compared and differs keeps the plain words, and so does a browser that said nothing.
        told.write_text("Error: Chat changed the person's messages at cutover")
        self.assertEqual(observer.cli_not_compared(told, "data-cutover"), "")
        self.assertEqual(observer.cli_not_compared(self.root / "none.stderr", "data-cutover"), "")

    def test_repeat_failure_diagnostics_keep_stdout_and_stderr(self):
        output = self.root / "repeat-output"
        output.mkdir()
        (output / "m2-repeat.stdout").write_text("Installed release is up to date.\n")
        (output / "m2-repeat.stderr").write_text("repeat repair detail\n")
        (output / "m2-repeat-noop.stderr").write_text("second repeat detail\n")
        diagnostics = observer.cli_failure_diagnostics(SimpleNamespace(output=output), self.manifest, [], "repeat")
        self.assertEqual(diagnostics["errors"], [])
        self.assertEqual(set(diagnostics["files"]), {
            "diagnostics/repeat/output/m2-repeat.stdout", "diagnostics/repeat/output/m2-repeat.stderr",
            "diagnostics/repeat/output/m2-repeat-noop.stderr"})
        self.assertEqual((output / "diagnostics/repeat/output/m2-repeat.stdout").read_text(),
                         "Installed release is up to date.\n")
        self.assertEqual((output / "diagnostics/repeat/output/m2-repeat.stderr").read_text(), "repeat repair detail\n")

    def test_failure_keeps_redacted_controller_state_log_tails_and_support_listing(self):
        planted = "planted-attach-secret-0123456789"
        stderr = ("".join("apply line " + str(index) + "\n" for index in range(500))
                  + "attach accepted " + planted + "\n" + "Authorization: Bearer leaked-bearer\n")
        code, _, result = self.fake_run(apply_exit=1, apply_stderr=stderr)
        self.assertEqual(code, 1)
        # The failure text in result.json passes the same redactor.
        self.assertTrue(result["failure"].endswith("Authorization: Bearer [redacted]"))
        output = self.root / "results"
        data = output / "homes/cli" / observer.CLI_DATA
        (data / "update-controller").mkdir(parents=True, exist_ok=True)
        status = data / "update-controller/status.json"
        observer.write(status, {"phase": "restored", "attach_secret": "a" * 64, "home_token": "leaked-token",
                                "detail": {"passkey_credential": "leaked-passkey"}})
        status.chmod(0o600)
        (data / "update-controller/runtime.log").write_text(
            "".join("runtime line " + str(index) + "\n" for index in range(450))
            + 'WARN provider refused {"attach_secret":"leaked-secret"} url=/home?token=leaked-query\n'
            + "child attached with " + planted + "\n")
        # The Home holds this secret in a record; a line carrying it is dropped even unnamed.
        observer.write(data / "gateway-runtime-coords.json", {"attach_secret": planted, "pid": 1})
        (data / "bin").mkdir(exist_ok=True)
        manager = SimpleNamespace(output=output)
        diagnostics = observer.cli_failure_diagnostics(manager, self.manifest, [output / "homes/cli", output / "homes/absent"], "probe")
        self.assertEqual(diagnostics["errors"], [])
        written = {name: (output / name).read_text() for name in diagnostics["files"]}
        prefix = "diagnostics/probe/"
        self.assertEqual(observer.cli_json(output / (prefix + "cli/update-controller-status.json")), {"phase": "restored"})
        runtime = written[prefix + "cli/logs/update-controller__runtime.log"].splitlines()
        self.assertEqual((len(runtime), runtime[0]), (399, "runtime line 52"))
        self.assertIn("WARN provider refused", runtime[-1])
        apply = written[prefix + "output/m2-apply.stderr"].splitlines()
        self.assertEqual((len(apply), apply[-1]), (399, "Authorization: Bearer [redacted]"))
        detail = observer.cli_ci_stderr_detail(manager, self.manifest, "m2-apply", "m2-apply")
        self.assertTrue(detail.endswith("Authorization: Bearer [redacted]") and "apply line 499" in detail)
        self.assertNotIn(planted, detail)
        listing = written[prefix + "cli/ls-bin-installation.txt"]
        self.assertIn("$ ls -la bin\n", listing)
        self.assertIn("$ ls -la installation\n", listing)
        self.assertFalse(any("leaked" in text or "a" * 64 in text or planted in text for text in written.values()))
        # The run's own failure path collected the same kinds of files before cleanup.
        self.assertIn("diagnostics/after-failure/output/m2-apply.stderr", result["diagnostics"]["files"])
        self.assertIn("diagnostics/after-failure/cli/ls-bin-installation.txt", result["diagnostics"]["files"])
        # Production fixtures keep operator logs private.
        self.assertEqual(observer.cli_failure_diagnostics(manager, {**self.manifest, "proof_scope": "production-positive"},
                                                         [output / "homes/cli"], "private"), {})

    def test_failed_operator_apply_keeps_diagnostic_private_and_reply_available(self):
        self.positive()
        stderr = "private operator apply diagnostic\n"
        code, _, result = self.fake_run(apply_exit=1, apply_stderr=stderr)
        self.assertEqual(code, 1)
        self.assertEqual(result["failure"], "plain Carrier apply failed; command exit 1")
        self.assertNotIn("private operator", json.dumps(result))
        apply = result["paths"]["m2-discovery"]["checks"]["apply"]
        self.assertEqual((apply["status"], apply["exit"]), ("failed", 1))
        self.assertEqual(apply["stderr_sha256"], hashlib.sha256(stderr.encode()).hexdigest())
        self.assertTrue(result["cleanup"]["passed"])

    def test_apply_reply_survives_coordination_inspection_refusal(self):
        inspect = observer.cli_coordination
        def coordination(home_path, required=True):
            if home_path.name == "cli" and (self.root / "results/m2-apply.stderr").exists():
                raise ValueError("injected apply coordination refusal")
            return inspect(home_path, required)
        with patch.object(observer, "cli_coordination", side_effect=coordination):
            code, _, result = self.fake_run()
        self.assertEqual(code, 1)
        self.assertEqual(result["failure"], "injected apply coordination refusal")
        checks = result["paths"]["m2-discovery"]["checks"]
        self.assertEqual(checks["check"]["status"], "passed")
        self.assertEqual((checks["apply"]["status"], checks["apply"]["exit"]), ("failed", 0))
        self.assertEqual(checks["apply"]["stdout_sha256"], hashlib.sha256(b"Discovery: Carrier").hexdigest())
        self.assertNotIn("m2-apply", result["coordination"])
        self.assertTrue(result["cleanup"]["passed"])

    def test_cleanup_census_failure_keeps_result_failed(self):
        code, _, result = self.fake_run(cleanup_error=True)
        self.assertEqual(code, 1)
        self.assertFalse(result["cleanup"]["passed"])

    def test_holder_endpoint_error_after_success_cannot_pass(self):
        code, _, result = self.fake_run(holder_stderr="ERROR ungraceful endpoint drop")
        self.assertEqual(code, 1)
        self.assertTrue(all(path["status"] == "passed" for path in result["paths"].values()))
        self.assertFalse(result["cleanup"]["passed"])
        self.assertTrue(result["transport"]["installer_bootstrap_closed"])
        self.assertIn("holder output", result["cleanup"]["errors"][0])

    def test_holder_shutdown_error_cannot_pass(self):
        code, _, result = self.fake_run(holder_shutdown_stderr="ERROR ungraceful endpoint drop")
        self.assertEqual(code, 1)
        self.assertFalse(result["cleanup"]["passed"])

    def test_correct_reply_via_http_fallback_cannot_pass(self):
        code, _, result = self.fake_run(http_fallback=True)
        self.assertEqual(code, 1)
        self.assertGreater(result["transport"]["m2_http_fallback_requests"], 0)
        self.assertIn("HTTP fallback", result["cleanup"]["errors"][0])

    def test_bootstrap_serves_only_admitted_m1_bytes_then_refuses_m2(self):
        import http.client
        server = observer.CliBootstrap(self.root, self.manifest)
        try:
            server.publication = self.manifest["publications"]["old"]
            server.enabled = True
            connection = http.client.HTTPConnection(server.url.removeprefix("http://"), timeout=5)
            connection.request("GET", "/release.json")
            response = connection.getresponse()
            self.assertEqual(response.status, 200)
            self.assertEqual(response.read(), (self.root / server.publication["release"]).read_bytes())
            connection.close()
            server.enabled = False
            connection = http.client.HTTPConnection(server.url.removeprefix("http://"), timeout=5)
            connection.request("GET", "/release.json")
            response = connection.getresponse()
            self.assertEqual(response.status, 503)
            response.read()
            connection.close()
            self.assertEqual(server.fallback_requests, 1)
        finally:
            server.close()

    def place_holder(self, holder, phase, provider=None):
        publication = self.manifest["publications"][phase]
        binary = holder / ".local/bin/elastos"
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_bytes((self.root / publication["binary"]).read_bytes())
        data = holder / observer.CLI_DATA
        (data / "bin").mkdir(parents=True, exist_ok=True)
        (data / "components.json").write_bytes((self.root / publication["components"]).read_bytes())
        if provider is not None:
            (data / "bin/ipfs-provider").write_bytes(provider)

    def test_holder_installs_the_signed_release_of_the_runtime_it_serves(self):
        holder = self.root / "signed-old"
        self.place_holder(holder, "old")
        observer.cli_install_holder_signed_release(holder, self.root, self.manifest)
        data = holder / observer.CLI_DATA
        publication = self.manifest["publications"]["old"]
        self.assertEqual((data / "installation/release.json").read_bytes(), (self.root / publication["release"]).read_bytes())
        self.assertEqual((data / "installation/release-head.json").read_bytes(), (self.root / publication["head"]).read_bytes())
        source = observer.read(data / "sources.json")["sources"][0]
        self.assertEqual(source["publisher_dids"], [self.manifest["signer_did"]])
        self.assertEqual(source["installed_version"], self.manifest["old"]["version"])
        self.assertNotEqual(source["installed_version"], observer.cli_phase_version(self.manifest, "wrong-version"))
        self.assertEqual(source["install_path"], str((holder / ".local/bin/elastos").resolve()))
        self.assertEqual(source["head_cid"], self.manifest["files"][publication["head"]]["cid"])
        self.assertEqual((data / "installation").stat().st_mode & 0o777, 0o700)
        self.assertEqual((data / "installation/release.json").stat().st_mode & 0o777, 0o600)
        self.assertEqual((data / "sources.json").stat().st_mode & 0o777, 0o600)

    def test_production_holder_prefers_the_new_signed_release(self):
        holder = self.root / "signed-new"
        self.place_holder(holder, "new")
        observer.cli_install_holder_signed_release(holder, self.root, self.manifest)
        source = observer.read(holder / observer.CLI_DATA / "sources.json")["sources"][0]
        self.assertEqual(source["installed_version"], self.manifest["new"]["version"])
        self.assertEqual((holder / observer.CLI_DATA / "installation/release.json").read_bytes(),
                         (self.root / self.manifest["publications"]["new"]["release"]).read_bytes())

    def test_holder_without_a_matching_signed_release_is_refused(self):
        holder = self.root / "signed-bad"
        self.place_holder(holder, "old")
        (holder / ".local/bin/elastos").write_bytes(b"not a signed runtime")
        with self.assertRaisesRegex(ValueError, "no signed release"):
            observer.cli_install_holder_signed_release(holder, self.root, self.manifest)
        self.assertFalse((holder / observer.CLI_DATA / "installation").exists())
        self.assertFalse((holder / observer.CLI_DATA / "sources.json").exists())

    def test_ipfs_provider_bytes_must_match_the_signed_components(self):
        provider = b"signed ipfs provider"
        platform = observer.cli_component_platform(self.manifest["platform"])
        document = observer.cli_json(self.root / self.manifest["publications"]["new"]["components"])
        document["external"]["ipfs-provider"] = {"install_path": "bin/ipfs-provider", "platforms": {platform: {
            "checksum": "sha256:" + hashlib.sha256(provider).hexdigest(), "install_path": "bin/ipfs-provider"}}}
        components = self.add("served-components.json", document)
        binary = self.manifest["publications"]["new"]["binary"]

        def binding(relative):
            item = self.manifest["files"][relative]
            return {"cid": item["cid"], "sha256": item["sha256"], "size": item["bytes"]}

        payload = {"schema": "elastos.release/v1", "channel": self.manifest["channel"], "version": "9.9.9",
                   "platforms": {self.manifest["platform"]: {"binary": binding(binary), "components": binding(components)}}}
        signer = self.manifest["signer_did"]
        release = self.add("served/release.json", {"payload": payload, "signature": "00" * 64, "signer_did": signer})
        head = self.add("served/head.json", {"payload": {
            "schema": "elastos.release.head/v1", "channel": self.manifest["channel"], "version": "9.9.9",
            "latest_release_cid": self.manifest["files"][release]["cid"],
            "release_sha256": self.manifest["files"][release]["sha256"]}, "signature": "00" * 64, "signer_did": signer})
        self.manifest["publications"]["served"] = {
            "head": head, "release": release, "receipt": release, "binary": binary, "components": components,
            "catalogue": self.manifest["publications"]["new"]["catalogue"]}
        holder = self.root / "signed-ipfs"
        self.place_holder(holder, "served", provider=b"different bytes")
        with self.assertRaisesRegex(ValueError, "differ from the signed components digest"):
            observer.cli_install_holder_signed_release(holder, self.root, self.manifest)
        self.assertFalse((holder / observer.CLI_DATA / "installation").exists())
        (holder / observer.CLI_DATA / "bin/ipfs-provider").write_bytes(provider)
        observer.cli_install_holder_signed_release(holder, self.root, self.manifest)
        installed = observer.cli_json(holder / observer.CLI_DATA / "installation/release.json")
        self.assertEqual(installed["payload"]["version"], "9.9.9")
        self.assertEqual(installed["payload"]["platforms"][self.manifest["platform"]]["components"]["sha256"],
                         hashlib.sha256((holder / observer.CLI_DATA / "components.json").read_bytes()).hexdigest())

    def test_cli_run_installs_that_release_before_the_holder_gateway(self):
        self.setup_fixture()
        code, calls, result = self.fake_run(setup_exit=1)
        self.assertEqual(code, 1)
        self.assertIn("installed setup failed", result["failure"])
        self.assertTrue(any(len(argv) > 1 and argv[1] == "gateway" for argv, _ in calls))
        data = self.root / "results/homes/holder" / observer.CLI_DATA
        self.assertEqual((data / "installation/release.json").read_bytes(),
                         (self.root / self.manifest["publications"]["old"]["release"]).read_bytes())
        source = observer.read(data / "sources.json")["sources"][0]
        self.assertEqual(source["publisher_dids"], [self.manifest["signer_did"]])
        provider = data / "bin/ipfs-provider"
        components = observer.cli_json(data / "components.json")
        checksum = components["external"]["ipfs-provider"]["platforms"][observer.cli_component_platform(self.manifest["platform"])]["checksum"]
        self.assertEqual(checksum, "sha256:" + hashlib.sha256(provider.read_bytes()).hexdigest())

    def test_runner_reports_failed_need_before_nonzero_exit(self):
        stdout, stderr = io.StringIO(), io.StringIO()
        message = "holder has no signed release for the Runtime and components it serves"
        def refuse_copy(*args):
            observer.need(False, message)
        with patch.object(observer, "cli_admit", return_value=self.manifest), \
             patch.object(observer, "cli_copy", side_effect=refuse_copy), \
             patch.object(observer, "cli_failure_diagnostics", return_value={}), \
             patch.object(observer.CliProcesses, "cleanup", return_value={"errors": []}), \
             contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = observer.cli_run(self.config, self.root / "results")
        self.assertEqual(code, 1)
        self.assertEqual(stderr.getvalue(), "update hop failed: " + message + "\n")
        self.assertEqual(stdout.getvalue(), str(self.root / "results/result.json") + "\n")
        self.assertEqual(observer.read(self.root / "results/result.json")["failure"], message)


class PreviousReleaseInstallTests(unittest.TestCase):
    """install-previous-release against scripted Runtimes: the published install.sh installs the
    current Runtime, and only `update --rollback-to` the pinned head lays the pinned release down."""

    PLATFORM = "linux-amd64"

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name).resolve()
        for target in (patch.object(observer.sys, "platform", "linux"), patch.object(observer.platform, "machine", return_value="x86_64")):
            target.start()
            self.addCleanup(target.stop)

    def published(self, case, home_components=None, with_did=False):
        """The pinned release as Runtime installs it, its signed release and components, and the pin."""
        root = self.root / case
        installed, stage, optional = root / "installed", root / "stage", root / "optional"
        home_components = ([name for name in observer.CLI_SETUP_COMPONENTS if name not in observer.CLI_HOME_MEDIA
                            and (with_did or name not in observer.CLI_DID_SETUP)]
                           if home_components is None else list(home_components))
        builder = re.search(r"(?ms)^create_capsule_tar\(\) \{\n.*?^\}\n", Path(__file__).with_name("publish-release.sh").read_text())[0]

        def put(path, raw, mode):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(raw)
            path.chmod(mode)

        def entry(raw, release_path, **extra):
            return {"cid": observer.cli_v0_cid(raw), "checksum": "sha256:" + hashlib.sha256(raw).hexdigest(), "size": len(raw),
                    "release_path": release_path, **extra}
        external, archives, natives = {}, {}, {}
        for name in (*observer.CLI_WEB_CAPSULES, "localhost-provider"):
            web = name != "localhost-provider"
            capsule = ({"name": name, "entrypoint": "browser/index.html", "execution": "web-projection"} if web
                       else {"name": name, "role": "provider", "entrypoint": "rootfs.ext4", "icon": "icons"})
            files = ({"browser/index.html": b"<html>" + name.encode() + b"</html>", "browser/app.js": b"export {};"} if web
                     else {"icons/icon-" + str(size) + ".png": b"icon " + str(size).encode() for size in (32, 64, 128, 256)})
            for relative, raw in {"capsule.json": json.dumps({"schema": "elastos.capsule/v1", **capsule}).encode(), **files}.items():
                put(stage / name / relative, raw, 0o644)
                # Runtime extracts under an owner-only umask.
                put(installed / "capsules" / name / relative, raw, 0o600)
            archive = root / "published" / (name + ".tar.gz")
            archive.parent.mkdir(exist_ok=True)
            subprocess.run(["bash", "-c", builder + 'create_capsule_tar "$@"', "bash", str(archive), str(stage), name], check=True)
            archives[name] = archive.read_bytes()
            if name == "wallet-walletconnect":
                # Release 2.0.2 packed one file of this app for its owner alone. An installed Home does not show that.
                archives[name] = observer.cli_capsule_archive(stage / name, name, name + "/browser/app.js")[0]
                self.assertNotEqual(archives[name], archive.read_bytes())
            release_path = name + ".tar.gz" if web else observer.CLI_LOCALHOST_METADATA
            signed = entry(archives[name], release_path, extract_path=name, install_path="capsules/" + name)
            for receipt, value in zip(observer.CLI_HOME_CACHE, (signed["cid"], signed["checksum"].removeprefix("sha256:"))):
                put(installed / "capsules" / name / receipt, value.encode() + b"\n", 0o600)
            if web:
                external[name] = {"install_path": "capsules/" + name, "platforms": {"*": signed}}
            else:
                metadata = {"install_path": "capsules/" + name, "platforms": {"*": signed}}
        for name in ("ipfs-provider", "localhost-provider", *observer.CLI_DATA_PROVIDERS, *observer.CLI_PROTECTED_PROVIDERS, "custody-provider"):
            natives[name] = b"native " + name.encode()
            put((installed if name in home_components else optional) / "bin" / name, natives[name], 0o755)
            external[name] = {"install_path": "bin/" + name, "platforms": {self.PLATFORM: entry(
                natives[name], name + "-" + self.PLATFORM, install_path="bin/" + name)}}
        if with_did:
            name = "did-provider"
            natives[name] = b"native did-provider"
            put(installed / "bin" / name, natives[name], 0o755)
            did = observer.cli_json(Path(__file__).resolve().parents[1] / "capsules/did-provider/capsule.json")
            external[name] = {"install_path": "bin/" + name, "platforms": {self.PLATFORM: entry(
                natives[name], name + "-" + self.PLATFORM, install_path="bin/" + name)},
                "provider_runtime": {"provides": did["provides"]}}
        external["localhost-provider"]["capsule_metadata"] = metadata
        # Kubo's upstream archive is not rebuilt; setup's receipts bind what it extracted.
        natives["kubo"] = b"kubo executable"
        put(installed / "bin/kubo", natives["kubo"], 0o755)
        kubo = entry(b"upstream kubo archive", "kubo-" + self.PLATFORM + ".tar.gz")
        for receipt, value in ((".elastos-cid", kubo["cid"]), (".elastos-artifact-sha256", kubo["checksum"].removeprefix("sha256:")),
                               (".elastos-executable-sha256", hashlib.sha256(natives["kubo"]).hexdigest()), ("ipfs", natives["kubo"].decode())):
            put(installed / "capsules/kubo" / receipt, value.encode(), 0o600)
        external["kubo"] = {"platforms": {self.PLATFORM: {**kubo, "extract_path": "kubo/ipfs", "install_path": "bin/kubo"}},
                            "capsule_metadata": {"install_path": "capsules/kubo", "platforms": {
                                self.PLATFORM: {**kubo, "extract_path": "kubo", "install_path": "capsules/kubo"}}}}
        observer.write(installed / "components.json", {"schema": "elastos.components/v1", "capsules": {}, "external": external,
                                                       "profiles": {"home": {"components": home_components}}})
        pinned, current = root / "pinned-elastos", root / "current-elastos"
        pinned.write_bytes(b"#!/bin/sh\n# the pinned Runtime\n")
        source = {key: subprocess.check_output(["git", "rev-parse", ref], cwd=Path(__file__).resolve().parents[1], text=True).strip()
                  for key, ref in (("commit", "HEAD"), ("tree", "HEAD^{tree}"))}
        artifacts = {key: {"cid": observer.cli_v0_cid(path.read_bytes()), "sha256": observer.digest(path), "size": path.stat().st_size}
                     for key, path in (("binary", pinned), ("components", installed / "components.json"))}
        envelope = signing_fixture.sign_envelope({"schema": "elastos.release/v1", "channel": "canary", "version": "0.8.0-alpha.8",
                                                  "source": source, "platforms": {"x86_64-linux": artifacts}}, "elastos.release.v1", b"\x07" * 32)
        (installed / "installation").mkdir()
        observer.write(installed / "installation/release.json", envelope)
        raw = (installed / "installation/release.json").read_bytes()
        observer.write(root / "pin.json", {"schema": "elastos.update-hop.previous-release/v1", "version": "0.8.0-alpha.8",
                                           "release_cid": observer.cli_v0_cid(raw), "release_sha256": hashlib.sha256(raw).hexdigest(),
                                           "head_cid": observer.cli_v0_cid(b"pinned head"), "signer_did": envelope["signer_did"]})
        data = '"$HOME"/' + shlex.quote(observer.CLI_DATA)
        current.write_text("#!/bin/bash\nset -eu\ncase $1 in\nsetup)\n"
                           "echo \"$*\" > " + shlex.quote(str(root / "setup-argv")) + "\n"
                           "while [ $# -gt 0 ]; do\n"
                           "  if [ \"$1\" = --with ]; then\n"
                           "    IFS=, read -ra names <<< \"$2\"\n"
                           "    for name in \"${names[@]}\"; do\n"
                           "      optional=" + shlex.quote(str(optional)) + "/bin/\"$name\"\n"
                           "      if [ -f \"$optional\" ]; then\n"
                           "        mkdir -p " + data + "/bin\n"
                           "        cp \"$optional\" " + data + "/bin/\n"
                           "      fi\n"
                           "    done\n"
                           "    shift 2\n"
                           "  else shift; fi\n"
                           "done\nexit ;;\n"
                           "update) [ \"$2 $3 $4\" = '--rollback-to " + observer.cli_v0_cid(b"pinned head") + " --yes' ] ;;\n*) exit 1 ;;\nesac\n"
                           "cp -R " + shlex.quote(str(installed)) + "/. " + data + "/\n"
                           "cp " + shlex.quote(str(pinned)) + ' "$HOME/.local/bin/elastos.new"\n'
                           'mv -f "$HOME/.local/bin/elastos.new" "$HOME/.local/bin/elastos"\n')
        installer = ("set -eu\n[ \"$1\" = --install-only ]\nmkdir -p \"$HOME/.local/bin\" " + data + "\n"
                     "cp " + shlex.quote(str(current)) + ' "$HOME/.local/bin/elastos"\nchmod 755 "$HOME/.local/bin/elastos"\n')
        return {"root": root, "installed": installed, "archives": archives, "natives": natives, "pinned": pinned,
                "installer": installer.encode()}

    def install(self, fixture):
        def origin(path, limit):
            self.assertEqual(path, "/install.sh")
            return fixture["installer"]
        with patch.object(observer, "cli_origin_bytes", side_effect=origin):
            return observer.cli_install_previous_release(fixture["root"] / "home", fixture["root"] / "previous", fixture["root"] / "pin.json")

    def test_pinned_head_cid_is_the_cidv0_the_seed_serves_the_head_bytes_under(self):
        # `ipfs add` of "hello world\n"; pin-previous-release derives head_cid the same way.
        cid = "QmT78zSuBmuS4z925WZfrqQ1qHaJ56DQaTfyMUF7F8ff5o"
        self.assertEqual(observer.cli_v0_cid(b"hello world\n"), cid)
        observer.cli_metadata_cid(cid, b"hello world\n")
        with self.assertRaisesRegex(ValueError, "CID bytes differ"):
            observer.cli_metadata_cid(cid, b"hello world")

    def test_rollback_yields_the_fetched_layout_with_the_exact_signed_archives(self):
        fixture = self.published("pinned")
        self.assertEqual(self.install(fixture)["release"]["version"], "0.8.0-alpha.8")
        previous, support = fixture["root"] / "previous", fixture["root"] / "previous/support"
        self.assertEqual(sorted(path.name for path in previous.iterdir()), sorted(
            ["release.json", "elastos", "components.json", "install.sh", "support", observer.CLI_LOCALHOST_METADATA, "previous.json"]))
        self.assertEqual((previous / "elastos").read_bytes(), fixture["pinned"].read_bytes())
        # generate-ci-hop republishes the exact signed metadata archive and qualifies each web capsule.
        self.assertEqual((previous / observer.CLI_LOCALHOST_METADATA).read_bytes(), fixture["archives"]["localhost-provider"])
        for name in observer.CLI_WEB_CAPSULES:
            if name in observer.CLI_HOME_MEDIA:
                self.assertFalse((support / "capsules" / name).exists())
            else:
                observer.cli_qualified_home(support, self.PLATFORM, name, True)
        self.assertEqual({name: (support / "bin" / name).read_bytes() for name in fixture["natives"]}, fixture["natives"])
        self.assertFalse((fixture["root"] / "home").exists())

    def test_new_did_helper_is_absent_from_previous_release_but_checked_when_shared(self):
        old = self.published("before-did")
        self.install(old)
        support = old["root"] / "previous/support"
        components = observer.cli_json(support / "components.json")
        self.assertNotIn("did-provider", components["external"])
        self.assertNotIn("did-provider", components["profiles"]["home"]["components"])
        self.assertFalse((support / "bin/did-provider").exists())
        self.assertFalse((support / "capsules/did-provider/capsule.json").exists())
        self.assertIn("did-provider", observer.CLI_SETUP_COMPONENTS)

        shared = self.published("with-did", with_did=True)
        self.install(shared)
        shared_support = shared["root"] / "previous/support"
        self.assertEqual((shared_support / "bin/did-provider").read_bytes(), shared["natives"]["did-provider"])
        self.assertEqual(observer.cli_json(shared_support / "capsules/did-provider/capsule.json")["name"], "did-provider")

        changed = self.published("with-did-changed", with_did=True)
        (changed["installed"] / "bin/did-provider").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "did-provider-.* differs from its signed hash"):
            self.install(changed)

    def test_setup_selects_both_protected_providers_and_custody_like_upstream(self):
        fixture = self.published("setup-argv")
        self.install(fixture)
        self.assertEqual((fixture["root"] / "setup-argv").read_text().split(), [
            "setup", "--profile", "home", "--with", ",".join((*observer.CLI_PROTECTED_PROVIDERS, "custody-provider"))])

    def test_a_step_that_leaves_only_ended_programs_behind_is_done(self):
        # macOS answers so when every program left in the group has ended and nobody has collected it yet.
        fixture = self.published("ended-group")
        with patch.object(observer.os, "killpg", side_effect=PermissionError(errno.EPERM, "Operation not permitted")) as killed:
            self.assertEqual(self.install(fixture)["release"]["version"], "0.8.0-alpha.8")
        self.assertEqual(killed.call_count, 3)

    def test_rollback_refuses_a_listed_provider_with_no_installed_file(self):
        fixture = self.published("p-absent")
        (fixture["installed"] / "bin/protected-content-protect-provider").unlink()
        with self.assertRaisesRegex(ValueError, "protected-content-protect-provider-.* is not installed"):
            self.install(fixture)

    def test_home_profile_can_leave_required_fixture_providers_optional(self):
        home = [name for name in observer.CLI_SETUP_COMPONENTS if name not in observer.CLI_PROTECTED_PROVIDERS]
        fixture = self.published("optional-providers", home_components=home)
        published = observer.cli_json(fixture["installed"] / "components.json")
        for name in observer.CLI_PROTECTED_PROVIDERS:
            self.assertNotIn(name, published["profiles"]["home"]["components"])
            self.assertIn(name, published["external"])
            self.assertFalse((fixture["installed"] / "bin" / name).exists())
        self.assertEqual(self.install(fixture)["release"]["version"], "0.8.0-alpha.8")
        for name in observer.CLI_PROTECTED_PROVIDERS:
            self.assertEqual((fixture["root"] / "previous/support/bin" / name).read_bytes(), fixture["natives"][name])

    def test_rollback_refuses_installed_bytes_that_differ_from_the_pin_or_their_signed_hash(self):
        def tamper(relative):
            return lambda fixture: (fixture["installed"] / relative).write_bytes(b"tampered")
        faults = {"release.json differs from its signed hash": tamper("installation/release.json"),
                  "artifacts/home.tar.gz differs from its signed hash": tamper("capsules/home/browser/app.js"),
                  "artifacts/ipfs-provider-linux-amd64 differs from its signed hash": tamper("bin/ipfs-provider"),
                  "artifacts/protected-content-protect-provider-linux-amd64 differs from its signed hash":
                      tamper("bin/protected-content-protect-provider"),
                  "installed kubo differs from its signed archive": tamper("capsules/kubo/.elastos-artifact-sha256"),
                  "support/bin/kubo differs from its signed hash": tamper("bin/kubo"),
                  "localhost-provider-capsule-metadata.tar.gz differs from its signed hash": tamper("capsules/localhost-provider/icons/icon-32.png"),
                  "previous release Home step failed: update --rollback-to": lambda fixture: observer.write(
                      fixture["root"] / "pin.json", {**observer.cli_json(fixture["root"] / "pin.json"), "head_cid": observer.cli_v0_cid(b"other head")})}
        for index, (message, fault) in enumerate(faults.items()):
            with self.subTest(fault=message):
                fixture = self.published("fault-" + str(index))
                fault(fixture)
                with self.assertRaisesRegex(ValueError, re.escape(message)):
                    self.install(fixture)


class OldestStartTests(unittest.TestCase):
    """The update journey's second start: the oldest release that still updates in System."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent)
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name).resolve()
        self.previous = {"schema": "elastos.update-hop.previous-release/v1", "version": "0.8.0-alpha.15",
                         "release_cid": "Qm" + "R" * 44, "release_sha256": "9" * 64,
                         "head_cid": observer.cli_v0_cid(b"alpha.15 head"), "signer_did": public_did(b"\x07" * 32)}
        observer.write(self.root / "previous.json", self.previous)

    def oldest(self, **changes):
        oldest = {**self.previous, "schema": "elastos.update-hop.oldest-release/v1", "components_schema": "elastos.components/v1",
                  "component_kinds": ["browser-vm-image"], **changes}
        observer.write(self.root / "oldest.json", oldest)

    def check(self, strategies=("browser-vm-image",), schema="elastos.components/v1", metadata=None):
        manifest = {"schema": schema, "profiles": {}, "external": {
            "fixture-" + str(index): {"platforms": {"darwin-arm64": {"strategy": strategy}}}
            for index, strategy in enumerate(strategies)}}
        if metadata:
            manifest["external"]["fixture-0"]["capsule_metadata"] = {"platforms": {"linux-arm64": {"strategy": metadata}}}
        observer.write(self.root / "components.json", manifest)
        return observer.cli_check_oldest_start(self.root / "components.json", self.root / "oldest.json", self.root / "previous.json")

    def test_the_checkout_holds_to_what_the_pinned_oldest_release_applies(self):
        self.assertEqual(observer.cli_check_oldest_start()["status"], "passed")

    def test_a_kind_or_schema_the_oldest_updater_cannot_apply_is_refused(self):
        self.oldest()
        self.assertEqual(self.check((None, "prebuilt", "source-build", "local-copy", "browser-vm-image")),
                         {"status": "passed", "oldest": "0.8.0-alpha.15", "previous": "0.8.0-alpha.15",
                          "full_journey": True})
        # alpha.14 shipped no browser-vm-image, so its updater refused alpha.15 on ARM.
        self.oldest(component_kinds=[])
        with self.assertRaisesRegex(ValueError, r"0\.8\.0-alpha\.15's updater refuses the whole release for component kind\(s\) browser-vm-image\. .*pin-oldest-release"):
            self.check()
        self.oldest()
        with self.assertRaisesRegex(ValueError, r"kind\(s\) future-kind\."):
            self.check(metadata="future-kind")
        with self.assertRaisesRegex(ValueError, r"kind\(s\) future-kind\."):
            self.check(("prebuilt", "future-kind"))
        with self.assertRaisesRegex(ValueError, r"components schema 'elastos\.components/v2' is unreadable"):
            self.check(schema="elastos.components/v2")

    def test_a_release_keeps_the_engine_packages_that_older_homes_cannot_replace(self):
        checkout = observer.cli_json(Path(observer.__file__).with_name("release-upstream-recipes.json"))
        def check(change, **oldest):
            recipes = copy.deepcopy(checkout)
            change({recipe["platform"]: recipe for recipe in recipes["recipes"] if recipe["component"] == "llama-server"})
            observer.write(self.root / "recipes.json", recipes)
            self.previous["version"] = "3.0.0"
            observer.write(self.root / "previous.json", self.previous)
            self.oldest(head_cid=observer.cli_v0_cid(b"oldest head"), **oldest)
            return observer.cli_check_oldest_start(oldest_path=self.root / "oldest.json", previous_path=self.root / "previous.json",
                                                   recipes_path=self.root / "recipes.json")["status"]
        changes = {"another package": lambda engines: engines["linux-arm64"]["published"].update(checksum="sha256:" + "0" * 64),
                   "a new build for ARM": lambda engines: engines["linux-arm64"].pop("published"),
                   "a new build for the Mac": lambda engines: engines["darwin-arm64"].pop("published"),
                   # Everybody new on Intel and AMD would get the engine that is many times slower.
                   "the slow engine on Intel and AMD": lambda engines: engines["linux-amd64"].update(published={
                       "checksum": "sha256:c8243b7ec654e1a0e9fa4588dbbe0631d44bdb3bddabd8fd482ef715e4790e2d"}),
                   "another platform's package": lambda engines: engines["darwin-arm64"].update(platform="darwin-amd64")}
        for name, change in changes.items():
            with self.subTest(change=name):
                with self.assertRaisesRegex(ValueError, r"Homes before 3\.0\.0 cannot replace an installed AI engine: .* byte for byte"):
                    check(change, version="2.0.2")
                # A Home from a later release replaces its engine itself.
                self.assertEqual(check(change, version="3.0.0"), "passed")
        self.assertEqual(check(lambda engines: None, version="2.0.2"), "passed")

    def test_the_oldest_pin_is_well_formed_and_not_newer_than_the_previous_release(self):
        for changes, message in (({"version": "0.8.0-alpha.16"}, "newer than the release users run now"),
                                 ({"release_sha256": "8" * 64}, "name one head with different releases"),
                                 ({"component_kinds": ["b", "a"]}, "oldest release pin differs"),
                                 ({"component_kinds": "browser-vm-image"}, "oldest release pin differs"),
                                 ({"schema": "elastos.update-hop.previous-release/v1"}, "oldest release pin differs")):
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, re.escape(message)):
                self.oldest(**changes)
                self.check()
        self.oldest(version="0.8.0-alpha.13", head_cid=observer.cli_v0_cid(b"alpha.13 head"))
        self.assertFalse(self.check()["full_journey"])

    def test_pin_oldest_release_records_the_signed_components_of_every_platform(self):
        components = {name: json.dumps({"schema": "elastos.components/v1", "profiles": {}, "external": {
            "image": {"platforms": {"darwin-arm64": {"strategy": strategy}}}}}).encode()
            for name, strategy in (("aarch64-darwin", "browser-vm-image"), ("x86_64-linux", "prebuilt"))}
        served = {"/ipfs/Qm" + name: raw for name, raw in components.items()}
        release = signing_fixture.sign_envelope({"schema": "elastos.release/v1", "channel": "stable", "version": "0.8.0-alpha.15",
            "source": {"commit": "9" * 40, "tree": "8" * 40},
            "platforms": {name: {"components": {"cid": "Qm" + name, "sha256": hashlib.sha256(raw).hexdigest(), "size": len(raw)}}
                          for name, raw in components.items()}}, "elastos.release.v1", b"\x07" * 32)
        observer.write(self.root / "release.json", release)
        raw = (self.root / "release.json").read_bytes()
        self.previous.update(signer_did=release["signer_did"], release_sha256=hashlib.sha256(raw).hexdigest(), release_cid="b" + base64.b32encode(
            b"\x01\x55\x12\x20" + hashlib.sha256(raw).digest()).decode().lower().rstrip("="))
        observer.write(self.root / "previous.json", self.previous)
        served["/ipfs/" + self.previous["release_cid"]] = raw
        with patch.object(observer, "cli_origin_bytes", side_effect=lambda path, limit: served[path]):
            pin = observer.cli_pin_oldest_release(self.root / "oldest.json", self.root / "previous.json")
        self.assertEqual(pin, {**self.previous, "schema": "elastos.update-hop.oldest-release/v1",
                               "components_schema": "elastos.components/v1", "component_kinds": ["browser-vm-image"]})
        self.assertEqual(observer.cli_oldest_pin(self.root / "oldest.json"), pin)
        served["/ipfs/Qmx86_64-linux"] = components["x86_64-linux"].replace(b"prebuilt", b"tampered")
        with patch.object(observer, "cli_origin_bytes", side_effect=lambda path, limit: served[path]), \
             self.assertRaisesRegex(ValueError, "x86_64-linux components differ from their signed hash"):
            observer.cli_pin_oldest_release(self.root / "oldest.json", self.root / "previous.json")


if __name__ == "__main__":
    unittest.main()
