#!/usr/bin/env python3
"""Run with python3 scripts/perf1-trial-test.py."""
import errno
import importlib.util
import json
import socket
import subprocess
import tempfile
import unittest
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import MagicMock, Mock, patch

spec = importlib.util.spec_from_file_location("perf1_trial", Path(__file__).with_name("perf1-trial.py"))
trial = importlib.util.module_from_spec(spec)
spec.loader.exec_module(trial)


class TrialFailures(unittest.TestCase):
    def assert_impostor_listening(self, server, loopback):
        with socket.socket(server.family) as client:
            client.settimeout(1)
            self.assertEqual(client.connect_ex((loopback, server.getsockname()[1])), 0,
                             "impostor must still accept connections")

    def test_listening_impostor(self):
        with socket.socket() as server:
            try:
                server.bind(("127.0.0.1", 0))
                server.listen()
            except PermissionError as exc:
                self.skipTest(str(exc))
            with self.assertRaisesRegex(trial.Failure, "^listening_impostor$"):
                trial.require_free_port(server.getsockname()[1])
            self.assert_impostor_listening(server, "127.0.0.1")

    def test_wildcard_listening_impostor(self):
        for family, wildcard, loopback in (
            (socket.AF_INET, "0.0.0.0", "127.0.0.1"),
            (socket.AF_INET6, "::", "::1"),
        ):
            with self.subTest(wildcard=wildcard):
                try:
                    with socket.socket(family) as server:
                        if family == socket.AF_INET6:
                            server.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
                        server.bind((wildcard, 0))
                        server.listen()
                        with self.assertRaisesRegex(trial.Failure, "^listening_impostor$"):
                            trial.require_free_port(server.getsockname()[1])
                        self.assert_impostor_listening(server, loopback)
                except OSError as exc:
                    if exc.errno not in (errno.EPERM, errno.EACCES, errno.EAFNOSUPPORT,
                                         errno.EADDRNOTAVAIL, errno.EPROTONOSUPPORT):
                        raise
                    self.skipTest(str(exc))

    def test_wildcard_connect_detects_impostor_even_if_bind_would_succeed(self):
        impostor = MagicMock()
        impostor.__enter__.return_value = impostor
        impostor.connect_ex.return_value = 0
        with patch.object(trial.socket, "socket", return_value=impostor), \
                self.assertRaisesRegex(trial.Failure, "^listening_impostor$"):
            trial.require_free_port()
        impostor.bind.assert_not_called()

    def test_impostor_bind_error_has_named_failure(self):
        impostor = Mock()
        impostor.bind.side_effect = OSError(errno.EADDRINUSE, "address already in use")
        probe_socket = MagicMock()
        probe_socket.__enter__.return_value = probe_socket
        probe_socket.connect_ex.return_value = errno.ECONNREFUSED
        with patch.object(trial.socket, "socket", side_effect=[probe_socket, impostor]), \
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
                          api_url="http://127.0.0.1:49152", home_url=base + "/home/", runtime_kind="gateway",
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
                    self.assertEqual([call.args[:3] for call in request.call_args_list], [
                        ("127.0.0.1", 49152, "/api/health"),
                        ("127.0.0.1", 49152, "/api/auth/attach"),
                        ("127.0.0.1", trial.PORT, "/home/"),
                        ("127.0.0.1", trial.PORT, "/home/asset.js"),
                    ])
                with patch.object(trial, "request", side_effect=responses[:-1] + [b"impostor"]), \
                        self.assertRaisesRegex(trial.Failure, "^delivery_bytes_mismatch$"):
                    trial.probe(data, {17: row}, pin, *expected, "asset.js")

                for url in ("http://localhost:49152", "http://127.0.0.1:0",
                            "http://[::1]:65536", "http://127.0.0.1:49152/path"):
                    with self.subTest(url=url), patch.object(trial, "request") as request:
                        (data / "gateway-runtime-coords.json").write_text(
                            json.dumps(dict(coords, api_url=url)))
                        with self.assertRaisesRegex(trial.Failure, "^foreign_coordinates$"):
                            trial.probe(data, {17: row}, pin, *expected, "asset.js")
                        request.assert_not_called()

    def test_controller_ready_without_stdout(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            directory = data / "update-controller"
            directory.mkdir()
            status = directory / "status.json"
            row = dict(phase="ready", current_version="1", controller_pid=42,
                       controller_start="born", host_pid=43, generation="g")
            for changes in ({"phase": "starting"}, {"controller_start": "stale"},
                            {"controller_pid": 41}, {"current_version": "2"}, {}):
                status.write_text(json.dumps(dict(row, **changes)))
                self.assertEqual(trial.controller_ready(data, 42, "born", "1"),
                                 None if changes else (43, "g"))

    def test_disk_usage_ignores_disappearing_file(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with patch.object(Path, "rglob", return_value=[root / "vanished"]):
                self.assertTrue(all(row == {"allocated": 0, "logical": 0}
                                    for row in trial.disk_usage(root).values()))

    def test_fast_detached_linux_child_keeps_trial_home(self):
        proc_fields = ["S", "1", "42"] + ["0"] * 16 + ["123", "0", "1"]
        with tempfile.TemporaryDirectory() as folder:
            proc = Path(folder)
            entry = proc / "42"
            entry.mkdir()
            (entry / "status").write_text("VmRSS: 5 kB\n")
            boot_id = proc / "boot_id"
            boot_id.write_text("boot")
            paths = {"/proc": proc, "/proc/sys/kernel/random/boot_id": boot_id}
            for key in ("HOME", "XDG_DATA_HOME"):
                with self.subTest(key=key):
                    (entry / "environ").write_bytes(f"{key}=/trial/{key}\0".encode())
                    with patch.object(trial, "Path", side_effect=lambda path: paths[path]), \
                            patch.object(trial.sys, "platform", "linux"):
                        census = trial.Census((b"HOME=/trial/HOME",
                                               b"XDG_DATA_HOME=/trial/XDG_DATA_HOME"))
                        with patch.object(census, "linux_stat", return_value=proc_fields):
                            owned = trial.Processes().observe(census.snapshot(), census.tagged)
                    with self.assertRaisesRegex(trial.Failure, "^leaked_child$"):
                        trial.check_stopped(owned, False, False)

    def test_census_skips_zombie_without_command(self):
        with patch.object(trial.sys, "platform", "darwin"), \
                patch.object(trial.ctypes, "CDLL"), \
                patch.object(trial.subprocess, "check_output",
                             return_value="41 1 41 0 Z\n42 1 42 12 S elastos\n"):
            census = trial.Census()
            with patch.object(census, "birth", return_value="born") as birth:
                self.assertEqual(set(census.snapshot()), {42})
                birth.assert_called_once_with(42)

    def test_macos_census_attributes_long_checked_provider_path(self):
        with ExitStack() as stack:
            folder = stack.enter_context(tempfile.TemporaryDirectory())
            stack.enter_context(patch.object(trial.sys, "platform", "darwin"))
            stack.enter_context(patch.object(trial.ctypes, "CDLL"))
            root = Path(folder).resolve()
            data = root / ("long-trial-" * 12) / "Library/Application Support/elastos"
            executable = data / "provider-copies/elastos-provider-fixture/provider"
            executable.parent.mkdir(parents=True)
            executable.write_bytes(b"provider fixture")
            manifest = {"external": {"did-provider": {
                "platforms": {"darwin-arm64": {"checksum": "sha256:" + trial.digest(executable)}}}}}
            line = f"42 1 42 12 S {executable}"
            census = trial.Census()

            def ps(cmd, **kwargs):
                return line if "-ww" in cmd else line[:79]

            with patch.object(census, "birth", return_value="born"):
                with patch.object(trial.subprocess, "check_output", side_effect=ps):
                    rows = census.snapshot()
            tracker = trial.Processes()
            tracker.roots[42] = "born"
            tracker.sample(rows, 1, "idle")
            trial.attribute_executables(tracker, trial.threading.Lock(), data, root, manifest, "arm64")
            self.assertEqual(tracker.series[(42, "born")].get("component_candidates"), ["did-provider"])

    def test_linux_census_reads_deleted_executable_link(self):
        proc_fields = ["S", "1", "42"] + ["0"] * 16 + ["123", "0", "1"]
        with tempfile.TemporaryDirectory() as folder:
            proc = Path(folder)
            entry = proc / "42"
            entry.mkdir()
            (entry / "status").write_text("VmRSS: 5 kB\n")
            executable = proc / "did-provider"
            (entry / "exe").symlink_to(f"{executable} (deleted)")
            boot_id = proc / "boot_id"
            boot_id.write_text("boot")
            paths = {"/proc": proc, "/proc/sys/kernel/random/boot_id": boot_id}
            with ExitStack() as stack:
                stack.enter_context(patch.object(trial, "Path", side_effect=paths.__getitem__))
                stack.enter_context(patch.object(trial.sys, "platform", "linux"))
                census = trial.Census()
                stack.enter_context(patch.object(census, "linux_stat", return_value=proc_fields))
                self.assertEqual(census.snapshot()[42].name, str(executable))

    def test_missing_executable_sample_keeps_last_known_path(self):
        tracker = trial.Processes()
        tracker.roots[42] = "born"
        tracker.sample({42: trial.Process(1, 42, "born", 9, None, "/bin/provider")}, 1, "idle")
        tracker.sample({42: trial.Process(1, 42, "born", 9, None, "")}, 2, "idle")
        self.assertEqual(tracker.series[(42, "born")]["_executable"], "/bin/provider")

    def test_disposable_install_parent_rejected_before_creating_directories(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            with self.assertRaisesRegex(trial.Failure, "^disposable_install_parent$"):
                trial.measure(None, root, {}, {})
            self.assertEqual(list(root.iterdir()), [])

    def test_install_failure_does_not_publish_provider_results(self):
        receipt = {"host": {}}
        with ExitStack() as stack:
            root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            # Allow this disposable root for the stubbed installer only.
            stack.enter_context(patch.object(trial, "require_install_parent"))
            census = stack.enter_context(patch.object(trial, "Census")).return_value
            census.snapshot.return_value = {trial.os.getpid(): None}
            stack.enter_context(patch.object(trial.threading, "Thread"))
            stack.enter_context(patch.object(trial.shutil, "disk_usage")).return_value.free = trial.RESERVE
            stack.enter_context(patch.object(trial, "mem_bytes", return_value=0))
            stack.enter_context(patch.object(trial, "filesystem_type", return_value="fixture"))
            stack.enter_context(patch.object(trial, "stop"))
            stack.enter_context(patch.object(trial, "install", side_effect=trial.Failure("install_failed")))
            with self.assertRaisesRegex(trial.Failure, "^install_failed$"):
                trial.measure(None, root, {"space_bytes": 0}, receipt)
        self.assertNotIn("startup", receipt)
        self.assertFalse(root.exists())

    def test_startup_receipt_keeps_only_selected_generation_markers(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            log = data / "update-controller/runtime.log"
            log.parent.mkdir()
            log.write_text(
                "=== Home; generation earlier; unix time 1 ===\n"
                "walletconnect-local-exit helper from /private/earlier\n"
                "=== Home; generation trial; unix time 2 ===\n"
                "[gateway] ElastOS 2.0.1 starting on 127.0.0.1:1234\n"
                "chain-provider capsule from /private/chain\n"
                "browser-local-exit helper from /private/browser\n"
                "Skipping media-provider due to private config\n"
                "collaboration startup: starting Carrier\n"
                "Carrier node online (P2P + gossip)\n"
                "=== Home; generation later; unix time 3 ===\n"
                "Failed to spawn chain-provider: private error\n",
                encoding="utf-8")

            def startup(generation):
                return trial.startup_evidence(
                    data, {"processes": []}, {}, "aarch64", set(), 32, generation=generation)

            evidence = startup("trial")
            self.assertEqual(evidence["log_section"], {
                "generation": "trial",
                "markers": [
                    {"event": "gateway_started"},
                    {"event": "provider_started", "role": "chain-provider"},
                    {"event": "local_exit_started", "role": "browser-local-exit"},
                    {"event": "provider_skipped", "role": "media-provider"},
                    {"event": "carrier_starting_in_host"},
                    {"event": "carrier_online_in_host"},
                ],
            })
            self.assertEqual(evidence["local_exit_log_order"], ["browser-local-exit"])
            self.assertEqual(evidence["provider_results"]["chain-provider"]["state"], "failed")
            for marker in ("gateway_started", "carrier_starting_in_host", "carrier_online_in_host"):
                self.assertIs(evidence[marker], True)
                self.assertIs(startup("earlier")[marker], False)
            self.assertIsNone(startup("missing")["log_section"])
            self.assertIsNone(startup(None)["log_section"])

    def test_provider_exit_after_spawn(self):
        with tempfile.TemporaryDirectory() as folder, \
                subprocess.Popen(["/bin/cat"], stdin=subprocess.PIPE,
                                 stdout=subprocess.DEVNULL) as child:
            tracker = trial.Processes()
            tracker.roots[child.pid] = "fixture-birth"
            # Model census rows around a real child lifetime. The sandbox may
            # refuse the platform census command, but permits this child.
            self.assertIsNone(child.poll())
            tracker.sample({child.pid: trial.Process(1, child.pid, "fixture-birth", 9, None,
                                                      "chain-provider")}, 1, "startup")
            child.communicate(timeout=5)
            self.assertEqual(child.returncode, 0)
            tracker.sample({}, 32, "idle")
            startup = trial.startup_evidence(Path(folder), tracker.report(), {}, "aarch64", set(), 32)
            self.assertEqual(startup["provider_results"]["chain-provider"],
                             dict(state="failed", reason="process_exited_before_idle_end"))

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
