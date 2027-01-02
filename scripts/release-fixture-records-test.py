"""Compiled-gate proof of fixture archive, receipt and signed-record identity."""
import importlib.util
import json
import os
import io
import tarfile
from pathlib import Path
import subprocess
import stat
import sys
import tempfile
import unittest
from unittest import mock


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


fixture = load("records", "release-fixture-records.py")
crypto = load("crypto", "install-bootstrap-test.py")


class FixtureRecordsTests(unittest.TestCase):
    def real_helper(self):
        source = os.environ.get("ELASTOS_REAL_BUNDLE_CID_BIN") or (
            Path(__file__).resolve().parent.parent / "elastos/target/debug/bundle-cid")
        self.assertTrue(Path(source).is_file(), "build bundle-cid before running this suite")
        return fixture.stage_bundle_helper(source, cleanup=self.addCleanup)

    def test_explicit_parent_has_no_environment_fallback(self):
        source = self.real_helper()
        with tempfile.TemporaryDirectory(dir=source.parent) as directory:
            parent = Path(directory)
            staged = fixture.stage_bundle_helper(source, cleanup=self.addCleanup, parent=parent)
            self.assertEqual(staged.parent.parent, parent)
            self.assertEqual(fixture.verify_staged_bundle_helper(staged), staged)
            for mode in (0o720, 0o702, 0o722):
                parent.chmod(mode)
                with self.subTest(mode=oct(mode)), self.assertRaisesRegex(
                        ValueError, "owned, signer-protected helper parent required"):
                    fixture.stage_bundle_helper(source, parent=parent)
            parent.chmod(0o700)
            with mock.patch.object(fixture.os, "getuid", return_value=os.getuid() + 1):
                with self.assertRaisesRegex(ValueError, "owned, signer-protected helper parent required"):
                    fixture.stage_bundle_helper(source, parent=parent)
            with self.assertRaisesRegex(ValueError, "owned, signer-protected helper parent required"):
                fixture.stage_bundle_helper(source, parent="")

    def test_unmapped_root_refuses_staging_but_accepts_pre_staged_helper(self):
        helper = self.real_helper()
        real_fstat = os.fstat
        def mapped_stat(fd):
            info = real_fstat(fd)
            values = list(info)
            # Model the runner's single-UID map: root ancestors are unmapped,
            # while runner-owned files become namespace UID 0.
            values[4] = 65534 if info.st_ino == Path("/").stat().st_ino else 0
            return os.stat_result(values)
        def proc_text(path, *args, **kwargs):
            return "65534\n" if path.name == "overflowuid" else "0 1001 1\n"
        with mock.patch.object(fixture.sys, "platform", "linux"), \
             mock.patch.object(fixture.os, "getuid", return_value=0), \
             mock.patch.object(fixture.os, "fstat", side_effect=mapped_stat), \
             mock.patch.object(Path, "read_text", autospec=True, side_effect=proc_text):
            with self.assertRaisesRegex(ValueError, "owned, signer-protected helper parent required"):
                fixture.stage_bundle_helper(helper, parent=helper.parent)
            self.assertEqual(fixture.verify_staged_bundle_helper(helper), helper)
            for uid_map in ("0 0 4294967295\n", "0 0 1\n"):
                with mock.patch.object(Path, "read_text", return_value=uid_map):
                    with self.assertRaises(ValueError):
                        fixture.verify_staged_bundle_helper(helper)
            with mock.patch.object(fixture.os, "getuid", return_value=1001):
                with self.assertRaises(ValueError):
                    fixture.verify_staged_bundle_helper(helper)
            with mock.patch.object(fixture.sys, "platform", "darwin"):
                with self.assertRaises(ValueError):
                    fixture.verify_staged_bundle_helper(helper)

    def test_namespace_exception_keeps_private_ownership_and_ancestor_modes(self):
        helper = self.real_helper()
        real_fstat = os.fstat
        parent_inode, file_inode = helper.parent.stat().st_ino, helper.stat().st_ino
        for bad_inode, bad_mode in ((parent_inode, None), (file_inode, None),
                                     (Path("/").stat().st_ino, 0o022)):
            opened = set()
            real_open, real_close = os.open, os.close
            def track_open(*args, **kwargs):
                fd = real_open(*args, **kwargs)
                opened.add(fd)
                return fd
            def track_close(fd):
                opened.remove(fd)
                real_close(fd)
            def mapped_stat(fd):
                info = real_fstat(fd)
                values = list(info)
                values[4] = 65534 if info.st_uid == 0 or info.st_ino == bad_inode else 0
                if info.st_ino == bad_inode and bad_mode is not None:
                    values[0] |= bad_mode
                return os.stat_result(values)
            def proc_text(path, *args, **kwargs):
                return "65534\n" if path.name == "overflowuid" else "0 1001 1\n"
            with mock.patch.object(fixture.sys, "platform", "linux"), \
                 mock.patch.object(fixture.os, "getuid", return_value=0), \
                 mock.patch.object(fixture.os, "fstat", side_effect=mapped_stat), \
                 mock.patch.object(fixture.os, "open", side_effect=track_open), \
                 mock.patch.object(fixture.os, "close", side_effect=track_close), \
                 mock.patch.object(Path, "read_text", autospec=True, side_effect=proc_text):
                with self.subTest(inode=bad_inode), self.assertRaises(ValueError):
                    fixture.verify_staged_bundle_helper(helper)
            self.assertEqual(opened, set(), "verification must close each opened descriptor")

    def test_staged_helper_refuses_unsafe_paths_and_files(self):
        helper = self.real_helper()
        link = helper.with_name("link")
        link.symlink_to(helper)
        with self.assertRaises(ValueError):
            fixture.verify_staged_bundle_helper(link)
        link.unlink()
        os.link(helper, link)
        with self.assertRaises(ValueError):
            fixture.verify_staged_bundle_helper(helper)
        link.unlink()
        for target, modes in ((helper.parent, (0o750, 0o720, 0o702)),
                              (helper, (0o520, 0o502, 0o400))):
            original = stat.S_IMODE(target.stat().st_mode)
            try:
                for mode in modes:
                    target.chmod(mode)
                    with self.subTest(target=target.name, mode=oct(mode)), self.assertRaises(ValueError):
                        fixture.verify_staged_bundle_helper(helper)
            finally:
                target.chmod(original)
        with tempfile.TemporaryDirectory(dir="/tmp") as directory:
            unsafe = Path(directory).resolve() / "helper"
            unsafe.write_bytes(b"helper")
            unsafe.chmod(0o500)
            with self.assertRaises(ValueError):
                fixture.verify_staged_bundle_helper(unsafe)

    def test_cargo_helper_is_staged_before_trusted_binding(self):
        source = self.real_helper()
        # Keep the hostile original under protected ancestors, so each refusal
        # proves file admission rather than an unrelated parent permission.
        original = source.parent / "cargo-bundle-cid"
        original.write_bytes(source.read_bytes())
        linked = original.with_name("cargo-deps-bundle-cid")
        os.link(original, linked)
        original.chmod(0o775)
        self.assertEqual(original.stat().st_nlink, 2)
        output = io.BytesIO()
        with tarfile.open(fileobj=output, mode="w:gz") as archive:
            member = tarfile.TarInfo("pkg/capsule.json")
            raw = b'{"name":"tool"}'
            member.size = len(raw)
            archive.addfile(member, io.BytesIO(raw))
        payload = output.getvalue()
        module = fixture.signer()
        manifest = {"external": {"tool": {"install_path": "capsules/tool", "platforms": {
            "*": {"release_path": "tool.tar.gz", "extract_path": "pkg",
                  "checksum": "sha256:" + module.sha256(payload), "size": len(payload),
                  "cid": module.raw_cid(payload)}}}}}
        result = subprocess.CompletedProcess([], 0, json.dumps({"reason": "compiler-artifact",
            "target": {"name": "bundle-cid"}, "executable": str(original)}))
        cleanups = []
        def cleanup(function, *args):
            cleanups.append((function, args))
            self.addCleanup(function, *args)
        # Only the Cargo discovery is mocked; bind runs the real helper.
        with mock.patch.object(fixture.subprocess, "run", return_value=result) as run:
            staged = fixture.bundle_helper(cleanup=cleanup)
        self.assertIn("--message-format=json", run.call_args.args[0])
        self.assertEqual(stat.S_IMODE(staged.parent.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(staged.stat().st_mode), 0o500)
        self.assertEqual(staged.stat().st_nlink, 1)
        bound = fixture.bind(manifest, lambda path: payload, staged)
        self.assertTrue(bound["external"]["tool"]["platforms"]["*"]["bundle_cid"])
        original.chmod(0o755)
        with self.assertRaisesRegex(ValueError, "regular unlinked file required"):
            fixture.bind(manifest, lambda path: payload, original)
        linked.unlink()
        original.chmod(0o775)
        self.assertEqual(original.stat().st_nlink, 1)
        with self.assertRaisesRegex(ValueError, "unprotected ownership or permissions"):
            fixture.bind(manifest, lambda path: payload, original)
        for function, args in cleanups:
            function(*args)
        self.assertFalse(staged.parent.exists())

    def test_cargo_status_on_stdout_still_finds_the_helper(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "bundle-cid"
            source.write_bytes(b"helper")
            source.chmod(0o700)
            stdout = "\n".join([
                json.dumps({"reason": "compiler-artifact",
                            "target": {"name": "bundle-cid"},
                            "executable": str(source)}),
                "    Finished `dev` profile [unoptimized] target(s) in 0.10s",
            ])
            result = subprocess.CompletedProcess([], 0, stdout)
            with mock.patch.object(fixture.subprocess, "run", return_value=result):
                staged = fixture.bundle_helper(cleanup=self.addCleanup)
            self.assertTrue(staged.is_file())
            self.assertEqual(staged.read_bytes(), b"helper")

    def test_unexpected_cargo_output_is_not_a_status_line(self):
        artifact = json.dumps({"reason": "compiler-artifact", "target": {"name": "bundle-cid"},
                               "executable": "bundle-cid"})
        for line in ["broken record", "Finished reading a file", "{truncated"]:
            with self.subTest(line=line):
                result = subprocess.CompletedProcess([], 0, artifact + "\n" + line)
                with mock.patch.object(fixture.subprocess, "run", return_value=result), \
                     mock.patch.object(fixture, "stage_bundle_helper") as stage:
                    with self.assertRaises(json.JSONDecodeError):
                        fixture.bundle_helper(cleanup=self.addCleanup)
                    stage.assert_not_called()

    def test_staging_failure_removes_private_directory(self):
        source = self.real_helper()
        folders = []
        make_folder = fixture.tempfile.mkdtemp
        def capture_folder(*args, **kwargs):
            folder = make_folder(*args, **kwargs)
            folders.append(Path(folder))
            return folder
        with mock.patch.object(fixture.tempfile, "mkdtemp", side_effect=capture_folder), \
             mock.patch.object(fixture.shutil, "copyfileobj", side_effect=OSError("copy failed")):
            with self.assertRaisesRegex(OSError, "copy failed"):
                fixture.stage_bundle_helper(source, cleanup=self.addCleanup)
        self.assertEqual(len(folders), 1)
        self.assertFalse(folders[0].exists())

    def test_default_cleanup_keeps_helper_until_process_exit(self):
        source = self.real_helper()
        code = ("import runpy, sys; from pathlib import Path; "
                "fixture = runpy.run_path(sys.argv[1]); "
                "helper = fixture['stage_bundle_helper'](sys.argv[2]); "
                "assert helper.is_file(); print(helper)")
        result = subprocess.run([sys.executable, "-I", "-S", "-c", code,
            str(Path(fixture.__file__).resolve()), str(source)], check=True,
            capture_output=True, text=True)
        staged = Path(result.stdout.strip())
        self.assertFalse(staged.parent.exists())

    def test_installed_uses_helper_exit_status_for_folder_identity(self):
        for status in (0, 2, 1, 3):
            with self.subTest(status=status), tempfile.TemporaryDirectory() as temporary:
                data = Path(temporary)
                folder = data / "capsules/tool"
                folder.mkdir(parents=True)
                (folder / "capsule.json").write_text('{"name":"tool"}')
                manifest = {"external": {"tool": {"install_path": "capsules/tool", "platforms": {
                    "*": {"release_path": "tool.tar.gz"}}}}}
                (data / "components.json").write_text(json.dumps(manifest))
                result = subprocess.CompletedProcess([], status, "folder-cid\n", "tree refused")
                with mock.patch.object(fixture.subprocess, "run", return_value=result) as run:
                    if status in (0, 2):
                        frozen = fixture.installed(data, "linux-amd64", Path("/helper"))
                        row = frozen["external"]["tool"]["platforms"]["*"]
                        self.assertEqual(row["bundle_cid"], "folder-cid" if status == 0 else row["cid"])
                        self.assertTrue((data / "capsules/.archives" / row["checksum"][7:]).is_file())
                    else:
                        with self.assertRaisesRegex(AssertionError, "tree refused"):
                            fixture.installed(data, "linux-amd64", Path("/helper"))
                        self.assertEqual(json.loads((data / "components.json").read_text()), manifest)
                        self.assertFalse((data / "capsules/.archives").exists())
                    run.assert_called_once_with(["/helper", str(folder)], capture_output=True,
                                                text=True, check=False, timeout=60)

    def test_installed_provider_contract_gets_its_own_signed_capsule_record(self):
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary)
            folder = data / "capsules/object-provider"
            folder.mkdir(parents=True)
            contract = Path(__file__).resolve().parent.parent / "capsules/object-provider/capsule.json"
            (folder / "capsule.json").write_bytes(contract.read_bytes())
            native = data / "bin/object-provider"
            native.parent.mkdir()
            native.write_bytes(b"provider executable")
            (data / "components.json").write_text(json.dumps({"external": {
                "object-provider": {"install_path": "bin/object-provider", "provider_runtime": {},
                    "platforms": {"linux-arm64": {"release_path": "object-provider-linux-arm64"}}},
            }}))
            module = fixture.signer()
            result = subprocess.CompletedProcess([], 0, module.raw_cid(b"bundle"), "")
            with mock.patch.object(fixture.subprocess, "run", return_value=result), \
                    mock.patch.object(fixture, "signer", return_value=module), \
                    mock.patch.object(module, "walk_installed_folder", return_value=result.stdout):
                manifest = fixture.installed(data, "linux-arm64", Path("/helper"))
            provider = manifest["external"]["object-provider"]
            row = provider["capsule_metadata"]["platforms"]["linux-arm64"]
            self.assertEqual(row["install_path"], "capsules/object-provider")
            self.assertNotEqual(row["release_path"], provider["platforms"]["linux-arm64"]["release_path"])
            fields = fixture.release_fields(manifest, "2.0.2", crypto.sign_envelope)
            self.assertEqual(len(fields["capsule_records_v2"]), 2)
            self.assertTrue(any(record["payload"]["cid"] == row["cid"] and
                                record["payload"]["bundle_cid"] == row["bundle_cid"]
                                for record in fields["capsule_records_v2"]))
            with tarfile.open(data / "capsules/.archives" / row["checksum"][7:]) as archive:
                # Home refuses a helper without the icons that its manifest names, as a release does.
                for size in (32, 64, 128, 256):
                    icon = f"icons/icon-{size}.png"
                    self.assertEqual(archive.extractfile("pkg/" + icon).read(), (contract.parent / icon).read_bytes())
                member = archive.getmember("pkg/capsule.json")
                self.assertEqual(member.pax_headers, {})
                self.assertEqual(archive.extractfile(member).read(), contract.read_bytes())

    def test_every_helper_of_a_test_release_has_what_a_real_release_ships(self):
        root = Path(__file__).resolve().parent.parent
        listed = json.loads((root / "components.json").read_bytes())["external"]
        helpers = {name: row for name, row in listed.items() if isinstance(row.get("provider_runtime"), dict)}
        kept = {"model-provider": b'{"name":"model-provider","icon":"icons","changed":true}'}
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary)
            (data / "bin").mkdir()
            for name in helpers:
                if name != "chain-provider":  # one that this Home does not have
                    (data / "bin" / name).write_bytes(b"program of " + name.encode())
            (data / "bin/own-provider").write_bytes(b"a helper of the test itself")
            for name, raw in kept.items():
                (data / "capsules" / name).mkdir(parents=True)
                (data / "capsules" / name / "capsule.json").write_bytes(raw)
            own = {"install_path": "bin/own-provider", "provider_runtime": {}, "platforms": {"linux-arm64": {}}}
            (data / "components.json").write_text(json.dumps({"external": {**helpers, "own-provider": own}}))
            module = fixture.signer()
            result = subprocess.CompletedProcess([], 0, module.raw_cid(b"bundle"), "")
            with mock.patch.object(fixture.subprocess, "run", return_value=result), \
                    mock.patch.object(fixture, "signer", return_value=module), \
                    mock.patch.object(module, "walk_installed_folder", return_value=result.stdout):
                external = fixture.installed(data, "linux-arm64", Path("/helper"))["external"]
            admission = load("admission", "release-platform-input.py")
            for name, row in helpers.items():
                with self.subTest(helper=name):
                    if row["provider_runtime"].get("runtime_only") or name == "chain-provider":
                        self.assertNotIn("capsule_metadata", external[name])
                        self.assertFalse((data / "capsules" / name).exists())
                        continue
                    info = external[name]["capsule_metadata"]["platforms"]["linux-arm64"]
                    source = admission.integrity.source_capsule_root(root, name)
                    with tarfile.open(data / "capsules/.archives" / info["checksum"][7:]) as archive:
                        packed = {entry.name: archive.extractfile(entry).read() for entry in archive if entry.isfile()}
                    self.assertEqual(packed, {
                        "pkg/capsule.json": kept.get(name) or (source / "capsule.json").read_bytes(),
                        **{f"pkg/icons/icon-{size}.png": (source / f"icons/icon-{size}.png").read_bytes()
                           for size in admission.integrity.PROVIDER_ICON_SIZES}})
            self.assertNotIn("capsule_metadata", external["own-provider"])

    def test_source_kubo_executable_and_capsule_share_the_signed_archive(self):
        helper = self.real_helper()
        template = Path(__file__).resolve().parent.parent / "components.json"
        executable = b"kubo executable"
        for platform in ("linux-amd64", "linux-arm64"):
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as temporary:
                data = Path(temporary)
                folder = data / "capsules/kubo"
                folder.mkdir(parents=True)
                (folder / "capsule.json").write_text('{"name":"kubo"}')
                (folder / "ipfs").write_bytes(executable)
                (data / "bin").mkdir()
                (data / "bin/kubo").write_bytes(executable)
                # Source setup stamps the executable digest before the fixture
                # packages the archive required by ipfs-provider.
                external = json.loads(template.read_bytes())["external"]
                component = external["kubo"]
                binary = component["platforms"][platform]
                binary.update(checksum="sha256:" + fixture.signer().sha256(executable), size=len(executable))
                component["capsule_metadata"] = {"install_path": "capsules/kubo", "platforms": {
                    platform: {"release_path": binary["release_path"], "extract_path": "kubo"}}}
                (data / "components.json").write_text(json.dumps({"external": {
                    "kubo": component, "llama-server": external["llama-server"]}}))
                manifest = fixture.installed(data, platform, helper)
                self.assertNotIn("release_path", manifest["external"]["llama-server"]["platforms"][platform])
                kubo = manifest["external"]["kubo"]
                host = kubo["platforms"][platform]
                archive = kubo["capsule_metadata"]["platforms"][platform]
                self.assertEqual(host.get("release_path"), archive["release_path"])
                self.assertEqual(host["extract_path"], "pkg/ipfs")
                fields = fixture.release_fields(manifest, "2.0.2", crypto.sign_envelope)
                record, = fields["capsule_records_v2"]
                self.assertEqual(record["payload"]["cid"], host["cid"])

    def test_installed_without_manifest_write_preserves_data(self):
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary)
            manifest = data / 'components.json'
            original = b'{"external": {}, "capsules": {"old": {}}}'
            manifest.write_bytes(original)
            manifest.chmod(0o640)
            result = fixture.installed(data, 'linux-amd64', Path('/helper'), write_manifest=False)
            self.assertEqual(result['capsules'], {})
            self.assertEqual(manifest.read_bytes(), original)
            self.assertEqual(stat.S_IMODE(manifest.stat().st_mode), 0o640)
            folder = data / 'capsules/tool'
            folder.mkdir(parents=True)
            (folder / 'capsule.json').write_text('{"name":"tool"}')
            manifest.write_text(json.dumps({'external': {'tool': {'install_path': 'capsules/tool',
                'platforms': {'*': {'release_path': 'tool.tar.gz'}}}}}))
            original = manifest.read_bytes()
            with self.assertRaisesRegex(ValueError, 'write_manifest=False cannot mutate capsule folders'):
                fixture.installed(data, 'linux-amd64', Path('/helper'), write_manifest=False)
            self.assertEqual(manifest.read_bytes(), original)
            self.assertEqual(list(folder.iterdir()), [folder / 'capsule.json'])
            self.assertFalse((data / 'capsules/.archives').exists())

    def test_installed_source_capsules_become_signed_cached_release_members(self):
        helper = self.real_helper()
        self.assertTrue(helper.is_file())
        with tempfile.TemporaryDirectory() as temporary:
            data = Path(temporary)
            folder = data / "capsules/home-cli"
            (folder / "bin").mkdir(parents=True)
            (folder / "bin/home-cli").write_bytes(b"renderer")
            (folder / "capsule.json").write_text('{"name":"home-cli"}')
            native = data / "bin/site-provider"
            native.parent.mkdir()
            native.write_bytes(b"provider")
            (data / "components.json").write_text(json.dumps({"capsules": {"home-cli": {"cid": ""}},
                "external": {"site-provider": {"install_path":"bin/site-provider", "platforms":{"*":{
                    "release_path":"site-provider", "checksum":"", "cid":"", "size":0}}},
                    "home-cli": {"install_path": "capsules/home-cli", "platforms": {
                    "*": {"strategy": "source-build", "release_path": "home-cli.tar.gz", "checksum": "", "cid": "", "size": 0}}}}}))
            marker = folder / ".elastos-artifact-sha256"
            marker.write_text("old receipt")
            marker.chmod(0o400)
            folder.chmod(0o500)
            manifest = fixture.installed(data, "linux-amd64", helper)
            self.assertEqual(manifest["capsules"], {})
            self.assertEqual(stat.S_IMODE(folder.stat().st_mode), 0o500)
            self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o400)
            row = manifest["external"]["home-cli"]["platforms"]["*"]
            archive = data / "capsules/.archives" / row["checksum"][7:]
            self.assertTrue(archive.is_file())
            module = fixture.signer()
            self.assertEqual(module.sha256(archive.read_bytes()), row["checksum"][7:])
            self.assertEqual(row["bundle_cid"], subprocess.check_output([str(helper), str(folder)], text=True).strip())
            bound = fixture.bind(manifest, lambda path: native.read_bytes() if path == "site-provider" else archive.read_bytes(), helper)
            native_row = manifest["external"]["site-provider"]["platforms"]["*"]
            self.assertNotEqual(native_row["bundle_cid"], native_row["cid"])
            self.assertEqual(bound, manifest)
            fields = fixture.release_fields(manifest, "2.0.1-rc.1", crypto.sign_envelope)
            records = fields["capsule_records_v2"]
            self.assertEqual([r["payload"] for r in fields["capsule_records"]],
                             [module.v1_capsule_record_payload(r["payload"]) for r in records])
            self.assertEqual(len(records), 2)
            payload = records[0]["payload"]
            self.assertEqual(payload["bundle_cid"], row["bundle_cid"])
            self.assertEqual(payload["cid"], row["cid"])
            self.assertEqual(records[0], crypto.sign_envelope(payload, "elastos.capsule.record.v2"))
            folder.chmod(0o700)


if __name__ == "__main__":
    unittest.main()
