#!/usr/bin/env python3
"""Exercise CC-2 without an image, container runtime or network."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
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
        lib.write_text('"Starter"')
        crate = b"locked crate bytes"
        (scaffold / "Cargo.lock").write_text(
            '[[package]]\nname = "guest"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "dep"\nversion = "1.0.0"\nsource = "registry+https://example.org"\n'
            f'checksum = "{hashlib.sha256(crate).hexdigest()}"\n')
        cargo_home = self.root / "cargo-home"
        archive = cargo_home / "registry/cache/example/dep-1.0.0.crate"
        archive.parent.mkdir(parents=True)
        archive.write_bytes(crate)
        output = self.root / "receipt.json"
        cli = self.root / "elastos"
        # The no-engine check runs the command with an empty PATH.
        cli.write_text(f"#!{sys.executable}\n" + r'''
import hashlib, json, os, re, shutil, sys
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
    assert "--json" in sys.argv
    src = Path(sys.argv[4])
    out = Path(sys.argv[sys.argv.index("--out") + 1])
    image = sys.argv[sys.argv.index("--builder-image") + 1]
    lock = src / "Cargo.lock"
    def refuse(name, cause):
        # A faulty build accepts this input, blames something else, or leaves a bundle behind.
        if mode == "accept-" + name:
            print(json.dumps({"bundle_cid": cid, "component_sha256": "0" * 64}))
            raise SystemExit(0)
        if mode == "leave-" + name:
            out.mkdir()
        raise SystemExit("other cause" if mode == "blame-" + name else cause)
    if "@sha256:" not in image:
        refuse("unpinned-image", "expected a builder image REF@sha256:<64 hex digits>")
    assert image == json.loads((root / "tools/capsule-builder/builder-pin.json").read_text())["builder_image"]
    if not lock.is_file():
        refuse("no-lockfile", "hermetic builds require a regular Cargo.lock file")
    if (src / "src/extra.rs").is_symlink():
        refuse("symlink", "source symlink at src/extra.rs")
    crate = Path(os.environ["CARGO_HOME"]) / "registry/cache/example/dep-1.0.0.crate"
    if hashlib.sha256(crate.read_bytes()).hexdigest() not in lock.read_text():
        refuse("tampered-crate", "dep-1.0.0.crate checksum does not match Cargo.lock")
    if not shutil.which("podman"):
        refuse("no-engine", "hermetic builds require docker or podman on PATH")
    lib = src / "src/lib.rs"
    stat = lib.stat()
    stray = (src / ".DS_Store").exists()
    with (root / "calls").open("a") as log:
        print(json.dumps([str(src), stray, stat.st_mode, stat.st_mtime, lib.read_text()]), file=log)
    if (mode != "constant" and lib.read_text() == '"Ttarter"') or (mode == "drift" and stray):
        cid = other
    out.mkdir()
    (out / "capsule.json").write_text(json.dumps({"entrypoint": "guest.component.wasm"}))
    (out / "guest.component.wasm").write_text(cid)
    print(json.dumps({"bundle_cid": cid, "component_sha256": hashlib.sha256(cid.encode()).hexdigest()}))
''')
        cli.chmod(0o755)
        engine = self.root / "engine/podman"
        engine.parent.mkdir()
        engine.write_text("")
        engine.chmod(0o755)
        env = {**os.environ, "CARGO_HOME": str(cargo_home), "PATH": f"{engine.parent}:{os.environ['PATH']}"}
        faults = [f"{fault}-{name}" for fault in ("accept", "leave", "blame")
                  for name in ("no-lockfile", "symlink", "unpinned-image", "no-engine", "tampered-crate")]
        for mode in ("stage", "constant", "drift", *faults, "success"):
            (self.root / "mode").write_text(mode)
            calls = self.root / "calls"
            calls.write_text("")
            result = subprocess.run([script, "build", "--elastos", cli, "--scaffold", scaffold,
                                     "--out-receipt", output], text=True, capture_output=True, env=env)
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
        self.assertEqual(changed[4], '"Ttarter"')


if __name__ == "__main__":
    unittest.main()
