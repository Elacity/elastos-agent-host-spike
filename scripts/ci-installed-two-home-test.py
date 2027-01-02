#!/usr/bin/env python3
"""Receipt guards for the installed two-Home journey."""
import base64
import contextlib
import copy
import io
import json
from pathlib import Path
import re
import runpy
import os
import shutil
import stat
import subprocess
import sys
import time
import signal
import socket
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
JOURNEY = runpy.run_path(str(ROOT / 'scripts/ci-installed-journeys.py'))


@contextlib.contextmanager
def alarm_of_caller(seconds):
    """The alarm that the tested code finds. The one over this whole file goes on afterwards."""
    started = time.monotonic()
    left, interval = signal.setitimer(signal.ITIMER_REAL, seconds)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL,
                         max(.001, left - (time.monotonic() - started)) if left else 0, interval)


class GraceClock:
    """Real time that stands still until `seen` answers yes, in the first wait on it."""
    def __init__(self, seen):
        self.seen, self.held = seen, 0

    def monotonic(self):
        return time.monotonic() - self.held

    def sleep(self, seconds):
        time.sleep(seconds)
        began = time.monotonic()
        while not self.seen():
            time.sleep(.01)
        self.held += time.monotonic() - began


def preserved_file_snapshot(path):
    # Reads may change access time without modifying or replacing the file.
    info = path.lstat()
    metadata = (info.st_ino, info.st_dev, info.st_mode, info.st_size,
                info.st_mtime_ns, info.st_ctime_ns)
    return metadata, path.read_bytes()


