"""Release acceptance with the real offline bundle CLI and isolated fixture keys."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import shutil
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch


def load(name, path=None):
    loader = importlib.util.spec_from_file_location(name, path or Path(__file__).with_name(name + '.py'))
    module = importlib.util.module_from_spec(loader)
    loader.loader.exec_module(module)
    return module


release = load('release')
fixtures = load('build_run_test')


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='kit-s16-')
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name).resolve()
        self.source = self.base / 'capsule'
        self.source.mkdir()
        self.manifest = self.source / 'capsule.json'
        self.manifest.write_text(json.dumps(dict(schema='elastos.capsule/v1', name='fixture',
                                               version='1.0.0', role='app', execution='component',
                                               entrypoint='bin/app.wasm')))
        self.spec = self.base / 'spec.json'
        self.spec.write_text('{}')
        self.key = self.base / 'fixture-key'
        self.secret = '19' * 32
        self.key.write_text(self.secret)
        self.key.chmod(0o600)
        self.work = self.base / 'work'
        self.out = self.base / 'out'
        self.before = self.manifest.read_bytes()
        self.stub = patch.object(release.build_run, 'run', side_effect=self.build)
        self.builder = self.stub.start()
        self.addCleanup(self.stub.stop)
        self.command = ['cargo', 'run', '--locked', '--offline', '--quiet', '--manifest-path',
                        str(release.BUNDLE_MANIFEST), '-p', 'capsule-bundle', '--']

    def build(self, *args):
        self.work.mkdir()
        artifact = self.work / 'app.wasm'
        artifact.write_bytes(b'\0asm\x01\0\0\0')
        return artifact, hashlib.sha256(artifact.read_bytes()).hexdigest()

    def run_release(self):
        return release.run(self.spec, self.base, self.work, 'wasm32-unknown-unknown',
                           self.source, key=self.key, out=self.out)

    def clean(self):
        self.assertFalse(os.path.lexists(self.out))
        self.assertEqual(list(self.base.glob('.release-*')), [])
        self.assertEqual(self.manifest.read_bytes(), self.before)
        self.assertEqual([p.resolve() for p in self.source.iterdir()], [self.manifest])

    def refusal(self, stage, code):
        with self.assertRaisesRegex(release.Refusal, f'^{stage}_failed: {code}$') as caught:
            self.run_release()
        self.assertNotIn(self.secret, str(caught.exception))
        self.clean()

    def test_bundle_manifest_from_guest_gate_path(self):
        kit = Path(__file__).resolve().parents[1]
        from_guest_gate = load('release', kit / 'guest/../scripts/release.py')
        self.assertEqual(from_guest_gate.BUNDLE_MANIFEST,
                         kit.parent / 'photo-viewer/bundle/Cargo.toml')
        self.assertTrue(from_guest_gate.BUNDLE_MANIFEST.is_file())

    def test_success_and_cli_output(self):
        args = list(map(str, [self.spec, self.base, self.work, 'wasm32-unknown-unknown',
                              self.source, '--key', self.key, '--out', self.out]))
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            self.assertEqual(release.main(args), 0)
        bundle, cid, claim = stdout.getvalue().splitlines()
        result = subprocess.run(self.command + ['verify', bundle, claim], capture_output=True,
                                text=True, timeout=120, check=True)
        self.assertEqual(result.stdout.strip(), cid)
        self.assertEqual(json.loads(Path(claim).read_bytes())['claim']['cid'], cid)
        self.assertEqual(Path(bundle, 'bin/app.wasm').read_bytes(), b'\0asm\x01\0\0\0')
        self.assertEqual(self.manifest.read_bytes(), self.before)
        self.assertEqual([p.resolve() for p in self.source.iterdir()], [self.manifest])
        self.assertEqual(list(self.base.glob('.release-*')), [])
        for data in [stdout.getvalue().encode(), stderr.getvalue().encode()] + [
                p.read_bytes() for root in (self.out, self.work) for p in root.rglob('*') if p.is_file()]:
            self.assertNotIn(self.secret.encode(), data)

    def test_build_failure(self):
        self.builder.side_effect = release.Refusal('fixture')
        self.refusal('build', 'fixture')

    def test_layout_digest_failure(self):
        self.builder.side_effect = lambda *args: (self.spec, '0' * 64)
        self.refusal('layout', 'digest_mismatch')

    def test_stage_failures(self):
        for stage in ('pack', 'sign', 'verify'):
            with self.subTest(stage=stage):
                self.work = self.base / ('work-' + stage)
                seen = []
                real_popen = subprocess.Popen
                def execute(command, **kwargs):
                    current = command[command.index('--') + 1]
                    seen.append(current)
                    if current == stage:
                        return self.process(7, 'fake-cid\n', self.secret)
                    return real_popen(command, **kwargs)
                with patch.object(release.subprocess, 'Popen', side_effect=execute):
                    self.refusal(stage, stage + '_failed')
                self.assertEqual(seen, ['pack', 'sign', 'verify'][:['pack', 'sign', 'verify'].index(stage) + 1])

    def test_pack_failure(self):
        # The plant must fail here even if sign would refuse a missing bundle later.
        real_popen, seen = subprocess.Popen, []
        def execute(command, **kwargs):
            stage = command[command.index('--') + 1]
            seen.append(stage)
            if stage == 'pack': return self.process(7, 'fake-cid\n', '')
            return real_popen(command, **kwargs)
        with patch.object(release.subprocess, 'Popen', side_effect=execute):
            self.refusal('pack', 'pack_failed')
        self.assertEqual(seen, ['pack'])

    def test_real_pack_failure(self):
        # The bundle packer owns Unicode NFC path validation.
        doc = json.loads(self.before); doc['entrypoint'] = 'e\u0301.wasm'
        self.manifest.write_text(json.dumps(doc))
        self.before = self.manifest.read_bytes()
        self.refusal('pack', 'path_not_nfc')

    def test_real_sign_failure(self):
        self.key.write_text('invalid disposable seed')
        self.refusal('sign', 'claim_malformed')

    def test_cid_mismatch(self):
        real_popen = subprocess.Popen
        def execute(command, **kwargs):
            result = real_popen(command, **kwargs)
            if command[command.index('--') + 1] == 'verify':
                communicate = result.communicate
                def mismatch(**options):
                    stdout, stderr = communicate(**options)
                    return 'other-cid', stderr
                result.communicate = mismatch
            return result
        with patch.object(release.subprocess, 'Popen', side_effect=execute):
            self.refusal('verify', 'cid_mismatch')

    def process(self, code=0, stdout='', stderr=''):
        proc = MagicMock(returncode=code, pid=12345)
        proc.__enter__.return_value = proc
        proc.communicate.return_value = (stdout, stderr)
        return proc

    def test_spawn_and_timeout(self):
        with patch.object(release.subprocess, 'Popen', side_effect=OSError()):
            self.refusal('pack', 'io_error')
        shutil.rmtree(self.work)
        for error in (subprocess.TimeoutExpired('bundle', 120), KeyboardInterrupt()):
            for gone in (False, True):
                proc = self.process()
                proc.communicate.side_effect = error
                with self.subTest(error=error, gone=gone), \
                        patch.object(release.subprocess, 'Popen', return_value=proc) as spawn, \
                        patch.object(release.os, 'killpg', side_effect=ProcessLookupError() if gone else None) as kill:
                    if isinstance(error, subprocess.TimeoutExpired): self.refusal('pack', 'timeout')
                    else:
                        with self.assertRaises(KeyboardInterrupt): self.run_release()
                        self.clean()
                    self.assertTrue(spawn.call_args.kwargs['start_new_session'])
                    self.assertEqual(spawn.call_args.kwargs['stdin'], subprocess.DEVNULL)
                    proc.communicate.assert_called_once_with(timeout=120)
                    kill.assert_called_once_with(proc.pid, release.signal.SIGKILL)
                    proc.wait.assert_called_once_with()
                shutil.rmtree(self.work)

    def test_rename_failure(self):
        with patch.object(release.os, 'rename', side_effect=OSError()):
            self.refusal('rename', 'io_error')

    def test_existing_outputs(self):
        for kind in ('file', 'empty', 'full', 'symlink'):
            with self.subTest(kind=kind):
                if kind == 'file': self.out.write_bytes(b'keep')
                elif kind == 'symlink': self.out.symlink_to(self.source, target_is_directory=True)
                else:
                    self.out.mkdir()
                    if kind == 'full': (self.out / 'keep').write_bytes(b'keep')
                with self.assertRaisesRegex(release.Refusal, '^output_failed: out_exists$'):
                    self.run_release()
                self.builder.assert_not_called()
                if kind in ('file', 'symlink'): self.out.unlink()
                else:
                    if kind == 'full':
                        self.assertEqual((self.out / 'keep').read_bytes(), b'keep')
                        (self.out / 'keep').unlink()
                    self.out.rmdir()

    def test_invalid_output(self):
        for out in ('', '.', '/', self.base / 'a/../out', self.base / 'missing/out'):
            with self.subTest(out=out), self.assertRaisesRegex(release.Refusal, '^output_failed: invalid_output$'):
                release.run(self.spec, self.base, self.work, 'target', self.source, key=self.key, out=out)
        self.builder.assert_not_called()

    def test_bad_layout(self):
        for entry in ('../app.wasm', '/app.wasm', 'a//b.wasm', './app.wasm', 'a\\b.wasm',
                      'a\nb.wasm', 'capsule.json/app.wasm', 'CAPSULE.JSON/app.wasm', '', None):
            doc = json.loads(self.before); doc['entrypoint'] = entry
            self.manifest.write_text(json.dumps(doc))
            with self.subTest(entry=entry), self.assertRaisesRegex(release.Refusal, '^layout_failed: invalid_entrypoint$'):
                self.run_release()
        self.builder.assert_not_called()

    def test_component_required(self):
        for doc in ([], dict(role='content'), dict(execution='web-projection')):
            self.manifest.write_text(json.dumps(doc))
            with self.subTest(doc=doc), self.assertRaisesRegex(release.Refusal, '^layout_failed: component_required$'):
                self.run_release()
        self.builder.assert_not_called()

    def test_symlinked_output_parents(self):
        link = self.base / 'link'; link.symlink_to(self.source, target_is_directory=True)
        (self.source / 'sub').mkdir()
        for out in (link / 'out', link / 'sub/out'):
            with self.subTest(out=out), self.assertRaisesRegex(release.Refusal, '^output_failed: invalid_output$'):
                release.run(self.spec, self.base, self.work, 'target', self.source, key=self.key, out=out)
        self.builder.assert_not_called()
        self.assertEqual(list(self.base.glob('.release-*')), [])

    def test_symlinked_input_parents(self):
        link = self.base / 'link'; link.symlink_to(self.base, target_is_directory=True)
        original_spec, original_source = self.spec, self.source
        for kind, stage in (('spec', 'build'), ('capsule_dir', 'layout'), ('artifact', 'layout')):
            with self.subTest(kind=kind):
                if kind == 'spec': self.spec = link / 'spec.json'
                elif kind == 'capsule_dir': self.source = link / 'capsule'
                else:
                    self.builder.side_effect = None
                    self.builder.return_value = (link / 'spec.json', hashlib.sha256(b'{}').hexdigest())
                self.refusal(stage, 'symlink_input')
                self.spec, self.source = original_spec, original_source

    def test_symlinks_and_fifo(self):
        self.spec.unlink(); os.mkfifo(self.spec)
        self.refusal('build', 'regular_file_required')
        self.spec.unlink(); self.spec.write_text('{}')
        self.manifest.unlink(); self.manifest.symlink_to(self.spec)
        with self.assertRaisesRegex(release.Refusal, '^layout_failed: symlink_input$'): self.run_release()
        self.manifest.unlink(); self.manifest.write_bytes(self.before)
        key = self.base / 'key-link'; key.symlink_to(self.key); self.key = key
        self.refusal('sign', 'symlink_in_path')

    def test_bounded_regular_inputs(self):
        for kind, code in (('oversize', 'size_limit'), ('fifo', 'regular_file_required'), ('symlink', 'symlink_input')):
            with self.subTest(kind=kind):
                artifact = self.base / 'artifact.wasm'
                if kind == 'oversize': artifact.write_bytes(b'x' * (release.build_run.build_input.MAX_BYTES + 1))
                elif kind == 'fifo': os.mkfifo(artifact)
                else: artifact.symlink_to(self.spec)
                self.builder.side_effect = None
                self.builder.return_value = (artifact, hashlib.sha256(b'').hexdigest())
                self.refusal('layout', code)
                artifact.unlink()
        self.spec.write_bytes(b' ' * release.build_run.build_input.MAX_BYTES + b'{}')
        self.refusal('build', 'size_limit')

    def test_output_appears_before_rename(self):
        real_popen = subprocess.Popen
        def execute(command, **kwargs):
            result = real_popen(command, **kwargs)
            if command[command.index('--') + 1] == 'verify': self.out.mkdir()
            return result
        with patch.object(release.subprocess, 'Popen', side_effect=execute):
            with self.assertRaisesRegex(release.Refusal, '^rename_failed: out_exists$'):
                self.run_release()
        self.assertEqual(list(self.out.iterdir()), [])
        self.assertEqual(list(self.base.glob('.release-*')), [])

    def test_cli_error_codes(self):
        result = subprocess.run([sys.executable, '-I', '-B', str(release.MODULE)], capture_output=True)
        self.assertEqual(result.returncode, 2)
        result = subprocess.run([sys.executable, '-I', '-B', str(release.MODULE),
                                 str(self.base / 'missing'), str(self.base), str(self.work), 'target',
                                 str(self.source), '--key', str(self.key), '--out', str(self.out)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stderr, 'refused: build_failed: io_error\n')
        # A deeply nested spec is a named refusal, not a traceback.
        deep = self.base / 'deep.json'; deep.write_text('[' * 100000 + ']' * 100000)
        result = subprocess.run([sys.executable, '-I', '-B', str(release.MODULE),
                                 str(deep), str(self.base), str(self.work), 'target',
                                 str(self.source), '--key', str(self.key), '--out', str(self.out)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stderr, 'refused: build_failed: invalid_input\n')
        self.clean()


class RealBuildTests(fixtures.FixtureBase):
    def release_inputs(self):
        spec = self.base / 'spec.json'; spec.write_text(json.dumps(self.spec))
        capsule = self.base / 'capsule'; capsule.mkdir()
        (capsule / 'capsule.json').write_text(json.dumps(dict(schema='elastos.capsule/v1',
            name='fixture', version='1.0.0', role='app', entrypoint='app.wasm')))
        key = self.base / 'key'; key.write_text('29' * 32); key.chmod(0o600)
        return spec, capsule, key

    def test_isolation_unavailable_refuses_before_pack(self):
        spec, capsule, key = self.release_inputs()
        out = self.base / 'out'
        with patch.object(release.build_run, 'isolation_prefix',
                          side_effect=release.Refusal('network_isolation_unavailable')), \
                patch.object(release.subprocess, 'Popen') as spawn, \
                self.assertRaisesRegex(release.Refusal, '^build_failed: network_isolation_unavailable$'):
            release.run(spec, self.root, self.work, fixtures.TARGET, capsule, key=key, out=out)
        spawn.assert_not_called()
        self.assertFalse(out.exists())
        self.assertFalse(self.work.exists())
        self.assertEqual(list(self.base.glob('.release-*')), [])

    def test_real_release(self):
        self.real_pin()
        spec, capsule, key = self.release_inputs()
        result = subprocess.run([sys.executable, '-I', '-B', str(release.MODULE), str(spec),
            str(self.root), str(self.work), fixtures.TARGET, str(capsule), '--key', str(key),
            '--out', str(self.base / 'out')], capture_output=True, text=True, timeout=720)
        self.assertEqual(result.returncode, 0, result.stderr)
        bundle, cid, claim = result.stdout.splitlines()
        verified = subprocess.run(['cargo', 'run', '--locked', '--offline', '--quiet', '--manifest-path',
            str(release.BUNDLE_MANIFEST), '-p', 'capsule-bundle', '--', 'verify', bundle, claim],
            check=True, capture_output=True, text=True, timeout=120)
        self.assertEqual(verified.stdout.strip(), cid)


if __name__ == '__main__':
    unittest.main()
