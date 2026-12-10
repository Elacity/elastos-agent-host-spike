#!/usr/bin/env python3
"""Run with python3 scripts/perf1-trial-test.py."""
import errno
import importlib.util
import json
import socket
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location("perf1_trial", Path(__file__).with_name("perf1-trial.py"))
trial = importlib.util.module_from_spec(spec)
spec.loader.exec_module(trial)


class TrialFailures(unittest.TestCase):
    def test_listening_impostor(self):
        with socket.socket() as server:
            try:
                server.bind(("127.0.0.1", 0))
                server.listen()
            except PermissionError as exc:
                self.skipTest(str(exc))
            with self.assertRaisesRegex(trial.Failure, "^listening_impostor$"):
                trial.require_free_port(server.getsockname()[1])
            self.assertTrue(server.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN))

    def test_impostor_bind_error_has_named_failure(self):
        impostor = Mock()
        impostor.bind.side_effect = OSError(errno.EADDRINUSE, "address already in use")
        with patch.object(trial.socket, "socket", return_value=impostor), \
                self.assertRaisesRegex(trial.Failure, "^listening_impostor$"):
            trial.require_free_port()
        impostor.close.assert_called_once()

    def test_probe_refuses_foreign_pid_before_http(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            (data / "gateway-runtime-coords.json").write_text(json.dumps({"pid": 999}))
            (data / "host-process.lock").write_text("{}")
            with patch.object(trial, "request") as request, \
                    self.assertRaisesRegex(trial.Failure, "^foreign_coordinates$"):
                trial.probe(data, {}, {}, "", "", "")
            request.assert_not_called()

    def test_delivery_requires_page_and_asset_bytes(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            base = "http://127.0.0.1:8090"
            coords = dict(pid=17, process_start="born", generation="g", attach_secret="secret",
                          api_url=base, home_url=base + "/home/", runtime_kind="gateway",
                          binary_sha256="hash")
            (data / "gateway-runtime-coords.json").write_text(json.dumps(coords))
            (data / "host-process.lock").write_text(
                json.dumps(dict(pid=17, generation="g", role="gateway")))
            row = trial.Process(1, 17, "born", 0, None, "elastos")
            pin = {"version": "1", "binary_sha256": "hash"}
            expected = [trial.hashlib.sha256(raw).hexdigest() for raw in (b"page", b"asset")]
            responses = [b'{"version":"1"}', b'{"token":"attached"}', b"page", b"asset"]
            with patch.object(trial, "host_locked", return_value=True):
                with patch.object(trial, "request", side_effect=responses) as request:
                    self.assertEqual(trial.probe(data, {17: row}, pin, *expected, "asset.js"), (17, "g"))
                    self.assertEqual(request.call_args.args[1], "/home/asset.js")
                with patch.object(trial, "request", side_effect=responses[:-1] + [b"impostor"]), \
                        self.assertRaisesRegex(trial.Failure, "^delivery_bytes_mismatch$"):
                    trial.probe(data, {17: row}, pin, *expected, "asset.js")

    def test_untrusted_signer(self):
        denial = subprocess.CompletedProcess([], 1, b"", b"bundle_signature_not_accepted")
        with self.assertRaisesRegex(trial.Failure, "^untrusted_signer$"):
            trial.check_stage(denial, "cid", "did")

    def test_fixture_trust_is_temporary(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            config = root / "config.toml"
            config.write_bytes(b"[unrelated]\nkept = true\n")
            original = config.read_bytes()
            public = "1" * 64

            def run(command, _reason, input_bytes=None):
                verb = command[1]
                if verb == "keys":
                    directory = command[-1]
                    (directory / "private.key").write_text("private")
                    (directory / "public.key").write_text(public)
                    raw = b""
                elif verb == "sign-payload":
                    self.assertEqual(input_bytes, b"cid")
                    raw = b'{"signature":"fixture-signature","signer_did":"did"}'
                elif "--signature" in command:
                    signature = json.loads(command[-1].read_text())
                    self.assertEqual(signature["cid"], "cid")
                    self.assertFalse((root / "keys").exists())
                    if config.read_bytes() == original:
                        return subprocess.CompletedProcess(command, 1, b"", b"bundle_trust_set_empty")
                    self.assertEqual(config.read_bytes(), (f'trusted_keys = ["{public}"]\n'.encode() +
                                                          original))
                    raw = b'{"cid":"cid","signer_did":"did"}'
                else:
                    raw = b'{"cid":"cid"}'
                return subprocess.CompletedProcess(command, 0, raw, b"")

            with self.assertRaisesRegex(trial.Failure, "^untrusted_signer$"):
                trial.stage(root, root, Path("elastos"), run, True)
            self.assertEqual(config.read_bytes(), original)
            # Use a second clean fixture folder as the next trial would.
            trial.shutil.rmtree(root / "fixture")
            _, _, trust = trial.stage(root, root, Path("elastos"), run, False)
            trial.restore_config(*trust)
            self.assertEqual(config.read_bytes(), original)

    def test_failed_result(self):
        expected = dict(cid="cid", name="asks-nothing", signer_did="did", ended="ok")
        trial.check_app(0, json.dumps(expected).encode(), "cid", "did")
        for code, result in (
            (1, expected), (0, dict(expected, ended="failed")),
            (0, dict(expected, signer_did="other")),
        ):
            with self.subTest(code=code, result=result):
                with self.assertRaisesRegex(trial.Failure, "^failed_app_result$"):
                    trial.check_app(code, json.dumps(result).encode(), "cid", "did")

    def test_leaked_child(self):
        tracker = trial.Processes()
        tracker.roots[101] = "controller"
        proc = trial.Process
        tracker.observe({101: proc(1, 101, "controller", 5, 5, "elastos"),
                         102: proc(101, 102, "child", 7, 9, "did-provider")})
        reparented = {102: proc(1, 102, "child", 7, 9, "did-provider"),
                      103: proc(1, 102, "group-member", 2, None, "worker")}
        with tempfile.TemporaryDirectory() as folder:
            census = Mock(tagged=set())
            census.snapshot.return_value = reparented
            controller = Mock()
            controller.poll.return_value = controller.returncode = 0
            with patch.object(trial, "port_busy", return_value=False), \
                    self.assertRaisesRegex(trial.Failure, "^leaked_child$"):
                trial.stop(controller, "controller", census, tracker, Path(folder))
        reused = {102: proc(1, 102, "unrelated", 7, 9, "did-provider")}
        trial.check_stopped(tracker.observe(reused), False, False)


if __name__ == "__main__":
    unittest.main()
