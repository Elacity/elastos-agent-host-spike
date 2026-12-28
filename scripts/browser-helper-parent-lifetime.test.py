#!/usr/bin/env python3
"""Real VM-control autostart path: adapter loss stops its isolated helper group."""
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

ROOT = Path(__file__).resolve().parents[1]


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def worker(directory, spawn_only=False, provider=False, inherited=False, node=None):
    def write_launcher(path, text):
        if provider and sys.platform == "linux":
            # The confined provider can create a private executable in its
            # scratch directory. It has no general chmod permission.
            with open(path, "x", opener=lambda name, flags: os.open(name, flags, 0o700)) as out:
                out.write(text)
        else:
            path.write_text(text)
            path.chmod(0o700)

    # A shell starts its background jobs with SIGINT ignored. A Runtime hears it; behind
    # browser-helper-owner.py (inherited) the owner has to see to that.
    if not inherited and signal.getsignal(signal.SIGINT) is signal.SIG_IGN:
        signal.signal(signal.SIGINT, signal.default_int_handler)
    directory = Path(directory)
    if provider or inherited:
        reader = int(os.environ["ELASTOS_UPDATE_PARENT_PIPE"].split(":")[0])
    else:
        reader, writer = os.pipe()  # writer remains with this Runtime stand-in
    stat = os.fstat(reader)
    if node is None:
        node = shutil.which("node")
    service = directory / "service"
    control = directory / "control.sock"
    listen = probe = ""
    if spawn_only:
        helper = directory / "helper.mjs"
        if provider and sys.platform == "linux":
            # Keep the launcher alive through bind and the first request,
            # as in the supervisor's real control service startup.
            listen = f"""
import http from 'node:http';
const server = http.createServer((request, response) => {{
  request.resume();
  response.setHeader('Connection', 'close');
  response.end(JSON.stringify({{pid: process.pid}}));
  server.close();
}});
await new Promise((resolve, reject) =>
  server.once('error', reject).listen({json.dumps(str(control))}, resolve));
"""
            probe = f"""
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import {{setTimeout as delay}} from 'node:timers/promises';
import {{postJsonOverUnix}} from '{ROOT}/scripts/browser-vm-engine-supervisor.mjs';
const other = {json.dumps(str(directory / "other.sock"))};
await assert.rejects(new Promise((resolve, reject) =>
  net.createServer().once('error', reject).listen(other, resolve)), {{code: 'EACCES'}});
await assert.rejects(postJsonOverUnix(other, '/status', {{}}, 1000), {{code: 'EACCES'}});
const pidFile = {json.dumps(str(directory / "helper.pid"))};
const deadline = Date.now() + 3000;
while (!fs.existsSync(pidFile) && Date.now() < deadline) await delay(20);
const reply = await postJsonOverUnix({json.dumps(str(control))}, '/status', {{}}, 1000);
assert.equal(reply.pid, Number(fs.readFileSync(pidFile, 'utf8')));
"""
        helper.write_text(f"""import fs from 'node:fs';
import {{watchParentPipe}} from '{ROOT}/scripts/browser-vm-control-service.mjs';
watchParentPipe(() => {{ fs.writeFileSync('{directory}/clean-stop', 'clean'); process.exit(0); }}, 1000);
{listen}fs.writeFileSync('{directory}/helper.pid.new', String(process.pid));
fs.renameSync('{directory}/helper.pid.new', '{directory}/helper.pid');
setInterval(() => {{}}, 1000);
""")
        write_launcher(service, f'#!/bin/sh\nexec "{node}" "{helper}"\n')
    else:
        write_launcher(service, f'#!/bin/sh\nexec "{node}" "{ROOT}/scripts/browser-vm-control-service.mjs"\n')
    launcher = directory / "launcher"
    write_launcher(launcher, "#!/bin/sh\nexit 1\n")  # prewarm starts no guest VM
    environment = {
        **os.environ,
        "ELASTOS_UPDATE_PARENT_PIPE": f"{reader}:{stat.st_dev}:{stat.st_ino}",
        "ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE": "1",
        "ELASTOS_BROWSER_VM_CONTROL_SERVICE": str(service),
        "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": str(launcher),
        "ELASTOS_BROWSER_VM_CONTROL_SOCKET": str(control),
        "ELASTOS_BROWSER_VM_DATA_DIR": str(directory),
        "ELASTOS_BROWSER_VM_ROOT": str(directory / "vms"),
    }
    command = [node, str(ROOT / "scripts/browser-vm-engine-supervisor.mjs")]
    if spawn_only:
        # Exercise the production spawn and EOF watcher. The confined Linux
        # provider also checks the configured control stream before readiness.
        command = [node, "--input-type=module", "-e", f"""
import {{startLocalVmControlService}} from '{ROOT}/scripts/browser-vm-engine-supervisor.mjs';
startLocalVmControlService({{controlSocket:'{directory}/control.sock', dataDir:'{directory}',
  platform:process.platform+'-'+process.arch, root:'{directory}/vms'}});
{probe}"""]
    result = subprocess.run(
        command,
        env=environment, pass_fds=(reader,), capture_output=True, text=True, timeout=15,
    )
    if result.returncode:
        log = directory / "logs/browser-vm-control-service.log"
        raise RuntimeError(result.stderr + (log.read_text() if log.exists() else ""))
    if spawn_only:
        deadline = time.monotonic() + 3
        while not (directory / "helper.pid").exists():
            if time.monotonic() >= deadline:
                raise RuntimeError("helper did not start")
            time.sleep(0.05)
        pid = int((directory / "helper.pid").read_text())
    else:
        ready = json.loads(result.stdout)
        pid = ready["control_status"]["pid"]
    # The transient engine launcher has exited; the adapter still owns the helper.
    assert alive(pid), "control service stopped before its owner"
    # Whoever waits for the file reads it at once, so it appears whole.
    (directory / "ready.json.new").write_text(json.dumps({"helper": pid}))
    os.replace(directory / "ready.json.new", directory / "ready.json")
    if inherited:
        os.read(reader, 1)
    elif provider:
        for line in sys.stdin:
            request = json.loads(line)
            print('{"status":"ok"}', flush=True)
            if request["op"] == "shutdown":
                break
    else:
        while True:
            time.sleep(1)


