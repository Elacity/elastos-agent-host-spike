"""Regression checks for all mutation-plant anchors."""
import json
import os
import re
import runpy
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

# The fixture cargo is a Python script, and the driver's one timeout also
# bounds the baseline run. On a loaded machine an interpreter start can take
# over a second, so the fast paths get ten. The timeout modes sleep 300 s:
# they always reach the limit, and a driver that fails to kill them outlasts
# DRIVER_WAIT. A driver run holds at most two such limits, with a
# second for each group kill.
PLANT_TIMEOUT = '10'
DRIVER_WAIT = 60


class CurrentPlantAnchors(unittest.TestCase):
    def test_every_plant_targets_current_source(self):
        here = Path(__file__).resolve().parent
        repo = here.parents[5]
        plants = runpy.run_path(str(here / 'engine_owner_plants.py'))['PLANTS']
        required = {
            'r33-hosted-prune', 'r27-start-vacant-slot', 'r27-prune-sockets',
            'r27-prune-admitted', 'r27-refresh-vacant-slot', 'engine-netns-confirm',
        }
        self.assertTrue(required.issubset({plant['name'] for plant in plants}))
        sources = {}
        for plant in plants:
            name = plant['name']
            crate = ('capsules/model-provider' if plant['provider'] else
                     'elastos/crates/elastos-server' if plant.get('server') else
                     'elastos/crates/elastos-runtime')
            if crate not in sources:
                sources[crate] = '\n'.join(
                    path.read_text() for path in sorted((repo / crate / 'src').rglob('*.rs'))
                )
            symbol = plant['test'].rsplit('::', 1)[-1]
            self.assertRegex(sources[crate], r'\bfn\s+' + re.escape(symbol) + r'\s*\(',
                             (name, crate, plant['test']))
            if name in required:
                self.assertEqual(len(plant['edits']), 1, name)
            for path, old, _new in plant['edits']:
                self.assertEqual((repo / path).read_text().count(old), 1, (name, path, old))


