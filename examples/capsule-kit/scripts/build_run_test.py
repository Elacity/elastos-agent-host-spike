"""Offline runner acceptance. Every fixture and build directory is removed."""
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import unittest
from unittest.mock import patch, Mock


def load(name):
    loader = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + '.py'))
    module = importlib.util.module_from_spec(loader)
    loader.loader.exec_module(module)
    return module


fixtures = load('build_input_test')
runner = load('build_run')
TARGET = fixtures.TARGET


class FixtureBase(unittest.TestCase):
    setUp = fixtures.BuildInputTests.setUp
    git = fixtures.BuildInputTests.git
    write = fixtures.BuildInputTests.write
    refresh = fixtures.BuildInputTests.refresh

    def real_pin(self):
        # Probe host capability independently: runner argument regressions must fail.
        candidates = []
        if sys.platform == 'darwin':
            candidates = [['/usr/bin/sandbox-exec', '-p', '(version 1)\n(allow default)\n']]
        elif sys.platform == 'linux':
            tool = next((p for p in ('/usr/bin/unshare', '/bin/unshare') if os.access(p, os.X_OK)), None)
            if tool:
                candidates = [[tool, '--net', '--map-root-user', '--']]
                if os.geteuid() == 0: candidates.append([tool, '--net', '--'])
        reason = 'host network isolation unavailable: no supported isolation tool'
        for prefix in candidates:
            try:
                probe = subprocess.run(prefix + [sys.executable, '-I', '-c', ''],
                                       cwd='/', capture_output=True, timeout=15)
                if probe.returncode == 0: break
                reason = 'host network isolation unavailable: ' + probe.stderr.decode('utf-8', 'replace').strip()
            except (OSError, subprocess.TimeoutExpired) as error:
                reason = 'host network isolation unavailable: ' + str(error)
        else:
            print(reason)
            self.skipTest(reason)
        # Use the already installed pin, even when this test's cwd has an override.
        env = dict(os.environ, RUSTUP_TOOLCHAIN='1.95.0')
        result = subprocess.run(runner.wrap(runner.isolation_prefix(), ['rustc', '-vV']),
                                env=env, cwd='/', capture_output=True, check=True)
        self.spec['rustc_verbose'] = result.stdout.decode()



