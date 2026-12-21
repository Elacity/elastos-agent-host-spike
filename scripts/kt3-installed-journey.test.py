#!/usr/bin/env python3
"""No downloads. Run: python3 scripts/kt3-installed-journey.test.py.

Extract the production definitions without starting an installed Home. The live
rows require permission to run ps; the model rows also run in restricted sandboxes.
"""
import ast
import errno
import fcntl
import json
from contextlib import suppress
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, call, patch

SCRIPT = Path(__file__).with_name('kt3-installed-journey.sh')
BODY = SCRIPT.read_text().split("<<'PY'\n", 1)[1].rsplit('\nPY', 1)[0]
NAMES = {'process_table', 'ProcessTree', 'run', 'remember_home_processes', 'prepare_work',
         'stop_home', 'cleanup_and_receipt', 'handle_signal', 'step', 'build', 'frame'}
PROGRAM = ast.parse(BODY)
DEFINITIONS = ast.Module(body=[node for node in PROGRAM.body
                              if isinstance(node, (ast.FunctionDef, ast.ClassDef))
                              and node.name in NAMES], type_ignores=[])


def production():
    ns = dict(errno=errno, os=os, signal=signal, subprocess=subprocess, tempfile=tempfile, shutil=shutil,
              time=time, suppress=suppress, sys=sys, json=json, Path=Path, fcntl=fcntl,
              env=dict(os.environ), trees=[], STOP_SIGNALS=(signal.SIGHUP, signal.SIGINT, signal.SIGTERM))
    exec(compile(DEFINITIONS, str(SCRIPT), 'exec'), ns)
    return ns


