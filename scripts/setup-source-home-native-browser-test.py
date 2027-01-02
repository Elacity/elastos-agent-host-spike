#!/usr/bin/env python3
"""Run the complete source-home installer with inert external build/Runtime tools.

SETUP_SOURCE_HOME_TEST_TIMEOUT_SECONDS sets the per-setup hard wall-clock limit
(default: 600 seconds; allowed range: 1..7200). The default stays inside the
CI release-proofs 15-minute job budget; raise the variable on loaded local runners.
This harness setting is read from the caller's environment, outside the isolated
installer environment.
"""
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
SETUP = ROOT / "scripts/setup-source-home.sh"
SETUP_TIMEOUT_ENV = 'SETUP_SOURCE_HOME_TEST_TIMEOUT_SECONDS'
DEFAULT_SETUP_TIMEOUT_SECONDS = 600
MAX_SETUP_TIMEOUT_SECONDS = 7200
PLATFORM = {
    ("Darwin", "arm64"): "linux-arm64",
    ("Linux", "aarch64"): "linux-arm64",
    ("Linux", "arm64"): "linux-arm64",
    ("Linux", "x86_64"): "linux-amd64",
}[(platform.system(), platform.machine())]
APPS = ("home-cli home-desk home system services people browser documents helper library "
        "creator custody elacity-player elacity-reader marketplace archive-manager file-viewer inbox assistant wallet "
        "wallet-walletconnect media-viewer gba-emulator gba-nonogram chat-room agent-host").split()
SUPPORT = (
    "setup-source-home.sh", "browser-source-home-config.mjs", "browser-runtime-turn.mjs",
    "browser-selkies-control-service.mjs", "browser-vm-engine-supervisor.mjs",
    "browser-vm-control-service.mjs", "browser-vm-remote-vz-launcher.mjs",
    "browser-vm-vz-transport-bootstrap.mjs", "browser-vm-linux-network.py",
    "browser-vm-engine-preflight.sh", "browser-vm-artifact-preflight.sh", "browser-python.mjs",
    "browser-vm-target-preflight.sh", "setup-source-home-browser-artifacts.sh",
    "stamp-source-home-capsule-metadata.py", "components-release-integrity-check.py",
    "install-source-home-runtime.py", "record-installed-apps.py", "release-platforms.json", "lib/owned_removal.py",
)
CARGO = r'''import json, os, pathlib, sys
args = sys.argv[1:]
assert args[0] == 'build' and '--locked' in args, args
manifest = pathlib.Path(args[args.index('--manifest-path') + 1])
name = args[args.index('--bin') + 1] if '--bin' in args else manifest.parent.name
out = pathlib.Path(os.environ['CARGO_TARGET_DIR']) / 'release' / name
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text('inert native artifact: ' + name if name != 'bundle-cid' else '#!/bin/sh\necho bafybei' + 'a' * 52 + '\n')
out.chmod(0o700)
with open(os.environ['FIXTURE_EVENTS'], 'a') as log:
    log.write(json.dumps({'phase': 'build', 'name': name, 'args': args}) + '\n')
'''
RUNTIME = r'''import hashlib, json, os, pathlib, sys
args = sys.argv[1:]
data = pathlib.Path(os.environ['XDG_DATA_HOME']) / 'elastos'
event = {'phase': 'runtime', 'args': args}
if args[:3] == ['setup', '--with', 'media-provider']:
    assert '--prerequisites-only' in args
    assert '--media-tools-dir' in args
elif args == ['setup', '--profile', 'source-home', '--without', 'media-provider']:
    p = pathlib.Path(os.environ['ELASTOS_COMPONENTS_MANIFEST'])
    assert p.read_bytes() == (data / 'components.json').read_bytes()
    assert p.with_name('model-catalog.json').read_bytes() == pathlib.Path(os.environ['FIXTURE_CATALOG']).read_bytes()
    assert p.parent.stat().st_mode & 0o777 == 0o700
    assert p.stat().st_mode & 0o777 == 0o600
    assert p.with_name('model-catalog.json').stat().st_mode & 0o777 == 0o600
    manifest = json.loads(p.read_text())
    native = data / 'bin/browser-vz-engine-supervisor'
    if os.environ['FIXTURE_PLATFORM'] == 'linux-arm64':
        expected = 'sha256:' + hashlib.sha256(native.read_bytes()).hexdigest()
        assert manifest['external']['browser-vz-engine-supervisor']['platforms']['linux-arm64']['checksum'] == expected
    else:
        expected = None
        assert not native.exists()
    assert manifest['capsules']['browser']['entrypoint_sha256'].startswith('sha256:')
    assert (data / 'receipts/source-home-capsules.json').is_file()
    event.update(stage=str(p.parent), native_sha=expected,
                 components_sha='sha256:' + hashlib.sha256(p.read_bytes()).hexdigest(),
                 runtime_installed=(data / 'bin/elastos').exists())
    replacement = os.environ.get('STAGE_REPLACEMENT', '')
    if replacement:
        stage = p.parent
        stage.rename(stage.with_name(stage.name + '.original'))
        if replacement == 'directory':
            stage.mkdir()
        else:
            outside = pathlib.Path(os.environ['FIXTURE_OUTSIDE']) / stage.name
            outside.mkdir(parents=True)
            stage.symlink_to(outside, target_is_directory=True)
        (stage / 'replacement-owner').write_text('keep')
else:
    raise AssertionError(args)
with open(os.environ['FIXTURE_EVENTS'], 'a') as log:
    log.write(json.dumps(event) + '\n')
if '--profile' in args:
    sys.exit(int(os.environ.get('SETUP_RESULT', '0')))
'''


