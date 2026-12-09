"""Offline constructed-input acceptance; fixtures remove all owned files."""
import hashlib
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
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
LOCK = 'version = 4\n[[package]]\nname="app"\nversion="0.1.0"\n'
REGISTRY = '\n[[package]]\nname="dep"\nversion="1.0.0"\nsource="registry+https://example.invalid/index"\nchecksum="' + 'a' * 64 + '"\n'


class BuildInputTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='kit-s13-')
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name).resolve()
        self.root = self.base / 'repo'
        self.root.mkdir()
        self.work = self.base / 'work'
        self.env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        self.env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
        self.git('init', '-q')
        self.write('src/main.rs', 'fn main() {}\n')
        self.write('Cargo.toml', '[package]\nname="app"\nversion="0.1.0"\nedition="2021"\n')
        self.write('Cargo.lock', LOCK)
        self.spec = dict(rustc_verbose=RUSTC, target=TARGET,
                         dependencies={})
        self.refresh()

    def git(self, *args, input=None):
        return subprocess.run(['git', '-C', str(self.root), *args], input=input,
                              env=self.env, check=True, capture_output=True).stdout

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def refresh(self, parse_lock=True):
        self.git('add', '--all')
        self.git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid',
                 'commit', '--allow-empty', '-qm', 'fixture')
        self.spec['revision'] = self.git('rev-parse', 'HEAD').decode().strip()
        paths = sorted(self.git('ls-files', '-z').decode().strip('\0').split('\0'))
        self.spec['source_closure'] = [dict(path=p, sha256=hashlib.sha256(
            self.git('show', 'HEAD:' + p)).hexdigest()) for p in paths]
        if not (self.root / 'Cargo.lock').exists():
            return  # a stray-lockfile case on a case-sensitive host: refused before the lock is read
        lock = (self.root / 'Cargo.lock').read_bytes()
        self.spec['dependencies']['sha256'] = hashlib.sha256(lock).hexdigest()
        if parse_lock:
            self.spec['dependencies']['packages'] = tomllib.loads(lock.decode())['package']

    def prepare(self, target=TARGET):
        with patch.object(kit, 'rustc_sysroot', return_value=str(self.base), create=True):
            return kit.prepare(self.spec, self.root, self.work, RUSTC, target)

    def refuses(self, reason):
        with self.assertRaises(kit.Refusal) as caught:
            self.prepare()
        self.assertEqual(str(caught.exception), reason)
        # Each retry has a fresh output, including after a partial refusal.
        self.work = self.base / (self.work.name + '-next')

    def test_clean_acceptance(self):
        src, env, cmd = self.prepare()
        self.assertEqual(src, self.work / 'src')
        self.assertEqual((src / 'Cargo.lock').read_text(), LOCK)
        self.assertEqual(cmd, ['cargo', 'build', '--locked', '--offline', '--target',
                             TARGET, '--manifest-path', str(src / 'Cargo.toml')])
        self.assertEqual(Path(env['CARGO_HOME']).parent, self.work)
        self.assertEqual(self.work.stat().st_mode & 0o777, 0o700)

    def test_dirty_acceptance(self):
        # Round 1 row and plant: bypassing this refusal must turn this test red.
        self.write('untracked', 'dirty')
        self.refuses('dirty_source')

    def test_staged_modified_index_flags(self):
        self.write('src/main.rs', 'changed')
        self.refuses('dirty_source')
        self.git('add', 'src/main.rs')
        self.refuses('dirty_source')
        self.git('reset', '--hard', 'HEAD')
        for flag in ('assume-unchanged', 'skip-worktree'):
            self.git('update-index', '--' + flag, 'src/main.rs')
            self.refuses('dirty_source')
            self.git('update-index', '--no-' + flag, 'src/main.rs')

    def test_ignored_and_attributes_never_change_export(self):
        self.write('.gitignore', '.cargo/\nhidden\n')
        self.write('Cargo.toml', (self.root / 'Cargo.toml').read_text() + '# $Format:%H$\n')
        self.write('.gitattributes', 'src/main.rs export-ignore\nCargo.toml export-subst\n')
        self.refresh()
        self.write('.cargo/config.toml', '[build]\nrustc-wrapper="evil"\n')
        self.write('hidden', 'ignored')
        src, _, _ = self.prepare()
        self.assertFalse((src / '.cargo').exists())
        self.assertFalse((src / 'hidden').exists())
        for entry in self.spec['source_closure']:
            self.assertEqual(hashlib.sha256((src / entry['path']).read_bytes()).hexdigest(), entry['sha256'])

    def test_revision(self):
        self.spec['revision'] = '0' * 40
        self.refuses('unpinned_revision')
        self.spec['revision'] = 'HEAD'
        self.refuses('unpinned_revision')

    def test_compiler_acceptance(self):
        for changed in (RUSTC.replace('rustc 1.', 'rustc 2.'), RUSTC.replace('2026-04-14', '2026-04-15'),
                        RUSTC.replace('22.1.2', '22.1.3'), RUSTC.replace('aarch64-apple-darwin', 'x86_64-unknown-linux-gnu'), RUSTC + 'extra: value\n',
                        RUSTC + 'release: 1.95.0\n', RUSTC.replace('binary: rustc\n', '')):
            with self.subTest(changed=changed):
                self.spec['rustc_verbose'] = changed
                self.refuses('unpinned_compiler')
        self.spec['rustc_verbose'] = RUSTC
        self.spec['target'] = 'wasm32-wasip1'
        self.refuses('unpinned_target')

    def test_invalid_compiler_even_when_observation_matches(self):
        for bad in (RUSTC + 'release: 1.95.0\n', RUSTC.replace('LLVM version: 22.1.2\n', ''),
                    RUSTC.replace('binary: rustc', 'binary: other')):
            with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
                kit.prepare(dict(self.spec, rustc_verbose=bad), self.root, self.work, bad, TARGET)

    def test_unknown_and_lockfile_fields(self):
        for obj in (self.spec, self.spec['dependencies'], self.spec['source_closure'][0],
                    self.spec['dependencies']['packages'][0]):
            obj['surprise'] = True
            self.refuses('unknown_field')
            del obj['surprise']
        self.spec['dependencies']['lockfile'] = 'decoy.lock'
        self.refuses('unknown_field')

    def test_cargo_config_anywhere_casefolded(self):
        for name in ('.cargo/config', '.CARGO/CONFIG.TOML', 'nested/.cargo/config.toml'):
            self.write(name, '[build]\nrustc-wrapper="evil"\n')
            self.refresh()
            self.refuses('forbidden_cargo_config')
            (self.root / name).unlink()

    def test_toolchain(self):
        for name, text in (('rust-toolchain', 'stable'), ('nested/RUST-TOOLCHAIN.TOML', '[toolchain]\nchannel="1.95.1"'),
                           ('rust-toolchain.toml', '[toolchain]\nchannel="1.95.0"\npath="../evil"'),
                           ('rust-toolchain.toml', '[toolchain]\nchannel="1.95.0"\ntargets=["x86_64-unknown-linux-gnu"]')):
            self.write(name, text)
            self.refresh()
            self.refuses('unpinned_compiler')
            (self.root / name).unlink()
        self.write('rust-toolchain.toml', '[toolchain]\nchannel="1.95.0"\ntargets=["' + TARGET + '"]')
        self.refresh()
        self.prepare()

    def test_external_paths(self):
        original = (self.root / 'Cargo.toml').read_text()
        for section in ('dependencies', 'dev-dependencies', 'build-dependencies', 'dev_dependencies',
                        'build_dependencies', 'workspace.dependencies', 'patch.crates-io', 'replace',
                        'target."cfg(unix)".build_dependencies'):
            self.write('Cargo.toml', original + '\n[' + section + ']\next={path="../ext"}\n')
            self.refresh()
            self.refuses('external_path_dependency')
        for extra in ('[workspace]\nmembers=["a/**/../../ext"]', '[workspace]\nmembers=["a/**bad"]', '[workspace]\ndefault-members=["../*"]',
                      '[lib]\npath="../ext/lib.rs"', '[[bin]]\npath="../ext/main.rs"'):
            self.write('Cargo.toml', original + '\n' + extra)
            self.refresh()
            self.refuses('external_path_dependency')
        self.write('Cargo.toml', original.replace('[package]', '[package]\nbuild="../ext"'))
        self.refresh()
        self.refuses('external_path_dependency')

    def test_internal_paths_workspace_and_globs(self):
        self.write('Cargo.toml', '[workspace]\nmembers=["crates/*"]\n[workspace.package]\nversion="0.1.0"')
        self.write('crates/app/Cargo.toml', '[package]\nname="app"\nversion.workspace=true\n[dependencies]\npath={package="dep",path="../dep"}')
        self.write('crates/dep/Cargo.toml', '[package]\nname="dep"\nversion="0.1.0"')
        self.refresh()
        self.prepare()

    def test_workspace_member_dot(self):
        original = (self.root / 'Cargo.toml').read_text()
        self.write('Cargo.toml', original + '\n[workspace]\nmembers=["."]\n')
        self.refresh()
        self.prepare()

    def test_malformed_toml(self):
        original = (self.root / 'Cargo.toml').read_text()
        for text in ('[broken', 'dependencies=[]', 'target=[]', 'workspace=[]',
                     'lib=[]', 'bin="bad"', 'package=[]', '[dependencies]\nx=[]',
                     '[workspace]\nmembers="bad"', '[workspace]\ndependencies=[]',
                     '[project]\nname="app"\nversion="0.1.0"\nworkspace="ws"'):
            self.write('Cargo.toml', text + '\n')
            self.refresh()
            self.refuses('malformed_toml')
        self.write('Cargo.toml', original)
        self.write('nested/CARGO.TOML', '[dependencies]\nx={path="../../ext"}')
        self.refresh()
        self.refuses('external_path_dependency')
        (self.root / 'nested/CARGO.TOML').unlink()
        self.write('Cargo.lock', '[broken')
        self.refresh(parse_lock=False)
        self.refuses('malformed_toml')
        self.write('Cargo.lock', 'package="bad"')
        self.refresh(parse_lock=False)
        self.refuses('malformed_toml')
        self.write('Cargo.lock', LOCK)
        self.write('rust-toolchain.toml', 'toolchain=[]')
        self.refresh()
        self.refuses('malformed_toml')

    def test_dependency_and_closure_pins(self):
        self.spec['dependencies']['sha256'] = '0' * 64
        self.refuses('dependency_lock_mismatch')
        self.refresh()
        self.spec['dependencies']['packages'] = []
        self.refuses('unlisted_dependency')
        self.refresh()
        self.spec['source_closure'][0]['sha256'] = '0' * 64
        self.refuses('source_closure_mismatch')
        self.refresh()
        self.spec['source_closure'].reverse()
        self.refuses('source_closure_mismatch')
        self.refresh()
        self.write('Cargo.lock', LOCK + '\n[[package]]\nname="outside"\nversion="0.1.0"')
        self.refresh()
        self.refuses('external_path_dependency')

    def test_unsupported_dependency_sources(self):
        for source in ('registry+https://example.invalid/index', 'git+https://example.invalid/repo#main',
                       'sparse+https://example.invalid/index', ''):
            self.write('Cargo.lock', LOCK + REGISTRY.replace('registry+https://example.invalid/index', source))
            self.refresh()
            self.refuses('unsupported_dependency_source')

    def test_workspace_redirect(self):
        original = (self.root / 'Cargo.toml').read_text()
        for name in ('Cargo.toml', 'nested/Cargo.toml'):
            self.write('Cargo.toml', original)
            for value in ('ws', '../..', '../external'):
                self.write(name, '[package]\nname="app"\nversion="0.1.0"\nworkspace="' + value + '"')
                self.refresh()
                self.refuses('workspace_redirect')

    def test_stray_lockfile(self):
        for name, text in (('nested/Cargo.lock', LOCK), ('nested/Cargo.lock', '[broken'),
                           ('CARGO.LOCK', LOCK), ('cargo.lock', LOCK)):
            # Remove the canonical spelling first for case-insensitive hosts.
            if '/' not in name:
                self.git('rm', '--cached', 'Cargo.lock')
                (self.root / 'Cargo.lock').unlink()
            self.write(name, text)
            self.refresh(parse_lock=False)
            self.refuses('stray_lockfile')
            if '/' not in name:
                self.git('rm', '--cached', name)
            (self.root / name).unlink()
            self.write('Cargo.lock', LOCK)
            self.refresh()

    def test_target_set(self):
        self.spec['target'] = 'wasm32-wasip1'
        self.prepare('wasm32-wasip1')
        self.work = self.base / 'next'
        self.refuses('unpinned_target')
        self.spec['target'] = 'x86_64-unknown-linux-gnu'
        with self.assertRaisesRegex(kit.Refusal, '^unpinned_target$'):
            self.prepare(self.spec['target'])
        self.spec['target'] = []
        self.refuses('unpinned_target')

    def test_caller_argument_types(self):
        args = [self.spec, self.root, self.work, RUSTC, TARGET]
        for index in (1, 2, 3, 4):
            bad = args.copy()
            bad[index] = []
            with self.subTest(index=index), self.assertRaises(TypeError):
                kit.prepare(*bad)

    def test_invalid_utf8_toml(self):
        (self.root / 'Cargo.toml').write_bytes(b'\xff')
        self.refresh()
        self.refuses('malformed_toml')

    def test_non_utf8_tree_path(self):
        real = kit.git
        def fake(root, *args, **kw):
            out = real(root, *args, **kw)
            if args[:1] == ('ls-tree',):
                meta = out.split(b'\0')[0].split(b'\t', 1)[0]
                out += meta + b'\tsrc/bad\xff.rs\0'
            return out
        with patch.object(kit, 'git', side_effect=fake):
            self.refuses('invalid_path')

    def test_sysroot_failure(self):
        env = {'PATH': os.environ['PATH']}
        for output, status in ((b'/absent', 0), (b'\xff', 0), (b'/tmp\n/injected', 0),
                               (b'/tmp\0', 0), (b'/tmp', 1)):
            result = subprocess.CompletedProcess([], status, stdout=output)
            with patch.object(kit.subprocess, 'run', return_value=result):
                with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
                    kit.rustc_sysroot(env)

    def test_sysroot_observation_contract(self):
        env = {'PATH': os.environ['PATH']}
        with patch.object(kit.subprocess, 'run', return_value=subprocess.CompletedProcess(
                [], 0, (str(self.base) + '\n').encode())) as observe:
            self.assertEqual(kit.rustc_sysroot(env), str(self.base))
            observe.assert_called_once_with(['rustc', '--print', 'sysroot'], cwd='/', env=env,
                                            capture_output=True, timeout=30)
        for error in (OSError(), subprocess.TimeoutExpired('rustc', 30)):
            with patch.object(kit.subprocess, 'run', side_effect=error):
                with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
                    kit.rustc_sysroot(env)

    def test_supplied_sysroot(self):
        for value in ([], 1, False):
            with self.subTest(value=value), self.assertRaises(TypeError):
                kit.prepare(self.spec, self.root, self.work, RUSTC, TARGET, sysroot=value)
        for index, value in enumerate(('', '/absent', '/tmp\ninjected', '/tmp\0')):
            with self.subTest(value=value), patch.object(kit, 'rustc_sysroot') as observe:
                with self.assertRaisesRegex(kit.Refusal, '^unpinned_compiler$'):
                    kit.prepare(self.spec, self.root, self.base / str(index), RUSTC, TARGET, sysroot=value)
                observe.assert_not_called()
        with patch.object(kit, 'rustc_sysroot') as observe:
            _, env, _ = kit.prepare(self.spec, self.root, self.work, RUSTC, TARGET, sysroot=str(self.base))
            observe.assert_not_called()
        config = tomllib.loads((Path(env['CARGO_HOME']) / 'config.toml').read_text())
        self.assertIn('--remap-path-prefix=' + str(self.base) + '=/rust', config['build']['rustflags'])

    def test_environment_and_remap_toml(self):
        self.work = self.base / 'work"\\tab\t😀'
        hostile = dict(RUSTFLAGS='evil', RUSTC_WRAPPER='evil', CARGO_BUILD_RUSTC='evil', RUSTUP_TOOLCHAIN='evil',
                       LD_PRELOAD='evil', DYLD_INSERT_LIBRARIES='evil', CARGO_HOME='/evil')
        with patch.dict(os.environ, hostile):
            src, env, _ = self.prepare()
        self.assertEqual(env['RUSTUP_TOOLCHAIN'], '1.95.0-aarch64-apple-darwin')
        self.assertEqual(set(env), {'PATH', 'HOME', 'TMPDIR', 'CARGO_HOME', 'CARGO_TARGET_DIR', 'RUSTUP_HOME', 'RUSTUP_AUTO_INSTALL',
                                  'CARGO_INCREMENTAL', 'SOURCE_DATE_EPOCH', 'LC_ALL', 'TZ', 'RUSTUP_TOOLCHAIN'})
        self.assertEqual(env['RUSTUP_AUTO_INSTALL'], '0')
        self.assertEqual(env['TZ'], 'UTC')
        config = tomllib.loads((Path(env['CARGO_HOME']) / 'config.toml').read_text(encoding='utf-8'))
        self.assertTrue(config['net']['offline'])
        self.assertEqual(set(config), {'net', 'build'})
        self.assertEqual(config['build']['rustflags'], [
            '--remap-path-prefix=' + str(path) + '=' + replacement for path, replacement in
            ((self.base, '/rust'), (self.work / 'home', '/home'),
             (self.work / 'target', '/target'), (self.work / 'tmp', '/tmp'),
             (Path(env['CARGO_HOME']), '/cargo'), (src, '/src'))])

    def test_symlink_gitlink_case_collisions(self):
        (self.root / 'link').symlink_to('src/main.rs')
        self.refresh()
        self.refuses('unsupported_tree_entry')
        (self.root / 'link').unlink()
        self.refresh()
        self.git('update-index', '--add', '--cacheinfo', '160000,' + self.spec['revision'] + ',sub')
        self.git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'gitlink')
        self.spec['revision'] = self.git('rev-parse', 'HEAD').decode().strip()
        real = kit.git
        with patch.object(kit, 'git', side_effect=lambda root, *args, **kw: b'' if args[0] == 'status' else real(root, *args, **kw)):
            self.refuses('unsupported_tree_entry')
        self.git('rm', '--cached', 'sub')
        self.refresh()
        blob = self.git('hash-object', '-w', '--stdin', input=b'case').decode().strip()
        self.git('update-index', '--add', '--cacheinfo', '100644,' + blob + ',SRC/other')
        self.git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'case')
        self.spec['revision'] = self.git('rev-parse', 'HEAD').decode().strip()
        # Mock status only: index-only fixture works on case-insensitive hosts too.
        real = kit.git
        with patch.object(kit, 'git', side_effect=lambda root, *args, **kw: b'' if args[0] == 'status' else real(root, *args, **kw)):
            self.refuses('case_collision')

    def test_bounds_before_blob_read(self):
        for name, limit, reason in (('MAX_BYTES', 4, 'export_limit'), ('MAX_FILES', 1, 'export_limit'),
                                    ('MAX_TOTAL', 4, 'export_limit')):
            with patch.object(kit, name, limit), patch.object(kit, 'git', wraps=kit.git) as calls:
                self.refuses(reason)
                self.assertFalse(any(c.args[1] == 'cat-file' for c in calls.call_args_list))

    def test_ancestor_and_existing_output(self):
        for name in ('.CARGO/CONFIG.TOML', 'rust-toolchain', 'rust-toolchain.toml', 'CARGO.TOML'):
            file = self.base / name
            file.parent.mkdir(exist_ok=True)
            file.write_text('hostile')
            self.refuses('ancestor_build_config')
            file.unlink()
        self.work.mkdir()
        self.refuses('work_dir_exists')

    def test_repository_guards_and_hostile_git_env(self):
        with patch.dict(os.environ, {'GIT_DIR': '/absent', 'GIT_WORK_TREE': '/absent'}):
            self.prepare()
        self.work = self.base / 'next'
        for key, value in (('core.worktree', str(self.root)), ('core.sparseCheckout', 'true'),
                           ('extensions.worktreeConfig', 'true'), ('filter.evil.clean', 'false')):
            self.git('config', key, value)
            self.refuses('invalid_repository')
            self.git('config', '--unset', key)
        with self.assertRaisesRegex(kit.Refusal, '^invalid_repository$'):
            kit.prepare(self.spec, self.root / 'src', self.work, RUSTC, TARGET)

    def test_symlink_loop(self):
        loop = self.base / 'loop'
        loop.symlink_to(loop)
        for path in (loop, loop / 'child'):
            for repo, work in ((path, self.work), (self.root, path)):
                with self.subTest(repo=repo, work=work), self.assertRaisesRegex(kit.Refusal, '^invalid_input$'):
                    kit.prepare(self.spec, repo, work, RUSTC, TARGET)

    def test_symlink_loop_any_python(self):
        # Python 3.13's Path.resolve() returns on a loop; emulate it so the guard is proven on 3.11 and 3.12 too.
        loop = self.base / 'loop'
        loop.symlink_to(loop)
        lenient = lambda path, strict=False: Path(os.path.realpath(path, strict=strict))
        for work in (loop, loop / 'child'):
            with self.subTest(work=work), patch.object(Path, 'resolve', lenient), \
                 self.assertRaisesRegex(kit.Refusal, '^invalid_input$'):
                kit.prepare(self.spec, self.root, work, RUSTC, TARGET)

    def test_symlink_loop_plant(self):
        result = unittest.TestResult()
        with patch.object(kit, 'resolve', lambda path: path.resolve()):
            BuildInputTests('test_symlink_loop_any_python').run(result)
        self.assertTrue(result.failures, result.errors)
        print('loop guard plant: emulated-3.13 row RED; original module preserved')

    def test_toolchain_home(self):
        operator = self.base / 'operator'
        (operator / '.rustup').mkdir(parents=True)
        base = {k: v for k, v in os.environ.items() if k != 'RUSTUP_HOME'}
        with patch.dict(os.environ, dict(base, HOME=str(operator)), clear=True):
            self.assertEqual(kit.toolchain_env()['RUSTUP_HOME'], str(operator / '.rustup'))
        for extra in ({'HOME': str(self.base / 'absent')}, {'RUSTUP_HOME': 'relative'},
                      {'RUSTUP_HOME': str(self.base / 'absent')}):
            with self.subTest(extra=extra), patch.dict(os.environ, dict(base, **extra), clear=True):
                work = self.work
                self.refuses('toolchain_home_missing')
                self.assertFalse(work.exists())

    def test_refusal_plants(self):
        source = MODULE.read_text()
        for code, row in (('dirty_source', 'test_dirty_acceptance'), ('unpinned_compiler', 'test_compiler_acceptance')):
            line = next(line for line in source.splitlines() if
                        ("require(not dirty and not flagged," in line if code == 'dirty_source'
                         else 'require(len(compiler) == len(pairs)' in line))
            planted = importlib.util.module_from_spec(importlib.util.spec_from_loader('planted', loader=None))
            exec(compile(source.replace(line, '    pass  # planted refusal bypass'), str(MODULE), 'exec'), planted.__dict__)
            result = unittest.TestResult()
            with patch.dict(globals(), kit=planted):
                BuildInputTests(row).run(result)
            self.assertTrue(result.failures, (code, result.errors))
            self.assertFalse(result.errors, result.errors)
            print(code + ' plant: acceptance test RED; original module preserved')

    def test_real_offline_cargo_metadata(self):
        observed = subprocess.run(['rustc', '-vV'], check=True, capture_output=True, text=True).stdout
        self.spec.update(rustc_verbose=observed, target=TARGET)
        src, env, cmd = kit.prepare(self.spec, self.root, self.work, observed, self.spec['target'])
        result = subprocess.run(['cargo', 'metadata', '--locked', '--offline', '--format-version', '1',
                                 '--manifest-path', str(src / 'Cargo.toml')], cwd=src, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_reproducible_wasm_build(self):
        libdir = subprocess.run(['rustc', '--print', 'target-libdir', '--target', TARGET],
                                check=True, capture_output=True, text=True).stdout.strip()
        if not list(Path(libdir).glob('libcore-*.rlib')):
            reason = TARGET + ' target is not installed: libcore-*.rlib absent in ' + libdir
            print(reason)
            self.skipTest(reason)
        observed = subprocess.run(['rustc', '-vV'], check=True, capture_output=True, text=True).stdout
        self.spec.update(rustc_verbose=observed, target=TARGET)
        works = [self.base / name for name in ('repro-work-alpha-111', 'repro-work-beta-222222222222')]
        outputs = []
        with patch.dict(os.environ, {'RUSTUP_HOME': os.environ.get('RUSTUP_HOME', str(Path.home() / '.rustup'))}):
            for work in works:
                src, env, cmd = kit.prepare(self.spec, self.root, work, observed, TARGET)
                result = subprocess.run(cmd, cwd=src, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                outputs.append((Path(env['CARGO_TARGET_DIR']) / TARGET / 'debug/app.wasm').read_bytes())
        self.assertEqual(outputs[0], outputs[1])
        for output in outputs:
            for work in works:
                self.assertNotIn(os.fsencode(work), output)
                self.assertNotIn(work.name.encode(), output)


if __name__ == '__main__':
    unittest.main()