class JourneyTests(unittest.TestCase):
    def test_build_uses_private_scratch_on_checked_volume(self):
        with tempfile.TemporaryDirectory(prefix='owner space 🌱 ') as directory:
            for mode in ('warm', 'cold'):
                with self.subTest(mode=mode):
                    work = Path(directory) / mode
                    capsule = work / 'kt3-resident'
                    env = dict(TMPDIR='/other-volume', CARGO_NET_OFFLINE=str(mode == 'warm').lower())
                    if mode == 'cold':
                        env['CARGO_HOME'] = str(work / 'cargo-cache')
                    ns = production()
                    ns['build_tmpdir'] = ns['prepare_work'](work)
                    self.assertEqual(work.stat().st_mode & 0o777, 0o700)
                    ns.update(work=work, capsule=capsule, source=work, binary='elastos',
                              env=env.copy(), run=Mock(side_effect=[directory, 'built']))
                    self.assertEqual(ns['build'](), 'built')
                    ns['run'].assert_called_with('elastos', 'capsule', 'build', cwd=capsule,
                                                 env=dict(env, TMPDIR=str(work)))
                    self.assertEqual(ns['env'], env)

    def test_colon_in_home_uses_checked_cargo_scratch(self):
        with tempfile.TemporaryDirectory(prefix='owner space: 🌱 ') as directory:
            work = Path(directory) / 'journey'
            ns = production()
            ns.update(work=work, capsule=work / 'kt3-resident', source=work, binary='elastos',
                      env={}, run=Mock(side_effect=[directory, 'built']))
            with patch.object(shutil, 'disk_usage', return_value=Mock(free=6 * 1024**3)) as usage:
                ns['build_tmpdir'] = ns['prepare_work'](work)
                self.assertEqual(ns['build'](), 'built')
                usage.assert_called_once_with(Path('/tmp'))
            ns['run'].assert_called_with('elastos', 'capsule', 'build', cwd=ns['capsule'],
                                         env=dict(TMPDIR='/tmp'))

    def test_colon_in_home_refuses_short_scratch_before_build(self):
        with tempfile.TemporaryDirectory(prefix='owner: ') as directory:
            work = Path(directory) / 'journey'
            with patch.object(shutil, 'disk_usage', return_value=Mock(free=6 * 1024**3 - 1)):
                with self.assertRaisesRegex(RuntimeError, '^Cargo temporary volume needs 4 GiB plus 2 GiB reserve$'):
                    production()['prepare_work'](work)
            self.assertFalse(work.exists())

    def test_build_scratch_follows_resolved_home_path(self):
        with tempfile.TemporaryDirectory(dir='/tmp') as directory:
            root = Path(directory)
            for name in ('HOMES', 'homeDirs?#', 'Mixed Case 🌱', 'owner: one', '[::1]'):
                with self.subTest(name=name):
                    data = root / name
                    data.mkdir()
                    link = root / ('link-' + name.replace(':', '_'))
                    link.symlink_to(data, target_is_directory=True)
                    work = Path(f'{link}//./../{name}').resolve() / 'journey'
                    with patch.object(shutil, 'disk_usage', return_value=Mock(free=6 * 1024**3)):
                        scratch = production()['prepare_work'](work)
                    self.assertEqual(scratch, '/tmp' if ':' in name else str(work))

    def test_installed_build_signs_and_stages_only_the_clean_bundle(self):
        # Run the script's complete sequence with the owner and Home supplied
        # by the fixture. The build takes the real lease in a private directory.
        with tempfile.TemporaryDirectory(prefix='owner space: ') as directory:
            work = Path(directory)
            binary = work / 'bin/elastos'
            capsule = work / 'kt3-resident'
            bundle = capsule / 'dist/bundle'
            signature = work / 'bundle.sig.json'
            coords = work / 'coords.json'
            coords.write_text('{"pid": 123}')
            def command(*args, **kwargs):
                if args[0] == 'git':
                    return directory
                if args[1:3] == ('capsule', 'build'):
                    with (work / 'local-ai-heavy-build.lock').open('a') as lease:
                        with self.assertRaises(BlockingIOError):
                            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                return '{"cid":"built","signer_did":"publisher"}'
            ns = production()
            ns.update(binary=binary, source=work, work=work, env={}, build_tmpdir='/tmp', run=Mock(side_effect=command),
                      receipt=dict(steps=[]), gateway=Mock(child=Mock(pid=456)), coords_path=coords,
                      start_home=Mock(), approve=Mock(), cleanup_and_receipt=Mock(), frame=Mock(),
                      getpass=Mock(), HOME_URL='http://localhost:61883', print=Mock(),
                      http=Mock(side_effect=['{"id":"resident"}', '', 'bundle_trust_set_empty']))
            journey = ast.Module(body=[PROGRAM.body[-1]], type_ignores=[])
            exec(compile(journey, str(SCRIPT), 'exec'), ns)
            self.assertEqual(ns['run'].call_args_list, [
                call(binary, 'init', 'kt3-resident', '--type', 'bus2', cwd=work),
                call('git', '-C', work, 'rev-parse', '--path-format=absolute', '--git-common-dir'),
                call(binary, 'capsule', 'build', cwd=capsule, env=dict(TMPDIR='/tmp')),
                call(binary, 'sign-bundle', bundle, '--out', signature),
                call(binary, 'stage-bundle', bundle, '--signature', signature)])
            self.assertEqual(ns['frame'].call_count, 2)
            self.assertEqual(ns['receipt']['result'], 'passed')

    def test_frame_waits_for_both_bus2_starter_spans(self):
        heading = dict(kind='heading', level=1, spans=[dict(style='plain', text='Starter')])
        paragraph = dict(kind='paragraph', spans=[dict(style='plain', text='Presses: 0. Note: '),
                                                  dict(style='plain', text='')])
        pressed = dict(kind='paragraph', spans=[dict(style='plain', text='Presses: 1. Note: ')])
        button = dict(kind='button', action='increment', spans=[dict(style='plain', text='Add one')])
        responses = [json.dumps(dict(revision=1, nodes=nodes)) for nodes in
                     ([], [heading], [paragraph], [heading, pressed], [heading, paragraph, button])]
        ns = production()
        ns.update(http=Mock(side_effect=responses), launched=dict(id='resident'), time=Mock(), print=Mock())
        ns['frame']()
        self.assertEqual(ns['http'].call_args_list, [call('/api/apps/home/frame?app=resident')] * len(responses))
        ns['print'].assert_called_once_with(responses[-1], flush=True)

    def test_old_greeting_is_refused_after_100_frame_reads(self):
        ns = production()
        ns.update(http=Mock(return_value='{"nodes":[],"message":"Hello from Bus v2"}'),
                  launched=dict(id='resident'), time=Mock(), print=Mock())
        with self.assertRaisesRegex(RuntimeError, '^Expected Bus v2 frame missing$'):
            ns['frame']()
        self.assertEqual(ns['http'].call_count, 100)

    def test_frame_refuses_incomplete_json(self):
        ns = production()
        ns.update(http=Mock(return_value='{"nodes":['), launched=dict(id='resident'), time=Mock())
        with self.assertRaises(json.JSONDecodeError):
            ns['frame']()
        ns['http'].assert_called_once_with('/api/apps/home/frame?app=resident')