class TwoHomeHandoffTests(unittest.TestCase):
    def test_replaced_open_file_still_fails_ownership_check(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "request.json"
            JOURNEY["private_json"](path, {"id": 1, "action": "stop_b"})
            fstat = os.fstat

            def replace(fd):
                JOURNEY["private_json"](path, {"id": 2, "action": "start_b"})
                self.assertEqual(fstat(fd).st_nlink, 0)
                return fstat(fd)

            with mock.patch.object(os, "fstat", side_effect=replace):
                with self.assertRaisesRegex(RuntimeError, "finite journey control ownership differs"):
                    JOURNEY["private_json"](path)

    def test_two_home_consumes_once_before_action_proof_and_response(self):
        handle = JOURNEY["handle_two_home_request"]
        with tempfile.TemporaryDirectory() as temporary:
            control = Path(temporary)
            path, response = control / "request.json", control / "response.json"
            reads, calls = [], []
            fstat = os.fstat

            def race_on_reread(fd):
                inode = fstat(fd).st_ino
                if inode in reads:
                    JOURNEY["private_json"](path, {"id": 2, "action": "start_b"})
                reads.append(inode)
                return fstat(fd)

            def action():
                self.assertFalse(path.exists())
                self.assertFalse(response.exists())
                calls.append("action")
                return {"ready": True}

            def prove(stage):
                self.assertFalse(path.exists())
                self.assertFalse(response.exists())
                calls.append(stage)

            last = 0
            # Retain the old inodes so filesystem inode reuse cannot mimic a reread.
            held = []
            try:
                for ident, name in ((1, "stop_b"), (2, "start_b")):
                    JOURNEY["private_json"](path, {"id": ident, "action": name})
                    held.append(os.open(path, os.O_RDONLY))
                    with mock.patch.object(os, "fstat", side_effect=race_on_reread):
                        last = handle(control, last, {name: action}, {name: name}, prove)
                        for _ in range(3):
                            self.assertEqual(handle(control, last, {name: action}, {}, prove), last)
                    self.assertEqual(last, ident)
                    self.assertEqual(JOURNEY["private_json"](response),
                                     {"id": ident, "status": "passed", "ready": True})
                    response.unlink()
            finally:
                for fd in held:
                    os.close(fd)
            self.assertEqual(len(reads), 2)
            self.assertEqual(calls, ["action", "stop_b", "action", "start_b"])

    def test_two_home_rejects_replayed_or_malformed_requests(self):
        handle = JOURNEY["handle_two_home_request"]
        # The next id is last + 1. True == 1 and 1.0 == 1, so a bool or a
        # float is refused only by the int type check when last is 0.
        cases = (
            ({"id": 1, "action": "stop_b"}, 1),
            ({"id": True, "action": "stop_b"}, 1),
            ({"id": 3, "action": "stop_b"}, 1),
            ({"id": 2, "action": "unknown"}, 1),
            ({"id": 2, "action": "stop_b", "extra": True}, 1),
            ({"id": True, "action": "stop_b"}, 0),
            ({"id": "1", "action": "stop_b"}, 0),
            ({"id": 1.0, "action": "stop_b"}, 0),
            ({"id": None, "action": "stop_b"}, 0),
        )
        for value, last in cases:
            with self.subTest(value=value, last=last), tempfile.TemporaryDirectory() as temporary:
                control = Path(temporary)
                JOURNEY["private_json"](control / "request.json", value)
                action = mock.Mock()
                with self.assertRaises(AssertionError):
                    handle(control, last, {"stop_b": action}, {}, mock.Mock())
                action.assert_not_called()
                self.assertFalse((control / "response.json").exists())

    def test_two_home_preserves_and_refuses_non_object_requests(self):
        handle = JOURNEY["handle_two_home_request"]
        for value in (None, [], 1, "x", True):
            with self.subTest(value=value), tempfile.TemporaryDirectory() as temporary:
                control = Path(temporary)
                path = control / "request.json"
                path.write_text(json.dumps(value))
                path.chmod(0o600)
                before = preserved_file_snapshot(path)
                action = mock.Mock()
                with self.assertRaisesRegex(RuntimeError, "^finite journey control must be an object$"):
                    handle(control, 0, {"stop_b": action}, {}, mock.Mock())
                self.assertEqual(preserved_file_snapshot(path), before)
                action.assert_not_called()
                self.assertFalse((control / "response.json").exists())


class TwoHomeReceiptTests(unittest.TestCase):
    def test_delivery_warning_count_covers_only_the_blocked_network_interval(self):
        observe = JOURNEY['observe_delivery_warnings']
        warning = 'WARN direct delivery is unconfirmed; Home will retry\n'
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / 'runtime.log'
            log.write_text(warning)
            interval = {}
            observe(log, interval, True)
            log.write_text(log.read_text() + warning * 2)
            observe(log, interval, False)
            log.write_text(log.read_text() + warning * 3)
            self.assertEqual(interval['delivery_warning_count'], 2)
            for count in (0, 3):
                observe(log, interval, True)
                log.write_text(log.read_text() + warning * count)
                observe(log, interval, False)
                self.assertEqual(interval['delivery_warning_count'], count)

    def test_fresh_home_and_data_are_private_with_the_operator_umask(self):
        fresh = JOURNEY['fresh_fixture']
        with tempfile.TemporaryDirectory() as temporary:
            home = Path(temporary).resolve()/'source'
            data = home/'.local/share/elastos'
            data.mkdir(parents=True)
            (data/'components.json').write_text('{}')
            prior = os.umask(0o022)
            try:
                with mock.patch.dict(fresh.__globals__, {'engine_paths':lambda _: (None,None,None,data/'missing-engine')}):
                    destination = Path(temporary).resolve()/'fresh'
                    copied = fresh(home,data,destination,include_engine=False)
                self.assertEqual(stat.S_IMODE(destination.stat().st_mode),0o700)
                self.assertEqual(stat.S_IMODE(copied.stat().st_mode),0o700)
            finally:
                os.umask(prior)

    def test_source_home_jobs_run_and_require_the_message_receipt(self):
        source = (ROOT/'.github/workflows/ci.yml').read_text()
        linux = source.split('\n  source-home-linux:\n',1)[1].split('\n  source-home-',1)[0]
        self.assertLess(linux.index('run: scripts/ci-installed-journeys.sh model-repair'),
                        linux.index('scripts/ci-installed-journeys.sh two-home-messages'))
        for job in ('source-home-linux', 'source-home-macos'):
            block = source.split('\n  '+job+':\n', 1)[1].split('\n  source-home-', 1)[0]
            self.assertIn('scripts/ci-installed-journeys.sh two-home-messages', block)
            summary = block.split('name: summarize installed model journey', 1)[1]
            # The sharded Linux job requires the receipt in every row except core,
            # which runs no two-Home journey: the two-home shard and the ARM row (all).
            self.assertIn("CI_TWO_HOME_MESSAGES: 'true'" if job == 'source-home-macos'
                          else "CI_TWO_HOME_MESSAGES: ${{ matrix.shard != 'core' }}", summary)
            self.assertNotIn('continue-on-error:', block.split('name: installed two-Home Community',1)[1].split('      - name:',1)[0])

    def test_matrix_entry_reaches_its_first_external_step_and_cleans_the_fixture(self):
        import types
        import shutil
        function = JOURNEY['two_home_message_matrix']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            removed = []
            def cleanup(path):
                self.assertEqual(path.parent, root)
                self.assertTrue(path.name.startswith('carrier-journey-'))
                removed.append(path)
                shutil.rmtree(path)
            helpers = {'require_disk_space': mock.Mock(), 'remove_message_fixture': cleanup}
            with mock.patch.dict(function.__globals__, {
                    'runpy': types.SimpleNamespace(run_path=lambda _: helpers)}),                     mock.patch.object(Path, 'home', return_value=root),                     mock.patch.object(JOURNEY['subprocess'], 'run', side_effect=RuntimeError('stop before external build')) as run:
                with self.assertRaisesRegex(RuntimeError, 'stop before external build'):
                    function([], platform="linux")
                self.assertEqual(run.call_args.args[0][:2], ['openssl', 'req'])
            self.assertEqual(len(removed), 1)
            self.assertFalse(removed[0].exists())

    def test_matrix_stages_once_before_unshare_and_cleans_after_all_arrangements(self):
        import shutil
        import types
        function = JOURNEY['two_home_message_matrix']
        for fail in (False, True):
            with self.subTest(fail=fail), tempfile.TemporaryDirectory() as directory:
                base = Path(directory).resolve()
                checkout, operator = base/'checkout', base/'operator'
                checkout.mkdir()
                operator.mkdir()
                (checkout/'carrier-relay-spki-sha256.txt').write_text('original pin\n')
                shutil.copyfile(ROOT/'components.json', checkout/'components.json')
                for place in ('home-desk', 'inbox/sealed', 'chat-room/app'):
                    (checkout/'capsules'/place).mkdir(parents=True)
                    (checkout/'capsules'/place/'capsule.json').write_text('{}')
                calls, staged = [], []
                def stage_helper(cleanup, *, parent):
                    self.assertIn('install', calls)
                    self.assertNotIn('unshare', calls)
                    self.assertEqual(stat.S_IMODE(parent.stat().st_mode), 0o700)
                    folder = parent/'helper'
                    folder.mkdir(mode=0o700)
                    path = folder/'bundle-cid'
                    path.write_bytes(b'helper')
                    staged.append(path)
                    cleanup(shutil.rmtree, folder)
                    return path
                module = types.SimpleNamespace(bundle_helper=mock.Mock(side_effect=stage_helper))
                spec = types.SimpleNamespace(loader=types.SimpleNamespace(exec_module=lambda _: None))
                importer = types.SimpleNamespace(util=types.SimpleNamespace(
                    spec_from_file_location=lambda *_: spec, module_from_spec=lambda _: module))
                helpers = {'require_disk_space':lambda *_: {},
                           'installed_message_identity':lambda *_: self.identity(),
                           'two_home_receipt_valid':lambda *_: True}
                def remove(path):
                    self.assertFalse(staged[0].exists())
                    shutil.rmtree(path)
                helpers['remove_message_fixture'] = remove
                def run(command, **kwargs):
                    if command[0] == 'openssl':
                        Path(command[command.index('-keyout')+1]).write_bytes(b'test key')
                    elif 'scripts/build-component-capsule.sh' in command:
                        self.assertNotIn('install', calls)
                        calls.append(Path(command[-1]).relative_to(checkout).as_posix())
                    elif 'scripts/install-source-home-runtime.py' in command:
                        calls.append('install')
                    elif command[0] == 'unshare':
                        calls.append('unshare')
                        self.assertTrue(staged[0].is_file())
                        self.assertEqual(command[-2:], ['--bundle-cid-bin', str(staged[0])])
                        if fail:
                            evidence = Path(command[command.index('--two-home-messages')-1])
                            evidence.mkdir()
                            for name in ('installed-journeys.json', 'two-home-ui.json', 'failed-b-0.png'):
                                (evidence/name).write_text('{}')
                            return subprocess.CompletedProcess(command, 1)
                    return subprocess.CompletedProcess(command, 0)
                saved = base/'saved'
                arguments = ['--evidence-dir', str(saved)] if fail else []
                with mock.patch.dict(function.__globals__, {
                        'runpy':types.SimpleNamespace(run_path=lambda _: helpers), 'importlib':importer,
                        'certificate_spki_sha256':lambda _: 'a'*64, 'prepare_assets':lambda *_: None,
                        'stage_runtime_input':lambda *args: args[1],
                        'require_message_receipt':lambda _: {'relay_selection':'compiled_release_default'}}), \
                     mock.patch.object(Path, 'cwd', return_value=checkout), \
                     mock.patch.object(Path, 'home', return_value=operator), \
                     mock.patch.object(JOURNEY['subprocess'], 'run', side_effect=run), \
                     contextlib.redirect_stdout(io.StringIO()):
                    if fail:
                        with self.assertRaisesRegex(RuntimeError, 'installed message journey failed: two-nat'):
                            function(arguments, platform='linux')
                    else:
                        function(arguments, platform='linux')
                if fail:
                    # The fixture is removed, so a failed arrangement leaves its record and pictures here.
                    self.assertEqual({path.name for path in (saved/'two-nat').iterdir()},
                                     {'installed-journeys.json', 'two-home-ui.json', 'failed-b-0.png'})
                    self.assertFalse((saved/'matrix.json').exists())
                module.bundle_helper.assert_called_once()
                self.assertEqual(calls[:6], ['capsules/home-desk', 'capsules/inbox/sealed', 'capsules/chat-room/app', 'capsules/agent-host', 'capsules/helper', 'install'])
                self.assertEqual(calls.count('unshare'), 1 if fail else 4)
                self.assertFalse(staged[0].exists())
                self.assertEqual((checkout/'carrier-relay-spki-sha256.txt').read_text(), 'original pin\n')

    def test_two_home_stage_forwards_the_pre_staged_helper(self):
        function = JOURNEY['two_home_messages']
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory).resolve()
            home = base/'home'
            data = home/'data'
            data.mkdir(parents=True)
            build = JOURNEY['InstalledBuild']('home', home, data, home, self.identity())
            helper = base/'staged/bundle-cid'
            sign = mock.Mock(side_effect=RuntimeError('stop at signing'))
            with mock.patch.dict(JOURNEY['sign_fixture_install'].__globals__, {
                    'require_disk_space':lambda *_: {}, 'fresh_fixture':lambda *_args, **_kw: data,
                    'installed_message_identity':lambda *_: self.identity(), 'sign_fixture_install':sign,
                    'finish_message_fixture':lambda *_: None}):
                with self.assertRaisesRegex(RuntimeError, 'stop at signing'):
                    function(build, base/'evidence', fixture_root=base/'fixture', bundle_cid_bin=helper)
            self.assertEqual(sign.call_args.kwargs, {'bundle_cid_bin':helper})

    def test_missing_matrix_summary_reports_the_journey_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # Fail the real journey at preflight, before it can write a receipt.
            unshare = root/'unshare'
            unshare.write_text('#!/bin/sh\nexit 1\n')
            unshare.chmod(0o755)
            env = {**os.environ, 'PATH':directory+os.pathsep+os.environ['PATH'],
                   'RUNNER_TEMP':str(root), 'CI_SOURCE_HOME':str(root/'home'),
                   'GITHUB_STEP_SUMMARY':str(root/'summary.md'), 'CI_TWO_HOME_MESSAGES':'true',
                   'CI_TWO_HOME_NETWORK_MATRIX':'true'}
            journey = subprocess.run(['bash', 'scripts/ci-installed-journeys.sh', 'two-home-messages'],
                                     cwd=ROOT, env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(journey.returncode, 1, journey.stderr)
            self.assertIn('runner refused the preflight', journey.stderr)
            self.assertEqual({p.name for p in (root/'source-home-journeys').iterdir()}, {'.started'})
            result = subprocess.run(['bash', 'scripts/ci-installed-journeys.sh', 'summary'],
                                    cwd=ROOT, env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 1)
            self.assertIn('installed journey acceptance is incomplete', result.stderr)
            self.assertNotIn('journeys did not run', (root/'summary.md').read_text())
            self.assertNotIn('Traceback', result.stderr)
            summary = json.loads((root/'source-home-journeys/core-summary.json').read_text())
            self.assertEqual(summary['two_home_messages'], {})
            for name in ('community_post', 'direct_received', 'sender_delivered', 'offline_pending', 'restart_delivery'):
                self.assertEqual(summary['results']['two_home_'+name], 'failed or not run')

    def test_summary_rerun_still_reports_setup_failure_before_any_journey(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = {**os.environ, 'RUNNER_TEMP':str(root), 'CI_SOURCE_HOME':str(root/'home'),
                   'CI_CORE_JOURNEYS':'true'}
            for attempt in (1, 2):
                step = root/f'summary-{attempt}.md'
                result = subprocess.run(['bash', 'scripts/ci-installed-journeys.sh', 'summary'],
                                        cwd=ROOT, env={**env, 'GITHUB_STEP_SUMMARY':str(step)},
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 1, result.stderr)
                for output in (result.stderr, step.read_text()):
                    self.assertIn('journeys did not run: setup failed', output)
                    self.assertNotIn('acceptance is incomplete', output)
                self.assertTrue((root/'source-home-journeys/core-summary.json').is_file())

    def test_namespace_preflight_checks_the_exact_combination_and_explains_refusal(self):
        with tempfile.TemporaryDirectory() as directory:
            command = Path(directory)/'unshare'
            command.write_text('#!/bin/sh\nprintf "%s\\n" "$*" > "$PROBE_ARGS"\necho "uid_map: Operation not permitted" >&2\nexit "${PROBE_EXIT:-0}"\n')
            command.chmod(0o755)
            env = {**os.environ, 'PATH':directory+os.pathsep+os.environ['PATH'],
                   'PROBE_ARGS':str(Path(directory)/'args')}
            for code in (0, 1):
                result = subprocess.run(['bash', 'scripts/ci-two-home-namespace-preflight.sh'],
                    cwd=ROOT, env={**env, 'PROBE_EXIT':str(code)}, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, code, result.stderr)
                self.assertEqual((Path(directory)/'args').read_text().strip(),
                                 '--user --map-root-user --mount --net true')
                if code:
                    self.assertIn('two-Home matrix requires user, mapped-root, mount and network namespaces', result.stderr)
                    self.assertIn('kernel.apparmor_restrict_unprivileged_userns=0', result.stderr)
                    self.assertIn('uid_map: Operation not permitted', result.stderr)

    def test_namespace_policy_and_preflight_run_before_the_linux_build(self):
        source = (ROOT/'.github/workflows/ci.yml').read_text()
        linux = source.split('\n  source-home-linux:\n', 1)[1].split('\n  source-home-', 1)[0]
        setup = linux.split('- name: allow rootless two-Home network fixtures', 1)[1].split('      - uses:', 1)[0]
        self.assertIn("if: env.CI_TWO_HOME_NETWORK_MATRIX == 'true'", setup)
        self.assertLess(setup.index('sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0'),
                        setup.index('bash scripts/ci-two-home-namespace-preflight.sh'))
        self.assertLess(linux.index('bash scripts/ci-two-home-namespace-preflight.sh'),
                        linux.index('dtolnay/rust-toolchain@'))
        shell = (ROOT/'scripts/ci-installed-journeys.sh').read_text()
        matrix = shell.split('    two-home-messages)', 1)[1].split('    home)', 1)[0]
        self.assertLess(matrix.index('bash scripts/ci-two-home-namespace-preflight.sh'),
                        matrix.index('scripts/test-behaviour.sh inputs'))

    def test_network_matrix_scope_stays_with_the_existing_x64_job(self):
        source = (ROOT / '.github/workflows/ci.yml').read_text()
        for job, enabled in [('source-home-linux', 'true'), ('source-home-linux-arm64', 'false')]:
            block = source.split('\n  ' + job + ':\n', 1)[1].split('\n  source-home-', 1)[0]
            self.assertIn("CI_TWO_HOME_NETWORK_MATRIX: '" + enabled + "'", block)
        shell = (ROOT / 'scripts/ci-installed-journeys.sh').read_text()
        self.assertIn('if [[ "${CI_TWO_HOME_NETWORK_MATRIX:-false}" == true ]]', shell)
        self.assertIn('matrix_required = os.environ.get("CI_TWO_HOME_NETWORK_MATRIX") == "true"', shell)
        matrix = shell.split('    two-home-messages)', 1)[1].split('    home)', 1)[0]
        self.assertLess(matrix.index('scripts/test-behaviour.sh inputs'), matrix.index('--two-home-matrix'))
        self.assertIn('export NODE_PATH=', matrix)
        self.assertIn('export BROWSER_OPERATOR_PLAYWRIGHT_CORE=', matrix)

    def identity(self):
        return {'candidate':'c'*40, 'source_tree':'d'*40, 'installed_runtime_sha256':'a'*64,
                'source_components_sha256':'b'*64, 'installation_receipt_sha256':'e'*64}

    # The journey's contract, spelled out here so a changed table cannot move the test with it.
    TRANSITIONS = {'start':('community','a','b'), 'node_restart':('community','a','b'),
                   'fresh_home':('community','a','b','c'), 'restart_b':('community','a','b','c')}

    def transitions(self):
        rows = {}
        for name, homes in self.TRANSITIONS.items():
            members = [home for home in homes if home != 'community']
            rows[name] = {'homes':{home:{'alive':True, 'carrier_ticket_length':120} for home in homes},
                          'community':[{'from':sender, 'to':receiver, 'sent':f'{name} post from {sender}',
                                        'received':f'{name} post from {sender}'}
                                       for sender in members for receiver in members if sender != receiver],
                          'direct':{'from':'a', 'to':'b', 'sent':name+' direct', 'received':name+' direct'},
                          'reverse':{'sent':name+' answer', 'received':name+' answer'}}
        return rows

    def receipt(self, identity=None, node=None):
        identity = identity or self.identity()
        node = node or identity
        return {**identity, 'node_identity':node, 'status':'passed', 'fixture_removed':True,
                'network_arrangement':'same-host',
                'homes':[{'home':name, 'carrier_bind_address':f'127.0.0.1:{1025+index}',
                          'installed_runtime_sha256':(node if name == 'community' else identity)['installed_runtime_sha256']}
                         for index,name in enumerate(('a','b','c','community'))],
                'process_cleanup':[{'status':'passed', 'after':{'runtime':0}} for _ in range(7)],
                'browser_cross_home_http_requests':0,
                'direct_endpoint_observations':[{'home':name,'endpoint_id':{'community':'0','a':'a','b':'b','c':'c'}[name]*64,'ticket_addresses':[{'Ip':f'127.0.0.1:{1025+index}'}]}
                    for index,name in ((3,'community'),(3,'community'),(0,'a'),(1,'b'),(3,'community'),(2,'c'),(1,'b'))],
                'transitions':self.transitions(),
                'results':{name:'passed' for name in ('community_post','direct_received','sender_delivered',
                                                     'offline_pending','restart_delivery')},
                'negative_controls':{name:{'assertion_rejected':True, 'api_state':'pending', 'ui_detail':'On your Home, not there yet'}
                                     for name in ('sender_delivered',)}}

    def test_acceptance_refuses_stale_identity_unchecked_failure_controls_or_surviving_processes(self):
        valid = self.receipt()
        check = JOURNEY['two_home_receipt_valid']
        self.assertTrue(check(valid, self.identity()))
        for key in self.identity():
            changed = copy.deepcopy(valid)
            changed[key] = 'stale'
            self.assertFalse(check(changed, self.identity()), key)
        for key, value in [('status','failed'), ('failure',{'phase':'late failure'}), ('browser_failure','failed'),
                           ('fixture_removed',False), ('homes',[]), ('process_cleanup',[]),
                           ('process_cleanup',valid['process_cleanup'][:5]),
                           ('browser_cross_home_http_requests',1), ('direct_endpoint_observations',[]),
                           ('transitions',{})]:
            changed = copy.deepcopy(valid)
            changed[key] = value
            self.assertFalse(check(changed, self.identity()), key)
        for field in ('results','negative_controls'):
            for name in valid[field]:
                changed = copy.deepcopy(valid)
                del changed[field][name]
                self.assertFalse(check(changed, self.identity()), name)
        changed = copy.deepcopy(valid)
        changed['process_cleanup'][0]['after']['runtime'] = 1
        self.assertFalse(check(changed, self.identity()))
        changed = copy.deepcopy(valid)
        changed['negative_controls']['sender_delivered']['api_state'] = 'receipt_settled'
        self.assertFalse(check(changed, self.identity()))
        changed = copy.deepcopy(valid)
        changed['homes'][1]['home'] = 'a'
        self.assertFalse(check(changed, self.identity()))

    def test_acceptance_binds_the_node_and_each_home_to_its_own_build(self):
        check = JOURNEY['two_home_receipt_valid']
        homes, node = self.identity(), {**self.identity(), 'candidate':'f'*40, 'installed_runtime_sha256':'9'*64}
        mixed = self.receipt(homes, node)
        self.assertTrue(check(mixed, homes, node_identity=node))
        self.assertFalse(check(mixed, homes), 'a same-version acceptance refuses another node build')
        self.assertFalse(check(self.receipt(), homes, node_identity=node), 'the named node build did not run')
        for name in ('community', 'a'):
            changed = copy.deepcopy(mixed)
            row = next(home for home in changed['homes'] if home['home'] == name)
            row['installed_runtime_sha256'] = ('a' if name == 'community' else '9')*64
            self.assertFalse(check(changed, homes, node_identity=node), name+' ran the other build')
        changed = self.receipt()
        del changed['node_identity']
        self.assertFalse(check(changed, homes))

    def test_acceptance_requires_positive_evidence_after_every_transition(self):
        check = JOURNEY['two_home_receipt_valid']
        valid = self.receipt()
        def refused(label, change):
            changed = copy.deepcopy(valid)
            change(changed['transitions'])
            self.assertFalse(check(changed, self.identity()), label)
        for name, homes in self.TRANSITIONS.items():
            refused(name+' is missing', lambda rows: rows.pop(name))
            for home in homes:
                refused(f'{home} is missing at {name}', lambda rows: rows[name]['homes'].pop(home))
                for alive in (False, None, 'true'):
                    refused(f'{home} alive={alive!r} at {name}',
                            lambda rows: rows[name]['homes'][home].update(alive=alive))
                for length in (0, None, True, '120', 16385):
                    refused(f'{home} carrier_ticket_length={length!r} at {name}',
                            lambda rows: rows[name]['homes'][home].update(carrier_ticket_length=length))
                refused(f'{home} reports no Carrier observation at {name}',
                        lambda rows: rows[name]['homes'][home].pop('carrier_ticket_length'))
            for index, post in enumerate(valid['transitions'][name]['community']):
                pair = f"{post['from']} to {post['to']} at {name}"
                refused(pair+' is missing', lambda rows: rows[name]['community'].pop(index))
                refused(pair+' arrived as a prefix',
                        lambda rows: rows[name]['community'][index].update(received=post['sent'][:-1]))
                refused(pair+' has no text', lambda rows: rows[name]['community'][index].update(sent='', received=''))
                if len(homes) > 3:
                    refused(pair+' is a second post from its sender', lambda rows: rows[name]['community'][index].update(
                        sent='second post', received='second post'))
            refused('one post stands in for another at '+name,
                    lambda rows: rows[name]['community'].__setitem__(1, rows[name]['community'][0]))
            refused('direct is missing at '+name, lambda rows: rows[name].pop('direct'))
            refused('direct arrived as a prefix at '+name, lambda rows: rows[name]['direct'].update(received=name+' direc'))
            refused('direct has no recipient at '+name, lambda rows: rows[name]['direct'].update(to='a'))
        def repost(rows):
            for post in rows['node_restart']['community']:
                post['sent'] = post['received'] = 'start post from '+post['from']
        refused('a post from before the node restart counts after it', repost)
        refused('a direct message from before the node restart counts after it',
                lambda rows: rows['node_restart']['direct'].update(sent='start direct', received='start direct'))

    def test_transition_homes_observe_only_a_live_home_and_record_an_exited_one(self):
        observe = JOURNEY['transition_homes']
        transition = JOURNEY['Transition']('node_restart', 'restart_community', ('community', 'a'))
        running, exited = mock.Mock(**{'poll.return_value':None}), mock.Mock(**{'poll.return_value':1})
        self.assertEqual(observe(transition, {'community':running, 'a':running}, lambda name: len(name)),
                         {'community':{'alive':True, 'carrier_ticket_length':9},
                          'a':{'alive':True, 'carrier_ticket_length':1}})
        def refuse(name):
            if name == 'community':
                raise AssertionError('an exited Home was asked for a ticket')
            return 1
        self.assertEqual(observe(transition, {'community':exited, 'a':running}, refuse)['community'],
                         {'alive':False, 'carrier_ticket_length':None})
        self.assertEqual(observe(transition, {'a':running}, refuse)['community'],
                         {'alive':False, 'carrier_ticket_length':None})

    def test_the_carrier_observation_uses_the_homes_own_secret_at_shell_scope_and_bounds_the_ticket(self):
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary).resolve()
            (data/'gateway-runtime-coords.json').write_text(json.dumps(
                {'api_url':'http://127.0.0.1:1/', 'attach_secret':'fixture-secret'}))
            owner = JOURNEY['Owner'](data, data, '', '', None)
            posts = []
            def post_json(url, body, token=None):
                posts.append((url, body, token))
                return {'token':'fixture-token'} if url.endswith('/attach') else {'data':{'ticket':ticket}}
            with mock.patch.dict(JOURNEY['carrier_ticket'].__globals__, {'post_json':post_json}):
                ticket = 'T'*120
                self.assertEqual(JOURNEY['carrier_ticket'](owner), ticket)
                self.assertEqual(posts, [('http://127.0.0.1:1/api/auth/attach',
                                          {'secret':'fixture-secret', 'scope':'shell'}, None),
                                         ('http://127.0.0.1:1/api/provider/peer/get_ticket', {}, 'fixture-token')])
                for ticket in ('', 'T'*(JOURNEY['TICKET_MAX_LENGTH']+1)):
                    with self.assertRaises(AssertionError):
                        JOURNEY['carrier_ticket'](owner)

    def drive(self, outcome, stdout=None):
        """Run the mixed-version driver over a stand-in journey that saves a valid receipt unless ``outcome`` interferes."""
        driver = runpy.run_path(str(ROOT/'scripts/gossip-mixed-version-journey.py'))
        journey = driver['JOURNEY']
        identities = {'released':{**self.identity(), 'candidate':'1'*40, 'installed_runtime_sha256':'2'*64},
                      'candidate':self.identity()}
        calls = []
        def stand_in(homes, evidence, fixture_root, node_build):
            calls.append((node_build.name, homes.name, evidence.name, fixture_root.name))
            evidence.mkdir()
            receipt = self.receipt(homes.identity, node_build.identity)
            error = outcome(len(calls), receipt, fixture_root, journey)
            (evidence/'installed-journeys.json').write_text(json.dumps(receipt))
            if error:
                raise error
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            arguments = [argument for build in identities for part in ('home', 'data', 'repo')
                         for argument in (f'--{build}-{part}', str(root/build/part))]
            raised = None
            output = io.StringIO() if stdout is None else stdout
            with mock.patch.dict(journey, {'two_home_messages':stand_in, 'installed_build':lambda name, *paths:
                    journey['InstalledBuild'](name, *paths, identities[name])}), contextlib.redirect_stdout(output):
                try:
                    driver['main']([*arguments, '--evidence', str(root/'evidence'), '--fixture-root', str(root/'fixtures')])
                except BaseException as error:
                    raised = error
            result = raised, json.loads((root/'evidence/mixed-version-journey.json').read_text()), calls
            return result if stdout is None else (*result, output.getvalue())

    def test_mixed_version_driver_runs_every_pairing_into_its_own_evidence_and_fixture(self):
        raised, receipt, calls = self.drive(lambda *_: None)
        self.assertEqual(raised.code, 0)
        names = ['node-released-homes-released', 'node-released-homes-candidate',
                 'node-candidate-homes-released', 'node-candidate-homes-candidate']
        self.assertEqual(calls, [('released','released',names[0],names[0]), ('released','candidate',names[1],names[1]),
                                 ('candidate','released',names[2],names[2]), ('candidate','candidate',names[3],names[3])])
        self.assertEqual((receipt['status'], receipt['fixture_root_removed']), ('passed', True))
        self.assertEqual([row['arrangement'] for row in receipt['arrangements']], names)
        for row, (node, homes, *_) in zip(receipt['arrangements'], calls):
            self.assertEqual((row['status'], row['node']['build'], row['homes']['build']), ('passed', node, homes))
            self.assertEqual(row['node']['installed_runtime_sha256'], ('2' if node == 'released' else 'a')*64)
            self.assertEqual(row['homes']['installed_runtime_sha256'], ('2' if homes == 'released' else 'a')*64)
            self.assertEqual(row['journey']['transitions'], self.transitions())

    def test_mixed_version_driver_fails_on_a_failed_cleanup_an_unproven_receipt_or_a_leftover_fixture(self):
        def deadline(index, receipt, fixture_root, journey):
            if fixture_root.name in (self.CONTROL, self.CONTROL+'-second'):
                receipt.update(failure={'phase':'two_home_messages'})
                return journey['MessageDeadline']('two-Home phase deadline')
        def failed_cleanup(index, receipt, _root, _journey):
            if index == 2:
                receipt.update(status='failed', cleanup_failures=[{'phase':'stop_a'}])
                return RuntimeError('two-Home cleanup failed; see installed journey receipt')
        def no_carrier(index, receipt, _root, _journey):
            if index == 3:
                receipt['transitions']['node_restart']['homes']['a']['carrier_ticket_length'] = 0
        def raised_after_its_receipt(index, _receipt, _root, _journey):
            if index == 4:
                return RuntimeError('late failure')
        def leftover(index, _receipt, root, _journey):
            if index == 4:
                (root/'a').mkdir(parents=True)
        for outcome, failed, removed in ((deadline, ['node-released-homes-released'], True),
                                         (failed_cleanup, ['node-released-homes-candidate'], True),
                                         (no_carrier, ['node-candidate-homes-released'], True),
                                         (raised_after_its_receipt, ['node-candidate-homes-candidate'], True),
                                         (leftover, [], False)):
            with self.subTest(outcome=outcome.__name__):
                raised, receipt, calls = self.drive(outcome)
                self.assertEqual(raised.code, 1)
                self.assertEqual(len(calls), 5 if outcome is deadline else 4,
                                 'the other arrangements stay observable')
                self.assertEqual((receipt['status'], receipt['fixture_root_removed']), ('failed', removed))
                self.assertEqual([row['arrangement'] for row in receipt['arrangements'] if row['status'] != 'passed'], failed)

    def test_mixed_version_driver_stops_on_sigterm_and_keeps_a_failed_receipt(self):
        def terminated(index, _receipt, _root, _journey):
            if index == 2:
                os.kill(os.getpid(), signal.SIGTERM)
                time.sleep(1)
        ignored = []
        operator = lambda *_: ignored.append(True)
        previous = signal.signal(signal.SIGTERM, operator)
        try:
            raised, receipt, calls = self.drive(terminated)
            self.assertIs(signal.getsignal(signal.SIGTERM), operator)
        finally:
            signal.signal(signal.SIGTERM, previous)
        self.assertEqual((type(raised).__name__, ignored, len(calls)), ('MessageTermination', [], 2))
        self.assertEqual((receipt['status'], len(receipt['arrangements'])), ('failed', 1))

    CONTROL = 'node-released-homes-released'
    CANDIDATES = ('node-released-homes-candidate', 'node-candidate-homes-released',
                  'node-candidate-homes-candidate')

    def test_mixed_version_decision_table_covers_every_control_and_candidate_result(self):
        decide = runpy.run_path(str(ROOT/'scripts/gossip-mixed-version-journey.py'))['mixed_version_decision']
        passed, failed = 'passed', 'failed'
        for control in (passed, failed):
            for candidates in ((a, b, c) for a in (passed, failed) for b in (passed, failed) for c in (passed, failed)):
                retry_needed = control == failed and all(status == passed for status in candidates)
                if not retry_needed:
                    status, retry, note = decide(control, candidates)
                    self.assertEqual(retry, False, (control, candidates))
                    self.assertEqual(status, passed if control == passed and all(
                        item == passed for item in candidates) else failed, (control, candidates))
                    self.assertIsNone(note, (control, candidates))
                    continue
                status, retry, note = decide(control, candidates)
                self.assertEqual((status, retry, note), (failed, True, None), (control, candidates))
                self.assertEqual(decide(control, candidates, passed),
                                 (passed, True, 'the control needed a second run'))
                self.assertEqual(decide(control, candidates, failed),
                                 (failed, True, 'the released version alone fails here'))

    def fail_named(self, names, mutate=None):
        names = set(names)
        def outcome(_index, receipt, fixture_root, journey):
            if fixture_root.name not in names:
                return None
            receipt.update(status='failed', failure={'phase':'two_home_messages',
                                                     'message':'installed two-Home browser journey failed'})
            if mutate:
                mutate(receipt, fixture_root)
            return RuntimeError('installed two-Home browser journey failed')
        return outcome

    def test_mixed_version_driver_retries_the_control_once_with_fresh_homes_when_candidates_passed(self):
        output = io.StringIO()
        raised, receipt, calls, text = self.drive(
            self.fail_named([self.CONTROL]), stdout=output)
        self.assertEqual(raised.code, 0)
        self.assertEqual([call[2] for call in calls],
                         [self.CONTROL, *self.CANDIDATES, self.CONTROL+'-second'])
        self.assertEqual(calls[-1][:2], ('released', 'released'))
        self.assertNotEqual(calls[-1][2], calls[0][2])
        self.assertNotEqual(calls[-1][3], calls[0][3])
        self.assertEqual(receipt['status'], 'passed')
        self.assertEqual(receipt['arrangements'][0]['status'], 'failed')
        self.assertEqual(receipt['control_second_run']['status'], 'passed')
        self.assertIn('the control needed a second run', text)

    def test_mixed_version_driver_fails_when_the_released_control_fails_twice(self):
        output = io.StringIO()
        raised, receipt, calls, text = self.drive(
            self.fail_named([self.CONTROL, self.CONTROL+'-second']), stdout=output)
        self.assertEqual(raised.code, 1)
        self.assertEqual(len(calls), 5)
        self.assertEqual(receipt['status'], 'failed')
        self.assertEqual(receipt['control_second_run']['status'], 'failed')
        self.assertIn('the released version alone fails here', text)

    def test_mixed_version_driver_never_repeats_or_excuses_an_arrangement_with_the_candidate(self):
        for failed in self.CANDIDATES:
            with self.subTest(failed=failed):
                output = io.StringIO()
                raised, receipt, calls, text = self.drive(self.fail_named([failed]), stdout=output)
                self.assertEqual(raised.code, 1)
                self.assertEqual(len(calls), 4, 'a candidate arrangement is never repeated')
                self.assertEqual(receipt['status'], 'failed')
                self.assertNotIn('control_second_run', receipt)
                self.assertNotIn('the control needed a second run', text)
                self.assertNotIn('the released version alone fails here', text)
        output = io.StringIO()
        raised, receipt, calls, text = self.drive(
            self.fail_named([self.CONTROL, self.CANDIDATES[0]]), stdout=output)
        self.assertEqual((raised.code, len(calls), receipt['status']), (1, 4, 'failed'))
        self.assertNotIn('the released version alone fails here', text)

    def test_mixed_version_driver_prints_the_failed_journey_reason_without_private_data(self):
        secret = 'tok_abcd1234efgh5678ijkl9012mnop3456'
        home = '/Users/ci-person/secret-home'
        def mutate(receipt, _fixture_root):
            receipt['browser_failure'] = 'Community restart_b from a at b deadline'
            receipt['browser_log_tail'] = [
                'Error: Community restart_b from a at b deadline '+secret,
                'path '+home+'/runtime.private.log',
                '{"stage":"exchange_restart_b","status":"failed"}']
            receipt['transitions']['restart_b']['community'] = []
            receipt['transitions']['restart_b'].pop('direct', None)
            receipt['transitions']['restart_b'].pop('reverse', None)
        output = io.StringIO()
        raised, _receipt, _calls, text = self.drive(
            self.fail_named([self.CANDIDATES[2]], mutate), stdout=output)
        self.assertEqual(raised.code, 1)
        self.assertIn('installed two-Home browser journey failed', text)
        self.assertIn('Community restart_b from a at b deadline', text)
        self.assertIn('{"stage":"exchange_restart_b","status":"failed"}', text)
        self.assertIn('restart_b: Home b did not read the Community post from Home a', text)
        self.assertIn('restart_b: Home b did not receive the direct message from Home a', text)
        self.assertIn('restart_b: Home a did not receive the direct answer from Home b', text)
        self.assertNotIn(secret, text)
        self.assertNotIn(home, text)

    def test_a_failed_journey_records_what_stood_on_each_page_without_private_text(self):
        secret = 'tok_abcd1234efgh5678ijkl9012mnop3456'
        with tempfile.TemporaryDirectory() as temporary:
            control = Path(temporary).resolve()
            (control/'error.private.txt').write_text('page.reload: net::ERR_ABORTED at '+str(control/'secret-home/x'))
            # The cut comes after the redaction, so it leaves no half of a token.
            limit, before = JOURNEY['PAGE_TEXT_CHARS'], 'Home was restarted, so it asks once.\n'
            texts = [before+'x'*(limit-len(before)-20)+' home_token='+secret+' end', '', None]
            (control/'pages.private.json').write_text(json.dumps(texts))
            pages = [{'home':'b', 'path':'/home/', 'picture':'failed-b-0.png'}, {'home':'b', 'path':'', 'picture':None},
                     {'home':'a', 'path':'/apps/chat-room/', 'picture':None}]
            record = {'failed_step':'B asks for the passphrase', 'pages_at_failure':copy.deepcopy(pages)}
            JOURNEY['record_browser_failure'](record, control, [str(control)])
        self.assertIn('page.reload: net::ERR_ABORTED', record['browser_failure'])
        self.assertEqual([{key:page[key] for key in ('home','path','picture')} for page in record['pages_at_failure']], pages)
        self.assertIn('Home was restarted, so it asks once.', record['pages_at_failure'][0]['text'])
        self.assertEqual(len(record['pages_at_failure'][0]['text']), limit)
        self.assertNotIn(secret[:8], record['pages_at_failure'][0]['text'])
        # A page that shows nothing is not a page that gave no answer.
        self.assertEqual([page['text'] for page in record['pages_at_failure'][1:]], ['', None])
        for private in (secret, str(control)):
            self.assertNotIn(private, json.dumps(record))

    def test_browser_log_tail_keeps_the_last_lines_within_its_bound_and_redacts_private_text(self):
        tail = JOURNEY['browser_log_tail']
        limit_lines = JOURNEY['BROWSER_LOG_TAIL_LINES']
        limit_bytes = JOURNEY['BROWSER_LOG_TAIL_BYTES']
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            log = root/'browser.private.log'
            lines = [f'line {index}' for index in range(limit_lines+1)]
            log.write_text('\n'.join(lines)+'\n')
            kept = tail(log, [str(root)])
            self.assertEqual(kept, lines[-limit_lines:])
            self.assertEqual(len(kept), limit_lines)
            log.write_bytes(b'x'*(limit_bytes+1))
            kept = tail(log, [str(root)])
            self.assertLessEqual(sum(len(line) for line in kept), limit_bytes)
            secret = 'tok_abcd1234efgh5678ijkl9012mnop3456'
            home = str(root/'secret-home')
            log.write_text(f'attach {secret} from {home}/runtime.private.log\n')
            kept = tail(log, [str(root)])
            self.assertEqual(len(kept), 1)
            self.assertNotIn(secret, kept[0])
            self.assertNotIn(home, kept[0])
            self.assertEqual(tail(root/'missing.private.log', [str(root)]), [])
            # A seek of the last 4096 bytes can land after the leading slash of a
            # private path. That cut first line is thrown away before redaction.
            reason = 'Error: Community restart_b from a at b deadline'
            cut = 'Users/ci-person/secret-home/runtime.private.log'
            rest = (reason + '\n' + f'attach {secret} from {home}/runtime.private.log\n'
                    + '{"stage":"exchange_restart_b","status":"failed"}\n')
            window = (cut + '\n' + rest).encode()
            self.assertLess(len(window), limit_bytes)
            window = window + b'kept line after the cut\n'
            window = window + b'x' * (limit_bytes - len(window))
            log.write_bytes(b'earlier line\n/' + window)
            kept = tail(log, [str(root)])
            joined = '\n'.join(kept)
            self.assertEqual(kept[0], reason)
            self.assertNotIn(cut, joined)
            self.assertNotIn(secret, joined)
            self.assertNotIn(home, joined)
            self.assertIn(reason, joined)
            self.assertIn('exchange_restart_b', joined)
            self.assertIn('kept line after the cut', joined)
            ordinary = 'Home a: ready for Community posts'
            log.write_text(ordinary + '\n')
            self.assertEqual(tail(log, [str(root)]), [ordinary])

    def test_two_home_messages_saves_the_redacted_browser_log_tail_when_the_browser_fails(self):
        function = JOURNEY['two_home_messages']
        identity = self.identity()
        secret = 'tok_abcd1234efgh5678ijkl9012mnop3456'
        reason = 'Error: Community restart_b from a at b deadline'
        limit_bytes = JOURNEY['BROWSER_LOG_TAIL_BYTES']

        def ticket(owner, topology=None, name=None):
            payload = json.dumps({'endpoints': [{'id': 'ab'*32, 'addrs': [{'Ip': owner.carrier}]}]}).encode()
            return base64.b32encode(payload).decode().rstrip('=').lower()

        def fresh(home, data, destination, include_engine=True):
            destination.mkdir(mode=0o700, parents=True, exist_ok=True)
            copied = destination / data.relative_to(home)
            (copied / 'bin').mkdir(parents=True)
            (copied / 'bin/elastos').write_bytes(b'fixture')
            (copied / 'config.toml').write_text('dev_mode = true\n')
            return copied

        real_run = JOURNEY['subprocess'].run
        real_popen = JOURNEY['subprocess'].Popen

        def configure(command, *arguments, **options):
            if isinstance(command, (list, tuple)) and len(command) > 1 and command[1] == 'collaboration-config':
                if '--output' in command:
                    Path(command[command.index('--output') + 1]).write_text('{}\n')
                return mock.Mock(returncode=0)
            return real_run(command, *arguments, **options)

        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary).resolve()
            home, node_home = base/'homes', base/'node'
            (home/'data').mkdir(parents=True)
            (home/'capsules/home/browser').mkdir(parents=True)
            (home/'capsules/home/browser/index.html').write_text('<main></main>')
            (node_home/'data').mkdir(parents=True)
            build = JOURNEY['InstalledBuild']('home', home, home/'data', home, identity)
            node = JOURNEY['InstalledBuild']('node', node_home, node_home/'data', node_home, identity)
            evidence, root = base/'evidence', base/'fixture'
            cut = 'Users/ci-person/secret-home/runtime.private.log'
            rest = (reason + '\n'
                    + f'attach {secret} from {root}/browser.private.log\n'
                    + f'path {home}/runtime.private.log\n'
                    + f'path {node_home}/runtime.private.log\n'
                    + '{"stage":"exchange_restart_b","status":"failed"}\n')
            window = (cut + '\n' + rest).encode()
            self.assertLess(len(window), limit_bytes)
            window = window + b'x' * (limit_bytes - len(window))
            log_bytes = b'earlier line\n/' + window
            next_pid = [100]
            told = []

            def launch_or_fail(command, *arguments, **kwargs):
                child = mock.Mock()
                if command and command[0] == 'node':
                    told.append(kwargs['env'].get('ELASTOS_TWO_HOME_PASSPHRASE'))
                    log = kwargs.get('stdout')
                    log.write(log_bytes)
                    log.flush()
                    Path(command[4]).joinpath('two-home-ui.json').write_text('{}\n')
                    child.poll.return_value = 1
                    child.returncode = 1
                    child.pid = 4242
                    return child
                if command and len(command) > 1 and command[1] == 'gateway':
                    next_pid[0] += 1
                    child.poll.return_value = None
                    child.returncode = None
                    child.pid = next_pid[0]
                    return child
                return real_popen(command, *arguments, **kwargs)

            with mock.patch.dict(JOURNEY['fresh_fixture'].__globals__, {
                    'require_disk_space': lambda *_args, **_kw: {},
                    'fresh_fixture': fresh,
                    'installed_message_identity': lambda *_args, **_kw: identity,
                    'sign_fixture_install': lambda *_args, **_kw: None,
                    'wait_healthy': lambda *_args, **_kw: None,
                    'carrier_ticket': ticket,
                    'cleanup_runtime': lambda *_args, **_kw: {'status': 'passed'},
                    'stop_message_processes': lambda *_args, **_kw: None,
                    'digest': lambda *_args, **_kw: 'a'*64}), \
                    mock.patch.object(JOURNEY['subprocess'], 'Popen', side_effect=launch_or_fail), \
                    mock.patch.object(JOURNEY['subprocess'], 'run', side_effect=configure):
                with self.assertRaisesRegex(AssertionError, 'installed two-Home browser journey failed'):
                    function(build, evidence, fixture_root=root, node_build=node)
            # The page of these stand-in Homes has no passphrase question, and the browser is told so.
            self.assertEqual(told, ['none'])
            self.assertFalse(root.exists())
            receipt = json.loads((evidence/'installed-journeys.json').read_text())
            tail = receipt['browser_log_tail']
            joined = '\n'.join(tail)
            self.assertTrue(tail)
            self.assertEqual(tail[0], reason)
            self.assertIn(reason, joined)
            self.assertIn('exchange_restart_b', joined)
            self.assertNotIn(secret, joined)
            self.assertNotIn(str(root), joined)
            self.assertNotIn(str(home), joined)
            self.assertNotIn(str(node_home), joined)
            self.assertNotIn(cut, joined)
            self.assertEqual(receipt['failure']['message'], 'installed two-Home browser journey failed')

    def test_two_home_messages_keeps_the_browser_log_tail_on_the_receipt(self):
        source = (ROOT/'scripts/ci-installed-journeys.py').read_text()
        needle = 'record["browser_log_tail"] = browser_log_tail('
        self.assertEqual(source.count(needle), 1)
        self.assertNotIn(needle, source.replace(needle, '', 1),
                         'the search word still fires after the wiring line is removed')

    def test_network_arrangement_and_each_observed_ticket_must_match_configuration(self):
        check = JOURNEY['two_home_receipt_valid']
        valid = self.receipt()
        changed = copy.deepcopy(valid)
        changed['network_arrangement'] = 'two-nat'
        self.assertFalse(check(changed, self.identity()))
        self.assertFalse(check(valid, self.identity(), 'two-nat'))
        for index in range(len(valid['direct_endpoint_observations'])):
            for address in ({'Relay':'https://relay.invalid'}, {'Ip':'192.0.2.1:1234'}, {'Ip':'127.0.0.1:1234'}):
                changed = copy.deepcopy(valid)
                changed['direct_endpoint_observations'][index]['ticket_addresses'] = [address]
                self.assertFalse(check(changed, self.identity()), (index, address))
        changed = copy.deepcopy(valid)
        changed['homes'][0]['carrier_bind_address'] = '192.0.2.1:1234'
        self.assertFalse(check(changed, self.identity()))

    def test_promotion_receipt_needs_observed_relay_then_direct_and_failure_proof(self):
        row = self.receipt()
        row['network_arrangement'] = 'relay-to-direct'
        for home in row['homes']:
            host = {'community':'203.0.113.1', 'a':'10.0.1.2', 'b':'10.0.2.2', 'c':'10.0.2.2'}[home['home']]
            home['carrier_bind_address'] = host + ':' + home['carrier_bind_address'].rsplit(':', 1)[1]
        for observed in row['direct_endpoint_observations']:
            observed['ticket_addresses'] = [{'Relay':'https://203.0.113.1:8443/'}]
        row.update(promotion_candidates={'a':'a'*64,'b':'b'*64}, meeting_point={'origin':'https://203.0.113.1:8443/', 'spki_sha256':['a'*64]}, route_observations=['relay', 'direct'], all_carrier_paths_blocked=True, discovery_packets=12,
                   delivery_warning_count=2,
                   visible_failure={'reason':'peer_unreachable', 'ui_detail':'On your Home, not there yet',
                                    'elapsed_ms':65000, 'retry_same_message':True, 'b_alive':True, 'b_health':200, 'dropped_packets':12})
        row['results']['visible_failure'] = 'passed'
        row['results']['network_recovery'] = 'passed'
        check = JOURNEY['two_home_receipt_valid']
        self.assertTrue(check(row, self.identity(), 'relay-to-direct'))
        component = copy.deepcopy(row)
        component['visible_failure'].update(component=True, ui_detail='Sending')
        self.assertFalse(check(component, self.identity(), 'relay-to-direct'))
        component['negative_controls']['sender_delivered']['ui_detail'] = 'Sending'
        self.assertTrue(check(component, self.identity(), 'relay-to-direct'))
        del component['visible_failure']['component']
        self.assertFalse(check(component, self.identity(), 'relay-to-direct'))
        changed = copy.deepcopy(row)
        changed['promotion_candidates'] = {}
        self.assertFalse(check(changed, self.identity(), 'relay-to-direct'))
        changed = copy.deepcopy(row)
        changed['promotion_candidates']['a'] = 'other'
        self.assertFalse(check(changed, self.identity(), 'relay-to-direct'))
        changed = copy.deepcopy(row)
        changed['direct_endpoint_observations'][0]['ticket_addresses'] = [{'Relay':'https://foreign.invalid/'}]
        self.assertFalse(check(changed, self.identity(), 'relay-to-direct'))
        for routes in (['relay'], ['direct'], ['direct', 'relay']):
            changed = copy.deepcopy(row)
            changed['route_observations'] = routes
            self.assertFalse(check(changed, self.identity(), 'relay-to-direct'))
        changed = copy.deepcopy(row)
        changed['visible_failure']['ui_detail'] = 'Arrived'
        self.assertFalse(check(changed, self.identity(), 'relay-to-direct'))
        for key, value in [('all_carrier_paths_blocked',False), ('delivery_warning_count',0),
                           ('delivery_warning_count',3), ('visible_failure',{})]:
            changed = copy.deepcopy(row)
            changed[key] = value
            self.assertFalse(check(changed, self.identity(), 'relay-to-direct'))

    def test_each_reverse_exchange_is_required_and_exact(self):
        for name in self.TRANSITIONS:
            for reverse in ({}, {'sent':'answer', 'received':'other'}):
                row = self.receipt()
                row['transitions'][name]['reverse'] = reverse
                self.assertFalse(JOURNEY['two_home_receipt_valid'](row, self.identity()))

    def test_fixture_removal_refuses_nested_home_process(self):
        remove = JOURNEY['remove_message_fixture']
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()/'fixture'
            root.mkdir()
            row = {'command':str(root/'b/data/bin/elastos')+' gateway'}
            with mock.patch.dict(remove.__globals__, {'process_rows':lambda: {123:row}}):
                with self.assertRaises(AssertionError):
                    remove(root)
            self.assertTrue(root.exists())
            with mock.patch.dict(remove.__globals__, {'process_rows':lambda: {}}):
                remove(root)
            self.assertFalse(root.exists())

    def test_failed_stop_and_disk_check_finish_other_stops_remove_keys_and_write_failure_receipt(self):
        finish = JOURNEY['finish_message_fixture']
        for disk_fails in (False, True):
            with self.subTest(disk_fails=disk_fails), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary).resolve()/'fixture'
                root.mkdir()
                (root/'authority.key').write_text('disposable test key')
                evidence = Path(temporary).resolve()/'evidence'
                evidence.mkdir()
                stopped = []
                children = {'a':mock.Mock(pid=101), 'b':mock.Mock(pid=102), 'community':mock.Mock(pid=103)}
                def stop(name):
                    stopped.append(name)
                    if name == 'a':
                        raise RuntimeError('injected stop failure')
                    del children[name]
                def disk(_):
                    if disk_fails:
                        raise RuntimeError('injected disk failure')
                    return {'free':123}
                fallback = mock.Mock()
                with mock.patch.dict(finish.__globals__, {'process_rows':lambda: {},
                        'stop_message_processes':fallback, 'require_disk_space':disk}):
                    with self.assertRaisesRegex(RuntimeError, 'cleanup failed'):
                        finish(root, root, evidence, {'status':'passed'}, children,
                               {name:JOURNEY['Owner'](root, root, '', '', None) for name in children},
                               stop, None, {}, time.monotonic())
                self.assertEqual(stopped, ['a','b','community'])
                fallback.assert_called_once()
                self.assertFalse(root.exists())
                receipt = json.loads((evidence/'installed-journeys.json').read_text())
                self.assertEqual(receipt['status'], 'failed')
                self.assertTrue(receipt['fixture_removed'])
                self.assertEqual(len(receipt['cleanup_failures']), 2 if disk_fails else 1)
                self.assertNotIn('disposable test key', json.dumps(receipt))

    def test_sigterm_during_the_journey_reaches_its_cleanup_and_restores_the_handler(self):
        with tempfile.TemporaryDirectory() as temporary:
            home, root, evidence = (Path(temporary).resolve()/name for name in ('home', 'fixture', 'evidence'))
            (home/'data').mkdir(parents=True)
            build = JOURNEY['InstalledBuild']('home', home, home/'data', home, self.identity())
            def terminated_while_staging(*_arguments, **_options):
                os.kill(os.getpid(), signal.SIGTERM)
                time.sleep(1)
                raise RuntimeError('SIGTERM did not interrupt the journey')
            ignored = []
            operator = lambda *_: ignored.append(True)
            previous = signal.signal(signal.SIGTERM, operator)
            try:
                with mock.patch.dict(JOURNEY['finish_message_fixture'].__globals__, {
                        'fresh_fixture':terminated_while_staging, 'require_disk_space':lambda *_: {}}):
                    with self.assertRaises(JOURNEY['MessageTermination']):
                        JOURNEY['two_home_messages'](build, evidence, fixture_root=root)
                self.assertIs(signal.getsignal(signal.SIGTERM), operator)
            finally:
                signal.signal(signal.SIGTERM, previous)
            self.assertFalse(ignored)
            self.assertFalse(root.exists())
            receipt = json.loads((evidence/'installed-journeys.json').read_text())
            self.assertTrue(receipt['fixture_removed'])
            self.assertEqual(receipt['failure']['phase'], 'two_home_messages')
            self.assertFalse(JOURNEY['two_home_receipt_valid'](receipt, self.identity()))

    def test_only_a_released_home_may_ask_for_no_passphrase(self):
        asks = JOURNEY['home_asks_passphrase']
        build = lambda repo: mock.Mock(repo=repo)
        self.assertTrue(asks(build(ROOT)))
        with tempfile.TemporaryDirectory() as temporary:
            page = Path(temporary)/'capsules/home/browser/index.html'
            page.parent.mkdir(parents=True)
            page.write_text('<main></main>')
            self.assertFalse(asks(build(Path(temporary))))
            # The same page in this checkout is refused.
            with mock.patch.dict(asks.__globals__, {'__file__':str(Path(temporary)/'scripts/ci-installed-journeys.py')}):
                with self.assertRaisesRegex(AssertionError, 'must ask for a passphrase'):
                    asks(build(Path(temporary)))
            page.unlink()
            with self.assertRaises(FileNotFoundError):
                asks(build(Path(temporary)))
        journey = (ROOT/'scripts/ci-installed-two-home-journey.mjs').read_text()
        self.assertEqual(journey.count("process.env.ELASTOS_TWO_HOME_PASSPHRASE !== 'none'"), 1)
        self.assertEqual(journey.count('await homeReady('), 2)

    def test_work_deadline_interrupts_a_hung_phase_and_restores_the_timer(self):
        before = signal.getsignal(signal.SIGALRM)
        for seconds in (0, 30):
            with self.subTest(alarm_of_caller=seconds), alarm_of_caller(seconds):
                started = time.monotonic()
                with self.assertRaises(JOURNEY['MessageDeadline']):
                    with JOURNEY['message_timeout'](.05):
                        time.sleep(1)
                left, interval = signal.getitimer(signal.ITIMER_REAL)
                self.assertEqual(interval, 0)
                self.assertLessEqual(left, max(0, seconds - .05))
                self.assertGreaterEqual(left, max(0, seconds - (time.monotonic() - started) - .1))
                self.assertEqual(signal.getsignal(signal.SIGALRM), before)

    def test_deadline_cannot_be_swallowed_by_an_oserror_handler(self):
        swallowed = []
        with self.assertRaises(BaseException) as raised:
            with JOURNEY['message_timeout'](.05):
                try:
                    time.sleep(.2)
                except OSError:
                    swallowed.append(True)
        self.assertFalse(swallowed)
        self.assertNotIsInstance(raised.exception, OSError)

    def test_signal_census_cost_does_not_grow_with_process_count(self):
        stop = JOURNEY['stop_message_processes']
        counts = []
        for count in (2,20):
            rows = {pid:{'ppid':0,'start':'fixture birth','command':'fixture child'}
                    for pid in range(100,100+count)}
            census = mock.Mock(return_value=rows)
            with mock.patch.dict(stop.__globals__, {'process_rows':census}), mock.patch.object(os,'kill'):
                with self.assertRaises(AssertionError):
                    stop(mock.Mock(pid=100), rows.copy(), grace=0, killed=0)
            counts.append(census.call_count)
        self.assertEqual(counts[0], counts[1])
        self.assertLessEqual(counts[0], 4)

    def test_a_port_of_a_journey_stays_its_own(self):
        ports = JOURNEY['PORTS']['own_port'].__globals__
        numbers = {kind:JOURNEY['free_port'](kind) for kind in (socket.SOCK_STREAM, socket.SOCK_DGRAM)}
        for kind, number in numbers.items():
            self.assertLess(number, 32768, 'the system gives higher numbers to any program')
            for _start in range(2):  # Home takes it, stops, and takes it again
                with socket.socket(socket.AF_INET, kind) as home:
                    home.bind(('127.0.0.1', number))
            with mock.patch.dict(ports, {'NUMBERS':range(number, number+1)}):
                for asked in numbers:
                    with self.assertRaisesRegex(RuntimeError, 'is taken'):
                        JOURNEY['free_port'](asked)

    def test_sigkill_fallback_stops_a_detached_browser_after_node_exits(self):
        stop = JOURNEY['stop_message_processes']
        with tempfile.TemporaryDirectory() as temporary:
            pidfile = Path(temporary).resolve()/'browser.pid'
            marker = '--two-home-fixture='+str(Path(temporary).resolve())
            termfile = Path(temporary).resolve()/'term-observed'
            detached_code = ('import os,signal,sys,time; from pathlib import Path; '
                             'signal.signal(signal.SIGTERM,lambda *_: Path(sys.argv[3]).write_text("TERM")); '
                             'ready=Path(sys.argv[2]); written=ready.with_suffix(".new"); '
                             'written.write_text(str(os.getpid())); os.replace(written,ready); time.sleep(60)')
            parent_code = ('import subprocess,sys,time; from pathlib import Path\n'
                           'subprocess.Popen([sys.executable,"-c",sys.argv[2],sys.argv[3],sys.argv[1],sys.argv[4]],start_new_session=True)\n'
                           'while not Path(sys.argv[1]).exists(): time.sleep(.01)')
            parent = subprocess.Popen([sys.executable,'-c',parent_code,str(pidfile),detached_code,marker,str(termfile)])
            detached = None
            try:
                parent.wait(timeout=5)
                detached = int(pidfile.read_text())
                # Node has already exited; the fixture marker identifies Chromium.
                # The grace ends when the browser has seen TERM, not by the clock.
                with JOURNEY['message_timeout'](10), \
                        mock.patch.dict(stop.__globals__, {'time':GraceClock(termfile.exists)}):
                    stop(parent, {}, marker, grace=.2, killed=2)
                self.assertTrue(termfile.exists(), 'detached browser received TERM and required KILL')
                rows = JOURNEY['process_rows']()
                self.assertTrue(detached not in rows or rows[detached]['command'].endswith(' <defunct>'))
            finally:
                if detached:
                    try:
                        os.kill(detached, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                if parent.poll() is None:
                    parent.kill()
                parent.wait()

    def installed_data(self, data, commit, tree):
        (data/'bin').mkdir(parents=True)
        (data/'receipts').mkdir()
        runtime = data/'bin/elastos'
        runtime.write_bytes(b'fixture runtime')
        manifest = {'capsules':{}}
        for name in ('home','inbox','chat-room'):
            directory = data/'capsules'/name
            directory.mkdir(parents=True)
            (directory/'index.html').write_text('fixture page')
            manifest['capsules'][name] = {'entrypoint':'index.html',
                'entrypoint_sha256':'sha256:'+JOURNEY['digest'](directory/'index.html'),
                'browser_assets':[{'path':'index.html','sha256':'sha256:'+JOURNEY['digest'](directory/'index.html')}]}
        (data/'components.json').write_text(json.dumps(manifest))
        (data/'receipts/source-home-capsules.json').write_text('{}')
        sha = 'sha256:'+JOURNEY['digest'](runtime)
        receipt = {'source':{'commit':commit,'tree':tree,'clean':True},
                   'runtime':{'built_sha256':sha,'installed_sha256':sha,'parity':True},
                   'components_sha256':'sha256:'+JOURNEY['digest'](data/'components.json'),
                   'source_home_capsule_metadata_receipt_sha256':'sha256:'+JOURNEY['digest'](data/'receipts/source-home-capsules.json')}
        (data/'receipts/source-home-installation.json').write_text(json.dumps(receipt))
        return runtime

    def test_an_installed_build_is_bound_to_its_own_checkout(self):
        with tempfile.TemporaryDirectory() as temporary:
            repo, home = Path(temporary).resolve()/'released', Path(temporary).resolve()/'home'
            repo.mkdir()
            git = lambda *arguments: subprocess.check_output(['git', *arguments], cwd=repo, text=True).strip()
            git('init', '--quiet')
            git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false',
                'commit', '--quiet', '--allow-empty', '--message', 'released fixture')
            self.installed_data(home/'data', git('rev-parse', 'HEAD'), git('rev-parse', 'HEAD^{tree}'))
            build = JOURNEY['installed_build']('released', home, home/'data', repo)
            self.assertEqual((build.name, build.home, build.data, build.repo), ('released', home, home/'data', repo))
            self.assertEqual(build.identity['candidate'], git('rev-parse', 'HEAD'))
            with self.assertRaises(AssertionError):
                JOURNEY['installed_build']('candidate', home, home/'data')

    def test_source_identity_rejects_changed_runtime_and_browser_asset_before_launch(self):
        identify = JOURNEY['installed_message_identity']
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary).resolve()/'data'
            runtime = self.installed_data(data, 'c'*40, 'd'*40)
            def observe():
                with mock.patch.object(identify.__globals__['subprocess'], 'check_output', side_effect=['c'*40,'d'*40]):
                    return identify(data)
            self.assertEqual(observe()['candidate'], 'c'*40)
            (data/'capsules/chat-room/index.html').write_text('stale UI')
            with self.assertRaises(AssertionError):
                observe()
            (data/'capsules/chat-room/index.html').write_text('fixture page')
            runtime.write_bytes(b'stale binary')
            with self.assertRaises(AssertionError):
                observe()


