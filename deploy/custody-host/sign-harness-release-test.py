#!/usr/bin/env python3
"""Exercise the custody image's installed release signing path."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_name('sign-harness-release.py')
PROVIDERS = ('custody-provider', 'ipfs-provider', 'chain-provider')
CANONICAL = ('custody-provider', 'media-provider', 'protected-content-protect-provider',
             'protected-content-decrypt-provider')


def default_platform(system, machine):
    return {('Darwin', 'arm64'): ('aarch64-darwin', 'darwin-arm64'),
            ('Linux', 'x86_64'): ('x86_64-linux', 'linux-amd64'),
            ('Linux', 'aarch64'): ('aarch64-linux', 'linux-arm64'),
            ('Linux', 'arm64'): ('aarch64-linux', 'linux-arm64')}.get(
                (system, machine), ('x86_64-linux', 'linux-amd64'))


PLATFORM = default_platform(platform.system(), platform.machine())


spec = importlib.util.spec_from_file_location('harness', SCRIPT)
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)


class PlatformSelection(unittest.TestCase):
    def test_supported_hosts_and_portable_fallback(self):
        for host, expected in (
            (('Darwin', 'arm64'), ('aarch64-darwin', 'darwin-arm64')),
            (('Linux', 'x86_64'), ('x86_64-linux', 'linux-amd64')),
            (('Linux', 'aarch64'), ('aarch64-linux', 'linux-arm64')),
            (('Linux', 'arm64'), ('aarch64-linux', 'linux-arm64')),
            (('Darwin', 'x86_64'), ('x86_64-linux', 'linux-amd64')),
            (('FreeBSD', 'amd64'), ('x86_64-linux', 'linux-amd64')),
        ):
            with self.subTest(host=host):
                self.assertEqual(default_platform(*host), expected)


class OpenSSLResolution(unittest.TestCase):
    def test_resolution_precedence_and_symlinks(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            def shim(name, version):
                path = base / name
                path.write_text('#!/bin/sh\nprintf "%s\\n" "' + version + '"\n')
                path.chmod(0o700)
                return str(path)
            first = shim('arm', 'OpenSSL 3.0.0')
            second = shim('intel', 'OpenSSL 3.6.0')
            link = base / 'homebrew-link'
            link.symlink_to(first)
            for version in ('LibreSSL 3.3.6', 'LibreSSL 4.0.0', 'OpenSSL 1.1.1',
                            'OpenSSL 2.0.0', 'OpenSSL 3.1.0', 'OpenSSL 4.0.0', 'OpenSSL 10.0.0'):
                path = shim('openssl', version)
                with self.subTest(version=version), mock.patch.object(harness.shutil, 'which', return_value=path), \
                     mock.patch.object(harness, 'OPENSSL_FALLBACKS', (str(link), second)):
                    accepted = version in ('OpenSSL 3.1.0', 'OpenSSL 4.0.0', 'OpenSSL 10.0.0')
                    self.assertEqual(harness.resolve_openssl(), path if accepted else str(link))
            Path(first).unlink()
            with mock.patch.object(harness.shutil, 'which', return_value=None), \
                 mock.patch.object(harness, 'OPENSSL_FALLBACKS', (str(link), second)):
                self.assertEqual(harness.resolve_openssl(), second)

    def test_missing_openssl_fails_with_plain_message(self):
        with mock.patch.object(harness.shutil, 'which', return_value=None), \
             mock.patch.object(harness, 'OPENSSL_FALLBACKS', ()):
            with self.assertRaisesRegex(SystemExit, 'OpenSSL >= 3.0'):
                harness.resolve_openssl()

    def test_private_write_retries_and_cleans_up_on_failure(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'private'
            stale = path.with_name('private.tmp')
            stale.write_bytes(b'stale')
            harness.write_private(path, b'complete')
            self.assertEqual(path.read_bytes(), b'complete')
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            with mock.patch.object(harness.os, 'replace', side_effect=OSError('replace failed')):
                with self.assertRaisesRegex(OSError, 'replace failed'):
                    harness.write_private(path, b'partial')
            self.assertEqual(path.read_bytes(), b'complete')
            self.assertEqual(set(Path(temporary).iterdir()), {path, stale})


class HarnessRelease(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='harness-release-test-', dir=ROOT)
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.data = self.base / 'data'
        (self.data / 'bin').mkdir(parents=True)
        self.data.chmod(0o700)
        for name in ('elastos', *PROVIDERS):
            path = self.data / 'bin' / name
            path.write_bytes((name + ' fixture binary').encode())
            path.chmod(0o700)
        self.original = json.loads((ROOT / 'components.json').read_bytes())
        self.original['profiles']['custody-host'] = {'components': list(PROVIDERS)}
        (self.data / 'components.json').write_text(json.dumps(self.original))
        (self.data / 'components.json').chmod(0o600)
        self.env = dict(os.environ, TMPDIR=str(self.base))

    def sign(self, *extra, release_platform=PLATFORM[0], openssl_fallbacks=None):
        command = [sys.executable, '-I']
        if openssl_fallbacks is not None:
            # Test-only isolation from the machine's real Homebrew installations.
            command += ['-c', "import runpy, sys, json; fallbacks = json.loads(sys.argv.pop(1)); "
                        "ns = runpy.run_path(sys.argv[1]); "
                        "ns['main'].__globals__['OPENSSL_FALLBACKS'] = fallbacks; "
                        "sys.argv = sys.argv[1:]; ns['main']()", json.dumps(openssl_fallbacks)]
        return subprocess.run([*command, str(SCRIPT), '--data-root', str(self.data),
                               '--platform', release_platform, '--version', '9.8.7', *extra],
                              env=self.env, capture_output=True, text=True)

    def assert_clean(self):
        self.assertEqual(list(self.base.glob('elastos-bundle-cid-*')), [])

    def test_installed_providers_have_signed_bundle_records(self):
        result = self.sign()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((self.data / 'components.json').read_bytes())
        release = json.loads((self.data / 'ElastOS/SystemServices/Publisher/release.json').read_bytes())
        v1 = release['payload']['capsule_records']
        v2 = release['payload']['capsule_records_v2']
        self.assertEqual([r['payload'] for r in v1], [
            {**{k: v for k, v in r['payload'].items() if k != 'bundle_cid'},
             'schema': 'elastos.capsule.record/v1'} for r in v2])
        records = {record['payload']['name']: record for record in v2}
        self.assertEqual(set(records), set(PROVIDERS))
        self.assertEqual(manifest['capsules'], {})
        # The app for agents is not in this release at all, and nothing here says that it is another kind of app.
        self.assertTrue(self.original['external']['helper']['agent_app'])
        self.assertNotIn('helper', manifest['external'])
        self.assertNotIn('helper', manifest['profiles']['home']['components'])
        self.assertNotIn('agent_apps', release['payload'])
        self.assertEqual(set(manifest['external']), set(self.original['external']) - {'helper'})
        for name in CANONICAL:
            self.assertEqual(manifest['external'][name]['provider_runtime'],
                             self.original['external'][name]['provider_runtime'])
        for name in PROVIDERS:
            row = manifest['external'][name]['platforms'][PLATFORM[1]]
            record = records[name]
            payload = record['payload']
            self.assertNotEqual(row['bundle_cid'], row['cid'])
            self.assertEqual(payload['schema'], 'elastos.capsule.record/v2')
            for key in ('cid', 'bundle_cid', 'size', 'release_path'):
                self.assertEqual(payload[key], row[key])
            self.assertEqual(payload['sha256'], row['checksum'][7:])
            binary = (self.data / 'bin' / name).read_bytes()
            self.assertEqual(payload['sha256'], hashlib.sha256(binary).hexdigest())
            self.assertEqual(payload['size'], len(binary))
            self.assertEqual(payload['capsule_version'], self.original['external'][name].get('version'))
            self.assertEqual(payload['platform'], PLATFORM[1])
            self.assertEqual(payload['signer_did'], release['signer_did'])
            self.assertEqual(record['signer_did'], release['signer_did'])
            self.assertEqual(len(bytes.fromhex(record['signature'])), 64)
        components = self.data / 'components.json'
        self.assertEqual(components.stat().st_mode & 0o777, 0o600)
        self.assertEqual(release['payload']['platforms'][PLATFORM[0]]['components']['sha256'],
                         hashlib.sha256(components.read_bytes()).hexdigest())
        for relative in ('sources.json', 'ElastOS/SystemServices/Publisher/release.json',
                         'ElastOS/SystemServices/Publisher/release-head.json'):
            self.assertEqual((self.data / relative).stat().st_mode & 0o777, 0o600)
        check = subprocess.run(['python3', '-I', str(ROOT / 'scripts/components-release-integrity-check.py'),
                                '--manifest', str(components), '--platform', PLATFORM[1],
                                '--profile', 'custody-host'], capture_output=True, text=True)
        self.assertEqual(check.returncode, 0, check.stdout + check.stderr)
        self.assert_clean()

    @unittest.skipUnless(shutil.which('jq'), 'the image build stamps with jq')
    def test_the_image_names_and_signs_the_kubo_that_ipfs_provider_starts(self):
        # The Dockerfile's own program, on fixture bytes.
        dockerfile = SCRIPT.with_name('Dockerfile').read_text()
        self.assertNotIn('ELASTOS_IPFS_KUBO_PATH', dockerfile)
        program = dockerfile.split("\njq \\\n", 1)[1].split("    '\n", 1)[1].split("\n    ' /src/components.json", 1)[0]
        command = ['jq', '--arg', 'platform', PLATFORM[1]]
        for short, name in (('custody', PROVIDERS[0]), ('ipfs', PROVIDERS[1]), ('chain', PROVIDERS[2]), ('kubo', 'kubo')):
            path = self.data / 'bin' / name
            if name == 'kubo':
                path.write_bytes(b'kubo fixture binary')
                path.chmod(0o700)
            command += ['--arg', 'cs_' + short, 'sha256:' + hashlib.sha256(path.read_bytes()).hexdigest(),
                        '--argjson', 'sz_' + short, str(path.stat().st_size)]
        components = self.data / 'components.json'
        stamped = subprocess.run([*command, program, str(ROOT / 'components.json')], capture_output=True, text=True)
        self.assertEqual(stamped.returncode, 0, stamped.stderr)
        components.write_text(stamped.stdout)
        result = self.sign('--bundle-cid-bin', self.helper(2))
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(components.read_bytes())
        row = manifest['external']['kubo']['platforms'][PLATFORM[1]]
        kubo = (self.data / 'bin/kubo').read_bytes()
        self.assertEqual((row['install_path'], row['checksum'], row['size']),
                         ('bin/kubo', 'sha256:' + hashlib.sha256(kubo).hexdigest(), len(kubo)))
        self.assertNotIn('extract_path', row)
        self.assertEqual(manifest['profiles']['custody-host']['components'], [*PROVIDERS, 'kubo'])
        release = json.loads((self.data / 'ElastOS/SystemServices/Publisher/release.json').read_bytes())
        records = {record['payload']['name']: record['payload'] for record in release['payload']['capsule_records_v2']}
        self.assertEqual(set(records), {*PROVIDERS, 'kubo'})
        self.assertEqual(records['kubo']['sha256'], hashlib.sha256(kubo).hexdigest())
        # A container copies every installed program from the image into its Home.
        entrypoint = SCRIPT.with_name('entrypoint.sh').read_text()
        self.assertEqual(entrypoint.count('for name in elastos ' + ' '.join([*PROVIDERS, 'kubo']) + '; do'), 2)
        self.assert_clean()

    def test_resign_after_removing_provider_drops_stale_row_and_record(self):
        result = self.sign()
        self.assertEqual(result.returncode, 0, result.stderr)
        components = self.data / 'components.json'
        manifest = json.loads(components.read_bytes())
        # Pre-populated metadata must also leave the native-only release.
        manifest['external']['custody-provider']['capsule_metadata'] = {
            'install_path': 'capsules/custody-provider',
            'platforms': {PLATFORM[1]: dict(manifest['external']['chain-provider']['platforms'][PLATFORM[1]])}}
        components.write_text(json.dumps(manifest))
        (self.data / 'bin/chain-provider').unlink()
        result = self.sign()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(components.read_bytes())
        self.assertEqual(manifest['external']['chain-provider']['platforms'], {})
        self.assertEqual(manifest['external']['custody-provider']['capsule_metadata']['platforms'], {})
        for name in CANONICAL:
            self.assertEqual(manifest['external'][name]['provider_runtime'],
                             self.original['external'][name]['provider_runtime'])
        release = json.loads((self.data / 'ElastOS/SystemServices/Publisher/release.json').read_bytes())
        records = release['payload']['capsule_records_v2']
        self.assertEqual({record['payload']['name'] for record in records}, set(PROVIDERS) - {'chain-provider'})
        self.assertEqual(len(records), len(PROVIDERS) - 1)
        for record in records:
            payload = record['payload']
            row = manifest['external'][payload['name']]['platforms'][PLATFORM[1]]
            self.assertNotEqual(row['bundle_cid'], row['cid'])
            self.assertEqual(payload['bundle_cid'], row['bundle_cid'])
        check = subprocess.run([sys.executable, '-I', str(ROOT / 'scripts/components-release-integrity-check.py'),
                                '--manifest', str(components), '--platform', PLATFORM[1],
                                '--profile', 'custody-host'], capture_output=True, text=True)
        self.assertEqual(check.returncode, 0, check.stdout + check.stderr)
        self.assert_clean()

    def test_resign_without_providers_is_refused_without_writes(self):
        result = self.sign('--bundle-cid-bin', self.helper(2))
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in PROVIDERS:
            (self.data / 'bin' / name).unlink()
        before = self.snapshot()
        result = self.sign('--bundle-cid-bin', self.helper(2))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('installed providers require signed capsule records', result.stderr)
        self.assertEqual(self.snapshot(), before)
        self.assert_clean()

    def test_non_regular_provider_is_refused_without_writes(self):
        path = self.data / 'bin/chain-provider'
        path.unlink()
        path.mkdir()
        before = self.snapshot()
        result = self.sign('--bundle-cid-bin', self.helper(2))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.snapshot(), before)
        self.assert_clean()

    def helper(self, status):
        path = self.base / 'helper'
        path.write_text('#!/bin/sh\nexit ' + str(status) + '\n')
        path.chmod(0o700)
        return str(path)

    def test_broken_helper_is_refused_and_cleaned(self):
        result = self.sign('--bundle-cid-bin', self.helper(1))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('bundle CID', result.stderr)
        self.assertFalse((self.data / 'sources.json').exists())
        self.assert_clean()

    def test_walk_budget_fallback_is_explicit(self):
        result = self.sign('--bundle-cid-bin', self.helper(2))
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((self.data / 'components.json').read_bytes())
        for name in PROVIDERS:
            row = manifest['external'][name]['platforms'][PLATFORM[1]]
            self.assertEqual(row['bundle_cid'], row['cid'])
        self.assert_clean()

    def test_release_platforms_select_rows_or_refuse_missing_components(self):
        platforms = json.loads((ROOT / 'scripts/release-platforms.json').read_bytes())
        for component_platform, release_platform in platforms.items():
            with self.subTest(platform=release_platform):
                (self.data / 'components.json').write_text(json.dumps(self.original))
                result = self.sign('--bundle-cid-bin', self.helper(2),
                                   release_platform=release_platform)
                if not all(component_platform in self.original['external'][name]['platforms']
                           for name in PROVIDERS):
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('installed provider lacks a signed release row', result.stderr)
                    self.assert_clean()
                    continue
                self.assertEqual(result.returncode, 0, result.stderr)
                manifest = json.loads((self.data / 'components.json').read_bytes())
                for name in PROVIDERS:
                    self.assertEqual(set(manifest['external'][name]['platforms']),
                                     {component_platform})
                release = json.loads((self.data / 'ElastOS/SystemServices/Publisher/release.json').read_bytes())
                self.assertEqual(len(release['payload']['capsule_records_v2']), 3)
                self.assert_clean()

    def snapshot(self):
        return {str(path.relative_to(self.data)): (path.lstat().st_mode,
                path.read_bytes() if path.is_file() else None)
                for path in (self.data, *self.data.rglob('*'))}

    def test_failed_resign_leaves_data_root_untouched(self):
        real_openssl = harness.resolve_openssl()
        for signed in (False, True):
            if signed:
                result = self.sign('--bundle-cid-bin', self.helper(2))
                self.assertEqual(result.returncode, 0, result.stderr)
            for failure in ('helper', 'unlisted', 'platform', 'missing-openssl', 'signing'):
                with self.subTest(signed=signed, failure=failure):
                    manifest = self.data / 'components.json'
                    original = manifest.read_bytes()
                    extra = self.data / 'bin/unlisted-provider'
                    if failure == 'unlisted':
                        extra.write_bytes(b'unlisted')
                    value = json.loads(original)
                    if failure == 'platform':
                        value['external'][PROVIDERS[0]]['platforms'] = {}
                    # Preserve the input's bytes and mode, even when they differ
                    # from the canonical output of an earlier successful sign.
                    manifest.write_text(json.dumps(value, indent=2))
                    manifest.chmod(0o640)
                    shim = self.base / 'openssl'
                    if failure == 'missing-openssl':
                        shim.write_text('#!/bin/sh\necho "LibreSSL 3.3.6"\n')
                    elif failure == 'signing':
                        shim.write_text('#!/bin/sh\nif [ "$1" = pkeyutl ]; then exit 1; fi\n'
                                        'exec "' + real_openssl + '" "$@"\n')
                    if shim.exists():
                        shim.chmod(0o700)
                    self.env['PATH'] = str(self.base) + os.pathsep + os.environ['PATH']
                    before = self.snapshot()
                    result = self.sign('--bundle-cid-bin', self.helper(1 if failure == 'helper' else 2),
                                       openssl_fallbacks=[] if failure == 'missing-openssl' else None)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    if failure == 'missing-openssl':
                        self.assertIn('OpenSSL >= 3.0', result.stderr)
                        self.assertEqual(len(result.stderr.strip().splitlines()), 1)
                    self.assertEqual(self.snapshot(), before)
                    self.assert_clean()
                    self.assertEqual(list(self.base.glob('custody-harness-publisher-*')), [])
                    if extra.exists():
                        extra.unlink()
                    shim.unlink(missing_ok=True)
                    manifest.write_bytes(original)

    def test_libressl_on_path_uses_openssl3_fallback(self):
        real_openssl = harness.resolve_openssl()
        shim = self.base / 'openssl'
        shim.write_text('#!/bin/sh\necho "LibreSSL 3.3.6"\n')
        shim.chmod(0o700)
        self.env['PATH'] = str(self.base) + os.pathsep + self.env['PATH']
        result = self.sign('--bundle-cid-bin', self.helper(2), openssl_fallbacks=[real_openssl])
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_unknown_platform_is_refused(self):
        result = self.sign(release_platform='unknown-platform')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('unsupported release platform', result.stderr)
        self.assertFalse((self.data / 'sources.json').exists())
        self.assert_clean()

    def test_unlisted_installed_provider_is_refused(self):
        (self.data / 'bin/unlisted-provider').write_bytes(b'installed executable')
        result = self.sign('--bundle-cid-bin', self.helper(2))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('unlisted-provider', result.stderr)
        self.assert_clean()


if __name__ == '__main__':
    unittest.main()