def write(path, content, mode=0o600):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)
    path.chmod(mode)


class NativeSourceHomeTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='native-source-home-')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.repo = self.root / 'source'
        self.repo.mkdir()
        self.data = self.root / 'xdg/elastos'
        self.data.mkdir(parents=True)
        self.commands = self.root / 'commands'
        self.commands.mkdir()
        self.events = self.root / 'events.jsonl'
        self.runtime = self.root / 'runtime'
        for name in SUPPORT:
            target = self.repo / 'scripts' / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / 'scripts' / name, target)
            target.chmod(0o755)
        self.assertEqual((self.repo / 'scripts/setup-source-home.sh').read_bytes(), SETUP.read_bytes())
        external = {}
        for name in APPS:
            capsule = self.repo / 'capsules' / name
            if name in ('media-viewer', 'gba-emulator', 'gba-nonogram'):
                source = ROOT / 'capsules' / name
                write(capsule / 'capsule.json', (source / 'capsule.json').read_text())
                shutil.copytree(source / 'icons', capsule / 'icons')
                if name == 'gba-nonogram':
                    write(capsule / 'nonogram.gba', 'fixture game')
                    for notice in ('LICENSE', 'ATTRIBUTION.md'):
                        shutil.copyfile(source / notice, capsule / notice)
            else:
                write(capsule / 'browser/index.html', 'fixture ' + name)
                write(capsule / 'capsule.json', json.dumps({
                    'name': name, 'type': 'web-projection', 'runtime_abi': 'elastos.runtime-projection/v1',
                    'execution': 'web-projection', 'entrypoint': 'browser/index.html'}))
            if name in ('wallet', 'browser'):
                sealed = Path('capsules/_next/wallet' if name == 'wallet' else 'capsules/browser/sealed')
                write(self.repo / sealed / 'capsule.json', (ROOT / sealed / 'capsule.json').read_text())
            if name == 'home':
                write(capsule / 'browser/settings/index.html', "fixture of Home's own page of System")
            external[name] = {'install_path': 'capsules/' + name,
                              'platforms': {PLATFORM: {'strategy': 'source-build'}}}
        for name in ('inbox', 'library', 'marketplace', 'assistant', 'chat-room', 'wallet-walletconnect', 'people'):
            app = Path('capsules') / name / ('app' if name == 'chat-room' else 'sealed')
            if name == 'people':
                app = Path('capsules/_next/people')
            write(self.repo / app / 'capsule.json', (ROOT / app / 'capsule.json').read_text())
        for manifest in ('elastos/Cargo.toml',
                         'elastos/crates/elastos-component-worker/Cargo.toml',
                         'elastos/crates/elastos-home-icon/Cargo.toml',
                         'capsules/browser-local-exit/Cargo.toml', 'capsules/home-cli/Cargo.toml'):
            write(self.repo / manifest, '[package]\n')
        for name in ('browser-local-exit', 'elastos-component-worker', 'elastos-home-icon'):
            external[name] = {'install_path': 'bin/' + name,
                              'platforms': {PLATFORM: {'strategy': 'source-build'}}}
        for name in ('operator-drive-adapter', 'drm-provider', 'rights-provider', 'key-provider', 'decrypt-provider'):
            external[name] = {'platforms': {}}
        repository_manifest = json.loads((ROOT / 'components.json').read_text())
        host_profile = repository_manifest['profiles']['browser-host']
        for name in host_profile['components']:
            external[name] = repository_manifest['external'][name]
        self.manifest = {'external': external, 'profiles': {'browser-host': host_profile}}
        self.save_manifest()
        write(self.repo / 'model-catalog.json', '{"catalog":"fixture"}\n')
        write(self.runtime, '#!' + sys.executable + '\n' + RUNTIME, 0o700)
        write(self.commands / 'rustup', '#!/bin/sh\necho wasm32-unknown-unknown\n', 0o700)
        write(self.repo / 'scripts/build-component-capsule.sh', '#!' + sys.executable + '\n' +
              'import json, pathlib, sys\nroot = pathlib.Path(sys.argv[1])\n'
              'entry = json.loads((root / "capsule.json").read_text())["entrypoint"]\n'
              '(root / entry).write_bytes(b"inert component")\n', 0o700)
        write(self.commands / 'cargo', '#!' + sys.executable + '\n' + CARGO, 0o700)
        write(self.commands / 'rustc', '#!/bin/sh\necho rustc 1.95.0\n', 0o700)
        write(self.commands / 'uname', '#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo "${FIXTURE_ARCH:-aarch64}";; *) exit 99;; esac\n', 0o700)
        write(self.commands / 'df', '#!/bin/sh\nprintf "Filesystem 1024-blocks Used Available Capacity Mounted\nfixture 100000000 1 90000000 1%% /\n"\n', 0o700)
        write(self.commands / 'git', '#!/bin/sh\ncase "$3" in status) exit 0;; rev-parse) printf "%040d\\n" 1;; *) exit 99;; esac\n', 0o700)
        media = self.root / 'media'
        media.mkdir(mode=0o700)
        for name in ('ffmpeg', 'ffprobe'):
            write(media / name, '#!/bin/sh\nexit 99\n', 0o700)
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith(('ELASTOS_', 'SETUP_SOURCE_HOME_', 'XDG_', 'CARGO_', 'RUSTUP_'))}
        self.env.update(HOME=str(self.root / 'home'), XDG_DATA_HOME=str(self.data.parent),
                        PATH=str(self.commands) + os.pathsep + os.environ['PATH'],
                        ELASTOS_NODE_BIN=shutil.which('node'), ELASTOS_CARGO_BIN=str(self.commands / 'cargo'),
                        CARGO_TARGET_DIR=str(self.root / 'built'), ELASTOS_COLLABORATION_STARTUP_MODE='isolated',
                        SETUP_SOURCE_HOME_RUNTIME_BIN=str(self.runtime), SETUP_SOURCE_HOME_INSTALL_KUBO='0',
                        SETUP_SOURCE_HOME_MEDIA_TOOLS_DIR=str(media), SETUP_SOURCE_HOME_INSTALL_LLAMA_SERVER='0',
                        FIXTURE_EVENTS=str(self.events), FIXTURE_CATALOG=str(self.repo / 'model-catalog.json'),
                        FIXTURE_OUTSIDE=str(self.root / 'outside'), FIXTURE_PLATFORM=PLATFORM,
                        FIXTURE_ARCH='x86_64' if PLATFORM == 'linux-amd64' else 'aarch64',
                        PYTHONDONTWRITEBYTECODE='1')

    def save_manifest(self):
        write(self.repo / 'components.json', json.dumps(self.manifest))

    def run_setup(self, overrides=None, umask=-1):
        # Keep the default inside the CI release-proofs 15-minute job budget while
        # letting loaded local runners raise the bound via env override.
        try:
            timeout = int(os.environ.get(SETUP_TIMEOUT_ENV, str(DEFAULT_SETUP_TIMEOUT_SECONDS)))
        except ValueError as error:
            raise ValueError(
                f'{SETUP_TIMEOUT_ENV} must be an integer from 1 to {MAX_SETUP_TIMEOUT_SECONDS}'
            ) from error
        if not 1 <= timeout <= MAX_SETUP_TIMEOUT_SECONDS:
            raise ValueError(f'{SETUP_TIMEOUT_ENV} must be an integer from 1 to {MAX_SETUP_TIMEOUT_SECONDS}')
        return subprocess.run(['bash', str(self.repo / 'scripts/setup-source-home.sh')],
                              env={**self.env, **(overrides or {})},
                              capture_output=True, text=True, timeout=timeout, umask=umask)

    def assert_ok(self, result):
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)

    def recorded_events(self):
        return [json.loads(line) for line in self.events.read_text().splitlines()]

    def test_config_only_uses_explicit_platform_and_updates_idempotently(self):
        for platform, machine in [('linux-arm64', 'aarch64'), ('linux-amd64', 'x86_64')]:
            with self.subTest(platform=platform):
                xdg = self.root / platform
                for _ in range(2):
                    self.assert_ok(self.run_setup({'SETUP_SOURCE_HOME_CONFIG_ONLY': '1',
                                                  'FIXTURE_ARCH': machine, 'XDG_DATA_HOME': str(xdg)}))
                    data = xdg / 'elastos'
                    config = json.loads((data / 'config/browser-engine-adapter.json').read_text())
                    if platform == 'linux-amd64':
                        self.assertEqual(config['adapters'], [])
                        continue
                    owner = config['adapters'][0]['supervisor']['env']
                    self.assertEqual(owner['ELASTOS_BROWSER_VM_CONTROL_LAUNCHER'], str(data / 'bin/browser-vz-engine-supervisor'))
                    self.assertNotIn('ELASTOS_BROWSER_VM_ROOTFS_POOL_DIR', owner)
                    self.assertNotIn('ELASTOS_BROWSER_VM_ICE_SERVERS_JSON', owner)
                    transport = data / 'config/browser-vz-vsock-transport.json'
                    self.assertEqual(transport.stat().st_mode & 0o777, 0o600)
                    self.assertTrue(json.loads(transport.read_text())['enabled'])
                    self.assertFalse((data / 'runtime-turn/turn-credentials.env').exists())
        self.assertFalse(self.events.exists(), 'config-only must not reach a build or Runtime setup')

    def test_walletconnect_takes_the_place_of_its_earlier_page(self):
        name = 'wallet-walletconnect'
        installed = self.data / 'capsules' / name
        sdk = 'vendor/reown-appkit.js'
        write(self.repo / 'capsules' / name / sdk, 'fixture adapter')
        write(installed / sdk, 'fixture adapter')
        write(installed / 'browser/index.html', 'earlier page')
        self.assert_ok(self.run_setup({'ELASTOS_SEALED_WALLET_WALLETCONNECT': '0'}))
        entry = json.loads((self.data / 'components.json').read_text())['capsules'][name]
        self.assertEqual(entry['execution'], 'component')
        self.assertEqual(entry['entrypoint'], f'{name}.component.wasm')
        self.assertEqual((installed / entry['entrypoint']).read_text(), 'inert component')
        self.assertFalse((installed / 'browser').exists())
        self.assertFalse((installed / sdk).exists())

    def test_full_setup_installs_native_owner_and_publishes_exact_receipt(self):
        self.assert_ok(self.run_setup())
        installed = self.data / 'bin/browser-vz-engine-supervisor'
        if PLATFORM == 'linux-arm64':
            self.assertEqual(installed.read_bytes(), (self.root / 'built/release/browser-vz-engine-supervisor').read_bytes())
        else:
            self.assertFalse(installed.exists())
        self.assertEqual((self.data / 'bin/elastos').read_bytes(), self.runtime.read_bytes())
        receipt = json.loads((self.data / 'receipts/source-home-installation.json').read_text())
        self.assertEqual(receipt['runtime']['installed_sha256'], 'sha256:' + hashlib.sha256(self.runtime.read_bytes()).hexdigest())
        # Runtime setup admits only prepared Browser host rows (browser_config::host_rows).
        stamped = json.loads((self.data / 'components.json').read_text())
        self.assertEqual(stamped['capsules']['inbox']['entrypoint'], 'inbox.component.wasm')
        for name in ('wallet', 'browser'):
            self.assertEqual(stamped['capsules'][name]['entrypoint'], name + '.component.wasm')
        game = stamped['capsules']['gba-nonogram']
        self.assertEqual((game['role'], game['type'], game['viewer']), ('content', 'data', 'gba-emulator'))
        self.assertEqual(game['entrypoint'], 'nonogram.gba')
        self.assertEqual(game['entrypoint_sha256'], 'sha256:' + hashlib.sha256(b'fixture game').hexdigest())
        self.assertFalse((self.data / 'capsules/gba-ucity').exists())
        for name in ('library', 'marketplace', 'assistant', 'chat-room', 'wallet-walletconnect',
                     'media-viewer', 'gba-emulator'):
            installed_app = self.data / 'capsules' / name
            entry = stamped['capsules'][name]
            self.assertEqual(entry['execution'], 'component')
            self.assertEqual(entry['entrypoint'], f'{name}.component.wasm')
            self.assertEqual((installed_app / entry['entrypoint']).read_text(), 'inert component')
            self.assertFalse((installed_app / 'browser').exists())
        for name in stamped['profiles']['browser-host']['components']:
            info = stamped['external'][name]['platforms'].get(PLATFORM)
            if info is not None and name in stamped['profiles']['source-home']['components']:
                self.assertEqual(info.get('strategy'), 'prebuilt', name)
        events = self.recorded_events()
        expected_builds = (['browser-vz-engine-supervisor'] if PLATFORM == 'linux-arm64' else [])
        self.assertEqual([event['name'] for event in events if event['phase'] == 'build'],
                         expected_builds + ['browser-local-exit', 'elastos-component-worker', 'elastos-home-icon', 'home-cli', 'bundle-cid'])
        self.assertNotIn('shell', stamped['external'])
        self.assertFalse((self.data / 'bin/shell').exists())
        worker = 'elastos-component-worker'
        self.assertIn(worker, stamped['profiles']['source-home']['components'])
        built = (self.root / 'built/release' / worker).read_bytes()
        self.assertEqual((self.data / 'bin' / worker).read_bytes(), built)
        self.assertEqual(stamped['external'][worker]['platforms'][PLATFORM]['checksum'],
                         'sha256:' + hashlib.sha256(built).hexdigest())
        self.assertEqual([event['args'][:3] for event in events if event['phase'] == 'runtime'],
                         [['setup', '--with', 'media-provider'], ['setup', '--profile', 'source-home']])
        setup = [event for event in events if event['phase'] == 'runtime'][-1]
        self.assertEqual(receipt['components_sha256'], setup['components_sha'])
        self.assertFalse(setup['runtime_installed'], 'canonical setup precedes Runtime publication')
        self.assertFalse(Path(setup['stage']).exists())
        self.assertFalse((self.data / 'bin/browser-vm-local-crosvm-launcher').exists())
        self.assertFalse((self.data / 'scripts/browser-vm-prepare-rootfs-pool.mjs').exists())

    def clone_for_the_group(self):
        """The modes that `git clone` gives a checkout under umask 0002, as Ubuntu sets it."""
        for path in (self.repo, *self.repo.rglob('*')):
            path.chmod(0o775 if path.is_dir() or path.stat().st_mode & 0o100 else 0o664)

    def test_a_checkout_made_with_umask_0002_installs_and_restarts(self):
        # The restart script's own check of the pages it starts.
        restart = (ROOT / 'scripts/linux-source-home-restart.sh').read_text().split("<<'PY'\n", 1)[1].rsplit('\ntry:\n    main()\n', 1)[0]
        checks = {}
        exec(compile(restart, 'linux-source-home-restart.sh', 'exec'), checks)
        for umask in (0o002, 0o077):
            with self.subTest(umask=oct(umask)):
                self.clone_for_the_group()
                self.assert_ok(self.run_setup(umask=umask))
                self.assertTrue((self.data / 'receipts/source-home-installation.json').is_file())
                # Home starts a sealed app only when an installation wrote down what lies in its folder.
                programs = {str(card.parent) for card in (self.data / 'capsules').glob('*/capsule.json')
                            if json.loads(card.read_text()).get('runtime_abi') == 'elastos.component/v1'}
                self.assertTrue(programs)
                self.assertEqual(set(json.loads((self.data / 'capsules/install-cids.json').read_text())), programs)
                self.assertEqual(self.repo.stat().st_mode & 0o777, 0o755)
                writable = [str(path.relative_to(self.data)) for path in (self.data, *self.data.rglob('*'))
                            if not path.is_symlink() and path.stat().st_mode & 0o022]
                self.assertEqual(writable, [], 'Home may be changed by the group')
                self.assertEqual((self.data / 'capsules/home/capsule.json').stat().st_mode & 0o777, 0o644)
                self.assertEqual(set(checks['validate_asset_parity'](self.repo, self.data)), {
                    f'{name}_{side}_index_sha256' for name in ('home', 'system') for side in ('source', 'installed')})

    def test_a_checkout_that_everybody_can_write_is_refused_before_the_build(self):
        for name in ('', 'capsules/home/browser/index.html', 'capsules/home/browser/settings/index.html'):
            with self.subTest(path=name):
                self.clone_for_the_group()
                path = self.repo / name
                path.chmod(path.stat().st_mode | 0o002)
                before = {each: each.stat().st_mode for each in (self.repo, *self.repo.rglob('*'))}
                result = self.run_setup(umask=0o002)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('chmod o-w ' + shlex.quote(str(path)), result.stderr)
                self.assertFalse(self.events.exists(), 'refused only after a build')
                self.assertEqual({each: each.stat().st_mode for each in before}, before)

    def test_canonical_setup_status_and_identity_bound_stage_cleanup(self):
        for replacement in ('', 'directory', 'symlink'):
            for status in (0, 23):
                with self.subTest(replacement=replacement, status=status):
                    result = self.run_setup({'STAGE_REPLACEMENT': replacement, 'SETUP_RESULT': str(status)})
                    self.assertEqual(result.returncode, status or (1 if replacement else 0), result.stderr + result.stdout)
                    event = [event for event in self.recorded_events() if event['phase'] == 'runtime'][-1]
                    stage = Path(event['stage'])
                    if replacement:
                        self.assertIn('stage cleanup failed', result.stderr)
                        self.assertEqual((stage / 'replacement-owner').read_text(), 'keep')
                        self.assertEqual(stage.is_symlink(), replacement == 'symlink')
                        self.assertTrue((stage.with_name(stage.name + '.original') / 'components.json').is_file())
                    else:
                        self.assertFalse(stage.exists())

    def test_whole_setup_retains_and_rechecks_node_and_transport_pins(self):
        previous = {'external': {}}
        for bundle in ('node', 'vhost-device-vsock', 'crosvm'):
            info = {'strategy': 'source-build', 'install_path': f'libexec/browser/{bundle}/pin',
                    'release_path': f'{bundle}-{PLATFORM}.tar.gz', 'extract_path': bundle + '-pin', 'binary_path': 'bin/' + bundle}
            self.manifest['external'][bundle] = {'version': 'pin', 'platforms': {PLATFORM: info}}
            checksum = 'sha256:' + hashlib.sha256(bundle.encode()).hexdigest()
            write(self.data / info['install_path'] / '.elastos-artifact-sha256', checksum + '\n')
            previous['external'][bundle] = {'version': 'pin', 'platforms': {PLATFORM: {
                **info, 'strategy': 'prebuilt', 'checksum': checksum, 'size': 123}}}
        self.save_manifest()
        write(self.data / 'components.json', json.dumps(previous))
        for _ in range(2):
            self.assert_ok(self.run_setup())
            manifest = json.loads((self.data / 'components.json').read_text())
            for bundle in previous['external']:
                self.assertEqual(manifest['external'][bundle]['platforms'][PLATFORM], previous['external'][bundle]['platforms'][PLATFORM])
                self.assertIn(bundle, manifest['profiles']['source-home']['components'])
        for bundle in previous['external']:
            with self.subTest(bundle=bundle):
                marker = self.data / previous['external'][bundle]['platforms'][PLATFORM]['install_path'] / '.elastos-artifact-sha256'
                saved = marker.read_text()
                marker.write_text('b' * 64)
                result = self.run_setup()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('archive receipt differs', result.stderr)
                self.assertNotIn('stage', self.recorded_events()[-1])
                marker.write_text(saved)
                self.manifest['external'][bundle]['version'] = 'changed'
                self.save_manifest()
                result = self.run_setup()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('different source inputs', result.stderr)
                self.manifest['external'][bundle]['version'] = 'pin'
                self.save_manifest()

    def test_whole_setup_leaves_an_unpinned_prior_package_unretained(self):
        # A Home set up before retention recorded its packages without pins.
        info = {'strategy': 'source-build', 'install_path': 'libexec/browser/node/pin',
                'release_path': f'node-{PLATFORM}.tar.gz', 'extract_path': 'node-pin', 'binary_path': 'bin/node'}
        self.manifest['external']['node'] = {'version': 'pin', 'platforms': {PLATFORM: info}}
        write(self.data / info['install_path'] / 'bin/node', 'node')
        self.save_manifest()
        write(self.data / 'components.json', json.dumps({'external': {'node': {'version': 'pin', 'platforms': {PLATFORM: dict(info)}}}}))
        self.assert_ok(self.run_setup())
        manifest = json.loads((self.data / 'components.json').read_text())
        self.assertNotIn('node', manifest['profiles']['source-home']['components'])
        self.assertNotIn('checksum', manifest['external']['node']['platforms'][PLATFORM])

    def test_legacy_turn_retirement_preserves_records_under_linked_parents(self):
        outside = self.root / 'outside-turn'
        outside.mkdir()
        record = outside / 'turnserver.pid'
        record.write_text('99999999')
        (self.data / 'runtime-turn').symlink_to(outside, target_is_directory=True)
        failure = self.run_setup()
        self.assertNotEqual(failure.returncode, 0)
        self.assertIn('requires repair', failure.stderr)
        self.assertEqual(record.read_text(), '99999999')
        (self.data / 'runtime-turn').unlink()
        (self.data / 'runtime-turn').mkdir()
        home_record = self.data / 'runtime-turn/turnserver.pid'
        home_record.write_text('99999999')
        linked = self.root / 'linked-parent'
        linked.symlink_to(self.data.parent, target_is_directory=True)
        failure = self.run_setup({'XDG_DATA_HOME': str(linked)})
        self.assertNotEqual(failure.returncode, 0)
        self.assertIn('requires repair', failure.stderr)
        self.assertEqual(home_record.read_text(), '99999999')

    @unittest.skipUnless(sys.platform == 'linux' and hasattr(os, 'pidfd_open'), 'Linux pidfd ownership')
    def test_legacy_turn_retirement_keeps_pid_record_replaced_during_shutdown(self):
        directory = self.data / 'runtime-turn'
        directory.mkdir()
        (self.data / 'bin').mkdir()
        (self.data / 'bin/turnserver').symlink_to(sys.executable)
        config = directory / 'turnserver.conf'
        record = directory / 'turnserver.pid'
        program = textwrap.dedent('''\
            import os, signal, sys
            from pathlib import Path
            record = Path(sys.argv[-1]).with_name('turnserver.pid')
            def replace_record(*_):
                replacement = record.with_suffix('.new')
                replacement.write_text('replacement-owner')
                os.replace(replacement, record)
                sys.exit(0)
            signal.signal(signal.SIGTERM, replace_record)
            print('ready', flush=True)
            signal.pause()
        ''')
        child = subprocess.Popen([sys.executable, '-c', program, '-c', str(config)], stdout=subprocess.PIPE, text=True)
        try:
            self.assertEqual(child.stdout.readline().strip(), 'ready')
            record.write_text(str(child.pid))
            failure = self.run_setup()
            child.wait(timeout=5)
            self.assertNotEqual(failure.returncode, 0)
            self.assertIn('requires repair', failure.stderr)
            self.assertEqual(record.read_text(), 'replacement-owner')
        finally:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=5)
            child.stdout.close()

    @unittest.skipUnless(sys.platform == 'linux' and hasattr(os, 'pidfd_open'), 'Linux pidfd ownership')
    def test_legacy_turn_retirement_stops_exact_owner_and_preserves_unrelated_pid(self):
        directory = self.data / 'runtime-turn'
        directory.mkdir()
        (self.data / 'bin').mkdir()
        (self.data / 'bin/turnserver').symlink_to(sys.executable)
        config = directory / 'turnserver.conf'
        pid_file = directory / 'turnserver.pid'
        program = 'import signal; signal.pause()'
        owned = subprocess.Popen([sys.executable, '-c', program, '-c', str(config)])
        unrelated = subprocess.Popen([sys.executable, '-c', program])
        try:
            pid_file.write_text(str(owned.pid))
            self.assert_ok(self.run_setup())
            owned.wait(timeout=5)
            self.assertEqual(owned.returncode, -15)
            self.assertFalse(pid_file.exists())
            pid_file.write_text(str(unrelated.pid))
            self.assert_ok(self.run_setup())
            self.assertIsNone(unrelated.poll())
            self.assertFalse(pid_file.exists())
            # An explicit old executable with the same Home config needs
            # repair; retain its owner record and process for that repair.
            (self.data / 'bin/turnserver').unlink()
            (self.data / 'bin/turnserver').symlink_to('/bin/true')
            explicit = subprocess.Popen([sys.executable, '-c', program, '-c', str(config)])
            try:
                pid_file.write_text(str(explicit.pid))
                failure = self.run_setup()
                self.assertNotEqual(failure.returncode, 0)
                self.assertIn('executable requires repair', failure.stderr)
                self.assertEqual(pid_file.read_text(), str(explicit.pid))
                self.assertIsNone(explicit.poll())
            finally:
                explicit.terminate()
                explicit.wait(timeout=5)
        finally:
            for child in (owned, unrelated):
                if child.poll() is None:
                    child.terminate()
                child.wait(timeout=5)

    def test_setup_timeout_rejects_invalid_values(self):
        # Replace the installer with a fast stub so removing validation fails
        # immediately rather than running a full fixture setup.
        write(self.repo / 'scripts/setup-source-home.sh', '#!/usr/bin/env bash\nexit 0\n', 0o755)
        for raw in ('', 'abc', '0', '-1', '7201'):
            with self.subTest(value=raw):
                with mock.patch.dict(os.environ, {SETUP_TIMEOUT_ENV: raw}):
                    with self.assertRaisesRegex(ValueError, SETUP_TIMEOUT_ENV):
                        self.run_setup()

    def test_setup_timeout_default_env_isolation_and_hang_bound(self):
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop(SETUP_TIMEOUT_ENV, None)
            with mock.patch.object(
                subprocess, 'run',
                return_value=subprocess.CompletedProcess(['bash'], 0, '', ''),
            ) as mocked_run:
                self.run_setup()
            self.assertEqual(mocked_run.call_args.kwargs['timeout'], 600)
        with mock.patch.dict(os.environ, {SETUP_TIMEOUT_ENV: '7200'}):
            with mock.patch.object(
                subprocess, 'run',
                return_value=subprocess.CompletedProcess(['bash'], 0, '', ''),
            ) as mocked_run:
                self.run_setup()
            self.assertEqual(mocked_run.call_args.kwargs['timeout'], 7200)
        with mock.patch.dict(os.environ, {SETUP_TIMEOUT_ENV: '120'}):
            self.setUp()
            write(
                self.repo / 'scripts/setup-source-home.sh',
                f'#!/usr/bin/env bash\nprintf "%s" "${{{SETUP_TIMEOUT_ENV}-unset}}"\n',
                0o755,
            )
            isolated = self.run_setup()
        self.assert_ok(isolated)
        self.assertEqual(isolated.stdout, 'unset')
        write(
            self.repo / 'scripts/setup-source-home.sh',
            f"#!/usr/bin/env bash\nexec {shlex.quote(sys.executable)} -c 'import time; time.sleep(10)'\n",
            0o755,
        )
        with mock.patch.dict(os.environ, {SETUP_TIMEOUT_ENV: '1'}):
            with self.assertRaises(subprocess.TimeoutExpired) as caught:
                self.run_setup()
        self.assertEqual(caught.exception.timeout, 1)