class BrowserHelperLifetime(unittest.TestCase):
    def test_provider_uses_the_named_node_for_both_launches(self):
        with tempfile.TemporaryDirectory() as directory:
            node = Path(directory) / "fixture-node"
            node.write_text("#!/bin/sh\necho 'fixture node startup error' >&2\nexit 1\n")
            node.chmod(0o700)
            result = subprocess.run(
                [sys.executable, "-S", __file__, "--provider", directory, str(node)],
                env={**os.environ, "PATH": "", "ELASTOS_UPDATE_PARENT_PIPE": "0"},
                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("RuntimeError: fixture node startup error", result.stderr)
            self.assertIn(f'exec "{node}" ', (Path(directory) / "service").read_text())

    def test_real_spawn_stops_after_term_int_and_crash(self):
        self.check_parent_loss(spawn_only=True)

    def test_real_autostart_stops_after_term_int_and_crash(self):
        self.check_parent_loss(spawn_only=False)

    def test_main_runs_through_symlink(self):
        for script in ("browser-vm-control-service.mjs", "browser-vm-engine-supervisor.mjs"):
            with self.subTest(script=script), tempfile.TemporaryDirectory(prefix="browser-main-") as directory:
                link = Path(directory) / "entry.mjs"
                link.symlink_to(ROOT / "scripts" / script)
                result = subprocess.run([shutil.which("node"), str(link), "--invalid-option"],
                                        capture_output=True, text=True, timeout=5)
                self.assertNotEqual(result.returncode, 0, "symlink entry silently skipped main")
                self.assertTrue(result.stderr, "main must report its invalid input")

    def test_shared_smoke_owner_stops_real_spawn(self):
        self.check_parent_loss(spawn_only=True, wrapped=True)

    def check_parent_loss(self, spawn_only, wrapped=False):
        for stop_signal, started_with in ((signal.SIGTERM, signal.SIG_DFL), (signal.SIGINT, signal.SIG_DFL),
                                          (signal.SIGINT, signal.SIG_IGN), (signal.SIGKILL, signal.SIG_DFL)):
            with self.subTest(signal=stop_signal, started_with=started_with), tempfile.TemporaryDirectory(prefix="browser-owner-", dir="/tmp") as directory:
                command = [sys.executable, __file__, "--spawn-worker" if spawn_only else "--worker", directory]
                if wrapped:
                    command = [sys.executable, str(ROOT / "scripts/browser-helper-owner.py"),
                               sys.executable, __file__, "--owned-worker", directory]
                parent = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
                                          preexec_fn=lambda: signal.signal(signal.SIGINT, started_with))
                helper = None
                try:
                    ready = Path(directory) / "ready.json"
                    deadline = time.monotonic() + 20
                    while not ready.exists():
                        if parent.poll() is not None:
                            self.fail(f"autostart failed: {parent.stderr.read()}")
                        self.assertLess(time.monotonic(), deadline, "autostart timed out")
                        time.sleep(0.05)
                    helper = json.loads(ready.read_text())["helper"]
                    parent.send_signal(stop_signal)
                    parent.wait(timeout=3)
                    deadline = time.monotonic() + 5
                    while alive(helper) and time.monotonic() < deadline:
                        time.sleep(0.05)
                    self.assertFalse(alive(helper), f"helper {helper} survived adapter {stop_signal}")
                    self.assertFalse((Path(directory) / "control.sock").exists(), "owned socket remains")
                    if spawn_only:
                        self.assertTrue((Path(directory) / "clean-stop").exists(), "normal stop callback was skipped")
                finally:
                    if parent.poll() is None:
                        parent.kill()
                    parent.wait(timeout=3)
                    parent.stderr.close()
                    if helper and alive(helper):
                        os.killpg(helper, signal.SIGKILL)


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        worker(sys.argv[2], spawn_only=True, provider=True, node=sys.argv[3])
    elif len(sys.argv) == 3 and sys.argv[1] in ("--worker", "--spawn-worker", "--provider", "--owned-worker"):
        worker(sys.argv[2], spawn_only=sys.argv[1] != "--worker", provider=sys.argv[1] == "--provider", inherited=sys.argv[1] == "--owned-worker")
    else:
        unittest.main()
