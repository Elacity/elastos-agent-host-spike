#!/usr/bin/env python3
"""Exercise the custody image's installed release signing path."""
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_name('sign-harness-release.py')
PROVIDERS = ('custody-provider', 'ipfs-provider', 'chain-provider')
CANONICAL = ('custody-provider', 'media-provider', 'protected-content-protect-provider',
             'protected-content-decrypt-provider')
PLATFORM = {('Darwin', 'arm64'): ('aarch64-darwin', 'darwin-arm64'),
            ('Darwin', 'x86_64'): ('x86_64-darwin', 'darwin-amd64'),
            ('Linux', 'x86_64'): ('x86_64-linux', 'linux-amd64'),
            ('Linux', 'aarch64'): ('aarch64-linux', 'linux-arm64')}[(platform.system(), platform.machine())]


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

    def sign(self, *extra, release_platform=PLATFORM[0]):
        return subprocess.run(['python3', '-I', str(SCRIPT), '--data-root', str(self.data),
                               '--platform', release_platform, '--version', '9.8.7', *extra],
                              env=self.env, capture_output=True, text=True)

    def assert_clean(self):
        self.assertEqual(list(self.base.glob('elastos-bundle-cid-*')), [])

    def test_installed_providers_have_signed_bundle_records(self):
        result = self.sign()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((self.data / 'components.json').read_bytes())
        release = json.loads((self.data / 'ElastOS/SystemServices/Publisher/release.json').read_bytes())
        records = {record['payload']['name']: record for record in release['payload']['capsule_records']}
        self.assertEqual(set(records), set(PROVIDERS))
        self.assertEqual(manifest['capsules'], {})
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
                self.assertEqual(len(release['payload']['capsule_records']), 3)
                self.assert_clean()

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