class OwnershipTests(unittest.TestCase):
    def setUp(self):
        self.ns = production()
        self.tree = self.ns['ProcessTree'].__new__(self.ns['ProcessTree'])
        self.tree.closed = False
        self.tree.pids, self.tree.groups = {91001}, {91001}
        self.tree.cleanup_notes = []
        self.tree.start_times = {}
        self.tree.child = Mock(pid=91001)
        self.tree.session_id = self.tree.child.pid
        uid = os.geteuid()
        # Each row includes the portable ps start time; getsid supplies the
        # session independently on both macOS and Linux.
        self.rows = {91001: (os.getpid(), 91001, uid, 'S', 'Thu Dec  3 10:00:00 2026'),
                     91002: (1, 91001, uid, 'S', 'Thu Dec  3 10:00:00 2026'),
                     91003: (91001, 91003, uid, 'S', 'Thu Dec  3 10:00:00 2026'),
                     91004: (91003, 91004, uid, 'S', 'Thu Dec  3 10:00:00 2026'),
                     92001: (1, 92001, uid, 'S', 'Thu Dec  3 10:00:00 2026')}
        self.sessions = dict.fromkeys(self.rows, 91001)
        self.sessions[92001] = 92001
        session_patch = patch.object(os, 'getsid', side_effect=lambda pid: self.sessions.get(pid, pid))
        session_patch.start()
        self.addCleanup(session_patch.stop)
        self.ns.update(process_table=lambda: dict(self.rows), trees=[self.tree],
                       gateway=self.tree, receipt={})

    def kill(self, group, sig):
        self.assertNotEqual(group, 92001)
        for pid, row in list(self.rows.items()):
            if row[1] == group:
                if pid == self.tree.child.pid:
                    self.rows[pid] = (*row[:3], 'Z', row[4])
                else:
                    del self.rows[pid]

    def test_self_exit_keeps_recorded_descendants_and_separate_groups(self):
        self.tree.observe()
        for pid, row in list(self.rows.items()):
            if pid in (91003, 91004):
                self.rows[pid] = (1, *row[1:])
        row = self.rows[91001]
        self.rows[91001] = (*row[:3], 'Z', row[4])
        with patch.object(os, 'killpg', side_effect=self.kill) as kill:
            self.ns['stop_home']()
        self.assertEqual({call.args[0] for call in kill.call_args_list}, {91001, 91003, 91004})
        self.tree.child.wait.assert_called_once_with(timeout=1)
        self.assertTrue(self.tree.closed)
        self.assertEqual(self.rows[92001][3], 'S')
        self.assertIn('direct children reaped', self.ns['receipt']['cleanup'])

    def test_coords_and_argv_supply_no_ownership(self):
        self.ns['coords_path'] = Mock()
        alive, groups = self.ns['remember_home_processes']()
        self.assertEqual(alive, {91001, 91002, 91003, 91004})
        self.assertEqual(groups, {91001, 91003, 91004})
        self.assertEqual(self.ns['coords_path'].mock_calls, [])

    def test_process_table_uses_macos_portable_fields(self):
        ns = production()
        with patch.object(subprocess, 'check_output', return_value=' 91001 42 91001 501 Z Thu Dec  3 10:00:00 2026\n') as ps:
            self.assertEqual(ns['process_table'](), {91001: (42, 91001, 501, 'Z', 'Thu Dec 3 10:00:00 2026')})
        self.assertEqual(ps.call_args.args[0],
                         ['ps', '-axwwo', 'pid=,ppid=,pgid=,uid=,stat=,lstart='])

    def test_self_exit_before_observation_keeps_same_group_children(self):
        del self.rows[91003]
        del self.rows[91004]
        row = self.rows[91001]
        self.rows[91001] = (*row[:3], 'Z', row[4])
        with patch.object(os, 'killpg', side_effect=self.kill) as kill:
            self.tree.stop()
        self.assertEqual({call.args[0] for call in kill.call_args_list}, {91001})
        self.assertTrue(self.tree.closed)

    def test_absent_recorded_group_supplies_no_ownership(self):
        self.tree.observe()
        del self.rows[91003]
        del self.rows[91004]
        self.tree.observe()
        self.rows[93001] = (1, 91003, os.geteuid(), 'S', 'Thu Dec  3 10:00:01 2026')
        self.assertNotIn(93001, self.tree.observe())

    def test_self_exit_before_observation_keeps_separate_group_children(self):
        for pid, row in list(self.rows.items()):
            if pid in (91003, 91004):
                self.rows[pid] = (1, *row[1:])
        row = self.rows[91001]
        self.rows[91001] = (*row[:3], 'Z', row[4])
        with patch.object(os, 'killpg', side_effect=self.kill) as kill:
            self.tree.stop()
        self.assertEqual({call.args[0] for call in kill.call_args_list}, {91001, 91003, 91004})
        self.tree.child.wait.assert_called_once_with(timeout=1)
        self.assertTrue(self.tree.closed)

    def test_zombie_leader_session_lookup_esrch_is_never_required(self):
        self.check_zombie_leader_session(ProcessLookupError(errno.ESRCH, 'No such process'))

    def test_zombie_leader_changed_session_is_never_required(self):
        self.check_zombie_leader_session(0)

    def check_zombie_leader_session(self, leader_session):
        row = self.rows[91001]
        self.rows[91001] = (*row[:3], 'Z', row[4])
        for pid in (91003, 91004):
            self.rows[pid] = (1, *self.rows[pid][1:])
        def getsid(pid):
            if pid == self.tree.child.pid:
                if isinstance(leader_session, Exception):
                    raise leader_session
                return leader_session
            return self.sessions.get(pid, pid)
        with patch.object(os, 'getsid', side_effect=getsid) as session, \
             patch.object(os, 'killpg', side_effect=self.kill) as kill:
            self.assertFalse(self.tree.running())
            self.tree.stop()
        self.assertNotIn(91001, [call.args[0] for call in session.call_args_list])
        self.assertEqual({call.args[0] for call in kill.call_args_list}, {91001, 91003, 91004})
        self.tree.child.wait.assert_called_once_with(timeout=1)
        self.assertTrue(self.tree.closed)

    def test_reused_pid_in_another_session_is_never_signalled(self):
        self.tree.observe()
        row = self.rows[91003]
        self.rows[91003] = (1, 93001, *row[2:])
        self.sessions[91003] = 93001
        with patch.object(os, 'killpg', side_effect=self.kill) as kill:
            self.tree.stop()
        self.assertNotIn(93001, {call.args[0] for call in kill.call_args_list})
        self.assertNotIn(91003, self.tree.pids)
        self.assertEqual(self.rows[91003][3], 'S')
        self.assertTrue(self.tree.closed)

    def test_changed_start_time_fails_closed_without_signalling(self):
        self.tree.observe()
        row = self.rows[91003]
        self.rows[91003] = (*row[:4], 'Thu Dec  3 10:00:01 2026')
        with patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(RuntimeError, 'Process start time changed'):
                self.tree.stop()
        self.assertNotIn(91003, self.tree.pids)
        kill.assert_not_called()
        self.tree.child.wait.assert_not_called()
        self.assertFalse(self.tree.closed)

    def test_runner_group_is_never_signalled(self):
        self.tree.observe()
        row = self.rows[91004]
        self.rows[91004] = (1, os.getpgrp(), *row[2:])
        with patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(AssertionError, 'journey process group'):
                self.tree.stop()
        kill.assert_not_called()
        self.tree.child.wait.assert_not_called()

    def test_runner_group_is_checked_immediately_before_signalling(self):
        members = {91001: self.rows[91001]}
        # The runner's group can change after observe() checked its snapshot.
        with patch.object(self.tree, 'observe', return_value=members), \
             patch.object(os, 'getpgrp', return_value=91001), \
             patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(AssertionError, 'journey process group'):
                self.tree.stop()
        kill.assert_not_called()
        self.tree.child.wait.assert_not_called()

    def test_changed_leader_group_fails_closed(self):
        row = self.rows[91001]
        self.rows[91001] = (row[0], 92001, *row[2:])
        with patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(AssertionError, 'expected process group'):
                self.tree.stop()
        kill.assert_not_called()
        self.tree.child.wait.assert_not_called()

    def test_eperm_on_exiting_group_keeps_cleaning_other_groups(self):
        def exiting(group, sig):
            self.kill(group, sig)
            if group == 91001:
                raise PermissionError(errno.EPERM, 'Operation not permitted')
        with patch.object(os, 'killpg', side_effect=exiting) as kill:
            self.ns['stop_home']()
        self.assertEqual({call.args[0] for call in kill.call_args_list}, {91001, 91003, 91004})
        self.assertTrue(self.tree.closed)
        self.assertIn('EPERM', self.ns['receipt']['cleanup_notes'][0])

    def test_eperm_with_survivors_still_fails_cleanup(self):
        with patch.object(os, 'killpg', side_effect=PermissionError(errno.EPERM, 'denied')), \
             patch.object(time, 'monotonic', side_effect=range(0, 100, 10)):
            with self.assertRaisesRegex(RuntimeError, 'surviving PIDs:'):
                self.ns['stop_home']()
        self.assertTrue(self.ns['receipt']['cleanup_notes'])
        self.tree.child.wait.assert_not_called()

    def test_survivor_is_reported_and_leader_stays_unreaped(self):
        with patch.object(os, 'killpg'), patch.object(time, 'monotonic', side_effect=range(0, 100, 10)):
            with self.assertRaisesRegex(RuntimeError, 'surviving PIDs: 91001, 91002, 91003, 91004'):
                self.ns['stop_home']()
        self.assertIn('91003', self.ns['receipt']['cleanup'])
        self.tree.child.wait.assert_not_called()

    def test_unreaped_descendant_is_reported(self):
        del self.rows[91003]
        del self.rows[91004]
        row = self.rows[91001]
        self.rows[91001] = (*row[:3], 'Z', row[4])
        row = self.rows[91002]
        self.rows[91002] = (*row[:3], 'Z', row[4])
        with patch.object(os, 'waitpid', side_effect=ChildProcessError), \
             patch.object(time, 'monotonic', side_effect=range(0, 100, 10)):
            with self.assertRaisesRegex(RuntimeError, 'unreaped descendant PIDs: 91002'):
                self.ns['stop_home']()
        self.tree.child.wait.assert_not_called()

    def test_all_stop_signals_raise_exit_and_ignore_repeated_signals(self):
        for sig in self.ns['STOP_SIGNALS']:
            with patch.object(signal, 'signal') as install:
                with self.assertRaises(SystemExit) as result:
                    self.ns['handle_signal'](sig, None)
            self.assertEqual(result.exception.code, 128 + sig)
            self.assertEqual([call.args for call in install.call_args_list],
                             [(s, signal.SIG_IGN) for s in self.ns['STOP_SIGNALS']])

    def test_receipt_written_on_cleanup_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            self.ns.update(cleaned_up=False, work=Path(directory),
                           receipt=dict(started_at=time.time(), result='passed', steps=[]))
            with patch.object(os, 'killpg'), patch.object(signal, 'signal'), \
                 patch.object(time, 'monotonic', side_effect=range(0, 100, 10)):
                with self.assertRaises(RuntimeError):
                    self.ns['cleanup_and_receipt']()
            receipt = __import__('json').loads((Path(directory) / 'receipt.json').read_text())
            self.assertEqual(receipt['result'], 'cleanup_failed')
            self.assertIn('91003', receipt['cleanup'])

    def test_interrupted_command_is_stopped_before_exit(self):
        for interruption in (RuntimeError('command failed'), SystemExit(130),
                             SystemExit(143), SystemExit(129)):
            tree = Mock()
            tree.running.side_effect = interruption
            def spawn(*args, **kw):
                self.ns['trees'].append(tree)
                return tree
            self.ns['ProcessTree'] = spawn
            with self.assertRaises(type(interruption)):
                self.ns['run']('fixture-command')
            tree.stop.assert_called_once_with()

    def test_spawn_registers_child_before_unblocking_signals(self):
        ns = production()
        child = Mock(pid=91001)
        def mask(how, signals):
            if how == signal.SIG_SETMASK:
                self.assertEqual(ns['trees'][0].child, child)
                self.assertEqual(ns['trees'][0].pids, {91001})
                self.assertEqual(ns['trees'][0].groups, {91001})
            return set()
        with patch.object(signal, 'pthread_sigmask', side_effect=mask), \
             patch.object(subprocess, 'Popen', return_value=child) as spawn, \
             patch.object(os, 'getsid', return_value=child.pid) as session:
            tree = ns['ProcessTree'](['fixture-command'])
        self.assertEqual(ns['trees'], [tree])
        self.assertTrue(spawn.call_args.kwargs['start_new_session'])
        self.assertEqual(tree.session_id, child.pid)
        session.assert_called_once_with(child.pid)

    def test_spawn_rejects_live_leader_without_expected_session(self):
        for lookup in (92001, ProcessLookupError(errno.ESRCH, 'No such process')):
            ns = production()
            ns['process_table'] = Mock(return_value=self.rows)
            child = Mock(pid=91001)
            with self.subTest(lookup=lookup), patch.object(subprocess, 'Popen', return_value=child), \
                 patch.object(os, 'getsid', side_effect=[lookup]), patch.object(os, 'killpg') as kill:
                with self.assertRaisesRegex(AssertionError, '^Spawn did not create the expected session$'):
                    ns['ProcessTree'](['fixture-command'])
                ns['process_table'].assert_called_once_with()
                os.getsid.assert_called_once_with(child.pid)
                kill.assert_not_called()
                child.wait.assert_not_called()
                self.assertEqual(ns['trees'][0].child, child)
                self.assertEqual(ns['trees'][0].start_times, {})

    def test_spawn_accepts_only_an_owned_zombie_when_session_is_unavailable(self):
        row = self.rows[91001]
        self.rows = {91001: (*row[:3], 'Z', row[4])}
        for lookup in (ProcessLookupError(errno.ESRCH, 'No such process'), 0):
            with self.subTest(lookup=lookup), patch.object(subprocess, 'Popen', return_value=Mock(pid=91001)), \
                 patch.object(os, 'getsid', side_effect=[lookup]), patch.object(os, 'killpg') as kill:
                tree = self.ns['ProcessTree'](['fixture-command'])
                self.assertEqual(tree.start_times, {91001: row[4]})
                tree.stop()
                tree.child.wait.assert_called_once_with(timeout=1)
                kill.assert_not_called()

    def test_spawn_rejects_a_zombie_in_the_wrong_group(self):
        row = self.rows[91001]
        self.rows[91001] = (row[0], 92001, row[2], 'Z', row[4])
        with patch.object(subprocess, 'Popen', return_value=self.tree.child), \
             patch.object(os, 'getsid', side_effect=ProcessLookupError), patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(AssertionError, '^Spawn did not create the expected process group$'):
                self.ns['ProcessTree'](['fixture-command'])
            kill.assert_not_called()

    def test_spawn_requires_the_same_user_when_the_leader_exits(self):
        row = self.rows[91001]
        self.rows[91001] = (*row[:2], row[2] + 1, 'Z', row[4])
        with patch.object(subprocess, 'Popen', return_value=self.tree.child), \
             patch.object(os, 'getsid', return_value=0), patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(AssertionError, '^Lost direct child ownership$'):
                self.ns['ProcessTree'](['fixture-command'])
            kill.assert_not_called()


