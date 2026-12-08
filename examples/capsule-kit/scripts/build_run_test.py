"""Offline runner acceptance. Every fixture and build directory is removed."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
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
        # Use the already installed pin, even when this test's cwd has an override.
        env = dict(os.environ, RUSTUP_TOOLCHAIN='1.95.0')
        result = subprocess.run(runner.wrap(runner.isolation_prefix(), ['rustc', '-vV']),
                                env=env, cwd='/', capture_output=True, check=True)
        self.spec['rustc_verbose'] = result.stdout.decode()
        self.store = patch.dict(os.environ, RUSTUP_HOME=os.environ.get(
            'RUSTUP_HOME', str(Path.home() / '.rustup')))
        self.store.start()
        self.addCleanup(self.store.stop)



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
            self.write('build.rs', 'fn main() { let addr = "' + address + '".parse().unwrap(); '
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
            self.assertEqual(connections, 0, 'build.rs reached the host listener')
            self.assertEqual(refusal, 'build_failed')

    def test_cli_success(self):
        self.real_pin()
        spec = self.base / 'spec.json'
        spec.write_text(json.dumps(self.spec))
        result = subprocess.run([sys.executable, '-I', '-B', str(runner.MODULE),
                                 str(spec), str(self.root), str(self.work), TARGET], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        artifact = self.work / 'target' / TARGET / 'debug/app.wasm'
        self.assertEqual(result.stdout, hashlib.sha256(artifact.read_bytes()).hexdigest() + '  ' + str(artifact) + '\n')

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
    def invoke(self, effect=None, artifacts=('app.wasm',)):
        target = self.base / 'target' / TARGET / 'debug'
        target.mkdir(parents=True, exist_ok=True)
        for name in artifacts:
            (target / name).write_bytes(b'wasm')
        env = {'CARGO_TARGET_DIR': str(target.parent.parent)}
        command = ['cargo', 'build']
        effects = effect or [subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode()),
                             subprocess.CompletedProcess([], 0)]
        child = Mock(returncode=0, pid=123)
        child.__enter__ = Mock(return_value=child)
        child.__exit__ = Mock(return_value=False)
        cargo_effect = effects[1] if len(effects) > 1 else None
        if isinstance(cargo_effect, BaseException): child.communicate.side_effect = [cargo_effect, None]
        elif cargo_effect is not None: child.returncode = cargo_effect.returncode
        with patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
             patch.object(runner.build_input, 'prepare', return_value=(self.root, env, command)) as prepare, \
             patch.object(runner.os, 'killpg') as kill, \
             patch.object(runner.subprocess, 'Popen', return_value=child) as execute, \
             patch.object(runner.subprocess, 'run', side_effect=effects[:1]):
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
        for error in (OSError(), subprocess.TimeoutExpired('x', 1), subprocess.CompletedProcess([], 1)):
            with self.subTest(error=error), self.assertRaisesRegex(runner.Refusal, '^build_failed$'):
                self.invoke([good, error])

    def test_observation_environment_and_order(self):
        def observe(command, **kwargs):
            self.assertFalse(self.work.exists())
            self.assertEqual(command, ['isolator', 'rustc', '-vV'])
            self.assertEqual(kwargs['cwd'], '/')
            self.assertEqual(kwargs['env']['RUSTUP_TOOLCHAIN'], '1.95.0-aarch64-apple-darwin')
            self.assertEqual(kwargs['env']['CARGO_HOME'], str(self.work / 'cargo-home'))
            self.assertNotIn('SECRET', kwargs['env'])
            return subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode())
        with patch.object(runner, 'isolation_prefix', return_value=['isolator']), \
             patch.object(runner.subprocess, 'run', side_effect=observe), \
             patch.object(runner.build_input, 'prepare', side_effect=runner.Refusal('stopped')):
            with self.assertRaisesRegex(runner.Refusal, '^stopped$'):
                runner.run(self.spec, self.root, self.work, TARGET)

    def test_isolation_selection_and_probe(self):
        for platform, expected in [('darwin', '/usr/bin/sandbox-exec'), ('linux', '/usr/bin/unshare')]:
            with patch.object(runner.sys, 'platform', platform), patch.object(runner.os, 'access', return_value=True), \
                 patch.object(runner.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as probe:
                prefix = runner.isolation_prefix()
                self.assertEqual(prefix[0], expected)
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
                 patch.object(runner.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, fixtures.RUSTC.encode())), \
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

    def test_cli_errors(self):
        spec = self.base / 'spec.json'
        for data in (b'{', b'\xff', b' ' * (runner.build_input.MAX_BYTES + 1), b'{}'):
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
