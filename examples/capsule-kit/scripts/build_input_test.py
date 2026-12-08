"""Offline slice 13 acceptance; every fixture owns and removes its repository."""
import copy
import hashlib
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

MODULE = Path(__file__).with_name('build_input.py')
loader = importlib.util.spec_from_file_location('build_input', MODULE)
kit = importlib.util.module_from_spec(loader)
loader.loader.exec_module(kit)

RUSTC = ('rustc 1.95.0 (59807616e 2026-04-14)\nbinary: rustc\n'
         'commit-hash: 59807616e1fa2540724bfbac14d7976d7e4a3860\n'
         'commit-date: 2026-04-14\nhost: aarch64-apple-darwin\n'
         'release: 1.95.0\nLLVM version: 22.1.2\n')
TARGET = 'wasm32-unknown-unknown'
LOCK = ('version = 4\n\n[[package]]\nname = "app"\nversion = "0.1.0"\n'
        'dependencies = ["transitive"]\n\n[[package]]\nname = "transitive"\n'
        'version = "1.0.0"\nsource = "registry+https://example.invalid/index"\n'
        'checksum = "' + 'a' * 64 + '"\n')


class BuildInputTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='kit-s13-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve() / 'source'
        self.root.mkdir()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        self.env.update(HOME=self.temp.name, GIT_CONFIG_NOSYSTEM='1',
                        GIT_CONFIG_GLOBAL=os.devnull, GIT_OPTIONAL_LOCKS='0')
        self.git('init', '-q')
        (self.root / 'src').mkdir()
        (self.root / 'src/main.rs').write_text('fn main() {}\n')
        (self.root / 'Cargo.toml').write_text('[package]\nname="app"\nversion="0.1.0"\n')
        (self.root / 'Cargo.lock').write_text(LOCK)
        self.commit()
        self.spec = dict(compiler=dict(release='1.95.0', llvm_version='22.1.2', commit_hash='59807616e1fa2540724bfbac14d7976d7e4a3860'),
                         target=TARGET, platform='aarch64-apple-darwin',
                         source_closure=self.closure(),
                         dependencies=dict(lockfile='Cargo.lock', sha256=self.digest('Cargo.lock'),
                                           packages=kit.tomllib.loads(LOCK)['package']))

    def git(self, *args):
        return subprocess.run(['git', '-C', str(self.root), *args], env=self.env,
                              check=True, capture_output=True).stdout

    def commit(self):
        self.git('add', '--all')
        self.git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid',
                 'commit', '-qm', 'fixture')

    def digest(self, path):
        return hashlib.sha256((self.root / path).read_bytes()).hexdigest()

    def closure(self):
        return [dict(path=p, sha256=self.digest(p)) for p in sorted(
            self.git('ls-files', '-z').decode().strip('\0').split('\0'))]

    def verify(self):
        return kit.verify(self.spec, self.root, RUSTC, TARGET)

    def refuses(self, code):
        with self.assertRaises(kit.Refusal) as caught:
            self.verify()
        self.assertEqual(str(caught.exception), code)

    def test_clean_acceptance(self):
        self.assertIsNone(self.verify())

    def test_dirty_acceptance(self):
        # Unlisted untracked dirt isolates the planted refusal from hash checks.
        (self.root / 'untracked').write_text('dirty')
        self.refuses('dirty_source')

    def test_tracked_and_staged_dirt(self):
        (self.root / 'src/main.rs').write_text('changed')
        self.refuses('dirty_source')
        self.git('add', 'src/main.rs')
        self.refuses('dirty_source')

    def test_index_flags(self):
        for flag in ('assume-unchanged', 'skip-worktree'):
            with self.subTest(flag=flag):
                self.git('update-index', '--' + flag, 'src/main.rs')
                self.refuses('dirty_source')
                self.git('update-index', '--no-' + flag, 'src/main.rs')

    def test_compiler_target_platform_pins(self):
        for key, bads in [('compiler', ['stable', {}, dict(release='1.95.0', commit_hash='abc')]),
                          ('target', ['stable', 'latest-unknown-unknown', 'wasm32-wasip1']),
                          ('platform', ['native', 'x86_64-unknown-linux-gnu'])]:
            for bad in bads:
                with self.subTest(key=key, bad=bad):
                    old = self.spec[key]
                    self.spec[key] = bad
                    self.refuses('unpinned_' + key)
                    self.spec[key] = old
        with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
            kit.verify(self.spec, self.root, RUSTC.replace('1.95.0', '1.95.1'), TARGET)

    def test_unknown_fields(self):
        for obj in (self.spec, self.spec['compiler'], self.spec['dependencies'],
                    self.spec['source_closure'][0], self.spec['dependencies']['packages'][0]):
            obj['surprise'] = True
            self.refuses('unknown_field')
            del obj['surprise']

    def test_unlisted_transitive_dependency(self):
        self.spec['dependencies']['packages'].pop()
        self.refuses('unlisted_dependency')

    def test_dependency_pins_in_matching_lock_and_spec(self):
        for old, new in [('version = "1.0.0"', 'version = "*"'),
                         ('a' * 64, 'bad'),
                         ('registry+https://example.invalid/index', 'git+https://example.invalid/repo#main')]:
            with self.subTest(new=new):
                lock = LOCK.replace(old, new)
                (self.root / 'Cargo.lock').write_text(lock)
                self.commit()
                self.spec['source_closure'] = self.closure()
                self.spec['dependencies']['sha256'] = self.digest('Cargo.lock')
                self.spec['dependencies']['packages'] = kit.tomllib.loads(lock)['package']
                self.refuses('unpinned_dependency')

    def test_read_exact_bound_and_missing_file(self):
        with patch.object(kit, 'MAX_BYTES', len(LOCK.encode())):
            self.assertEqual(kit.read_file(self.root, 'Cargo.lock'), LOCK.encode())
        with self.assertRaisesRegex(kit.Refusal, '^invalid_input$'):
            self.spec['dependencies']['lockfile'] = 'missing.lock'
            self.verify()

    def test_dependency_drift(self):
        for key, value in [('version', '1.0.1'), ('checksum', 'b' * 64)]:
            old = copy.deepcopy(self.spec)
            self.spec['dependencies']['packages'][1][key] = value
            self.refuses('unlisted_dependency')
            self.spec = old
        self.spec['dependencies']['sha256'] = '0' * 64
        self.refuses('dependency_lock_mismatch')

    def test_modified_missing_extra_closure(self):
        for action in ('modified', 'missing', 'extra'):
            with self.subTest(action=action):
                old = copy.deepcopy(self.spec)
                if action == 'modified':
                    self.spec['source_closure'][0]['sha256'] = '0' * 64
                elif action == 'missing':
                    self.spec['source_closure'].pop()
                else:
                    self.spec['source_closure'].append(dict(path='z', sha256='0' * 64))
                self.refuses('source_closure_mismatch')
                self.spec = old

    def test_committed_source_drift(self):
        (self.root / 'src/main.rs').write_text('changed')
        self.commit()
        self.refuses('source_closure_mismatch')
        (self.root / 'src/main.rs').unlink()
        self.commit()
        self.refuses('source_closure_mismatch')

    def test_invalid_paths(self):
        for path in ('../escape', '/absolute', 'src/../Cargo.toml', './Cargo.toml',
                     'src//main.rs', 'nul\0', 'bad\udcff', 'src\\main.rs'):
            with self.subTest(path=repr(path)):
                old = copy.deepcopy(self.spec)
                self.spec['source_closure'][0]['path'] = path
                self.refuses('invalid_path')
                self.spec = old

    def test_duplicate_and_unsorted_closure(self):
        self.spec['source_closure'].reverse()
        self.refuses('source_closure_mismatch')
        self.spec['source_closure'] = [self.spec['source_closure'][0]] * 2
        self.refuses('source_closure_mismatch')

    def test_symlink_file_and_parent(self):
        file = self.root / 'src/main.rs'
        file.unlink()
        file.symlink_to('../Cargo.toml')
        self.commit()
        self.refuses('symlink_in_source')
        file.unlink()
        (self.root / 'src').rmdir()
        (self.root / 'src').symlink_to('.')
        self.commit()
        # Explicitly read through a symlinked parent, before closure comparison.
        with self.assertRaisesRegex(kit.Refusal, '^symlink_in_source$'):
            kit.read_file(self.root, 'src/Cargo.toml')
        (self.root / 'sub').mkdir()
        (self.root / 'sub/link').symlink_to('..')
        with self.assertRaisesRegex(kit.Refusal, '^symlink_in_source$'):
            kit.read_file(self.root, 'sub/link/Cargo.toml')

    def test_bounded_regular_inputs(self):
        with patch.object(kit, 'MAX_BYTES', 4):
            self.refuses('file_too_large')
        fifo = self.root / 'pipe'
        os.mkfifo(fifo)
        with self.assertRaisesRegex(kit.Refusal, '^source_closure_mismatch$'):
            kit.read_file(self.root, 'pipe')

    def test_hostile_git_environment_preserves_victim(self):
        victim = Path(self.temp.name) / 'victim'
        subprocess.run(['git', 'clone', '-q', str(self.root), str(victim)],
                       check=True, env=self.env, capture_output=True)
        before = {p: p.read_bytes() for p in (victim / '.git/index', victim / '.git/config',
                                              self.root / '.git/index', self.root / '.git/config')}
        with patch.dict(os.environ, {'GIT_DIR': str(victim / '.git'),
                                    'GIT_WORK_TREE': str(victim),
                                    'GIT_INDEX_FILE': str(victim / '.git/index'),
                                    'GIT_CONFIG_COUNT': '1', 'GIT_CONFIG_KEY_0': 'status.showUntrackedFiles',
                                    'GIT_CONFIG_VALUE_0': 'no'}):
            self.assertIsNone(self.verify())
            (self.root / 'untracked').write_text('dirty')
            self.refuses('dirty_source')
        self.assertEqual(before, {p: p.read_bytes() for p in before})

    def refresh(self):
        self.commit()
        self.spec['source_closure'] = self.closure()
        self.spec['dependencies'].update(sha256=self.digest('Cargo.lock'),
            packages=kit.tomllib.loads((self.root / 'Cargo.lock').read_text())['package'])

    def test_ignored_files(self):
        for rule in ('.gitignore', '.git/info/exclude'):
            with self.subTest(rule=rule):
                (self.root / rule).write_text('.cargo/\n')
                if rule == '.gitignore':
                    self.refresh()
                    self.assertIsNone(self.verify())
                (self.root / '.cargo').mkdir(exist_ok=True)
                hidden = self.root / '.cargo/config.toml'
                hidden.write_text('[build]\nrustflags=["--cfg", "hidden"]\n')
                self.refuses('dirty_source')
                hidden.unlink()
                (self.root / '.cargo').rmdir()

    def test_external_paths(self):
        original = (self.root / 'Cargo.toml').read_text()
        sections = ['dependencies', 'dev-dependencies', 'build-dependencies',
                    'workspace.dependencies', 'target."cfg(unix)".dependencies',
                    'target."cfg(unix)".dev-dependencies',
                    'target."cfg(unix)".build-dependencies',
                    'patch.crates-io', 'replace']
        for section in sections:
            with self.subTest(section=section):
                (self.root / 'Cargo.toml').write_text(original +
                    '\n[' + section + ']\next={path="../ext"}\n')
                self.refresh()
                self.refuses('external_path_dependency')

    def test_other_external_build_paths(self):
        original = (self.root / 'Cargo.toml').read_text()
        for extra in ('[workspace]\nmembers=["../ext"]',
                      '[lib]\npath="../ext/lib.rs"',
                      '[[bin]]\nname="ext"\npath="../ext/main.rs"'):
            with self.subTest(extra=extra):
                (self.root / 'Cargo.toml').write_text(original + '\n' + extra + '\n')
                self.refresh()
                self.refuses('external_path_dependency')
        (self.root / 'Cargo.toml').write_text(original.replace('[package]', '[package]\nbuild="../ext/build.rs"'))
        self.refresh()
        self.refuses('external_path_dependency')

    def test_cargo_config_paths(self):
        (self.root / '.cargo').mkdir()
        for filename in ('config', 'config.toml'):
            for text in ('paths=["../ext"]', '[patch.crates-io]\next={path="../../ext"}',
                         '[source.vendored]\ndirectory="../../ext"',
                         '[source.local]\nlocal-registry="../../ext"'):
                with self.subTest(filename=filename, text=text):
                    (self.root / '.cargo' / filename).write_text(text + '\n')
                    self.refresh()
                    self.refuses('external_path_dependency')
            (self.root / '.cargo' / filename).unlink()

    def test_sourceless_lock_requires_manifest(self):
        (self.root / 'Cargo.lock').write_text(LOCK + '\n[[package]]\nname="outside"\nversion="0.1.0"\n')
        self.refresh()
        self.refuses('external_path_dependency')

    def test_empty_source_is_unpinned(self):
        (self.root / 'Cargo.lock').write_text(LOCK.replace('dependencies =', 'source = ""\ndependencies =', 1))
        self.refresh()
        self.refuses('unpinned_dependency')

    def test_internal_parent_path_and_workspace_version(self):
        (self.root / 'child').mkdir()
        (self.root / 'sibling').mkdir()
        (self.root / 'Cargo.toml').write_text('[workspace]\nmembers=["child", "sibling"]\n[workspace.package]\nversion="0.1.0"\n')
        (self.root / 'child/Cargo.toml').write_text('[package]\nname="app"\nversion.workspace=true\n[dependencies]\nsibling={path="../sibling"}\n')
        (self.root / 'sibling/Cargo.toml').write_text('[package]\nname="sibling"\nversion="0.1.0"\n')
        self.refresh()
        self.assertIsNone(self.verify())
        # A dependency named 'path' remains a valid Cargo dependency.
        manifest = self.root / 'child/Cargo.toml'
        manifest.write_text(manifest.read_text().replace('sibling={', 'path={package="sibling", '))
        self.refresh()
        self.assertIsNone(self.verify())
        # An in-root manifest with the right name cannot mask an escaping path.
        (self.root / 'child/Cargo.toml').write_text('[package]\nname="app"\nversion.workspace=true\n[dependencies]\nsibling={path="../../ext"}\n')
        self.refresh()
        self.refuses('external_path_dependency')

    def test_invalid_repository(self):
        for root in (self.root / 'src', Path(self.temp.name)):
            with self.subTest(root=root), self.assertRaisesRegex(kit.Refusal, '^invalid_repository$'):
                kit.verify(self.spec, root, RUSTC, TARGET)
        bare = Path(self.temp.name) / 'bare'
        subprocess.run(['git', 'init', '--bare', '-q', str(bare)], env=self.env, check=True)
        with self.assertRaisesRegex(kit.Refusal, '^invalid_repository$'):
            kit.verify(self.spec, bare, RUSTC, TARGET)

    def test_repository_settings(self):
        for key, value in (('core.worktree', str(self.root)), ('core.sparseCheckout', 'true'),
                           ('extensions.worktreeConfig', 'true'), ('filter.hostile.clean', 'false')):
            with self.subTest(key=key):
                self.git('config', key, value)
                with patch.object(kit, 'git', wraps=kit.git) as calls:
                    self.refuses('invalid_repository')
                self.assertFalse(any(call.args[1] == 'status' for call in calls.call_args_list))
                self.git('config', '--unset', key)

    def test_resolved_roots(self):
        alias = Path(self.temp.name) / 'alias'
        alias.symlink_to(Path(self.temp.name), target_is_directory=True)
        for root in (alias / 'source', self.root / '../source'):
            with self.subTest(root=root):
                self.assertEqual(kit.read_file(root, 'Cargo.lock'), LOCK.encode())
                self.assertIsNone(kit.verify(self.spec, root, RUSTC, TARGET))
        with tempfile.TemporaryDirectory(prefix='kit-s13-tmp-', dir='/tmp') as directory:
            tmp_root = Path(directory) / 'source'
            subprocess.run(['git', 'clone', '-q', str(self.root), str(tmp_root)],
                           env=self.env, check=True, capture_output=True)
            self.assertEqual(kit.read_file(tmp_root, 'Cargo.lock'), LOCK.encode())
            self.assertIsNone(kit.verify(self.spec, tmp_root, RUSTC, TARGET))
        old = Path.cwd()
        try:
            os.chdir(self.root / 'src')
            self.assertIsNone(kit.verify(self.spec, Path('../'), RUSTC, TARGET))
        finally:
            os.chdir(old)

    def test_llvm_pin(self):
        self.spec['compiler']['llvm_version'] = '22.1.2'
        self.assertIsNone(self.verify())
        for value in ('22.1.3', 'latest'):
            self.spec['compiler']['llvm_version'] = value
            self.refuses('unpinned_compiler')
        self.spec['compiler']['llvm_version'] = '22.1.2'
        for observed in (RUSTC.replace('LLVM version: 22.1.2\n', ''),
                         RUSTC.replace('LLVM version: 22.1.2', 'LLVM version: 22.1.3')):
            with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
                kit.verify(self.spec, self.root, observed, TARGET)
        del self.spec['compiler']['llvm_version']
        self.refuses('unpinned_compiler')

    def test_duplicate_compiler_keys(self):
        with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
            kit.verify(self.spec, self.root, RUSTC + 'release: 1.95.0\n', TARGET)

    def test_unsupported_platform(self):
        for attr, value in (('supports_dir_fd', set()), ('supports_follow_symlinks', set()),
                            ('O_NOFOLLOW', None), ('O_DIRECTORY', None), ('O_NONBLOCK', None)):
            with self.subTest(attr=attr), patch.object(kit.os, attr, value):
                self.refuses('unsupported_platform')

    def test_parsed_inputs_are_bound_to_closure(self):
        (self.root / '.cargo').mkdir()
        (self.root / '.cargo/config.toml').write_text('[build]\njobs=1\n')
        self.refresh()
        original = kit.read_file
        for path in ('Cargo.toml', '.cargo/config.toml', 'Cargo.lock'):
            with self.subTest(path=path):
                count = 0
                def changed_read(root, name):
                    nonlocal count
                    data = original(root, name)
                    if name == path:
                        count += 1
                        if count == 1:
                            return data + b'\n# concurrent change\n'
                    return data
                # Let the first read match the spec, but not the closure read.
                old = copy.deepcopy(self.spec)
                if path == 'Cargo.lock':
                    self.spec['dependencies']['sha256'] = hashlib.sha256(
                        original(self.root, path) + b'\n# concurrent change\n').hexdigest()
                with patch.object(kit, 'read_file', changed_read):
                    self.refuses('source_closure_mismatch')
                self.spec = old

    def test_malformed_schema(self):
        for value in (None, [], {'target': TARGET}):
            with self.assertRaises(kit.Refusal):
                kit.verify(value, self.root, RUSTC, TARGET)


if __name__ == '__main__':
    unittest.main()