INSTALL = runpy.run_path(str(ROOT / "scripts/install-source-home-runtime.py"))
NETWORK = runpy.run_path(str(ROOT / "scripts/ci-two-nat-network.py"))

class FixtureManifestTests(unittest.TestCase):
    def test_model_holder_keeps_its_original_http_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            data.mkdir()
            (data / "gateway-runtime-coords.json").write_text(json.dumps({
                "api_url": "http://localhost:1234", "attach_secret": "disposable-fixture"}))
            child = mock.Mock()
            post = mock.Mock(side_effect=[{"token": "fixture-token"}, {"data": {"ticket": "fixture-ticket"}}])
            owner = JOURNEY["start_holder"]
            with mock.patch.dict(owner.__globals__, {"wait_healthy": mock.Mock(), "post_json": post}), \
                    mock.patch.object(JOURNEY["subprocess"], "Popen", return_value=child), \
                    mock.patch.object(JOURNEY["subprocess"], "check_output", return_value='{"did":"did:fixture:holder"}'), \
                    mock.patch.object(JOURNEY["subprocess"], "run"):
                started, receipt = owner(home, data, home / "consumer", {})
            self.assertIs(started, child)
            self.assertEqual(receipt["holder_did"], "did:fixture:holder")
            self.assertEqual(post.call_args_list, [
                mock.call("http://localhost:1234/api/auth/attach", {"secret": "disposable-fixture", "scope": "shell"}),
                mock.call("http://localhost:1234/api/provider/peer/get_ticket", {}, "fixture-token")])

    def test_success_requires_a_bounded_receipt(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "receipt.json"
            with self.assertRaisesRegex(RuntimeError, "no receipt"):
                JOURNEY["require_message_receipt"](path)
            path.write_text('{"status":"passed"}')
            self.assertEqual(JOURNEY["require_message_receipt"](path), {"status":"passed"})
            path.write_bytes(b"x" * (1024 * 1024 + 1))
            with self.assertRaisesRegex(RuntimeError, "exceeds its bound"):
                JOURNEY["require_message_receipt"](path)

    def test_management_socket_is_opened_inside_the_home_namespace_with_secret_on_stdin(self):
        topology = NETWORK["MessageNetwork"].__new__(NETWORK["MessageNetwork"])
        topology.names = {"a": "fixture-home-a"}
        with mock.patch.object(NETWORK["subprocess"], "run", return_value=mock.Mock(stdout='{"token":"fixture"}')) as run:
            self.assertEqual(topology.http_json("a", "http://localhost/api/auth/attach",
                                                {"secret":"disposable-fixture-input"}), {"token":"fixture"})
        arguments, = run.call_args.args
        self.assertEqual(arguments[:4], ["ip", "netns", "exec", "fixture-home-a"])
        self.assertNotIn("disposable-fixture-input", " ".join(arguments))
        self.assertEqual(json.loads(run.call_args.kwargs["input"])["body"], {"secret":"disposable-fixture-input"})
        self.assertEqual(run.call_args.kwargs["timeout"], 65)

    def test_a_port_in_a_private_network_stays_its_homes_own(self):
        topology = NETWORK["MessageNetwork"].__new__(NETWORK["MessageNetwork"])
        topology.given, topology.home_ips = set(), {"community": "127.0.0.1"}
        kinds = (socket.SOCK_STREAM, socket.SOCK_DGRAM)
        numbers = [topology.free_port("community", kind) for kind in kinds for _home in range(2)]
        self.assertEqual(len(set(numbers)), 4)
        for number in numbers:
            self.assertLess(number, 32768, "the system gives higher numbers to any program, also while Home is stopped")
        for kind in kinds:
            with socket.socket(socket.AF_INET, kind) as other:
                other.bind(("127.0.0.1", 0))
                taken = other.getsockname()[1]
                with mock.patch.dict(topology.free_port.__func__.__globals__, {"NUMBERS": (taken, numbers[0])}):
                    topology.given = set()
                    self.assertEqual(topology.free_port("community", kind), numbers[0], "a taken number is left out")
                    with self.assertRaises(subprocess.CalledProcessError):
                        topology.free_port("community", kind)

    def private_log(self, text):
        file = tempfile.NamedTemporaryFile(suffix=".private.log")
        self.addCleanup(file.close)
        file.write(text.encode())
        file.flush()
        return Path(file.name)

    def test_a_refused_start_names_its_reason_class_and_nothing_private(self):
        reason = JOURNEY["start_reason"]
        starting = ("[gateway] ElastOS 3.0.0 starting on 127.0.0.1:20001\n"
                    "\x1b[2m2026-12-27T16:16:55Z\x1b[0m \x1b[32m INFO\x1b[0m elastos: checking local app files\n"
                    "\x1b[33m WARN\x1b[0m elastos: a helper was refused: Permission denied (os error 13)\n"
                    "INFO elastos::server_infra: collaboration startup: starting Carrier\n")
        carrier = ("Error: Could not start the configured listener for peer connections\n\nCaused by:\n"
                   "    0: Failed to bind requested Carrier address 10.0.2.2:46307\n"
                   "    1: Failed to bind sockets\n    2: Address already in use (os error 98)\n")
        self.assertEqual(reason(self.private_log(starting + carrier)),
                         "its Carrier port is taken, last seen when it began to start Carrier")
        web = "Error: Port 20001 is in use, perhaps by another Home on this computer. Stop that one, or start this one with another address.\n"
        started = starting + "INFO collaboration startup: background workers started\n"
        self.assertEqual(reason(self.private_log(started + web)), "its web port is taken, after Community had started")
        held = "Error: another ElastOS host already owns /home/ana/data/host-process.lock (pid 7, role 'gateway')\n"
        self.assertEqual(reason(self.private_log(held)),
                         "another process holds the lock of its data folder, before its first line")
        begun = "[gateway] ElastOS 3.0.0 starting on 127.0.0.1:20001\n"
        self.assertEqual(reason(self.private_log(begun + held)),
                         "another process holds the lock of its data folder, before it started its services")
        entering = 'setting the network namespace "carrier-1" failed: Invalid argument\n'
        self.assertEqual(reason(self.private_log(entering)), "its private network could not be entered, before its first line")
        # A cause that nobody expected is said to be unknown. Its text stays private.
        unknown = reason(self.private_log(starting + "Error: ana@example.org is not welcome\n"))
        self.assertEqual(unknown, "Home gave a reason that this check does not know, last seen when it began to start Carrier")
        # Home went on after a warning, so the warning is not why it ended.
        self.assertEqual(reason(self.private_log(starting)), "Home gave no reason, last seen when it began to start Carrier")
        panic = "thread 'main' panicked at /home/ana/src/main.rs:7:1:\nPermission denied\n"
        self.assertEqual(reason(self.private_log(starting + panic)), "the program panicked, last seen when it began to start Carrier")
        # What an earlier start of the same Home said does not count.
        earlier = starting + carrier
        log = self.private_log(earlier + started + web)
        self.assertEqual(reason(log, len(earlier.encode())), "its web port is taken, after Community had started")
        self.assertEqual(reason(log, len((earlier + started + web).encode())),
                         "Home gave no reason, before its first line")
        self.assertIn("cannot be read", reason(log.with_name("missing.private.log")))
        with mock.patch.dict(reason.__globals__, {"START_LOG_LIMIT": 8}):
            self.assertIn("too long", reason(log))

    def test_the_health_wait_says_why_a_home_ended_and_where_a_slow_one_stands(self):
        wait = JOURNEY["wait_healthy"]
        log = self.private_log("Error: another ElastOS host already owns /home/ana/data\n")
        child = mock.Mock(spec=["poll"])
        child.poll.return_value = 1
        with self.assertRaises(AssertionError) as raised:
            wait(child, "127.0.0.1:1", "two-Home b", log=log)
        said = "installed two-Home b did not become healthy (exit 1): another process holds the lock of its data folder, before its first line"
        self.assertEqual(str(raised.exception), said)
        receipt = JOURNEY["observer_failure"]("two_home_messages", raised.exception)
        self.assertEqual(receipt["message"], said, "the receipt keeps the words")
        child.poll.return_value = None
        with mock.patch.dict(wait.__globals__, {"time": mock.Mock(monotonic=mock.Mock(side_effect=[0, 200]))}), \
                self.assertRaisesRegex(RuntimeError, r"^installed two-Home b health deadline: another process holds"):
            wait(child, "127.0.0.1:1", "two-Home b", log=log)

    def test_every_reason_class_stands_in_homes_own_source_and_keeps_its_words_in_the_receipt(self):
        crates = ROOT / "elastos/crates/elastos-server/src"
        source = "".join(path.read_text() for path in crates.rglob("*.rs"))
        systems = {"Address already in use", "Resource temporarily unavailable", "No space left on device",
                   "Too many open files", "Permission denied", "panicked at", "network namespace", "mount of /sys failed",
                   "exec of "}  # the last three are said by `ip netns exec`
        rows = [(name, mark) for name, marks in JOURNEY["START_REFUSALS"] for mark in marks if mark not in systems]
        for name, mark in [*rows, *JOURNEY["START_STEPS"]]:
            with self.subTest(name=name):
                self.assertIn(mark, source, "Home no longer says this, so the check would call it unknown")
        for name, _marks in JOURNEY["START_REFUSALS"]:
            self.assertEqual(JOURNEY["redact"](name), name)

    def test_the_small_home_has_every_program_that_home_demands_before_it_opens_an_app(self):
        source = (ROOT / "elastos/crates/elastos-server/src/runtime_control.rs").read_text()
        demanded = set()
        for name in ("NATIVE_PROVIDERS", "COMPONENTS"):
            [listed] = re.findall(rf"^const MANAGED_RUNTIME_REQUIRED_{name}: &\[&str\] = &\[([^\]]*)\];", source, re.MULTILINE)
            demanded |= set(re.findall(r'"([^"]+)"', listed))
        self.assertIn("localhost-provider", demanded)
        [worker] = re.findall(r'^const APP_WORKER: &str = "([^"]+)";', source, re.MULTILINE)
        self.assertEqual((demanded | {worker}) - set(JOURNEY["MESSAGE_PROGRAMS"]), set(),
                         "without one of these the desktop does not start, and the journey stands still on GitHub")

    def test_a_failed_journey_says_why_a_home_opened_no_app_and_nothing_private(self):
        refusal = JOURNEY["app_refusal"]
        begun = "INFO elastos: checking local app files\nWARN elastos::server_infra: chain-provider binary is not installed\n"
        self.assertIsNone(refusal(self.private_log(begun)))
        failed = begun + "\x1b[33m WARN\x1b[0m gateway_home_runtime: Home Runtime startup failed elapsed_ms=14 error="
        missing = failed + "HOME prerequisites not installed: did-provider, localhost-provider\n\nRun first:\n\n  elastos setup\n"
        said = "a program that Home needs for its apps is not installed: did-provider, localhost-provider"
        self.assertEqual(refusal(self.private_log(missing)), said)
        private = self.private_log(failed + "ana@example.org may not read /home/ana/data\n")
        self.assertEqual(refusal(private), "Home's Runtime for apps did not start")
        self.assertIn("cannot be read", refusal(private.with_name("missing.private.log")))
        source = "".join(path.read_text() for crate in ("elastos-server", "elastos-compute")
                         for path in (ROOT / "elastos/crates" / crate / "src").rglob("*.rs"))
        for name, mark in JOURNEY["APP_REFUSALS"]:
            with self.subTest(name=name):
                self.assertIn(mark.partition(": (")[0], source, "Home no longer says this")
                self.assertEqual(JOURNEY["redact"](name), name)

    def test_every_launched_home_hands_its_log_to_the_health_wait(self):
        for name in ("scripts/ci-installed-journeys.py", "scripts/ci-installed-journeys.sh"):
            text = (ROOT / name).read_text()
            calls = re.findall(r"""(?<!def )wait_healthy(?:"\])?\((?:[^()]|\([^()]*\))*\)""", text)
            self.assertEqual(len(calls), 4 if name.endswith("py") else 1)
            for call in calls:
                self.assertIn("log=", call)

    def test_runtime_input_preserves_bytes_and_passes_the_single_link_artifact_gate(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            built = root / "cargo-output"
            built.write_bytes(b"checksum fixture only; never executed")
            built.chmod(0o755)
            os.link(built, root / "cargo-deps-twin")
            with self.assertRaises(INSTALL["InstallError"]):
                INSTALL["hash_file"](built, 1024, executable=True, trusted_runtime=True)
            staged = JOURNEY["stage_runtime_input"](built, root / "runtime-input")
            self.assertEqual(staged.stat().st_nlink, 1)
            self.assertEqual(stat.S_IMODE(staged.stat().st_mode), 0o700)
            self.assertEqual(staged.read_bytes(), built.read_bytes())
            INSTALL["hash_file"](staged, 1024, executable=True, trusted_runtime=True)

    def test_fixture_contains_only_copied_apps_and_passes_the_shared_source_validator(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            data = root / "data"
            (data / "bin").mkdir(parents=True)
            programs = root / "programs"
            programs.mkdir()
            for name in JOURNEY["MESSAGE_PROGRAMS"]:
                (programs / name).write_bytes(name.encode() + b" fixture for hashing only; this is never executed")
            source = root / "source"
            (source / "capsules").mkdir(parents=True)
            for name in ("scripts", "components.json"):
                (source / name).symlink_to(ROOT / name)
            apps = JOURNEY["agent_apps"](ROOT)
            self.assertEqual(apps, ("agent-host", "helper"))
            providers = JOURNEY["MESSAGE_PROVIDERS"]
            for name in (*JOURNEY["MESSAGE_CAPSULES"], *apps, *providers):
                shutil.copytree(ROOT / "capsules" / name, source / "capsules" / name,
                                ignore=shutil.ignore_patterns("target", "*.component.wasm"))
            with self.assertRaises(subprocess.CalledProcessError):
                JOURNEY["prepare_assets"](source, data, programs)
            shutil.rmtree(data)
            (data / "bin").mkdir(parents=True)
            sources = JOURNEY["message_app_sources"](source)
            self.assertEqual({name: str(folder.relative_to(source / "capsules")) for name, folder in sources.items()},
                             {"home": "home", "home-desk": "home-desk", "inbox": "inbox/sealed", "chat-room": "chat-room/app",
                              "agent-host": "agent-host", "helper": "helper"})
            for name in ("home-desk", "inbox", "chat-room", *apps):
                (sources[name] / f"{name}.component.wasm").write_bytes(b"stand-in for the built program")
            JOURNEY["prepare_assets"](source, data, programs)
            manifest = json.loads((data / "components.json").read_text())
            self.assertEqual(set(manifest["capsules"]), {*JOURNEY["MESSAGE_CAPSULES"], *apps})
            for name in JOURNEY["MESSAGE_PROGRAMS"]:
                self.assertEqual((data / "bin" / name).read_bytes(), (programs / name).read_bytes())
                self.assertEqual(manifest["external"][name]["platforms"]["linux-amd64"]["checksum"],
                                 "sha256:" + JOURNEY["digest"](programs / name))
            for name in providers:
                self.assertEqual((data / "capsules" / name / "capsule.json").read_bytes(),
                                 (ROOT / "capsules" / name / "capsule.json").read_bytes())
            # The signer takes this list as it is: each marked app has its files here.
            self.assertEqual({name for name, row in manifest["external"].items() if "agent_app" in row}, set(apps))
            for name in apps:
                self.assertTrue((data / "capsules" / name / f"{name}.component.wasm").is_file())
            INSTALL["validate_source_components"](manifest, "linux-amd64")
            # A stray source capsule from the full catalogue reopens the gap.
            manifest["capsules"]["uninstalled"] = {
                "entrypoint_sha256": "sha256:" + "a" * 64, "sha256": "", "cid": ""}
            manifest["external"]["uninstalled"] = {
                "platforms": {"linux-amd64": {"checksum": "sha256:" + "b" * 64}}}
            with self.assertRaises(INSTALL["InstallError"]):
                INSTALL["validate_source_components"](manifest, "linux-amd64")


if __name__ == '__main__':
    unittest.main()
