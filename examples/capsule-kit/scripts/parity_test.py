"""Offline closure parity acceptance; disposable release keys and directories."""
import contextlib
import hashlib
import importlib.util
import itertools
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch


def load(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + '.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


parity, release = load('parity'), load('release')


class ParityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory(prefix='kit-s17-')
        cls.addClassCleanup(cls.temp.cleanup)
        cls.base = Path(cls.temp.name).resolve()
        source = cls.base / 'source'; source.mkdir()
        (source / 'capsule.json').write_text(json.dumps(dict(schema='elastos.capsule/v1',
            name='fixture', version='1.0.0', role='app', entrypoint='bin/app.wasm')))
        spec = cls.base / 'spec.json'; spec.write_text('{}')
        cls.command = ['cargo', 'run', '--locked', '--offline', '--quiet', '--manifest-path',
                       str(release.BUNDLE_MANIFEST), '-p', 'capsule-bundle', '--']
        for index in (1, 2):
            key = cls.base / f'key{index}'; key.write_text(f'{index:02x}' * 32); key.chmod(0o600)
            work = cls.base / f'work{index}'; work.mkdir()
            artifact = work / 'app.wasm'; artifact.write_bytes(b'\0asm\x01\0\0\0')
            with patch.object(release.build_run, 'run', return_value=(artifact,
                    hashlib.sha256(artifact.read_bytes()).hexdigest())):
                release.run(spec, cls.base, work, 'wasm32-unknown-unknown', source,
                            key=key, out=cls.base / f'release{index}')

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir=self.base)
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.a, self.b = self.root / 'a', self.root / 'b'
        for index, dest in enumerate((self.a, self.b), 1):
            shutil.copytree(self.base / f'release{index}', dest)

    def tool(self, *args):
        return subprocess.run(self.command + list(map(str, args)), check=True,
                              capture_output=True, text=True, encoding='utf-8', timeout=120).stdout.strip()

    def cli(self, *args, cwd=None):
        return subprocess.run([sys.executable, '-I', '-B', str(Path(parity.__file__)),
                               *map(str, args)], cwd=cwd, capture_output=True, text=True, encoding='utf-8', timeout=120)

    def test_identical_releases_different_keys(self):
        self.assertNotEqual((self.a / 'claim.json').read_bytes(), (self.b / 'claim.json').read_bytes())
        result = self.cli(self.a, self.b)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), self.tool('cid', self.a / 'bundle'))
        self.assertEqual(result.stderr, '')

    def differing_line(self, path, mutate):
        mutate(self.b / 'bundle' / path)
        # Derive the expected line independently from the real bundle listing.
        listings = [json.loads(self.tool('listing', root / 'bundle'))['files'] for root in (self.a, self.b)]
        lines = [[json.dumps(e, sort_keys=True, separators=(',', ':')) for e in entries] for entries in listings]
        first = next((a, b) for a, b in itertools.zip_longest(*lines, fillvalue='<missing>') if a != b)
        result = self.cli(self.a, self.b)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stderr, f'a: {first[0]}\nb: {first[1]}\nrefused: listing_mismatch\n')
        self.assertIn(path, result.stderr)
        self.assertEqual(result.stdout, '')

    def test_wasm_change(self):
        self.differing_line('bin/app.wasm', lambda p: p.write_bytes(p.read_bytes()[:-1] + b'1'))

    def test_capsule_json_change(self):
        self.differing_line('capsule.json', lambda p: p.write_bytes(p.read_bytes().replace(b'1.0.0', b'1.0.1')))

    def test_added_file(self):
        self.differing_line('z-extra', lambda p: p.write_bytes(b'x'))

    def test_removed_file(self):
        self.differing_line('bin/app.wasm', lambda p: p.unlink())

    def test_tampered_claim(self):
        claim = self.b / 'claim.json'
        claim.write_text('{}')
        result = self.cli(self.a, self.b)
        self.assertEqual(result.returncode, 1)
        self.assertIn('refused:', result.stderr)
        self.assertNotIn('Traceback', result.stderr)

    def test_mismatched_claim(self):
        claim = self.b / 'claim.json'
        wasm = self.b / 'bundle/bin/app.wasm'
        before = wasm.read_bytes()
        wasm.write_bytes(before + b'x')
        claim.unlink()
        self.tool('sign', self.b / 'bundle', '--key', self.base / 'key2', '--out', claim)
        self.tool('verify', self.b / 'bundle', claim)
        wasm.write_bytes(before)
        result = self.cli(self.a, self.b)
        self.assertEqual(result.returncode, 1)
        self.assertIn('refused:', result.stderr)
        self.assertNotIn('Traceback', result.stderr)

    def process(self, output='', code=0, stderr=''):
        proc = MagicMock(returncode=code, pid=12345)
        proc.__enter__.return_value = proc
        proc.communicate.return_value = (output, stderr)
        return proc

    def refusal(self, code, a=None, b=None):
        with self.assertRaises(parity.Refusal) as caught:
            parity.run(self.a if a is None else a, self.b if b is None else b, bundle_cmd=['fixture'])
        self.assertEqual(caught.exception.code, code)
        return caught.exception

    def test_missing_and_wrong_types(self):
        for name in ('../x', self.root / 'missing', self.root / 'b/../a'):
            with self.subTest(path=name), patch.object(parity.subprocess, 'Popen') as spawn:
                self.assertEqual(self.refusal('missing_release', a=name).detail, str(name))
                spawn.assert_not_called()
        for relative in ('.', 'bundle', 'claim.json'):
            path = self.b / relative
            saved = self.root / 'saved'
            path.rename(saved)
            for kind in ('missing', 'file', 'fifo', 'directory'):
                with self.subTest(path=relative, kind=kind):
                    if kind == 'file': path.write_bytes(b'x')
                    elif kind == 'fifo': os.mkfifo(path)
                    elif kind == 'directory': path.mkdir()
                    if kind == 'directory' and relative != 'claim.json':
                        path.rmdir(); continue
                    if kind == 'file' and relative == 'claim.json':
                        path.unlink(); continue
                    with patch.object(parity.subprocess, 'Popen') as spawn:
                        self.assertEqual(self.refusal('missing_release').detail, str(path))
                        spawn.assert_not_called()
                    if kind == 'directory': path.rmdir()
                    elif kind != 'missing': path.unlink()
            saved.rename(path)

    def test_empty_path_inside_release(self):
        with contextlib.chdir(self.a), patch.object(parity.subprocess, 'Popen') as spawn:
            self.assertEqual(self.refusal('missing_release', a='').detail, '<empty>')
            spawn.assert_not_called()
        result = self.cli('', self.b, cwd=self.a)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stderr, 'refused: missing_release: <empty>\n')

    def test_symlink_roots_and_parents(self):
        link = self.root / 'link'; link.symlink_to(self.a, target_is_directory=True)
        parent = self.root / 'parent'; parent.symlink_to(self.root, target_is_directory=True)
        for path in (link, str(link) + '/', str(link) + '/.', parent / 'a'):
            with self.subTest(path=path), patch.object(parity.subprocess, 'Popen') as spawn:
                self.refusal('symlink_in_path', a=path)
                spawn.assert_not_called()
        for name in ('bundle', 'claim.json'):
            path = self.b / name; saved = self.root / 'saved'; path.rename(saved)
            path.symlink_to(saved)
            with patch.object(parity.subprocess, 'Popen') as spawn:
                self.refusal('symlink_in_path'); spawn.assert_not_called()
            path.unlink(); saved.rename(path)

    def test_special_closure_files(self):
        path = self.b / 'bundle' / 'extra'
        for kind in ('fifo', 'symlink'):
            with self.subTest(kind=kind):
                if kind == 'fifo': os.mkfifo(path)
                else: path.symlink_to(self.a / 'bundle/capsule.json')
                result = self.cli(self.a, self.b)
                self.assertEqual(result.returncode, 1)
                self.assertIn('refused:', result.stderr)
                path.unlink()

    def mock_run(self, outputs):
        with patch.object(parity.subprocess, 'Popen', side_effect=[self.process(v) for v in outputs]) as spawn:
            self.refusal('cid_mismatch')
            return [call.args[0][1] for call in spawn.call_args_list]

    def test_cid_and_verify_mismatch(self):
        listing = self.tool('listing', self.a / 'bundle')
        for cids in (['one', 'two'], ['', '']):
            self.assertEqual(self.mock_run([listing, listing, *cids]), ['listing', 'listing', 'cid', 'cid'])
        for verify in (['other'], ['same', 'other']):
            stages = self.mock_run([listing, listing, 'same', 'same', *verify])
            self.assertEqual(stages, ['listing', 'listing', 'cid', 'cid'] + ['verify'] * len(verify))

    def test_invalid_listing(self):
        entry = dict(path='capsule.json', size=1, sha256='abc')
        valid = dict(schema='elastos.capsule.closure/v1', files=[entry])
        docs = [None, [], {}, dict(valid, extra=1), dict(valid, schema='other'),
                dict(valid, files=None), dict(valid, files=[None])]
        for field, value in (('path', 1), ('size', True), ('size', -1), ('sha256', 1)):
            docs.append(dict(valid, files=[dict(entry, **{field: value})]))
        docs.extend([dict(valid, files=[dict(entry, extra=1)]), dict(valid, files=[{'path': 'x'}])])
        for raw in ['{'] + [json.dumps(doc) for doc in docs]:
            with self.subTest(raw=raw), patch.object(parity.subprocess, 'Popen', return_value=self.process(raw)):
                self.refusal('invalid_listing')

    def test_spawn_nonzero_and_interrupt_cleanup(self):
        with patch.object(parity.subprocess, 'Popen', side_effect=OSError()):
            self.refusal('io_error')
        for stderr, code in [('refused: claim_malformed: detail', 'claim_malformed'), ('oops', 'bundle_failed')]:
            with patch.object(parity.subprocess, 'Popen', return_value=self.process('ignored', 3, stderr)):
                self.refusal(code)
        for error in (subprocess.TimeoutExpired('fixture', 120), KeyboardInterrupt()):
            for gone in (False, True):
                proc = self.process(); proc.communicate.side_effect = error
                with self.subTest(error=error, gone=gone), \
                        patch.object(parity.subprocess, 'Popen', return_value=proc) as spawn, \
                        patch.object(parity.os, 'killpg', side_effect=ProcessLookupError() if gone else None) as kill:
                    if isinstance(error, subprocess.TimeoutExpired): self.refusal('timeout')
                    else:
                        with self.assertRaises(KeyboardInterrupt): parity.run(self.a, self.b, bundle_cmd=['fixture'])
                    kill.assert_called_once_with(proc.pid, signal.SIGKILL)
                    proc.wait.assert_called_once_with()
                    proc.communicate.assert_called_once_with(timeout=120)
                    self.assertTrue(spawn.call_args.kwargs['start_new_session'])
                    self.assertEqual(spawn.call_args.kwargs['encoding'], 'utf-8')
                    self.assertEqual(spawn.call_args.kwargs['stdin'], subprocess.DEVNULL)
                    self.assertEqual(spawn.call_args.kwargs['cwd'], release.BUNDLE_MANIFEST.parent)

    def test_cli_usage_and_missing(self):
        for args in ((), (self.a,), (self.a, self.b, self.a)):
            self.assertEqual(self.cli(*args).returncode, 2)
        result = self.cli(self.a, self.root / 'absent')
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stderr, f'refused: missing_release: {self.root / "absent"}\n')
        for relative in ('bundle', 'claim.json'):
            path = self.b / relative
            saved = self.root / 'saved'
            path.rename(saved)
            result = self.cli(self.a, self.b)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stderr, f'refused: missing_release: {path}\n')
            saved.rename(path)


if __name__ == '__main__':
    unittest.main()