class LiveProcessTests(unittest.TestCase):
    def test_gateway_self_exit_with_provider_and_grandchild(self):
        for separate_group in (False, True):
            with self.subTest(separate_group=separate_group):
                self.check_tree(separate_group)

    def test_unobserved_self_exit_with_separate_group_child(self):
        ns = production()
        try:
            ns['process_table']()
        except (OSError, subprocess.CalledProcessError) as error:
            self.fail(f'Live process proof requires ps permission: {error}')
        # The parent waits for its child's PID using a pipe, then exits before
        # the runner observes any members.
        # The runner makes its first observe() call inside stop().
        provider = """import os, time
os.setpgid(0, 0)
print(os.getpid(), flush=True)
os.close(1)
time.sleep(120)
"""
        gateway = """import subprocess, sys
child = subprocess.Popen([sys.executable, '-c', sys.argv[1]], stdout=subprocess.PIPE, text=True)
print(child.stdout.readline().strip(), flush=True)
sys.exit(7)
"""
        with tempfile.TemporaryFile(mode='w+') as output:
            tree = ns['ProcessTree']([sys.executable, '-c', gateway, provider], stdout=output)
            try:
                deadline = time.monotonic() + 10
                while True:
                    rows = ns['process_table']()
                    if 'Z' in rows[tree.child.pid][3]:
                        break
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(.02)
                output.seek(0)
                provider_pid = int(output.read().strip())
                self.assertEqual(tree.pids, {tree.child.pid})
                self.assertEqual(rows[provider_pid][1], provider_pid)
                self.assertEqual(os.getsid(provider_pid), tree.child.pid)
                tree.stop()
            finally:
                tree.stop()
            self.assertEqual(tree.child.returncode, 7)
            rows = ns['process_table']()
            self.assertNotIn(tree.child.pid, rows)
            self.assertNotIn(provider_pid, rows)
            self.assertTrue(tree.closed)

    def check_tree(self, separate_group):
        ns = production()
        try:
            ns['process_table']()
        except (OSError, subprocess.CalledProcessError) as error:
            self.fail(f'Live process proof requires ps permission: {error}')
        with tempfile.TemporaryDirectory() as directory:
            # A handshake lets the runner observe parent links before the
            # gateway exits. After reparenting, recorded ownership is retained.
            provider = '''import os, signal, subprocess, sys, time
from pathlib import Path
if sys.argv[2] == 'True': os.setpgid(0, 0)
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(120)'])
def stop(*_):
    child.wait(timeout=10)
    sys.exit(0)
signal.signal(signal.SIGTERM, stop)
pidfile = Path(sys.argv[1])
temporary = pidfile.with_suffix('.tmp')
temporary.write_text(str(os.getpid()) + ' ' + str(child.pid))
os.replace(temporary, pidfile)
while True: time.sleep(.05)
'''
            gateway = '''import subprocess, sys, time
from pathlib import Path
subprocess.Popen([sys.executable, '-c', sys.argv[1], sys.argv[2], sys.argv[3]])
while not Path(sys.argv[2] + '.exit').exists(): time.sleep(.01)
sys.exit(7)
'''
            pidfile = Path(directory) / 'pids'
            tree = ns['ProcessTree']([sys.executable, '-c', gateway, provider,
                                      str(pidfile), str(separate_group)])
            pids = []
            try:
                deadline = time.monotonic() + 10
                while not pidfile.exists():
                    tree.observe()
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(.02)
                pids = [int(pid) for pid in pidfile.read_text().split()]
                self.assertEqual(len(pids), 2)
                self.assertEqual(len(set(pids)), 2)
                members = tree.observe()
                self.assertTrue(set(pids).issubset(members))
                self.assertEqual(members[pids[0]][1], pids[0] if separate_group else tree.child.pid)
                Path(str(pidfile) + '.exit').touch()
                while tree.running():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(.02)
                self.assertTrue(set(pids).issubset(tree.observe()))
            finally:
                tree.stop()
            self.assertEqual(tree.child.returncode, 7)
            rows = ns['process_table']()
            self.assertFalse([pid for pid in pids if pid in rows and 'Z' not in rows[pid][3]])
            self.assertTrue(tree.closed)


if __name__ == '__main__':
    unittest.main(verbosity=2)
