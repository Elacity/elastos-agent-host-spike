"""Compiled-gate proof of fixture archive, receipt and signed-record identity."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import stat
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

    def test_installed_source_capsules_become_signed_cached_release_members(self):
        helper = Path(os.environ["ELASTOS_REAL_BUNDLE_CID_BIN"]).resolve()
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
            records = fixture.records(manifest, "2.0.1-rc.1", crypto.sign_envelope)
            self.assertEqual(len(records), 2)
            payload = records[0]["payload"]
            self.assertEqual(payload["bundle_cid"], row["bundle_cid"])
            self.assertEqual(payload["cid"], row["cid"])
            self.assertEqual(records[0], crypto.sign_envelope(payload, "elastos.capsule.record.v1"))
            folder.chmod(0o700)


if __name__ == "__main__":
    unittest.main()