class AcceptanceTests(FixtureBase):
    def test_empty_cache_path_dependency(self):
        self.real_pin()
        self.write('dep/Cargo.toml', '[package]\nname="dep"\nversion="0.1.0"\nedition="2021"\n')
        self.write('dep/src/lib.rs', 'pub fn value() -> u32 { 42 }')
        self.write('src/main.rs', 'fn main() { assert_eq!(dep::value(), 42); }')
        self.write('Cargo.toml', (self.root / 'Cargo.toml').read_text() + '\n[dependencies]\ndep={path="dep"}\n')
        self.write('Cargo.lock', fixtures.LOCK + 'dependencies=["dep"]\n[[package]]\nname="dep"\nversion="0.1.0"\n')
        self.refresh()
        artifact, digest = runner.run(self.spec, self.root, self.work, TARGET)
        self.assertEqual(artifact, self.work / 'target' / TARGET / 'debug/app.wasm')
        self.assertEqual(digest, hashlib.sha256(artifact.read_bytes()).hexdigest())
        # Nothing was fetched: Cargo writes only its own lock and bookkeeping files, never a registry or git checkout.
        names = {p.name for p in (self.work / 'cargo-home').iterdir()}
        self.assertIn('config.toml', names)
        self.assertFalse(names & {'registry', 'git'}, names)

    def test_tcp_isolation(self):
        self.real_pin()
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            listener.listen()
            listener.settimeout(0.2)
            address = '127.0.0.1:' + str(listener.getsockname()[1])
            self.write('build.rs', 'fn main() { std::fs::write(std::path::Path::new(&std::env::var("CARGO_TARGET_DIR").unwrap()).join("attempted"), b"dialing").unwrap(); let addr = "' + address + '".parse().unwrap(); '
                       'if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(2)).is_err() '
                       '{ panic!("network blocked"); } }')
            self.refresh()
            refusal = None
            try:
                runner.run(self.spec, self.root, self.work, TARGET)
            except runner.Refusal as error:
                refusal = str(error)
            connections = 0
            try:
                connection, _ = listener.accept()
                connection.close()
                connections += 1
            except socket.timeout:
                pass
            self.assertEqual((self.work / 'target' / 'attempted').read_bytes(), b'dialing')
            self.assertEqual(connections, 0, 'build.rs reached the host listener')
            self.assertTrue(refusal.startswith('build_failed'), refusal)

    def test_cli_success(self):
        self.real_pin()
        spec = self.base / 'spec.json'
        spec.write_text(json.dumps(self.spec))
        result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE),
                                 str(spec), str(self.root), str(self.work), TARGET], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        artifact = self.work / 'target' / TARGET / 'debug/app.wasm'
        self.assertEqual(result.stdout, hashlib.sha256(artifact.read_bytes()).hexdigest() + '  ' + str(artifact) + '\n')

    def test_cli_default_rustup_home(self):
        # A stock rustup install exports no RUSTUP_HOME: the runner must find $HOME/.rustup itself.
        self.real_pin()
        operator = self.base / 'operator'
        operator.mkdir()
        (operator / '.rustup').symlink_to(os.environ.get('RUSTUP_HOME') or Path.home() / '.rustup')
        spec = self.base / 'spec.json'
        spec.write_text(json.dumps(self.spec))
        env = {k: v for k, v in os.environ.items() if k != 'RUSTUP_HOME'}
        env.update(HOME=str(operator), RUSTUP_AUTO_INSTALL='0')
        result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE), str(spec), str(self.root),
                                 str(self.work), TARGET], env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        artifact = self.work / 'target' / TARGET / 'debug/app.wasm'
        self.assertEqual(result.stdout, hashlib.sha256(artifact.read_bytes()).hexdigest() + '  ' + str(artifact) + '\n')
        self.assertFalse((self.work / 'home' / '.rustup').exists())

    def test_real_missing_artifact(self):
        self.real_pin()
        (self.root / 'src/main.rs').unlink()
        self.write('src/lib.rs', 'pub fn value() {}')
        self.refresh()
        with self.assertRaisesRegex(runner.Refusal, '^missing_artifact$'):
            runner.run(self.spec, self.root, self.work, TARGET)

    def test_real_multiple_artifacts(self):
        self.real_pin()
        self.write('src/bin/second.rs', 'fn main() {}')
        self.refresh()
        with self.assertRaisesRegex(runner.Refusal, '^multiple_artifacts$'):
            runner.run(self.spec, self.root, self.work, TARGET)


