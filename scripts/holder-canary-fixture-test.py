#!/usr/bin/env python3
"""Local checks for the holder canary's signed fixture and process identity."""

import errno
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("holder_fixture", Path(__file__).with_name("holder-canary-fixture.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)

CANONICAL_SOURCE_DID = "did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe"
CANONICAL_SIGNER_DID = "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z"


def unchanged_metadata(info):
    # Reads and directory traversal can change access time.
    return (info.st_ino, info.st_dev, info.st_mode, info.st_size,
            info.st_mtime_ns, info.st_ctime_ns, info.st_nlink, info.st_uid, info.st_gid)


class HolderFixtureTests(unittest.TestCase):
    def setUp(self):
        # These tests mock Runtime signing. Folder naming is independently
        # exercised with the compiled CLI in release-fixture-records-test.py.
        spec = importlib.util.spec_from_file_location("fixture_records_test", Path(__file__).with_name("release-fixture-records.py"))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        helper = Path(temporary.name) / "helper"
        helper.write_text("#!/bin/sh\nprintf '%s\\n' '" + fixture.raw_cid(bytes(32)) + "'\n")
        helper.chmod(0o700)
        module.bundle_helper = lambda: helper
        # subprocess.run is mocked by each test, so isolate only this unit's
        # folder naming subprocess from its Runtime-signing mock.
        real_installed = module.installed
        real_run = subprocess.run
        def installed(*args):
            with patch.object(module.subprocess, "run", real_run):
                return real_installed(*args)
        module.installed = installed
        context = patch.object(fixture, "fixture_records_module", return_value=module, create=True)
        context.start()
        self.addCleanup(context.stop)

    def test_blank_installed_checksum_names_component(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            (data / "bin").mkdir()
            (data / "bin/site-provider").write_bytes(b"provider")
            (data / "components.json").write_text(json.dumps({"external": {
                "site-provider": {"install_path": "bin/site-provider", "platforms": {
                    "linux-amd64": {"checksum": ""}}}}}))
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                with self.assertRaisesRegex(AssertionError, "site-provider has a blank catalogue checksum"):
                    fixture.prepare_installed_components(data)

    def _source_services(self, data, platform_info, capsules=None, platform="linux-amd64"):
        (data / "capsules/services").mkdir(parents=True)
        (data / "capsules/services/capsule.json").write_text(json.dumps({
            "name": "services", "entrypoint": "browser/index.html"}))
        manifest = {"external": {"services": {
            "install_path": "capsules/services", "platforms": {platform: platform_info}}}}
        if capsules is not None:
            manifest["capsules"] = capsules
        (data / "components.json").write_text(json.dumps(manifest))

    def test_blank_source_capsule_checksum_skips_receipt(self):
        unpublished = {
            "checksum": "", "cid": "", "size": 0, "release_path": "services.tar.gz",
            "extract_path": "services", "install_path": "capsules/services"}
        stamped = {**unpublished, "checksum": None, "cid": None, "strategy": "source-build"}
        omitted = {key: value for key, value in stamped.items() if key not in ("checksum", "cid")}
        cases = (("empty", unpublished, "linux-amd64"), ("null", stamped, "linux-amd64"),
                 ("omitted", omitted, "linux-amd64"), ("wildcard", unpublished, "*"))
        for label, platform_info, platform in cases:
            with self.subTest(checksum=label):
                with tempfile.TemporaryDirectory() as directory:
                    data = Path(directory)
                    (data / "bin").mkdir()
                    self._source_services(data, platform_info, capsules={
                        "services": {"cid": "", "sha256": "", "install_path": "capsules/services"}},
                        platform=platform)
                    provider = data / "bin/localhost-provider"
                    provider.write_bytes(b"provider")
                    provider_checksum = "sha256:" + fixture.sha(provider)
                    manifest = json.loads((data / "components.json").read_text())
                    manifest["external"]["localhost-provider"] = {
                        "install_path": "bin/localhost-provider",
                        "platforms": {"linux-amd64": {"checksum": provider_checksum}}}
                    (data / "components.json").write_text(json.dumps(manifest))
                    catalogue = (data / "components.json").read_bytes()
                    with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                        fixture.prepare_installed_components(data)
                    self.assertEqual((data / "components.json").read_bytes(), catalogue)
                    self.assertFalse((data / "capsules/services/.elastos-artifact-sha256").exists())
                    self.assertTrue(fixture.blank_catalogue_checksum(
                        json.loads(catalogue)["external"]["services"]["platforms"][platform].get("checksum")))
                    provider.write_bytes(b"changed")
                    with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                        with self.assertRaisesRegex(AssertionError, "installed bytes differ"):
                            fixture.prepare_installed_components(data)
                    self.assertFalse((data / "capsules/services/.elastos-artifact-sha256").exists())

    def test_source_documents_archive_binds_signed_component_and_receipts(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            folder = data / "capsules/documents"
            folder.mkdir(parents=True)
            capsule = folder / "capsule.json"
            capsule.write_text(json.dumps({"name": "documents"}))
            (folder / "documents.component.wasm").write_bytes(b"component bytes")
            catalogue = data / "components.json"
            platform_key = fixture.component_platform()
            catalogue.write_text(json.dumps({"external": {"documents": {
                "install_path": "capsules/documents",
                "platforms": {platform_key: {"strategy": "source-build"}},
            }}}))
            key = data / ".fixture-key"

            def run(command, selected, option, key_path):
                self.assertEqual((command, selected, option, key_path),
                                 ("sign", folder, "--key", key))
                capsule.write_text(json.dumps({"name": "documents", "signature": "fixture"}))

            self.assertEqual(fixture.pack_source_documents(data, run, key), folder)
            fixture.prepare_installed_components(data)
            manifest = json.loads(catalogue.read_text())
            entry = manifest["capsules"]["documents"]
            info = manifest["external"]["documents"]["platforms"][platform_key]
            archive = data / "capsules/.archives" / entry["sha256"]
            self.assertEqual(fixture.descriptor(archive),
                             {field: entry[field] for field in ("cid", "sha256", "size")})
            self.assertEqual(info["checksum"], "sha256:" + entry["sha256"])
            self.assertEqual((folder / ".elastos-cid").read_text().strip(), entry["cid"])
            self.assertEqual((folder / ".elastos-artifact-sha256").read_text().strip(), entry["sha256"])
            with tarfile.open(archive) as package:
                self.assertEqual(package.extractfile("documents/capsule.json").read(),
                                 capsule.read_bytes())
                self.assertNotIn("documents/.elastos-cid", package.getnames())

    def test_malformed_catalogue_checksum_still_fails(self):
        digests = (
            "sha256:abcd",
            "sha256:" + "A" * 64,
            "sha256:" + "a" * 64 + "\n",
            12,
            True,
            ["sha256:" + "ab" * 32],
        )
        for checksum in digests:
            with self.subTest(checksum=checksum):
                with tempfile.TemporaryDirectory() as directory:
                    data = Path(directory)
                    self._source_services(data, {
                        "checksum": checksum, "strategy": "source-build",
                        "extract_path": "services", "install_path": "capsules/services"})
                    with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                        with self.assertRaisesRegex(
                            AssertionError, "services requires a signed SHA-256 digest"
                        ):
                            fixture.prepare_installed_components(data)
                    self.assertFalse((data / "capsules/services/.elastos-artifact-sha256").exists())

    def test_read_only_engine_bundle_skips_artifact_receipt_and_keeps_mode(self):
        archive = "sha256:" + hashlib.sha256(b"engine-archive").hexdigest()
        other = "sha256:" + hashlib.sha256(b"capsule-archive").hexdigest()

        def identity(path):
            metadata = path.lstat()
            return (metadata.st_mode, metadata.st_mtime_ns, metadata.st_ctime_ns)

        def build(data, checksum=archive, version="b10516", binary_path="llama-server",
                  archive_sha256=None, artifact=None, capsule=None, strategy="source-build"):
            bundle = data / "libexec/llama.cpp/b10516/linux-amd64"
            bundle.mkdir(parents=True)
            (bundle / "llama-server").write_bytes(b"engine")
            body = {
                "schema": "elastos.local-model-engine/v2",
                "version": version,
                "platform": "linux-amd64",
                "archive_sha256": archive if archive_sha256 is None else archive_sha256,
                "entries": [],
            }
            receipt_path = bundle / ".elastos-engine.json"
            receipt_path.write_text(json.dumps(body, sort_keys=True) + "\n")
            if artifact is not None:
                (bundle / ".elastos-artifact-sha256").write_text(artifact)
            platform_info = {
                "checksum": checksum, "extract_path": "llama-b10516",
                "install_path": "libexec/llama.cpp/b10516/linux-amd64",
                "strategy": strategy}
            if binary_path is not None:
                platform_info["binary_path"] = binary_path
            manifest = {"external": {"llama-server": {
                "version": version, "platforms": {"linux-amd64": platform_info}}}}
            capsule_dir = data / "capsules/llama-server"
            if capsule is not None:
                capsule_dir.mkdir(parents=True)
                if capsule["text"] is not None:
                    (capsule_dir / ".elastos-artifact-sha256").write_text(capsule["text"])
                manifest["external"]["llama-server"]["capsule_metadata"] = {
                    "install_path": "capsules/llama-server",
                    "platforms": {"linux-amd64": {
                        "checksum": capsule["checksum"],
                        "extract_path": "llama-b10516",
                        "install_path": "capsules/llama-server"}}}
            (data / "components.json").write_text(json.dumps(manifest))
            for path in (bundle / "llama-server", receipt_path):
                path.chmod(0o500 if path.name == "llama-server" else 0o400)
            if artifact is not None:
                (bundle / ".elastos-artifact-sha256").chmod(0o400)
            bundle.chmod(0o500)
            if capsule is not None:
                marker = capsule_dir / ".elastos-artifact-sha256"
                if marker.exists():
                    marker.chmod(0o400)
                capsule_dir.chmod(0o500)
            return bundle, receipt_path, capsule_dir

        def unlock(root):
            for path in sorted(root.rglob("*"), reverse=True):
                path.chmod(0o700)
            root.chmod(0o700)

        def prepare(data):
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.prepare_installed_components(data)

        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            try:
                bundle, receipt_path, capsule_dir = build(
                    data, capsule={"checksum": other, "text": other[7:] + "\n"})
                before = identity(bundle), identity(receipt_path), identity(capsule_dir)
                catalogue = (data / "components.json").read_bytes()
                receipt_bytes = receipt_path.read_bytes()
                capsule_bytes = (capsule_dir / ".elastos-artifact-sha256").read_bytes()
                prepare(data)
                self.assertFalse((bundle / ".elastos-artifact-sha256").exists())
                self.assertEqual((identity(bundle), identity(receipt_path), identity(capsule_dir)), before)
                self.assertEqual(stat.S_IMODE(bundle.stat().st_mode), 0o500)
                self.assertEqual(stat.S_IMODE(capsule_dir.stat().st_mode), 0o500)
                self.assertEqual((data / "components.json").read_bytes(), catalogue)
                self.assertEqual(receipt_path.read_bytes(), receipt_bytes)
                self.assertEqual((capsule_dir / ".elastos-artifact-sha256").read_bytes(), capsule_bytes)
            finally:
                unlock(data)

        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            try:
                bundle, _, _ = build(data, artifact="sha256:" + archive[7:] + "\n")
                before = identity(bundle), identity(bundle / ".elastos-artifact-sha256")
                prepare(data)
                self.assertEqual((bundle / ".elastos-artifact-sha256").read_text(),
                                 "sha256:" + archive[7:] + "\n")
                self.assertEqual((identity(bundle), identity(bundle / ".elastos-artifact-sha256")), before)
            finally:
                unlock(data)

        failures = (
            ("engine digest", {"archive_sha256": "sha256:" + other[7:]}, "differs from catalogue"),
            ("bare engine digest", {"archive_sha256": archive[7:]}, "differs from catalogue"),
            ("missing engine receipt", {"archive_sha256": False}, "invalid fixture receipt"),
            ("artifact digest", {"artifact": "0" * 64 + "\n"}, "differs from catalogue"),
            ("blank checksum", {"checksum": ""}, "blank catalogue checksum"),
            ("malformed checksum", {"checksum": "sha256:abcd"}, "signed SHA-256 digest"),
            ("capsule digest", {"capsule": {"checksum": other, "text": archive[7:] + "\n"}},
             "differs from catalogue"),
            ("missing capsule receipt", {"capsule": {"checksum": other, "text": None}},
             "invalid fixture receipt"),
            ("malformed capsule checksum",
             {"capsule": {"checksum": "sha256:abcd", "text": other[7:] + "\n"}},
             "signed SHA-256 digest"),
        )
        for label, overrides, message in failures:
            with self.subTest(case=label):
                with tempfile.TemporaryDirectory() as directory:
                    data = Path(directory)
                    try:
                        kwargs = {}
                        drop_receipt = overrides.get("archive_sha256") is False
                        if "archive_sha256" in overrides and not drop_receipt:
                            kwargs["archive_sha256"] = overrides["archive_sha256"]
                        for key in ("artifact", "checksum", "capsule"):
                            if key in overrides:
                                kwargs[key] = overrides[key]
                        bundle, _, capsule_dir = build(data, **kwargs)
                        if drop_receipt:
                            bundle.chmod(0o700)
                            (bundle / ".elastos-engine.json").chmod(0o600)
                            (bundle / ".elastos-engine.json").unlink()
                            bundle.chmod(0o500)
                        watched = [bundle]
                        artifact_path = bundle / ".elastos-artifact-sha256"
                        if artifact_path.exists():
                            watched.append(artifact_path)
                        if capsule_dir.is_dir():
                            watched.append(capsule_dir)
                        before = [identity(path) for path in watched]
                        planted = artifact_path.read_text() if artifact_path.exists() else None
                        with self.assertRaisesRegex(AssertionError, message):
                            prepare(data)
                        self.assertEqual([identity(path) for path in watched], before)
                        if planted is None:
                            self.assertFalse(artifact_path.exists())
                        else:
                            self.assertEqual(artifact_path.read_text(), planted)
                    finally:
                        unlock(data)

        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            try:
                bundle, _, _ = build(data, binary_path=None)
                bundle.chmod(0o700)
                prepare(data)
                self.assertEqual((bundle / ".elastos-artifact-sha256").read_text(), archive[7:] + "\n")
            finally:
                unlock(data)

    def test_registry_checksum_still_requires_a_catalogue_digest(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            self._source_services(data, {
                "checksum": "", "cid": "", "extract_path": "services",
                "install_path": "capsules/services", "strategy": "source-build"}, capsules={
                    "services": {"cid": "", "sha256": "a" * 64}})
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                with self.assertRaisesRegex(AssertionError, "services has a blank catalogue checksum"):
                    fixture.prepare_installed_components(data)

    def _receipt_fixture(self, home):
        data = home / "data"
        data.mkdir()
        self._source_services(data, {"checksum": "", "install_path": "capsules/services"},
                              capsules={"services": {"cid": "", "sha256": ""}})
        (data / "capsules/services/.elastos-cid").write_text("source marker\n")
        (data / "receipts").mkdir()
        (data / "receipts/source-home-installation.json").write_text(json.dumps({
            "components_sha256": "sha256:" + fixture.sha(data / "components.json")}))
        runtime = home / "elastos"
        runtime.write_bytes(b"runtime")
        return data, runtime

    def _sign_reply(self, argv, **kwargs):
        if argv[1] == "--version":
            return subprocess.CompletedProcess(argv, 0, stdout="elastos 2.0.1\n")
        return subprocess.CompletedProcess(argv, 0, stdout=json.dumps({
            "signature": "fixture-signature", "signer_did": CANONICAL_SIGNER_DID}).encode())

    def _seed_kubo_home(self, home):
        # Run the real installer with local upstream inputs and an isolated
        # recipe inventory. Neither packaging nor upgrade verification downloads.
        scripts = home / "repo/scripts"
        scripts.mkdir(parents=True)
        for name in ("seed-kubo-cache.sh", "release-upstream-input.py"):
            shutil.copyfile(Path(__file__).with_name(name), scripts / name)
        archive = home / "upstream.tar.gz"
        with tarfile.open(archive, "w:gz") as bundle:
            entry = tarfile.TarInfo("kubo/ipfs")
            binary = b"inert Kubo executable\n"
            entry.size, entry.mode = len(binary), 0o755
            bundle.addfile(entry, io.BytesIO(binary))
        licence = home / "LICENSE"
        licence.write_bytes(b"inert fixture licence\n")

        def source(path):
            return {"path": str(path), "checksum": "sha256:" + fixture.sha(path),
                    "max_bytes": path.stat().st_size}

        recipe = {
            "schema": "elastos.release-upstream-input/v1", "component": "kubo",
            "platform": "linux-amd64", "version": "1.0.0", "source": source(archive),
            "format": "tar.gz", "root": "kubo", "entrypoint": "ipfs",
            "extract_path": "kubo/ipfs", "install_path": "bin/kubo",
            "max_unpacked_bytes": 4096,
            "license": {"spdx_id": "MIT", "files": [{"name": "LICENSE", "source": source(licence)}]}}
        (scripts / "release-upstream-recipes.json").write_text(json.dumps({"recipes": [recipe]}))
        data, cache = home / "data", home / "cache"

        def seed(*args):
            return subprocess.run(["bash", str(scripts / "seed-kubo-cache.sh"),
                                   str(cache), str(data), "linux-amd64", *args],
                                  capture_output=True, text=True, timeout=30)

        result = seed()
        self.assertEqual(result.returncode, 0, result.stderr)
        built = json.loads((data / "receipts/kubo-build.json").read_bytes())
        # Match setup-source-home's final stamp: direct host checksum plus
        # the archive descriptor for the separately installed capsule metadata.
        (data / "components.json").write_text(json.dumps({"external": {"kubo": {
            "platforms": {"linux-amd64": {
                "checksum": "sha256:" + fixture.sha(data / "bin/kubo"),
                "size": (data / "bin/kubo").stat().st_size,
                "install_path": "bin/kubo", "extract_path": "kubo/ipfs"}},
            "capsule_metadata": {"install_path": "capsules/kubo",
                                 "platforms": {"linux-amd64": built["capsule_metadata"]}}}}}))
        (data / "receipts/source-home-installation.json").write_text(json.dumps({
            "components_sha256": "sha256:" + fixture.sha(data / "components.json")}))
        runtime = home / "elastos"
        runtime.write_bytes(b"inert runtime")
        with tarfile.open(cache / "capsules" / built["release_path"]) as bundle:
            self.assertFalse(any(Path(item.name).name == ".elastos-executable-sha256"
                                 for item in bundle.getmembers()))
        return data, runtime, seed

    def test_kubo_installer_receipts_allow_receipt_bound_signing_without_writes(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            data, runtime, _ = self._seed_kubo_home(home)
            capsule = data / "capsules/kubo"

            def snapshot():
                return {p.relative_to(data): (p.read_bytes(), unchanged_metadata(p.stat()))
                        for p in [data / "components.json", capsule, *capsule.rglob("*")]
                        if p.is_file()}

            before = snapshot()
            capsule_stat = unchanged_metadata(capsule.stat())
            with patch.object(fixture.subprocess, "run", side_effect=self._sign_reply), \
                 patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.sign_install(home, data, runtime, lambda path: {})
            self.assertEqual(snapshot(), before)
            self.assertEqual(unchanged_metadata(capsule.stat()), capsule_stat)
            marker = capsule / ".elastos-executable-sha256"
            expected = (fixture.sha(data / "bin/kubo") + "\n").encode()
            self.assertEqual(marker.read_bytes(), expected)
            self.assertEqual(len(expected), 65)
            self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o600)
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_kubo_upgrade_repairs_missing_receipt_and_refuses_unsafe_receipts(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            data, _, seed = self._seed_kubo_home(home)
            marker = data / "capsules/kubo/.elastos-executable-sha256"
            expected = (fixture.sha(data / "bin/kubo") + "\n").encode()
            marker.unlink(missing_ok=True)
            result = seed("--verify-installed")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(marker.read_bytes(), expected)
            self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o600)
            for case in ("tampered", "symlink", "hardlink", "oversized"):
                with self.subTest(case=case):
                    marker.unlink()
                    target = home / case
                    target.write_bytes(expected)
                    if case == "symlink":
                        marker.symlink_to(target)
                    elif case == "hardlink":
                        os.link(target, marker)
                    else:
                        marker.write_bytes(b"0" * 64 + b"\n" if case == "tampered" else b"x" * 129)
                    before = marker.read_bytes(), unchanged_metadata(marker.lstat())
                    result = seed("--verify-installed")
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    message = {"tampered": "Installed Kubo executable receipt differs from its recipe",
                               "symlink": "symlink in build input path",
                               "hardlink": "single-link regular file",
                               "oversized": "executable receipt exceeds its size bound"}[case]
                    self.assertIn(message, result.stderr)
                    self.assertEqual((marker.read_bytes(), unchanged_metadata(marker.lstat())), before)
                    self.assertEqual(target.read_bytes(), expected)
            self.assertFalse(list(marker.parent.glob(".elastos-executable-sha256-*")))

    def test_receipt_bound_kubo_fixture_refuses_missing_or_differing_receipt(self):
        for case, message in (("missing", "receipt forbids changing capsule receipts"),
                              ("differing", "fixture receipt differs from catalogue")):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                home = Path(directory).resolve()
                data, runtime, _ = self._seed_kubo_home(home)
                marker = data / "capsules/kubo/.elastos-executable-sha256"
                marker.unlink(missing_ok=True)
                if case == "differing":
                    marker.write_bytes(b"0" * 64 + b"\n")
                before = marker.read_bytes() if marker.exists() else None
                with patch.object(fixture.subprocess, "run") as run, \
                     patch.object(fixture, "component_platform", return_value="linux-amd64"):
                    with self.assertRaisesRegex(AssertionError, message):
                        fixture.sign_install(home, data, runtime, lambda path: {})
                run.assert_not_called()
                self.assertEqual(marker.read_bytes() if marker.exists() else None, before)
                self.assertFalse((data / ".ci-publisher.key").exists())

    def test_receipt_bound_signing_preserves_source_home(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data, runtime = self._receipt_fixture(home)
            before = {p.relative_to(data): p.read_bytes() for p in data.rglob("*") if p.is_file()}
            with patch.object(fixture.subprocess, "run", side_effect=self._sign_reply), \
                 patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.sign_install(home, data, runtime, lambda path: {})
            for path, contents in before.items():
                self.assertEqual((data / path).read_bytes(), contents, str(path))
            self.assertFalse((data / "capsules/.archives").exists())
            self.assertEqual(sorted(p.name for p in (data / "capsules/services").iterdir()),
                             [".elastos-cid", "capsule.json"])
            release = json.loads((data / "ElastOS/SystemServices/Publisher/release.json").read_text())
            self.assertEqual(release["payload"]["capsule_records"], [])
            self.assertEqual(release["payload"]["capsule_records_v2"], [])
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_receipt_bound_signing_rejects_invalid_receipt(self):
        for case in ("drift", "symlink", "broken_symlink", "malformed", "shape", "digest", "directory", "unreadable"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                home = Path(directory)
                data, runtime = self._receipt_fixture(home)
                receipt = data / "receipts/source-home-installation.json"
                if case == "drift":
                    (data / "components.json").write_text('{"external": {}}')
                elif case in ("symlink", "broken_symlink"):
                    target = data / "receipt-target"
                    if case == "symlink":
                        target.write_bytes(receipt.read_bytes())
                    receipt.unlink()
                    receipt.symlink_to(target)
                elif case == "directory":
                    receipt.unlink()
                    receipt.mkdir()
                elif case in ("malformed", "shape", "digest"):
                    receipt.write_text({"malformed": "{", "shape": "[]",
                                        "digest": '{"components_sha256": "sha256:bad"}'}[case])
                original_read = Path.read_text
                def read(path, *args, **kwargs):
                    if case == "unreadable" and path == receipt:
                        raise PermissionError("receipt unreadable")
                    return original_read(path, *args, **kwargs)
                before = (data / "components.json").read_bytes()
                with patch.object(Path, "read_text", read), \
                     patch.object(fixture.subprocess, "run", side_effect=self._sign_reply):
                    with self.assertRaisesRegex(AssertionError, "source-home installation receipt"):
                        fixture.sign_install(home, data, runtime, lambda path: {})
                self.assertEqual((data / "components.json").read_bytes(), before)
                self.assertFalse((data / ".ci-publisher.key").exists())
                self.assertFalse((data / "ElastOS/SystemServices/Publisher").exists())

    def test_receipt_bound_signing_rejects_manifest_rewrite(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data, runtime = self._receipt_fixture(home)
            binary = data / "helper"
            binary.write_bytes(b"helper")
            (data / "components.json").write_text(json.dumps({"external": {"helper": {
                "install_path": "helper", "platforms": {"linux-amd64": {
                    "checksum": "sha256:" + "a" * 64, "extract_path": "helper"}}}}}))
            (data / "receipts/source-home-installation.json").write_text(json.dumps({
                "components_sha256": "sha256:" + fixture.sha(data / "components.json")}))
            before = (data / "components.json").read_bytes()
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                with self.assertRaisesRegex(AssertionError, "receipt forbids changing components.json"):
                    fixture.sign_install(home, data, runtime, lambda path: {})
            self.assertEqual((data / "components.json").read_bytes(), before)
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_receipt_bound_preparation_preserves_capsule_markers(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data, runtime = self._receipt_fixture(home)
            manifest = json.loads((data / "components.json").read_text())
            manifest["external"]["services"]["platforms"]["linux-amd64"].update(
                checksum="sha256:" + "a" * 64, extract_path="services")
            (data / "components.json").write_text(json.dumps(manifest))
            (data / "receipts/source-home-installation.json").write_text(json.dumps({
                "components_sha256": "sha256:" + fixture.sha(data / "components.json")}))
            marker = data / "capsules/services/.elastos-artifact-sha256"
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                with self.assertRaisesRegex(AssertionError, "receipt forbids changing capsule receipts"):
                    fixture.sign_install(home, data, runtime, lambda path: {})
            self.assertFalse(marker.exists())
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_receipt_is_rechecked_before_publication(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data, runtime = self._receipt_fixture(home)
            def changed_during_preparation(*args, **kwargs):
                (data / "components.json").write_text('{"external": {}}')
            with patch.object(fixture, "prepare_installed_components", side_effect=changed_during_preparation), \
                 patch.object(fixture.subprocess, "run", side_effect=self._sign_reply):
                with self.assertRaisesRegex(AssertionError, "differs from source-home installation receipt"):
                    fixture.sign_install(home, data, runtime, lambda path: {})
            self.assertFalse((data / "ElastOS/SystemServices/Publisher").exists())
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_disposable_receipt_copy_explicitly_freezes_capsules(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data, runtime = self._receipt_fixture(home)
            before = (data / "components.json").read_bytes()
            with patch.object(fixture.subprocess, "run", side_effect=self._sign_reply), \
                 patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.sign_install(home, data, runtime, lambda path: {}, freeze_installed=True)
            self.assertNotEqual((data / "components.json").read_bytes(), before)
            self.assertTrue((data / "capsules/.archives").is_dir())
            release = json.loads((data / "ElastOS/SystemServices/Publisher/release.json").read_text())
            self.assertEqual(len(release["payload"]["capsule_records"]), 1)
            self.assertEqual(len(release["payload"]["capsule_records_v2"]), 1)
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_journey_launch_copy_explicitly_freezes_capsules(self):
        import runpy
        journey = runpy.run_path(str(Path(__file__).with_name("ci-installed-journeys.py")))
        with patch.object(subprocess, "run") as run:
            journey["sign_fixture_install"](Path("/fixture"), Path("/fixture/data"))
        self.assertIn("--freeze-installed", run.call_args.args[0])
        self.assertNotIn("--bundle-cid-bin", run.call_args.args[0])
        with patch.object(subprocess, "run") as run:
            journey["sign_fixture_install"](Path("/fixture"), Path("/fixture/data"),
                                             bundle_cid_bin=Path("/private/bundle-cid"))
        self.assertEqual(run.call_args.args[0][-2:], ["--bundle-cid-bin", "/private/bundle-cid"])

    def test_sign_install_uses_explicit_verified_helper(self):
        module = fixture.fixture_records_module()
        helper = Path("/fixture/staged/bundle-cid")
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            data.mkdir()
            (data / "components.json").write_text('{"external": {}}')
            (home / "runtime").write_bytes(b"runtime")
            with patch.object(fixture.subprocess, "run", side_effect=self._sign_reply), \
                 patch.object(module, "verify_staged_bundle_helper", return_value=helper) as verify, \
                 patch.object(module, "bundle_helper", side_effect=AssertionError("already staged")), \
                 patch.object(module, "installed", return_value={"external": {}}) as installed:
                fixture.sign_install(home, data, home / "runtime", lambda _: {}, bundle_cid_bin=helper)
            verify.assert_called_once_with(helper)
            self.assertEqual(installed.call_args.args[2], helper)
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_sign_install_binds_installed_files_and_removes_key(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / ".local/share/elastos"
            data.mkdir(parents=True)
            runtime = home / "elastos"
            runtime.write_bytes(b"fixture runtime")
            (data / "components.json").write_text('{"external": {}}')
            domains = []

            def run(argv, **kwargs):
                self.assertEqual(Path(argv[0]), runtime)
                self.assertEqual(kwargs["cwd"], home)
                self.assertEqual(kwargs["env"], {"HOME": str(home)})
                if argv[1] == "--version":
                    return subprocess.CompletedProcess(argv, 0, stdout="elastos 2.0.1\n")
                self.assertEqual(argv[1:4], ["sign-payload", "--domain", argv[3]])
                self.assertEqual(argv[4], "--key")
                self.assertEqual(Path(argv[5]).stat().st_mode & 0o777, 0o600)
                self.assertEqual(json.dumps(json.loads(kwargs["input"]), sort_keys=True,
                                            separators=(",", ":")).encode(), kwargs["input"])
                domains.append(argv[3])
                return subprocess.CompletedProcess(argv, 0, stdout=json.dumps({
                    "signature": "fixture-signature", "signer_did": CANONICAL_SIGNER_DID}).encode())

            with patch.object(fixture.subprocess, "run", side_effect=run), \
                 patch.object(fixture, "release_platform", return_value="x86_64-linux"):
                fixture.sign_install(home, data, runtime, lambda path: {"HOME": str(path)})
            self.assertEqual(domains, ["elastos.release.v1", "elastos.release.head.v1"])
            self.assertEqual(json.loads((data / "ElastOS/SystemServices/Publisher/release.json").read_bytes())["payload"]["capsule_records"], [])
            self.assertFalse((data / ".ci-publisher.key").exists())
            publisher = data / "ElastOS/SystemServices/Publisher"
            for path in (publisher.parent.parent, publisher.parent, publisher):
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o700, path.name)
            for path in (publisher / "release.json", publisher / "release-head.json"):
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600, path.name)
            release_bytes = (publisher / "release.json").read_bytes()
            head_bytes = (publisher / "release-head.json").read_bytes()
            release = json.loads(release_bytes)
            head = json.loads(head_bytes)
            source = json.loads((data / "sources.json").read_bytes())["sources"][0]
            self.assertEqual(release["payload"]["platforms"]["x86_64-linux"]["binary"], fixture.descriptor(runtime))
            self.assertEqual(release["payload"]["platforms"]["x86_64-linux"]["components"],
                             fixture.descriptor(data / "components.json"))
            self.assertEqual(head["payload"]["release_sha256"], hashlib.sha256(release_bytes).hexdigest())
            self.assertEqual(head["payload"]["latest_release_cid"], fixture.raw_cid(hashlib.sha256(release_bytes).digest()))
            self.assertEqual(source["head_cid"], fixture.raw_cid(hashlib.sha256(head_bytes).digest()))
            self.assertEqual(source["publisher_dids"], [head["signer_did"]])
            self.assertEqual(source["install_path"], str(runtime))

    def test_release_platform_matches_runtime_names(self):
        for system, machine, expected in (("Linux", "x86_64", "x86_64-linux"),
                                          ("Linux", "aarch64", "aarch64-linux"),
                                          ("Darwin", "arm64", "aarch64-darwin")):
            with self.subTest(system=system, machine=machine), \
                 patch.object(fixture.platform, "system", return_value=system), \
                 patch.object(fixture.platform, "machine", return_value=machine):
                self.assertEqual(fixture.release_platform(), expected)

    def test_sign_install_updates_private_pair_and_keeps_carrier_source(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            installation = data / "installation"
            installation.mkdir(parents=True)
            for name in ("release.json", "release-head.json"):
                (installation / name).write_bytes(b"old release")
                (installation / name).chmod(0o600)
            (data / "components.json").write_text('{"external": {}}')
            original = {"schema": "elastos.trusted-sources/v1", "default_source": "source",
                "sources": [{"name": "source", "publisher_dids": [
                                 CANONICAL_SOURCE_DID, "did:key:local-carrier-test"],
                             "channel": "stable", "connect_ticket": "fixture-ticket",
                             "install_path": "", "installed_version": "", "head_cid": ""}]}
            (data / "sources.json").write_text(json.dumps(original))
            runtime = home / "elastos"
            runtime.write_bytes(b"runtime")

            def run(argv, **kwargs):
                if argv[1] == "--version":
                    return subprocess.CompletedProcess(argv, 0, stdout="elastos 2.0.1\n")
                return subprocess.CompletedProcess(argv, 0, stdout=json.dumps({
                    "signature": "fixture-signature", "signer_did": CANONICAL_SIGNER_DID}).encode())

            with patch.object(fixture.subprocess, "run", side_effect=run), \
                 patch.object(fixture, "release_platform", return_value="x86_64-linux"):
                fixture.sign_install(home, data, runtime, lambda path: {"HOME": str(path)},
                                     preserve_source=True)

            publisher = data / "ElastOS/SystemServices/Publisher"
            for name in ("release.json", "release-head.json"):
                self.assertEqual((installation / name).read_bytes(), (publisher / name).read_bytes())
                self.assertEqual((installation / name).stat().st_mode & 0o777, 0o600)
            source = json.loads((data / "sources.json").read_text())["sources"][0]
            self.assertEqual(source["publisher_dids"], [CANONICAL_SOURCE_DID, CANONICAL_SIGNER_DID])
            self.assertNotIn("did:key:local-carrier-test", source["publisher_dids"])
            self.assertEqual(source["connect_ticket"], "fixture-ticket")
            self.assertEqual(json.loads((installation / "release.json").read_bytes())["payload"]["channel"],
                             source["channel"])
            self.assertEqual(source["install_path"], str(runtime))
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_sign_install_rejects_a_noncanonical_signer(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            data.mkdir()
            (data / "components.json").write_text('{"external": {}}')
            runtime = home / "elastos"
            runtime.write_bytes(b"runtime")

            def run(argv, **kwargs):
                if argv[1] == "--version":
                    return subprocess.CompletedProcess(argv, 0, stdout="elastos 2.0.1\n")
                return subprocess.CompletedProcess(argv, 0, stdout=json.dumps({
                    "signature": "fixture-signature", "signer_did": "did:key:local-carrier-test"}).encode())

            with patch.object(fixture.subprocess, "run", side_effect=run), \
                 patch.object(fixture, "release_platform", return_value="x86_64-linux"), \
                 self.assertRaisesRegex(AssertionError, "canonical Ed25519"):
                fixture.sign_install(home, data, runtime, lambda path: {"HOME": str(path)})
            self.assertFalse((data / "sources.json").exists())

    def test_restrict_components_keeps_only_installed_native_providers(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = root / "data"
            (data / "bin").mkdir(parents=True)
            (data / "bin/localhost-provider").write_bytes(b"provider")
            (data / "bin/kubo").write_bytes(b"kubo")
            published = root / "published.json"
            original = {"schema": "elastos.components/v1", "external": {
                "localhost-provider": {"install_path": "bin/localhost-provider",
                    "provider_runtime": {"execution": "native-provider"},
                    "platforms": {fixture.component_platform(): {"checksum": "sha256:" + hashlib.sha256(b"provider").hexdigest()}}},
                "kubo": {"platforms": {fixture.component_platform(): {"install_path": "bin/kubo", "extract_path": "kubo/ipfs",
                                                            "checksum": "sha256:" + hashlib.sha256(b"kubo").hexdigest()}},
                         "capsule_metadata": {"platforms": {}}},
                "other": {"install_path": "bin/other", "platforms": {}}},
                "capsules": {"home": {}}, "profiles": {"home": {"components": ["other"]}}}
            published.write_text(json.dumps(original))
            fixture.restrict_components(data, published, ["localhost-provider", "kubo"])
            launch = json.loads((data / "components.json").read_text())
            self.assertEqual(set(launch["external"]), {"localhost-provider", "kubo"})
            self.assertEqual(launch["profiles"], {})
            self.assertEqual(launch["capsules"], {})
            self.assertEqual(json.loads(published.read_text()), original)
            (data / "bin/localhost-provider").write_bytes(b"changed")
            with self.assertRaises(AssertionError):
                fixture.restrict_components(data, published, ["localhost-provider"])

    def test_sign_install_completes_home_cli_receipts_and_checks_provider(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            (data / "capsules/home-cli/bin").mkdir(parents=True)
            (data / "bin").mkdir()
            renderer = data / "capsules/home-cli/bin/home-cli"
            renderer.write_bytes(b"renderer")
            provider = data / "bin/localhost-provider"
            provider.write_bytes(b"provider")
            archive = "sha256:" + hashlib.sha256(b"home-cli archive").hexdigest()
            manifest = {"external": {
                "home-cli": {"install_path": "capsules/home-cli", "platforms": {
                    "linux-amd64": {"checksum": archive, "extract_path": "home-cli"}}},
                "localhost-provider": {"install_path": "bin/localhost-provider", "platforms": {
                    "linux-amd64": {"checksum": "sha256:" + fixture.sha(provider)}}}}}
            (data / "components.json").write_text(json.dumps(manifest))
            runtime = home / "elastos"
            runtime.write_bytes(b"runtime")

            def run(argv, **kwargs):
                if argv[1] == "--version":
                    return subprocess.CompletedProcess(argv, 0, stdout="elastos 2.0.1\n")
                return subprocess.CompletedProcess(argv, 0, stdout=json.dumps({
                    "signature": "fixture-signature", "signer_did": CANONICAL_SIGNER_DID}).encode())

            with patch.object(fixture.subprocess, "run", side_effect=run), \
                 patch.object(fixture, "release_platform", return_value="x86_64-linux"), \
                 patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.sign_install(home, data, runtime, lambda path: {"HOME": str(path)})
            actual = json.loads((data / "components.json").read_text())
            info = actual["external"]["home-cli"]["platforms"]["linux-amd64"]
            self.assertEqual(info["executable_checksum"], "sha256:" + fixture.sha(renderer))
            self.assertEqual((data / "capsules/home-cli/.elastos-artifact-sha256").read_text(),
                             info["checksum"][7:] + "\n")
            self.assertEqual((data / "capsules/home-cli/.elastos-executable-sha256").read_text(),
                             fixture.sha(renderer) + "\n")
            release = json.loads((data / "ElastOS/SystemServices/Publisher/release.json").read_text())
            self.assertEqual(release["payload"]["platforms"]["x86_64-linux"]["components"],
                             fixture.descriptor(data / "components.json"))
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                provider.write_bytes(b"changed")
                with self.assertRaisesRegex(AssertionError, "installed bytes differ"):
                    fixture.prepare_installed_components(data)
                provider.write_bytes(b"provider")
                renderer.write_bytes(b"changed")
                with self.assertRaisesRegex(AssertionError, "differs from catalogue digest"):
                    fixture.prepare_installed_components(data)

    def test_signed_engine_metadata_keeps_the_libexec_archive_and_sealed_modes(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            engine = data / "libexec/llama"
            metadata = data / "capsules/llama-server"
            engine.mkdir(parents=True)
            metadata.mkdir(parents=True)
            checksum = "sha256:" + hashlib.sha256(b"upstream archive").hexdigest()
            receipt = {"schema": "elastos.local-model-engine/v2", "version": "upstream",
                       "platform": "linux-amd64", "archive_sha256": checksum, "entries": []}
            (engine / "llama-server").write_bytes(b"engine")
            (engine / ".elastos-engine.json").write_text(json.dumps(receipt))
            (metadata / "capsule.json").write_text('{"name":"llama-server"}')
            marker = metadata / ".elastos-artifact-sha256"
            marker.write_text(checksum[7:] + "\n")
            marker.chmod(0o400)
            metadata.chmod(0o500)
            module = fixture.fixture_records_module()
            row = {"release_path":"llama.tar.gz", "extract_path":"llama", "checksum":checksum,
                   "cid":fixture.raw_cid(bytes(32)), "size":123, "install_path":"libexec/llama", "binary_path":"llama-server"}
            manifest = {"external":{"llama-server":{"version":"upstream", "platforms":{"linux-amd64":row},
                "capsule_metadata":{"platforms":{"linux-amd64":{**row, "binary_path":None, "install_path":"capsules/llama-server"}}}}}}
            (data / "components.json").write_text(json.dumps(manifest))
            try:
                actual = module.installed(data, "linux-amd64", module.bundle_helper())
                component = actual["external"]["llama-server"]
                self.assertEqual(component["platforms"]["linux-amd64"]["checksum"], checksum)
                self.assertEqual(json.loads((engine / ".elastos-engine.json").read_text()), receipt)
                self.assertEqual(stat.S_IMODE(metadata.stat().st_mode), 0o500)
                self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o400)
                self.assertNotEqual(component["capsule_metadata"]["platforms"]["linux-amd64"]["release_path"], row["release_path"])
                fields = module.release_fields(actual, "2.0.1-rc.1", lambda payload, domain: {
                    "payload":payload, "signer_did":CANONICAL_SIGNER_DID, "signature":"fixture"})
                self.assertEqual(len(fields["capsule_records"]), 2)
                self.assertEqual(len(fields["capsule_records_v2"]), 2)
                with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                    fixture.prepare_installed_components(data)
            finally:
                metadata.chmod(0o700)

    def test_archive_binary_uses_its_capsule_metadata_receipts(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            (data / "bin").mkdir()
            (data / "capsules/kubo").mkdir(parents=True)
            (data / "bin/kubo").write_bytes(b"kubo executable")
            (data / "capsules/kubo/ipfs").write_bytes(b"kubo executable")
            archive = "sha256:" + hashlib.sha256(b"archive").hexdigest()
            manifest = {"external": {"kubo": {
                "platforms": {"linux-amd64": {"checksum": archive, "install_path": "bin/kubo",
                                               "extract_path": "kubo/ipfs"}},
                "capsule_metadata": {"install_path": "capsules/kubo", "platforms": {
                    "linux-amd64": {"checksum": archive, "extract_path": "kubo"}}}}}}
            (data / "components.json").write_text(json.dumps(manifest))
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.prepare_installed_components(data)
                self.assertEqual((data / "capsules/kubo/.elastos-artifact-sha256").read_text(),
                                 archive[7:] + "\n")
                self.assertEqual((data / "capsules/kubo/.elastos-executable-sha256").read_text(),
                                 fixture.sha(data / "bin/kubo") + "\n")
                (data / "capsules/kubo/ipfs").write_bytes(b"changed")
                with self.assertRaisesRegex(AssertionError, "differs from archive metadata"):
                    fixture.prepare_installed_components(data)

    def test_extracted_fixture_helper_gets_a_direct_installed_digest(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            (data / "bin").mkdir()
            binary = data / "bin/kubo"
            binary.write_bytes(b"kubo executable")
            manifest = {"external": {"kubo": {"platforms": {"linux-amd64": {
                "checksum": "sha256:" + hashlib.sha256(b"archive").hexdigest(),
                "size": 999, "extract_path": "kubo/ipfs", "install_path": "bin/kubo",
                "strategy": "source-build"}}}}}
            (data / "components.json").write_text(json.dumps(manifest))
            with patch.object(fixture, "component_platform", return_value="linux-amd64"):
                fixture.prepare_installed_components(data)
                info = json.loads((data / "components.json").read_text())["external"]["kubo"]["platforms"]["linux-amd64"]
                self.assertEqual(info["checksum"], "sha256:" + fixture.sha(binary))
                self.assertEqual(info["size"], binary.stat().st_size)
                self.assertNotIn("extract_path", info)
                self.assertNotIn("strategy", info)
                binary.write_bytes(b"changed")
                with self.assertRaisesRegex(AssertionError, "installed bytes differ"):
                    fixture.prepare_installed_components(data)

    def test_signing_failure_removes_disposable_key(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            data.mkdir()
            (data / "components.json").write_text('{"external": {}}')
            with patch.object(fixture.subprocess, "run", side_effect=RuntimeError("signing failed")):
                with self.assertRaisesRegex(RuntimeError, "signing failed"):
                    fixture.sign_install(home, data, home / "elastos", lambda path: {"HOME": str(path)})
            self.assertFalse((data / ".ci-publisher.key").exists())
            (data / ".ci-publisher.key").write_text("existing")
            with patch.object(fixture.subprocess, "run") as run:
                with self.assertRaises(FileExistsError):
                    fixture.sign_install(home, data, home / "elastos", lambda path: {"HOME": str(path)})
            run.assert_not_called()
            self.assertEqual((data / ".ci-publisher.key").read_text(), "existing")

    def test_signing_failure_keeps_runtime_cause(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            data = home / "data"
            data.mkdir()
            (data / "components.json").write_text('{"external": {}}')
            runtime = home / "elastos"
            runtime.write_bytes(b"runtime")

            def run(argv, **kwargs):
                if argv[1] == "--version":
                    return subprocess.CompletedProcess(argv, 0, stdout="elastos 2.0.1\n")
                return subprocess.CompletedProcess(argv, 1, stderr=b"fixture signing cause")

            with patch.object(fixture.subprocess, "run", side_effect=run):
                with self.assertRaisesRegex(AssertionError, "fixture signing cause"):
                    fixture.sign_install(home, data, runtime, lambda path: {"HOME": str(path)})
            self.assertFalse((data / ".ci-publisher.key").exists())

    def test_native_provider_exe_matches_both_generations(self):
        provider = Path("/fixture/bin/ipfs-provider")
        rows = [{"pid": pid, "command": "/proc/self/fd/9"} for pid in (101, 102)]
        with patch.object(fixture.os, "readlink", return_value=str(provider)) as readlink:
            self.assertEqual(len([row for row in rows if fixture.runs_provider(row, provider)]), 2)
        self.assertEqual(readlink.call_count, 2)

    def test_a_private_copy_counts_only_in_its_place_with_the_installed_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary).resolve() / "elastos"
            copies = data / "provider-copies/elastos-provider-aB3dE6"
            other = data / "provider-copies/elastos-provider-aB3dE67"
            elsewhere = Path(temporary).resolve() / "provider-copies/elastos-provider-aB3dE6"
            for folder in (data / "bin", copies, other, elsewhere):
                folder.mkdir(parents=True)
            for name in ("ipfs-provider", "kubo"):
                (data / "bin" / name).write_bytes(name.encode())
            for folder in (copies, other, elsewhere):
                (folder / "provider").write_bytes(b"ipfs-provider")
                (folder / "kubo").write_bytes(b"kubo")
            (copies / "ipfs-provider").write_bytes(b"ipfs-provider")
            for copy, name in (("provider", "ipfs-provider"), ("kubo", "kubo")):
                installed = data / "bin" / name
                self.assertTrue(fixture.runs_installed(installed, installed))
                self.assertTrue(fixture.runs_installed(copies / copy, installed))
                with patch.object(fixture.os, "readlink", return_value=str(copies / copy)):
                    self.assertTrue(fixture.runs_provider({"pid": 101, "command": "/proc/self/fd/9"}, installed))
                for wrong in (other / copy, elsewhere / copy, f"{copies / copy} (deleted)"):
                    self.assertFalse(fixture.runs_installed(wrong, installed), wrong)
                (copies / copy).write_bytes(b"changed")
                self.assertFalse(fixture.runs_installed(copies / copy, installed))
            self.assertFalse(fixture.runs_installed(copies / "ipfs-provider", data / "bin/ipfs-provider"))
            # Another Runtime's copy counts only for a caller that names that Runtime's data folder.
            second = data / "managed-runtimes/home/home/.local/share/elastos"
            theirs = second / "provider-copies/elastos-provider-aB3dE6"
            theirs.mkdir(parents=True)
            (theirs / "kubo").write_bytes((data / "bin/kubo").read_bytes())
            self.assertFalse(fixture.runs_installed(theirs / "kubo", data / "bin/kubo"))
            for folder, expected in ((second, True), (data, False)):
                self.assertEqual(fixture.private_copy_of(theirs / "kubo", data / "bin/kubo", folder), expected)

    def test_readlink_only_ignores_gone_processes(self):
        row = {"pid": 101, "command": "/proc/self/fd/9"}
        for number in (errno.ENOENT, errno.ESRCH):
            with self.subTest(errno=number), patch.object(fixture.os, "readlink", side_effect=OSError(number, "gone")):
                self.assertFalse(fixture.runs_provider(row, Path("/fixture/bin/ipfs-provider")))
        for number in (errno.EACCES, errno.EPERM):
            with self.subTest(errno=number), patch.object(fixture.os, "readlink", side_effect=OSError(number, "denied")):
                with self.assertRaises(OSError) as raised:
                    fixture.runs_provider(row, Path("/fixture/bin/ipfs-provider"))
                self.assertEqual(raised.exception.errno, number)


if __name__ == "__main__":
    unittest.main()
