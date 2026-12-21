#!/usr/bin/env python3
"""CORE-3 on an installed Home: an app runs in its own key-free process.

Build the shipped programs first, with no test features, from elastos/:
  cargo build --locked --release -p elastos-server -p elastos-component-worker
  cargo build --locked --release --manifest-path capsules/localhost-provider/Cargo.toml
Then run this file. ELASTOS_ACCEPTANCE_BIN names the folder with the three
programs when they are not in one target folder.
"""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
WORKER = "elastos-component-worker"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "elastos/target")).resolve()
BIN = Path(os.environ.get("ELASTOS_ACCEPTANCE_BIN", TARGET / "release"))
APP = ROOT / "elastos/tests/fixtures/components/bus-v2"
ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def did_key_hex(did):
    number = 0
    for letter in did.removeprefix("did:key:z"):
        number = number * 58 + ALPHABET.index(letter)
    raw = number.to_bytes(34, "big")
    assert raw[:2] == b"\xed\x01"
    return raw[2:].hex()


def until(what, check, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        found = check()
        if found:
            return found
        time.sleep(0.1)
    raise AssertionError(f"timed out waiting for {what}")


def processes():
    rows = subprocess.run(["ps", "-axo", "pid=,ppid=,command="], capture_output=True, text=True, check=True)
    return [(int(pid), int(parent), command) for pid, parent, command in
            (line.split(None, 2) for line in rows.stdout.splitlines() if len(line.split(None, 2)) == 3)]


class InstalledHome(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="app worker ")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name).resolve()
        self.data = self.home / ".local/share/elastos"
        (self.data / "bin").mkdir(mode=0o700, parents=True)
        self.runtime = self.home / ".local/bin/elastos"
        self.runtime.parent.mkdir(mode=0o700)
        shutil.copyfile(BIN / "elastos", self.runtime)
        self.runtime.chmod(0o700)
        self.assertNotIn(b"injected v2 task panic", self.runtime.read_bytes(),
                         "this program was built with test features")
        fixture = load("holder-canary-fixture")
        platform = fixture.component_platform()
        template = json.loads((ROOT / "components.json").read_text())
        manifest = {"external": {}, "profiles": {}, "capsules": {}}
        for name in (WORKER, "localhost-provider"):
            target = self.data / "bin" / name
            shutil.copyfile(BIN / name, target)
            target.chmod(0o700)
            row = template["external"][name]
            row["platforms"] = {platform: {**row["platforms"][platform],
                                "checksum": "sha256:" + hashlib.sha256(target.read_bytes()).hexdigest(),
                                "size": target.stat().st_size}}
            manifest["external"][name] = row
        (self.data / "components.json").write_text(json.dumps(manifest))
        self.key = self.home / "publisher.key"
        self.key.write_text(os.urandom(32).hex())
        self.key.chmod(0o600)
        signer = json.loads(self.cli("sign-payload", "--domain", "elastos.capsule.bundle.v1",
                                     "--key", self.key, stdin=b"probe"))["signer_did"]
        (self.data / "config.toml").write_text(
            f'dev_mode = false\ntrusted_keys = ["{did_key_hex(signer)}"]\n'
            'carrier_bind_addr = "127.0.0.1:0"\n')
        (self.data / "config.toml").chmod(0o600)
        fixture.sign_install(self.home, self.data, self.runtime, lambda _home: self.environment())
        self.folder = self.stage_app()

    def environment(self):
        return {"PATH": os.environ["PATH"], "HOME": str(self.home), "TMPDIR": str(self.home),
                "XDG_DATA_HOME": str(self.home / ".local/share"), "ELASTOS_DATA_DIR": str(self.data)}

    def cli(self, *args, stdin=b""):
        done = subprocess.run([str(self.runtime), *map(str, args)], input=stdin, capture_output=True,
                              env=self.environment(), cwd=self.home, timeout=60)
        self.assertEqual(done.returncode, 0, done.stderr.decode(errors="replace"))
        return done.stdout

    def stage_app(self):
        folder = self.home / "bus-v2-app"
        folder.mkdir()
        for name in ("capsule.json", "bus-v2-conformance.component.wasm"):
            shutil.copyfile(APP / name, folder / name)
        cid = json.loads(self.cli("stage-bundle", folder))["cid"]
        signed = json.loads(self.cli("sign-payload", "--domain", "elastos.capsule.bundle.v1",
                                     "--key", self.key, stdin=cid.encode()))
        proof = self.home / "app.sig.json"
        proof.write_text(json.dumps({"schema": "elastos.capsule.bundle-signature/v1", "cid": cid, **signed}))
        self.cli("stage-bundle", folder, "--signature", proof)
        return folder

    def serve(self):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        log = open(self.home / "serve.log", "wb")
        self.addCleanup(log.close)
        self.host = subprocess.Popen(
            [str(self.runtime), "serve", "--addr", f"127.0.0.1:{port}", "--storage-path",
             str(self.data / "storage")], env=self.environment(), cwd=self.home, stdin=subprocess.DEVNULL,
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.addCleanup(self.end_host)
        coords = self.data / "runtime-coords.json"

        def attached():
            self.assertIsNone(self.host.poll(), self.log())
            try:
                found = json.loads(coords.read_text())
                self.api, self.token = found["api_url"].rstrip("/"), None
                reply = self.http("POST", "/api/auth/attach",
                                  {"secret": found["attach_secret"], "scope": "shell"})[1]
                return reply["token"]
            except (OSError, ValueError, KeyError, TypeError):
                return None

        self.token = until("the Runtime", attached)

    def end_host(self):
        if self.host.poll() is None:
            self.host.send_signal(signal.SIGTERM)
            try:
                self.host.wait(20)
            except subprocess.TimeoutExpired:
                os.killpg(self.host.pid, signal.SIGKILL)
                self.host.wait()

    def log(self):
        return (self.home / "serve.log").read_text(errors="replace")[-6000:]

    def http(self, method, path, body=None):
        headers = {"Content-Type": "application/json"}
        if self.token:
            headers["Authorization"] = "Bearer " + self.token
        request = urllib.request.Request(self.api + path, method=method, headers=headers,
                                         data=None if body is None else json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open(request, timeout=30) as reply:
                status, raw = reply.status, reply.read()
        except urllib.error.HTTPError as error:
            status, raw = error.code, error.read()
        try:
            return status, json.loads(raw)
        except ValueError:
            return status, raw.decode(errors="replace")

    def launch(self):
        return self.http("POST", "/api/capsules", {"path": str(self.folder)})

    def app(self, app_id):
        listed = self.http("GET", "/api/capsules")[1]
        rows = listed if isinstance(listed, list) else listed["capsules"]
        return next((row for row in rows if row["id"] == app_id), None)

    def running(self, app_id):
        def check():
            row = self.app(app_id)
            self.assertNotEqual(row and row["status"], "failed", f"{row} {self.log()}")
            return row and row["status"] == "running"
        until("the app to run", check)

    def workers(self):
        """Every worker below this Home, however the launcher nests it."""
        rows = processes()
        family = {self.host.pid}
        while True:
            more = {pid for pid, parent, _ in rows if parent in family} - family
            if not more:
                break
            family |= more
        return {pid: command for pid, _, command in rows
                if pid in family - {self.host.pid} and WORKER in command}

    def assert_key_free(self, pid):
        """The worker process holds three pipes and nothing of this Home."""
        if sys.platform == "linux":
            opened = {int(fd.name): os.readlink(fd) for fd in Path(f"/proc/{pid}/fd").iterdir()}
            self.assertLessEqual(set(opened), {0, 1, 2}, opened)
            environment = Path(f"/proc/{pid}/environ").read_bytes()
        else:
            rows = subprocess.run(["lsof", "-nP", "-a", "-p", str(pid), "-d", "0-999", "-Fftn"],
                                  capture_output=True, text=True).stdout
            opened = {row[1:] for row in rows.splitlines() if row.startswith("f")}
            self.assertLessEqual(opened, {"0", "1", "2"}, rows)
            self.assertNotIn(str(self.data / "identity"), rows)
            environment = subprocess.run(["ps", "-Eww", "-o", "command=", "-p", str(pid)],
                                         capture_output=True).stdout
        for secret in (str(self.data), "ELASTOS_", "HOME="):
            self.assertNotIn(secret.encode(), environment.replace(str(self.data / "bin").encode(), b""))

    def assert_no_guest_here(self):
        """The Runtime has no app thread. Only a worker compiles or runs one."""
        if sys.platform == "linux":
            names = [(task / "comm").read_text().strip()
                     for task in Path(f"/proc/{self.host.pid}/task").iterdir()]
        else:
            names = subprocess.run(["sample", str(self.host.pid), "1", "-mayDie"],
                                   capture_output=True, text=True).stdout.splitlines()
            self.assertTrue(names, "sample gave no threads")
        self.assertFalse([name for name in names if "component-v2" in name or "component-deadline" in name])

    def test_an_app_runs_in_its_own_key_free_process(self):
        self.assertTrue(list((self.data / "identity").glob("*.key")), "this Home has keys to protect")
        self.serve()
        self.assertEqual(self.workers(), {})
        status, first = self.launch()
        self.assertEqual(status, 200, f"{first} {self.log()}")
        self.running(first["id"])
        (pid,), = [tuple(self.workers())]
        self.assert_key_free(pid)
        self.assert_no_guest_here()

        # The guest asked for its one resource. Home, not the worker, holds
        # that question, so the call crossed the pipe.
        def asked():
            found = self.http("GET", "/api/capability/pending")[1]
            return "bus-v2-fixture" in json.dumps(found)
        until("the app's question", asked)

        status, second = self.launch()
        self.assertEqual(status, 200, second)
        self.running(second["id"])
        other, = set(self.workers()) - {pid}

        # One lost process ends one app. This Home and the other app go on.
        os.kill(pid, signal.SIGKILL)
        until("the lost app", lambda: self.app(first["id"])["status"] == "failed")
        self.assertEqual(self.app(second["id"])["status"], "running")
        self.assertEqual(self.http("DELETE", f"/api/capsules/{second['id']}")[0] // 100, 2)
        until("the stopped app", lambda: other not in self.workers())
        self.assertEqual(self.app(second["id"])["status"], "stopped")
        self.assertEqual(self.workers(), {})

        # Home's end takes its apps with it.
        status, third = self.launch()
        self.assertEqual(status, 200, third)
        self.running(third["id"])
        last, = self.workers()
        os.kill(self.host.pid, signal.SIGKILL)
        self.host.wait()
        until("the last worker to end", lambda: all(row[0] != last for row in processes()), 10)

    def test_a_missing_or_changed_worker_refuses_the_launch(self):
        self.serve()
        worker = self.data / "bin" / WORKER
        saved = worker.read_bytes()
        for damage in ("missing", "changed"):
            worker.unlink()
            if damage == "changed":
                worker.write_bytes(saved[:-1] + bytes([saved[-1] ^ 1]))
                worker.chmod(0o700)
            status, reply = self.launch()
            self.assertGreaterEqual(status, 400, f"{damage}: {reply}")
            self.assertIn("app_worker_unavailable", json.dumps(reply), damage)
            self.assertEqual(self.workers(), {})
            self.assert_no_guest_here()


if __name__ == "__main__":
    unittest.main()
