#!/usr/bin/env python3
"""CORE-3 on an installed Home: an app runs in its own key-free process.

Build the shipped programs first, with no test features, from elastos/:
  cargo build --locked --release -p elastos-server -p elastos-component-worker
  cargo build --locked --release --manifest-path capsules/localhost-provider/Cargo.toml
  cargo build --locked --release --manifest-path ../capsules/did-provider/Cargo.toml
Then run this file. ELASTOS_ACCEPTANCE_BIN names the folder with the four
programs when they are not in one target folder.
"""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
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
NAME = "bus-v2-conformance"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def until(what, check, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        found = check()
        if found:
            return found
        time.sleep(0.1)
    raise AssertionError(f"timed out waiting for {what}")


def processes():
    rows = subprocess.run(["ps", "-axwwo", "pid=,ppid=,command="], capture_output=True, text=True, errors="replace", check=True)
    return [(int(pid), int(parent), command) for pid, parent, command in
            (line.split(None, 2) for line in rows.stdout.split("\n") if len(line.split(None, 2)) == 3)]


class InstalledHome(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="app worker ")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name).resolve()
        share = "Library/Application Support" if sys.platform == "darwin" else ".local/share"
        self.data = self.home / share / "elastos"
        (self.data / "bin").mkdir(mode=0o700, parents=True)
        self.runtime = self.home / ".local/bin/elastos"
        self.runtime.parent.mkdir(mode=0o700, parents=True)
        shutil.copyfile(BIN / "elastos", self.runtime)
        self.runtime.chmod(0o700)
        # One marker per test feature: the last two change the worker's limits.
        for program in ("elastos", WORKER):
            for marker in (b"injected v2 task panic", b"elastos-worker-stop-grace",
                           b"elastos-worker-stop-test-fuel"):
                self.assertNotIn(marker, (BIN / program).read_bytes(),
                                 f"{program} was built with test features")
        fixture = load("holder-canary-fixture")
        platform = fixture.component_platform()
        self.worker_digest = hashlib.sha256((BIN / WORKER).read_bytes()).hexdigest()
        template = json.loads((ROOT / "components.json").read_text())
        manifest = {"external": {}, "profiles": {}, "capsules": {}}
        for name in (WORKER, "localhost-provider", "did-provider"):
            target = self.data / "bin" / name
            shutil.copyfile(BIN / name, target)
            target.chmod(0o700)
            row = template["external"][name]
            row["platforms"] = {platform: {**row["platforms"][platform],
                                "checksum": "sha256:" + hashlib.sha256(target.read_bytes()).hexdigest(),
                                "size": target.stat().st_size}}
            manifest["external"][name] = row
        # The app is part of the signed release, as every shipped app is.
        self.folder = self.data / "capsules" / NAME
        self.folder.mkdir(mode=0o700, parents=True)
        for name in ("capsule.json", f"{NAME}.component.wasm"):
            shutil.copyfile(APP / name, self.folder / name)
        installed = {"install_path": f"capsules/{NAME}"}
        manifest["external"][NAME] = {**installed, "platforms": {platform: dict(installed)}}
        (self.data / "components.json").write_text(json.dumps(manifest))
        (self.data / "config.toml").write_text('dev_mode = false\ncarrier_bind_addr = "127.0.0.1:0"\n')
        (self.data / "config.toml").chmod(0o600)
        # The release's throwaway publisher signs the app's content as well.
        self.key, prepare = self.home / "publisher.key", fixture.prepare_installed_components

        def keep_key(data, **options):
            shutil.copyfile(data / ".ci-publisher.key", self.key)
            self.key.chmod(0o600)
            return prepare(data, **options)

        fixture.prepare_installed_components = keep_key
        fixture.sign_install(self.home, self.data, self.runtime, lambda _home: self.environment())
        self.accept_app()

    def environment(self):
        return {"PATH": os.environ["PATH"], "HOME": str(self.home), "TMPDIR": str(self.home),
                "XDG_DATA_HOME": str(self.home / ".local/share"), "ELASTOS_DATA_DIR": str(self.data)}

    def cli(self, *args, stdin=b""):
        done = subprocess.run([str(self.runtime), *map(str, args)], input=stdin, capture_output=True,
                              env=self.environment(), cwd=self.home, timeout=60)
        self.assertEqual(done.returncode, 0, done.stderr.decode(errors="replace"))
        return done.stdout

    def sign(self, payload):
        return json.loads(self.cli("sign-payload", "--domain", "elastos.capsule.bundle.v1",
                                   "--key", self.key, stdin=payload))

    def accept_app(self):
        """This Home accepts the app's exact content, by its own command."""
        cid = json.loads(self.cli("stage-bundle", self.folder))["cid"]
        proof = self.home / "app.sig.json"
        proof.write_text(json.dumps({"schema": "elastos.capsule.bundle-signature/v1", "cid": cid,
                                     **self.sign(cid.encode())}))
        self.cli("stage-bundle", self.folder, "--signature", proof)

    def serve(self):
        port = load("fixture_port").own_port()
        log = open(self.home / "serve.log", "wb")
        self.addCleanup(log.close)
        self.host = subprocess.Popen(
            [str(self.runtime), "serve", "--addr", f"127.0.0.1:{port}", "--storage-path",
             str(self.data / "storage")], env=self.environment(), cwd=self.home, stdin=subprocess.DEVNULL,
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.addCleanup(self.end_host)
        self.attach("runtime-coords.json")

    def attach(self, name):
        coords = self.data / name

        def attached():
            self.assertIsNone(self.host.poll(), self.log())
            try:
                found = json.loads(coords.read_text())
                self.child = found["pid"]
                self.api, self.token = found["api_url"].rstrip("/"), None
                reply = self.http("POST", "/api/auth/attach",
                                  {"secret": found["attach_secret"], "scope": "shell"})[1]
                return reply["token"]
            except (OSError, ValueError, KeyError, TypeError):
                return None

        self.token = until("the Runtime", attached, 120)

    def end_host(self):
        self.end(self.host)

    @staticmethod
    def end(process):
        if process.poll() is None:
            process.send_signal(signal.SIGTERM)
            try:
                process.wait(20)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()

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

    def family(self):
        """Every process below this Runtime, however the launcher nests it."""
        rows = processes()
        family = {self.child}
        while True:
            more = {pid for pid, parent, _ in rows if parent in family} - family
            if not more:
                break
            family |= more
        return {pid: command for pid, _, command in rows if pid in family - {self.child}}

    def workers(self):
        """A Mac starts a private checked copy, so the bytes it runs name the
        worker. Linux hides those of a protected process, but shows the path
        it was started from. Another provider can start at any time."""
        family = self.family()
        if sys.platform == "linux":
            return {pid: command for pid, command in family.items()
                    if command.startswith(str(self.data)) and command.endswith(f"/bin/{WORKER}")}
        found = {}
        for pid, command in family.items():
            try:
                if hashlib.sha256(Path(command).read_bytes()).hexdigest() == self.worker_digest:
                    found[pid] = command
            except OSError:
                pass  # It ended, or it is another program's child.
        return found

    def assert_key_free(self, pid):
        """The worker holds three pipes and nothing of this Home."""
        facts = load("app_worker_facts")
        print(facts.report(facts.look({"the app": pid}, self.home, self.worker_digest)), flush=True)

    def assert_no_guest_here(self):
        """The Runtime has no app thread. Only a worker compiles or runs one."""
        if sys.platform == "linux":
            names = [(task / "comm").read_text().strip()
                     for task in Path(f"/proc/{self.child}/task").iterdir()]
        else:
            names = subprocess.run(["sample", str(self.child), "1", "-mayDie"],
                                   capture_output=True, text=True).stdout.splitlines()
            self.assertTrue([name for name in names if "Thread_" in name], "sample listed no thread")
        self.assertFalse([name for name in names if "component-v2" in name or "component-deadline" in name])

    def one_loss_ends_one_app(self, first, pid):
        """Only the first app ran when `pid` was found, so it is that app's
        process. Its loss ends that app; the other app and Home go on."""
        self.assertEqual(set(self.workers()), {pid})
        status, second = self.launch()
        self.assertEqual(status, 200, second)
        self.running(second["id"])
        self.assertNotEqual(first, second["id"])
        other, = set(self.workers()) - {pid}
        os.kill(pid, signal.SIGKILL)
        until("the lost app", lambda: self.app(first)["status"] == "failed")
        self.assertEqual(self.app(first)["cause"], "abnormal worker exit")
        self.assertEqual(self.app(second["id"])["status"], "running")
        self.assertEqual(set(self.workers()), {other})
        self.assertEqual(self.http("DELETE", f"/api/capsules/{second['id']}")[0] // 100, 2)
        # Home says so after the process has ended, so both are waited for.
        until("the stopped app", lambda: other not in self.workers()
              and self.app(second["id"])["status"] == "stopped")
        self.assertEqual(self.workers(), {})

    def test_an_app_runs_in_its_own_key_free_process(self):
        self.serve()
        self.assertTrue((self.data / "identity/device.key").is_file(), "this Home has a key to protect")
        self.assertEqual(self.workers(), {})
        status, first = self.launch()
        self.assertEqual(status, 200, f"{first} {self.log()}")
        self.running(first["id"])
        self.assertEqual(len(self.workers()), 1, self.family())
        pid, = self.workers()
        self.assert_key_free(pid)
        self.assert_no_guest_here()

        # The guest asked for its one resource. Home, not the worker, holds
        # that question, so the call crossed the pipe.
        def asked():
            found = self.http("GET", "/api/capability/pending")[1]
            return "bus-v2-fixture" in json.dumps(found)
        until("the app's question", asked)

        self.one_loss_ends_one_app(first["id"], pid)

        # Home's end takes its apps with it.
        status, third = self.launch()
        self.assertEqual(status, 200, third)
        self.running(third["id"])
        last, = self.workers()
        os.kill(self.host.pid, signal.SIGKILL)
        self.host.wait()
        until("the last worker to end", lambda: all(row[0] != last for row in processes()), 10)

    def copies(self):
        """The worker copies in Home's private folder, by their bytes, named as a Mac starts them."""
        return {f"/.vol/{one.stat().st_dev}/{one.stat().st_ino}": one for one in (self.data / "provider-copies").glob("*/provider")
                if hashlib.sha256(one.read_bytes()).hexdigest() == self.worker_digest}

    @unittest.skipUnless(sys.platform == "darwin", "Linux starts the checked open file and makes no copy")
    def test_a_run_of_home_has_one_checked_copy_of_the_worker(self):
        def started():
            before = set(self.workers())
            status, app = self.launch()
            self.assertEqual(status, 200, f"{app} {self.log()}")
            self.running(app["id"])
            pid, = set(self.workers()) - before
            return self.workers()[pid]

        self.serve()
        one = started()
        self.assertEqual(started(), one, "the second app has a copy of its own")
        self.assertEqual(set(self.copies()), {one})
        # Changed between two starts: refused, and a new one is made.
        copy = self.copies()[one]
        bytes_ = copy.read_bytes()
        copy.unlink()
        copy.write_bytes(bytes_[:-1] + bytes([bytes_[-1] ^ 1]))
        copy.chmod(0o500)
        new = started()
        self.assertNotEqual(new, one)
        self.assertEqual(set(self.copies()), {new})
        self.assertIn("private copy", self.log())
        # A crash leaves it. The next start removes it, before any app opens.
        os.kill(self.host.pid, signal.SIGKILL)
        self.host.wait()
        until("the workers to end", lambda: not any(command in (one, new) for _, _, command in processes()), 10)
        self.assertEqual(set(self.copies()), {new})
        self.serve()
        self.assertEqual(self.copies(), {})
        # An ordinary end leaves nothing.
        last = started()
        self.assertEqual(set(self.copies()), {last})
        self.end_host()
        self.assertEqual(self.copies(), {})

    def refused(self, why=""):
        status, reply = self.launch()
        self.assertGreaterEqual(status, 400, f"{why}: {reply}")
        self.assertIn("app_worker_unavailable", json.dumps(reply), why)
        self.assertEqual(self.workers(), {})

    def test_a_missing_or_changed_worker_refuses_the_launch(self):
        self.serve()
        worker = self.data / "bin" / WORKER
        saved = worker.read_bytes()
        for damage in ("missing", "changed"):
            if worker.exists():
                worker.unlink()
            if damage == "changed":
                worker.write_bytes(saved[:-1] + bytes([saved[-1] ^ 1]))
                worker.chmod(0o700)
            self.refused(damage)
            self.assert_no_guest_here()


if __name__ == "__main__":
    unittest.main()