def emit_retained_browser_pin(data):
    """Run the real source Home producer on an image installed by a Rust test."""
    case = NativeSourceHomeTest(methodName='test_full_setup_installs_native_owner_and_publishes_exact_receipt')
    case.setUp()
    try:
        case.data = data
        case.env['XDG_DATA_HOME'] = str(data.parent)
        previous = json.loads((data / 'components.json').read_text())
        entry = previous['external']['browser-vm-image']
        info = dict(entry['platforms'][PLATFORM])
        source_info = {key: value for key, value in info.items() if key not in ('checksum', 'size', 'cid')}
        case.manifest['external']['browser-vm-image'] = {
            'version': 'pin', 'install_path': 'browser-vm/image-set',
            'platforms': {PLATFORM: source_info},
        }
        previous['external']['browser-vm-image']['version'] = 'pin'
        write(data / 'components.json', json.dumps(previous))
        case.save_manifest()
        case.assert_ok(case.run_setup())
        produced = json.loads((data / 'components.json').read_text())
        retained = produced['external']['browser-vm-image']['platforms'][PLATFORM]
        for key in ('checksum', 'size', 'cid'):
            assert retained[key] == info[key], key
        assert 'vm_image' not in retained
        assert 'browser-vm-image' in produced['profiles']['source-home']['components']
        assert 'dev_mode = true' in (data / 'config.toml').read_text()
    finally:
        case.doCleanups()


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == '--emit-retained-browser-pin':
        emit_retained_browser_pin(Path(sys.argv[2]).resolve())
    else:
        unittest.main()