class UnitTests(FixtureBase):
    def invoke(self, effect=None, artifacts=('app.wasm',), stderr=b''):
        target = self.base / 'target' / TARGET / 'debug'
        target.mkdir(parents=True, exist_ok=True)
        for name in artifacts:
            (target / name).write_bytes(b'wasm')
        env = {'CARGO_TARGET_DIR': str(target.parent.parent)}
        command = ['cargo', 'build']
        effects = effect or [subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode()),
                             subprocess.CompletedProcess([], 0, (str(self.base) + '\n').encode()),
                             subprocess.CompletedProcess([], 0)]
        child = Mock(returncode=0, pid=123, stderr=io.BytesIO(stderr))
        child.__enter__ = Mock(return_value=child)
        child.__exit__ = Mock(return_value=False)
        cargo_effect = effects[2] if len(effects) > 2 else None
        if isinstance(cargo_effect, BaseException): child.wait.side_effect = [cargo_effect, None]
        elif cargo_effect is not None: child.returncode = cargo_effect.returncode
        with patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
             patch.object(runner.build_input, 'prepare', return_value=(self.root, env, command)) as prepare, \
             patch.object(runner.os, 'killpg') as kill, \
             patch.object(runner.subprocess, 'Popen', return_value=child) as execute, \
             patch.object(runner.subprocess, 'run', side_effect=effects[:2]):
            result = runner.run(self.spec, self.root, self.work, TARGET)
            self.assertEqual(execute.call_args.kwargs['env'], env)
            self.assertEqual(execute.call_args.kwargs['cwd'], self.root)
            self.assertEqual(execute.call_args.args[0], ['isolator', 'cargo', 'build'])
            self.assertTrue(execute.call_args.kwargs['start_new_session'])
            self.assertEqual(prepare.call_args.args[3], fixtures.RUSTC)
            return result

    def test_artifacts(self):
        artifact, digest = self.invoke()
        self.assertEqual(digest, hashlib.sha256(b'wasm').hexdigest())
        artifact.unlink()
        artifact.symlink_to(self.root / 'Cargo.lock')
        with self.assertRaisesRegex(runner.Refusal, '^invalid_artifact$'):
            self.invoke(artifacts=())

    def test_subprocess_failures(self):
        good = subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode())
        for error in (OSError(), subprocess.TimeoutExpired('x', 1), subprocess.CompletedProcess([], 1),
                      subprocess.CompletedProcess([], 0, b'\xff')):
            with self.subTest(error=error), self.assertRaisesRegex(runner.Refusal, '^unpinned_compiler$'):
                self.invoke([error])
        sysroot = subprocess.CompletedProcess([], 0, (str(self.base) + '\n').encode())
        for error in (OSError(), subprocess.TimeoutExpired('x', 1), subprocess.CompletedProcess([], 1),
                      subprocess.CompletedProcess([], 0, b'\xff')):
            with self.subTest(sysroot=error), self.assertRaisesRegex(runner.Refusal, '^unpinned_compiler$'):
                self.invoke([good, error])
        for error in (OSError(), subprocess.TimeoutExpired('x', 1), subprocess.CompletedProcess([], 1)):
            with self.subTest(error=error), self.assertRaisesRegex(runner.Refusal, '^build_failed$'):
                self.invoke([good, sysroot, error])

    def test_stderr_tail(self):
        good = subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode())
        sysroot = subprocess.CompletedProcess([], 0, (str(self.base) + '\n').encode())
        for data in (b'', b'x' * 20000 + '€'.encode() * 3000 + b'END',
                     b'x' * 20000 + '€'.encode() * 3000 + b'\xff' * 4096 + b'END'):
            for error in (subprocess.CompletedProcess([], 1), subprocess.TimeoutExpired('cargo', 600)):
                with self.subTest(size=len(data), error=error), self.assertRaises(runner.Refusal) as caught:
                    self.invoke([good, sysroot, error], stderr=data)
                message = str(caught.exception)
                if not data:
                    self.assertEqual(message, 'build_failed')
                else:
                    self.assertTrue(message.startswith('build_failed: '))
                    self.assertLessEqual(len(message.removeprefix('build_failed: ').encode()), 4096)
                    self.assertTrue(message.endswith('END'))

    def test_stderr_pipe_drains_beyond_capacity(self):
        # Real pipe: waiting without a concurrent reader would deadlock here.
        command = [sys.executable, '-I', '-c',
                   "import sys; sys.stderr.buffer.write(b'x' * (256 * 1024) + "
                   "'€'.encode() * 3000 + bytes([255]) * 4096 + b'END'); sys.exit(1)"]
        with patch.object(runner, 'isolation_prefix', return_value=[]), \
             patch.object(runner.subprocess, 'run', side_effect=[
                 subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode()),
                 subprocess.CompletedProcess([], 0, (str(self.base) + '\n').encode())]), \
             patch.object(runner.build_input, 'prepare', return_value=(self.root, {}, command)):
            with self.assertRaises(runner.Refusal) as caught:
                runner.run(self.spec, self.root, self.work, TARGET)
        detail = str(caught.exception).removeprefix('build_failed: ')
        self.assertLessEqual(len(detail.encode()), 4096)
        self.assertTrue(detail.endswith('END'), detail)

    def test_unparseable_compiler_before_isolation(self):
        with patch.object(runner, 'isolation_prefix') as isolate:
            for verbose in ('garbage', None, fixtures.RUSTC + 'release: 1.95.0\n'):
                with self.assertRaisesRegex(runner.Refusal, '^unpinned_compiler$'):
                    runner.run(dict(self.spec, rustc_verbose=verbose), self.root, self.work, TARGET)
            isolate.assert_not_called()

    def test_real_pin_keeps_runner_regressions_hard(self):
        with patch.object(runner.sys, 'platform', 'darwin'), \
             patch.object(runner.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)), \
             patch.object(runner, 'isolation_prefix', side_effect=runner.Refusal('broken')):
            with self.assertRaisesRegex(runner.Refusal, '^broken$'):
                self.real_pin()

    def test_real_pin_skips_unavailable_host(self):
        with patch.object(runner.sys, 'platform', 'darwin'), \
             patch.object(runner.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1, stderr=b'denied')), \
             patch.object(runner, 'isolation_prefix') as isolate:
            with self.assertRaisesRegex(unittest.SkipTest, 'host network isolation unavailable: denied'):
                self.real_pin()
            isolate.assert_not_called()

    def test_observation_environment_and_order(self):
        commands = []
        def observe(command, **kwargs):
            self.assertFalse(self.work.exists())
            commands.append(command)
            self.assertEqual(command, ['isolator', 'rustc', '-vV'] if len(commands) == 1 else
                             ['isolator', 'rustc', '--print', 'sysroot'])
            self.assertEqual(kwargs['cwd'], '/')
            self.assertEqual(kwargs['timeout'], 30)
            self.assertTrue(kwargs['capture_output'])
            self.assertEqual(set(kwargs['env']), {'HOME', 'TMPDIR', 'CARGO_HOME', 'CARGO_TARGET_DIR', 'RUSTUP_HOME',
                             'RUSTUP_AUTO_INSTALL', 'RUSTUP_TOOLCHAIN', 'CARGO_INCREMENTAL', 'SOURCE_DATE_EPOCH',
                             'LC_ALL', 'TZ'} | ({'PATH'} & os.environ.keys()))
            self.assertEqual(kwargs['env']['RUSTUP_HOME'], str(self.base / 'rustup'))
            self.assertEqual(kwargs['env']['RUSTUP_AUTO_INSTALL'], '0')
            self.assertEqual(kwargs['env']['RUSTUP_TOOLCHAIN'], '1.95.0-aarch64-apple-darwin')
            self.assertEqual(kwargs['env']['CARGO_HOME'], str(self.work / 'cargo-home'))
            output = fixtures.RUSTC if len(commands) == 1 else str(self.base) + '\n'
            return subprocess.CompletedProcess([], 0, output.encode())
        (self.base / 'rustup').mkdir()
        with patch.dict(os.environ, {'SECRET': '1', 'LD_PRELOAD': 'evil', 'RUSTFLAGS': 'evil',
                                     'RUSTUP_HOME': str(self.base / 'rustup')}), \
             patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
             patch.object(runner.subprocess, 'run', side_effect=observe), \
             patch.object(runner.build_input, 'prepare', side_effect=runner.Refusal('stopped')) as prepare:
            with self.assertRaisesRegex(runner.Refusal, '^stopped$'):
                runner.run(self.spec, self.root, self.work, TARGET)
            self.assertEqual(len(commands), 2)
            prepare.assert_called_once_with(self.spec, self.root, self.work, fixtures.RUSTC, TARGET,
                                            sysroot=str(self.base))

    def test_timeout_kills_process_group(self):
        for kill_error in (None, ProcessLookupError()):
            child = Mock(returncode=0, pid=123, stderr=io.BytesIO(b''))
            child.__enter__ = Mock(return_value=child)
            child.__exit__ = Mock(return_value=False)
            child.wait.side_effect = [subprocess.TimeoutExpired('cargo', 600), None]
            with self.subTest(kill_error=kill_error), \
                 patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
                 patch.object(runner.subprocess, 'run', side_effect=[
                     subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode()),
                     subprocess.CompletedProcess([], 0, (str(self.base) + '\n').encode())]), \
                 patch.object(runner.build_input, 'rustc_sysroot') as unisolated, \
                 patch.object(runner.os, 'killpg', side_effect=kill_error) as kill, \
                 patch.object(runner.subprocess, 'Popen', return_value=child) as execute:
                with patch.object(runner.build_input, 'prepare', return_value=(self.root, {}, ['cargo'])):
                    with self.assertRaisesRegex(runner.Refusal, '^build_failed$'):
                        runner.run(self.spec, self.root, self.work, TARGET)
                unisolated.assert_not_called()
                kill.assert_called_once_with(123, signal.SIGKILL)
                self.assertEqual(child.wait.call_args_list, [unittest.mock.call(timeout=600), unittest.mock.call()])
                self.assertEqual(execute.call_args.kwargs['stderr'], subprocess.PIPE)
                for key in ('stdin', 'stdout'):
                    self.assertEqual(execute.call_args.kwargs[key], subprocess.DEVNULL)

    def test_supplied_sysroot_skips_unisolated_observation(self):
        real_run = subprocess.run
        def observe(command, **kwargs):
            if command[:1] == ['isolator']:
                output = fixtures.RUSTC if command[-1] == '-vV' else str(self.base) + '\n'
                return subprocess.CompletedProcess([], 0, output.encode())
            return real_run(command, **kwargs)
        with patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
             patch.object(runner.subprocess, 'run', side_effect=observe), \
             patch.object(runner.build_input, 'rustc_sysroot') as unisolated:
            real_popen = subprocess.Popen
            def spawn(command, **kwargs):
                if command[:1] == ['isolator']: raise OSError()
                return real_popen(command, **kwargs)
            with patch.object(runner.subprocess, 'Popen', side_effect=spawn):
                with self.assertRaisesRegex(runner.Refusal, '^build_failed$'):
                    runner.run(self.spec, self.root, self.work, TARGET)
            unisolated.assert_not_called()

    def test_isolation_selection_and_probe(self):
        for platform, expected in [('darwin', '/usr/bin/sandbox-exec'), ('linux', '/usr/bin/unshare')]:
            with patch.object(runner.sys, 'platform', platform), patch.object(runner.os, 'access', return_value=True), \
                 patch.object(runner.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as probe:
                prefix = runner.isolation_prefix()
                self.assertEqual(prefix[0], expected)
                if platform == 'darwin': self.assertIn('(deny network*)', prefix[2])
                self.assertEqual(probe.call_args.args[0], prefix + [sys.executable, '-I', '-c', ''])
        for platform, available, error in [('win32', True, None), ('linux', False, None),
                                         ('darwin', True, OSError()), ('linux', True, subprocess.TimeoutExpired('x', 15)),
                                         ('darwin', True, subprocess.CompletedProcess([], 1))]:
            with patch.object(runner.sys, 'platform', platform), patch.object(runner.os, 'access', return_value=available), \
                 patch.object(runner.subprocess, 'run', side_effect=error if isinstance(error, Exception) else None,
                              return_value=error), patch.object(runner.build_input, 'prepare') as prepare:
                with self.assertRaisesRegex(runner.Refusal, '^network_isolation_unavailable$'):
                    runner.run(self.spec, self.root, self.work, TARGET)
                prepare.assert_not_called()

    def test_linux_fallbacks(self):
        with patch.object(runner.sys, 'platform', 'linux'), \
             patch.object(runner.os, 'access', side_effect=lambda p, mode: p == '/bin/unshare'), \
             patch.object(runner.os, 'geteuid', return_value=1000), \
             patch.object(runner.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)):
            self.assertEqual(runner.isolation_prefix(), ['/bin/unshare', '--net', '--map-root-user', '--'])
        with patch.object(runner.sys, 'platform', 'linux'), \
             patch.object(runner.os, 'access', return_value=True), \
             patch.object(runner.os, 'geteuid', return_value=0), \
             patch.object(runner.subprocess, 'run', side_effect=[subprocess.CompletedProcess([], 1),
                                                               subprocess.CompletedProcess([], 0)]):
            self.assertEqual(runner.isolation_prefix(), ['/usr/bin/unshare', '--net', '--'])

    def test_missing_and_multiple_artifacts(self):
        with self.assertRaisesRegex(runner.Refusal, '^missing_artifact$'):
            self.invoke(artifacts=())
        with self.assertRaisesRegex(runner.Refusal, '^multiple_artifacts$'):
            self.invoke(artifacts=('one.wasm', 'two.wasm'))

    def test_spawn_failure(self):
        with patch.object(runner.subprocess, 'Popen', side_effect=OSError()):
            # invoke owns a separate Popen mock, so exercise run directly here.
            with patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
                 patch.object(runner.subprocess, 'run', side_effect=[
                     subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode()),
                     subprocess.CompletedProcess([], 0, (str(self.base) + '\n').encode())]), \
                 patch.object(runner.build_input, 'prepare', return_value=(self.root, {}, ['cargo'])):
                with self.assertRaisesRegex(runner.Refusal, '^build_failed$'):
                    runner.run(self.spec, self.root, self.work, TARGET)

    def test_types_and_invalid_spec(self):
        for args in [(self.spec, None, self.work, TARGET), (self.spec, self.root, None, TARGET),
                     (self.spec, self.root, self.work, None)]:
            with self.assertRaises(TypeError):
                runner.run(*args)
        with patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
             patch.object(runner.subprocess, 'run') as execute:
            with self.assertRaisesRegex(runner.Refusal, '^invalid_spec$'):
                runner.run({}, self.root, self.work, TARGET)
            execute.assert_not_called()

    def test_work_dir_resolve_failure(self):
        with patch.object(Path, 'resolve', side_effect=OSError()):
            with self.assertRaisesRegex(runner.Refusal, '^invalid_input$'):
                runner.run(self.spec, self.root, self.work, TARGET)

    def test_symlink_loop(self):
        loop = self.base / 'loop'
        loop.symlink_to(loop)
        spec = self.base / 'spec.json'
        spec.write_text(json.dumps(self.spec))
        for work in (loop, loop / 'child'):
            with self.assertRaisesRegex(runner.Refusal, '^invalid_input$'):
                runner.run(self.spec, self.root, work, TARGET)
            result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE),
                                     str(spec), str(self.root), str(work), TARGET], capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stderr, 'refused: invalid_input\n')

    def test_symlink_loop_any_python(self):
        # Python 3.13's Path.resolve() returns on a loop; emulate it so the guard is proven on 3.11 and 3.12 too.
        loop = self.base / 'loop'
        loop.symlink_to(loop)
        lenient = lambda path, strict=False: Path(os.path.realpath(path, strict=strict))
        for work in (loop, loop / 'child'):
            with self.subTest(work=work), patch.object(Path, 'resolve', lenient), \
                 patch.object(runner, 'isolation_prefix', side_effect=runner.Refusal('network_isolation_unavailable')), \
                 self.assertRaisesRegex(runner.Refusal, '^invalid_input$'):
                runner.run(self.spec, self.root, work, TARGET)

    def test_symlink_loop_plant(self):
        result = unittest.TestResult()
        with patch.object(runner.build_input, 'resolve', lambda path: path.resolve()):
            UnitTests('test_symlink_loop_any_python').run(result)
        self.assertTrue(result.failures, result.errors)
        print('loop guard plant: emulated-3.13 row RED; original module preserved')

    def test_toolchain_home_missing(self):
        spec = self.base / 'spec.json'
        spec.write_text(json.dumps(self.spec))
        empty = self.base / 'empty-home'
        empty.mkdir()
        base = {k: v for k, v in os.environ.items() if k != 'RUSTUP_HOME'}
        for extra in ({'HOME': str(empty)}, {'HOME': str(empty), 'RUSTUP_HOME': 'relative/.rustup'},
                      {'RUSTUP_HOME': str(empty / 'absent')}):
            result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE), str(spec), str(self.root),
                                     str(self.work), TARGET], env=dict(base, **extra), capture_output=True, text=True)
            self.assertEqual((result.returncode, result.stderr), (1, 'refused: toolchain_home_missing\n'), extra)
            self.assertFalse(self.work.exists())
            self.assertFalse((empty / '.rustup').exists())

    def test_deep_json(self):
        spec = self.base / 'deep.json'
        spec.write_bytes(b'[' * 3000 + b']' * 3000)
        result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE),
                                 str(spec), str(self.root), str(self.work), TARGET], capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stderr, 'refused: invalid_spec\n')

    def test_spec_size_cap(self):
        spec = self.base / 'large.json'
        spec.write_bytes(json.dumps(self.spec).encode() + b' ' * runner.build_input.MAX_BYTES)
        with patch.object(runner, 'run', return_value=(Path('app.wasm'), 'digest')) as execute, \
             patch.object(runner.sys, 'stderr', new_callable=io.StringIO) as errors:
            self.assertEqual(runner.main([str(spec), str(self.root), str(self.work), TARGET]), 1)
            self.assertEqual(errors.getvalue(), 'refused: invalid_spec\n')
            execute.assert_not_called()

    def test_cli_errors(self):
        spec = self.base / 'spec.json'
        for data in (b'{', b'\xff', b'{}'):
            spec.write_bytes(data)
            result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE),
                                     str(spec), str(self.root), str(self.work), TARGET], capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertIn('refused: ', result.stderr)
            self.assertNotIn('Traceback', result.stderr)
        result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE)], capture_output=True)
        self.assertEqual(result.returncode, 2)


if __name__ == '__main__':
    unittest.main()