class PlantProcessSafety(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.source = self.root / 'capsules/model-provider/src/local_llama.rs'
        self.source.parent.mkdir(parents=True)
        self.source.write_text('    if let Some(socket) = engines.get(id) {\n')
        self.git('init', '-q')
        self.git('add', '.')
        self.git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test',
                 'commit', '-qm', 'fixture')
        # Preserve pre-existing dirty bytes, as in an operator's working tree.
        self.source.write_text(self.source.read_text() + '// operator edit\n')
        self.original = self.source.read_bytes()
        self.before = self.git('diff', '--', str(self.source))
        self.marker = self.root / 'started'
        self.heartbeat = self.root / 'heartbeat'
        cargo = self.root / 'cargo'
        cargo.write_text('#!' + sys.executable + '\n' + r'''
import os, pathlib, signal, subprocess, sys, time
assert not {signal.SIGTERM, signal.SIGINT, signal.SIGHUP}.intersection(
    signal.pthread_sigmask(signal.SIG_BLOCK, []))
root = pathlib.Path(__file__).parent
mode = os.environ.get('PLANT_FIXTURE_MODE')
if mode == 'baseline-timeout' or (mode == 'restored-timeout' and (root / 'started').exists()):
    time.sleep(300)  # far past DRIVER_WAIT: only the driver's kill ends this run
source = root / 'capsules/model-provider/src/local_llama.rs'
if 'engines.remove(id); return Ok(())' not in source.read_text():
    if mode == 'baseline-change':
        source.write_text(source.read_text() + '// unexpected cargo edit\n')
        sys.exit(1)
    print('1 passed;')
    sys.exit(0)
if mode != 'compile-timeout':
    # Cargo prints this line when the planted test binary starts its one test.
    print('running 1 test', flush=True)
child = subprocess.Popen([sys.executable, '-c', """
import pathlib, signal, sys, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
while True:
    pathlib.Path(sys.argv[1]).write_text(str(time.monotonic()))
    time.sleep(.02)
""", str(root / 'heartbeat')])
(root / 'started').write_text(str(os.getpid()) + ':' + str(child.pid))
while True:
    time.sleep(1)
''')
        cargo.chmod(0o755)
        lease = self.root / 'lease'
        lease.touch()
        driver = Path(__file__).with_name('engine_owner_plants.py')
        self.command = [sys.executable, str(driver), '--repo', str(self.root),
                        '--lease', str(lease), '--output', str(self.root / 'logs'),
                        '--plant-timeout', PLANT_TIMEOUT, 'timeout']
        self.env = dict(os.environ, PATH=str(self.root) + os.pathsep + os.environ['PATH'])

    def git(self, *args):
        return subprocess.check_output(['git', '-C', str(self.root), *args],
                                       stderr=subprocess.STDOUT)

    def wait_for(self, predicate, proc):
        deadline = time.monotonic() + DRIVER_WAIT
        while not predicate():
            self.assertIsNone(proc.poll(), 'driver exited before plant started')
            self.assertLess(time.monotonic(), deadline, 'plant did not start')
            time.sleep(.02)

    def assert_restored_and_stopped(self):
        self.assertEqual(self.source.read_bytes(), self.original)
        self.assertEqual(self.git('diff', '--', str(self.source)), self.before)
        # A surviving grandchild keeps updating this file, even if cargo exits.
        before = self.heartbeat.read_bytes()
        time.sleep(.15)
        self.assertEqual(self.heartbeat.read_bytes(), before, 'grandchild still running')
        leader = int(self.marker.read_text().split(':')[0])
        with self.assertRaises(ProcessLookupError):
            os.kill(leader, 0)

    def launch(self):
        proc = subprocess.Popen(self.command, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT)
        def cleanup():
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            if self.marker.exists():
                try:
                    os.killpg(int(self.marker.read_text().split(':')[0]), signal.SIGKILL)
                except ProcessLookupError:
                    pass
            proc.stdout.close()
        self.addCleanup(cleanup)
        return proc

    def test_timeout_caught_restores_file_and_kills_grandchild(self):
        proc = self.launch()
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 0, output)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results, [dict(name='timeout', result='caught (timed out after ' + PLANT_TIMEOUT + ' s)')])
        self.assert_restored_and_stopped()

    def test_timeout_before_test_start_is_invalid(self):
        self.env['PLANT_FIXTURE_MODE'] = 'compile-timeout'
        proc = self.launch()
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 1, output)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results, [dict(
            name='timeout', result='INVALID: timed out after ' + PLANT_TIMEOUT + ' s before test start')])
        self.assert_restored_and_stopped()

    def test_unknown_plant_name_is_refused(self):
        result = subprocess.run(self.command + ['no-such-plant'], env=self.env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=DRIVER_WAIT)
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn(b'unknown plant name: no-such-plant', result.stdout)
        self.assertEqual(self.source.read_bytes(), self.original)
        self.assertFalse(self.marker.exists())
        self.assertFalse((self.root / 'logs/results.json').exists())

    def other_host_only_plant(self):
        driver = Path(__file__).with_name('engine_owner_plants.py')
        plants = runpy.run_path(str(driver))['PLANTS']
        here = {plant['name'] for plant in plants if sys.platform in plant['hosts']}
        return plants, next(plant['name'] for plant in plants if plant['name'] not in here)

    def test_host_excluded_plant_is_recorded_not_run(self):
        _plants, excluded = self.other_host_only_plant()
        self.command.append(excluded)
        proc = self.launch()
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 0, output)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results, [
            dict(name=excluded, result='NOT RUN: host ' + sys.platform),
            dict(name='timeout', result='caught (timed out after ' + PLANT_TIMEOUT + ' s)')])
        self.assert_restored_and_stopped()

    def test_only_host_excluded_plants_selects_nothing(self):
        _plants, excluded = self.other_host_only_plant()
        command = self.command[:-1] + [excluded]
        result = subprocess.run(command, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=DRIVER_WAIT)
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn(b'no plants selected', result.stdout)

    def test_dual_host_plant_that_ran_has_no_not_run_row(self):
        plants, _excluded = self.other_host_only_plant()
        rows = [plant for plant in plants if plant['name'] == 'runtime-death']
        self.assertEqual(sorted(host for plant in rows for host in plant['hosts']),
                         ['darwin', 'linux'])
        ran = next(plant for plant in rows if sys.platform in plant['hosts'])
        for path, old, _new in ran['edits']:
            target = self.root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(old + '\n')
        command = self.command[:-1] + ['runtime-death']
        # The fixture cargo passes every test that is not the local_llama plant.
        result = subprocess.run(command, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=DRIVER_WAIT)
        self.assertEqual(result.returncode, 1, result.stdout)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results, [dict(name='runtime-death', result='SURVIVED')])

    def test_baseline_timeout_is_blocked(self):
        self.env['PLANT_FIXTURE_MODE'] = 'baseline-timeout'
        proc = self.launch()
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 1, output)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results, [dict(name='timeout', result='BLOCKED: baseline timed out after ' + PLANT_TIMEOUT + ' s')])
        self.assertEqual(self.source.read_bytes(), self.original)
        self.assertFalse(self.marker.exists())

    def test_restored_timeout_is_invalid(self):
        self.env['PLANT_FIXTURE_MODE'] = 'restored-timeout'
        proc = self.launch()
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 1, output)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results[-1], dict(name='timeout-restored',
                         result='INVALID: restored baseline timed out after ' + PLANT_TIMEOUT + ' s'))
        self.assert_restored_and_stopped()

    def test_diff_mismatch_after_failed_baseline_fails_loudly(self):
        self.env['PLANT_FIXTURE_MODE'] = 'baseline-change'
        proc = self.launch()
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 1, output)
        results = json.loads((self.root / 'logs/results.json').read_text())
        self.assertEqual(results[0]['result'], 'BLOCKED: baseline failed')
        message = 'INVALID: git diff mismatch: capsules/model-provider/src/local_llama.rs'
        self.assertEqual(results[-1]['result'], message)
        self.assertIn(message.encode(), output)

    def test_timeout_requires_positive_finite_seconds(self):
        for value in ('0', '-1', 'nan', 'inf', '-inf'):
            with self.subTest(value=value):
                command = self.command.copy()
                command[command.index('--plant-timeout') + 1] = value
                result = subprocess.run(command, env=self.env, stdout=subprocess.PIPE,
                                        stderr=subprocess.STDOUT, timeout=DRIVER_WAIT)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertEqual(self.source.read_bytes(), self.original)
                self.assertFalse(self.marker.exists())

    def test_sigterm_restores_file_and_kills_grandchild(self):
        self.command[self.command.index('--plant-timeout') + 1] = '30'
        proc = self.launch()
        self.wait_for(lambda: self.marker.exists() and self.heartbeat.exists(), proc)
        self.assertIn(b'engines.remove(id); return Ok(())', self.source.read_bytes())
        proc.send_signal(signal.SIGTERM)
        output = proc.communicate(timeout=DRIVER_WAIT)[0]
        self.assertEqual(proc.returncode, 128 + signal.SIGTERM, output)
        self.assert_restored_and_stopped()


if __name__ == '__main__':
    unittest.main()
