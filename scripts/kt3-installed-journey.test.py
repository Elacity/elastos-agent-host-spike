#!/usr/bin/env python3
"""No downloads. Run: python3 scripts/kt3-installed-journey.test.py.

Extract the production definitions without starting an installed Home. The live
rows require permission to run ps; the model rows also run in restricted sandboxes.
"""
import ast
from contextlib import suppress
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

SCRIPT = Path(__file__).with_name('kt3-installed-journey.sh')
BODY = SCRIPT.read_text().split("<<'PY'\n", 1)[1].rsplit('\nPY', 1)[0]
NAMES = {'process_table', 'ProcessTree', 'run', 'remember_home_processes',
         'stop_home', 'cleanup_and_receipt', 'handle_signal', 'step'}
DEFINITIONS = ast.Module(body=[node for node in ast.parse(BODY).body
                              if isinstance(node, (ast.FunctionDef, ast.ClassDef))
                              and node.name in NAMES], type_ignores=[])


def production():
    ns = dict(os=os, signal=signal, subprocess=subprocess, tempfile=tempfile,
              time=time, suppress=suppress, sys=sys, json=__import__('json'),
              env=dict(os.environ), trees=[], STOP_SIGNALS=(signal.SIGHUP, signal.SIGINT, signal.SIGTERM))
    exec(compile(DEFINITIONS, str(SCRIPT), 'exec'), ns)
    return ns


class OwnershipTests(unittest.TestCase):
    def setUp(self):
        self.ns = production()
        self.tree = self.ns['ProcessTree'].__new__(self.ns['ProcessTree'])
        self.tree.session, self.tree.closed = None, False
        self.tree.child = Mock(pid=91001)
        uid = os.geteuid()
        # Gateway has already exited. A provider and its grandchild were never
        # observed before reparenting, and one uses Runtime's separate group.
        self.rows = {91001: (os.getpid(), 91001, uid, 'owned-session', 'Z'),
                     91002: (1, 91001, uid, 'owned-session', 'S'),
                     91003: (1, 91003, uid, 'owned-session', 'S'),
                     92001: (1, 92001, uid, 'other-session', 'S')}
        self.ns.update(process_table=lambda: dict(self.rows), trees=[self.tree],
                       gateway=self.tree, receipt={})

    def kill(self, group, sig):
        self.assertNotEqual(group, 92001)
        for pid, row in list(self.rows.items()):
            if row[1] == group:
                if pid == self.tree.child.pid:
                    self.rows[pid] = (*row[:4], 'Z')
                else:
                    del self.rows[pid]

    def test_self_exit_keeps_unobserved_children_and_separate_groups(self):
        with patch.object(os, 'killpg', side_effect=self.kill) as kill:
            self.ns['stop_home']()
        self.assertEqual({call.args[0] for call in kill.call_args_list}, {91001, 91003})
        self.tree.child.wait.assert_called_once_with(timeout=1)
        self.assertTrue(self.tree.closed)
        self.assertEqual(self.rows[92001][-1], 'S')
        self.assertIn('direct children reaped', self.ns['receipt']['cleanup'])

    def test_coords_and_argv_supply_no_ownership(self):
        self.ns['coords_path'] = Mock()
        alive, groups = self.ns['remember_home_processes']()
        self.assertEqual(alive, {91002, 91003})
        self.assertEqual(groups, {91001, 91003})
        self.assertEqual(self.ns['coords_path'].mock_calls, [])

    def test_session_change_fails_closed(self):
        self.tree.observe()
        row = self.rows[91001]
        self.rows[91001] = (*row[:3], 'reused-session', row[4])
        with patch.object(os, 'killpg') as kill:
            with self.assertRaisesRegex(AssertionError, 'Session identity changed'):
                self.tree.stop()
        kill.assert_not_called()
        self.tree.child.wait.assert_not_called()

    def test_survivor_is_reported_and_leader_stays_unreaped(self):
        with patch.object(os, 'killpg'), patch.object(time, 'monotonic', side_effect=range(0, 100, 10)):
            with self.assertRaisesRegex(RuntimeError, 'surviving PIDs: 91002, 91003'):
                self.ns['stop_home']()
        self.assertIn('91003', self.ns['receipt']['cleanup'])
        self.tree.child.wait.assert_not_called()

    def test_unreaped_descendant_is_reported(self):
        del self.rows[91003]
        row = self.rows[91002]
        self.rows[91002] = (*row[:4], 'Z')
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
        child = Mock()
        def mask(how, signals):
            if how == signal.SIG_SETMASK:
                self.assertEqual(ns['trees'][0].child, child)
            return set()
        with patch.object(signal, 'pthread_sigmask', side_effect=mask), \
             patch.object(subprocess, 'Popen', return_value=child):
            tree = ns['ProcessTree'](['fixture-command'])
        self.assertEqual(ns['trees'], [tree])


class LiveProcessTests(unittest.TestCase):
    def test_gateway_self_exit_with_provider_and_grandchild(self):
        ns = production()
        try:
            ns['process_table']()
        except (OSError, subprocess.CalledProcessError) as error:
            self.fail(f'Live process proof requires ps permission: {error}')
        with tempfile.TemporaryDirectory() as directory:
            # The provider changes group just as the managed Runtime does. It
            # waits/reaps its own child on TERM; gateway exits before observation.
            provider = '''import os, signal, subprocess, sys, time
os.setpgid(0, 0)
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(120)'])
def stop(*_):
    child.wait(timeout=10)
    sys.exit(0)
signal.signal(signal.SIGTERM, stop)
open(sys.argv[1], 'w').write(str(os.getpid()) + ' ' + str(child.pid))
while True: time.sleep(.05)
'''
            gateway = '''import subprocess, sys, time
from pathlib import Path
subprocess.Popen([sys.executable, '-c', sys.argv[1], sys.argv[2]])
while not Path(sys.argv[2]).exists(): time.sleep(.01)
sys.exit(7)
'''
            pidfile = Path(directory) / 'pids'
            tree = ns['ProcessTree']([sys.executable, '-c', gateway, provider, str(pidfile)])
            try:
                deadline = time.monotonic() + 10
                while tree.running():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(.02)
                pids = [int(pid) for pid in pidfile.read_text().split()]
                self.assertTrue(set(pids).issubset(tree.observe()))
            finally:
                tree.stop()
            self.assertEqual(tree.child.returncode, 7)
            rows = ns['process_table']()
            self.assertFalse([pid for pid in pids if pid in rows and 'Z' not in rows[pid][4]])
            self.assertTrue(tree.closed)


if __name__ == '__main__':
    unittest.main(verbosity=2)
