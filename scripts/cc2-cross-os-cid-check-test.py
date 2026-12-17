#!/usr/bin/env python3
"""Exercise CC-2 without an image, container runtime or network."""

import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


CHECK = Path(__file__).with_name("cc2-cross-os-cid-check.sh").resolve()
IMAGE = "registry.example.org/capsule-builder@sha256:" + "11" * 32
MAC = dict(host_os="darwin", host_arch="arm64", source_tree_sha256="22" * 32,
           builder_image=IMAGE, bundle_cid="bafybei" + "a" * 52, component_sha256="33" * 32)
LINUX = dict(MAC, host_os="linux", host_arch="x86_64")
OTHER = "bafybei" + "b" * 51 + "a"


class CrossOS(unittest.TestCase):
    def setUp(self):
        self.assertTrue(CHECK.is_file(), f"missing {CHECK.name}")
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def compare(self, first, second):
        paths = [self.root / "first.json", self.root / "second.json"]
        for path, receipt in zip(paths, (first, second)):
            path.write_text(json.dumps(receipt))
        return subprocess.run([CHECK, "compare", *paths], text=True, capture_output=True)

    def test_matching(self):
        for pair in ((MAC, LINUX), (LINUX, MAC)):
            result = self.compare(*pair)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_different_cids(self):
        result = self.compare(MAC, dict(LINUX, bundle_cid=OTHER))
        self.assertNotEqual(result.returncode, 0)
        for cid in (MAC["bundle_cid"], OTHER):
            self.assertIn(cid, result.stderr)

    def test_host_pair(self):
        for second in (MAC, dict(LINUX, host_arch="arm64"), dict(LINUX, host_os="darwin")):
            self.assertNotEqual(self.compare(MAC, second).returncode, 0, second)

    def test_different_inputs_or_component(self):
        for field, value in (("source_tree_sha256", "44" * 32), ("component_sha256", "55" * 32),
                             ("builder_image", IMAGE.replace("11", "66"))):
            result = self.compare(MAC, dict(LINUX, **{field: value}))
            self.assertNotEqual(result.returncode, 0, field)
            self.assertIn(field, result.stderr)

    def test_invalid_even_when_equal(self):
        for cid in (OTHER[:-1], OTHER.upper(), OTHER[:-1] + "b", OTHER[:-1] + "0", "z" + OTHER[1:]):
            self.assertNotEqual(self.compare(dict(MAC, bundle_cid=cid),
                                             dict(LINUX, bundle_cid=cid)).returncode, 0, cid)
        for field in ("bundle_cid", "component_sha256", "source_tree_sha256", "builder_image"):
            self.assertNotEqual(self.compare(dict(MAC, **{field: None}),
                                             dict(LINUX, **{field: None})).returncode, 0, field)

    def test_build_controls(self):
        script = self.root / "scripts" / CHECK.name
        script.parent.mkdir()
        shutil.copy(CHECK, script)
        pin = self.root / "tools/capsule-builder/builder-pin.json"
        pin.parent.mkdir(parents=True)
        pin.write_text(json.dumps(dict(builder_image_status="built", builder_image=IMAGE)))
        scaffold = self.root / "guest"
        (scaffold / "src").mkdir(parents=True)
        lib = scaffold / "src/lib.rs"
        lib.write_text('"Hello from Bus v2"')
        output = self.root / "receipt.json"
        cli = self.root / "elastos"
        cli.write_text(r'''#!/usr/bin/env python3
import hashlib, json, sys
from pathlib import Path
root = Path(__file__).parent
mode = (root / "mode").read_text()
cid = "bafybei" + "a" * 52
other = "bafybei" + "b" * 51 + "a"
if sys.argv[1] == "stage-bundle":
    staged = (Path(sys.argv[2]) / "guest.component.wasm").read_text()
    print(json.dumps({"cid": other if mode == "stage" else staged}))
else:
    assert sys.argv[1:4] == ["capsule", "build", "--hermetic"]
    assert "--json" in sys.argv and sys.argv[sys.argv.index("--builder-image") + 1] == json.loads(
        (root / "tools/capsule-builder/builder-pin.json").read_text())["builder_image"]
    src = Path(sys.argv[4])
    out = Path(sys.argv[sys.argv.index("--out") + 1])
    lib = src / "src/lib.rs"
    stat = lib.stat()
    stray = (src / ".DS_Store").exists()
    with (root / "calls").open("a") as log:
        print(json.dumps([str(src), stray, stat.st_mode, stat.st_mtime, lib.read_text()]), file=log)
    if (mode != "constant" and lib.read_text() == '"Jello from Bus v2"') or (mode == "drift" and stray):
        cid = other
    out.mkdir()
    (out / "capsule.json").write_text(json.dumps({"entrypoint": "guest.component.wasm"}))
    (out / "guest.component.wasm").write_text(cid)
    print(json.dumps({"bundle_cid": cid, "component_sha256": hashlib.sha256(cid.encode()).hexdigest()}))
''')
        cli.chmod(0o755)
        for mode in ("stage", "constant", "drift", "success"):
            (self.root / "mode").write_text(mode)
            calls = self.root / "calls"
            calls.write_text("")
            result = subprocess.run([script, "build", "--elastos", cli, "--scaffold", scaffold,
                                     "--out-receipt", output], text=True, capture_output=True)
            self.assertEqual(result.returncode == 0, mode == "success", (mode, result.stderr))
            self.assertEqual(output.exists(), mode == "success")
        receipt = json.loads(output.read_text())
        self.assertEqual(receipt.keys(), MAC.keys())
        self.assertEqual(receipt["bundle_cid"], MAC["bundle_cid"])
        self.assertEqual(receipt["builder_image"], IMAGE)
        first, second, changed = map(json.loads, calls.read_text().splitlines())
        self.assertNotEqual(len(Path(first[0]).parts), len(Path(second[0]).parts))
        self.assertNotEqual(len(first[0]), len(second[0]))
        self.assertEqual([first[1], second[1]], [False, True])
        self.assertNotEqual(first[2], second[2])
        self.assertNotEqual(first[3], second[3])
        self.assertEqual(first[4], second[4])
        self.assertEqual(first[4], lib.read_text())
        self.assertEqual(changed[4], '"Jello from Bus v2"')


if __name__ == "__main__":
    unittest.main()
