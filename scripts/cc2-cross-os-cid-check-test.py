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
LIBRARY = b"wasm32 library"
PIN = json.dumps(dict(builder_image_status="built", builder_image=IMAGE, rust_channel="1.0.0",
                      wasm_std_tree_sha256=hashlib.sha256(LIBRARY).hexdigest()))
MAC = dict(host_os="darwin", host_arch="arm64", starter_source_sha256="22" * 32,
           cargo_lock_sha256="77" * 32, builder_pin_sha256=hashlib.sha256(PIN.encode()).hexdigest(), wasm_std_tree_sha256="99" * 32,
           elastos_version="elastos 1.0.0", builder_image=IMAGE,
           bundle_cid="bafybei" + "a" * 52, component_sha256="33" * 32)
LINUX = dict(MAC, host_os="linux", host_arch="x86_64")
OTHER = "bafybei" + "b" * 51 + "a"


class CrossOS(unittest.TestCase):
    def setUp(self):
        self.assertTrue(CHECK.is_file(), f"missing {CHECK.name}")
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.script = self.root / "scripts" / CHECK.name
        self.script.parent.mkdir()
        shutil.copy(CHECK, self.script)
        self.pin = self.root / "tools/capsule-builder/builder-pin.json"
        self.pin.parent.mkdir(parents=True)
        self.pin.write_text(PIN)

    def compare(self, first, second):
        paths = [self.root / "first.json", self.root / "second.json"]
        for path, receipt in zip(paths, (first, second)):
            path.write_text(json.dumps(receipt))
        return subprocess.run([self.script, "compare", *paths], text=True, capture_output=True)

    def test_matching(self):
        for pair in ((MAC, LINUX), (LINUX, MAC)):
            result = self.compare(*pair)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_different_cids(self):
        result = self.compare(MAC, dict(LINUX, bundle_cid=OTHER))
        self.assertNotEqual(result.returncode, 0)
        for cid in (MAC["bundle_cid"], OTHER):
            self.assertIn(cid, result.stderr)

    def test_two_matching_receipts_from_an_older_pin(self):
        old = dict(builder_pin_sha256="88" * 32)
        result = self.compare(dict(MAC, **old), dict(LINUX, **old))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("differs from this checkout", result.stderr)

    def test_host_pair(self):
        for second in (MAC, dict(LINUX, host_arch="arm64"), dict(LINUX, host_os="darwin")):
            self.assertNotEqual(self.compare(MAC, second).returncode, 0, second)

    def test_different_inputs_or_component(self):
        for field, value in (("starter_source_sha256", "44" * 32), ("cargo_lock_sha256", "44" * 32),
                             ("builder_pin_sha256", "44" * 32), ("wasm_std_tree_sha256", "44" * 32),
                             ("elastos_version", "elastos 1.0.1"), ("component_sha256", "55" * 32),
                             ("builder_image", IMAGE.replace("11", "66"))):
            result = self.compare(MAC, dict(LINUX, **{field: value}))
            self.assertNotEqual(result.returncode, 0, field)
            self.assertIn(field, result.stderr)
            self.assertEqual("To make it again, on an Apple Silicon Mac" in result.stderr,
                             field != "component_sha256", field)

    def test_invalid_even_when_equal(self):
        for cid in (OTHER[:-1], OTHER.upper(), OTHER[:-1] + "b", OTHER[:-1] + "0", "z" + OTHER[1:]):
            self.assertNotEqual(self.compare(dict(MAC, bundle_cid=cid),
                                             dict(LINUX, bundle_cid=cid)).returncode, 0, cid)
        for field in ("bundle_cid", "component_sha256", "starter_source_sha256", "cargo_lock_sha256",
                      "builder_pin_sha256", "wasm_std_tree_sha256", "elastos_version", "builder_image"):
            self.assertNotEqual(self.compare(dict(MAC, **{field: None}),
                                             dict(LINUX, **{field: None})).returncode, 0, field)

    def test_build_controls(self):
        script, pin, library = self.script, self.pin, LIBRARY
        rustup = self.root / "rustup"
        installed = rustup / "toolchains/1.0.0-host/lib/rustlib/wasm32-unknown-unknown/lib/core.rlib"
        installed.parent.mkdir(parents=True)
        installed.write_bytes(library)
        (self.root / "version").write_text("elastos 1.0.0")
        scaffold = self.root / "guest"
        (scaffold / "src").mkdir(parents=True)
        lib = scaffold / "src/lib.rs"
        lib.write_text('"Starter"')
        crate = b"locked crate bytes"
        # A mirror's stale copy sorts first and must not be picked.
        (scaffold / "Cargo.lock").write_text(
            '[[package]]\nname = "guest"\nversion = "0.1.0"\n\n'
            '[[package]]\nname = "dep"\nversion = "1.0.0"\nsource = "registry+https://example.org"\n'
            f'checksum = "{hashlib.sha256(crate).hexdigest()}"\n')
        cargo_home = self.root / "cargo-home"
        archive = cargo_home / "registry/cache/example/dep-1.0.0.crate"
        archive.parent.mkdir(parents=True)
        archive.write_bytes(crate)
        stale = cargo_home / "registry/cache/a-mirror/dep-1.0.0.crate"
        stale.parent.mkdir()
        stale.write_bytes(b"stale")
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
if sys.argv[1] == "--version":
    print((root / "version").read_text())
elif sys.argv[1] == "stage-bundle":
    staged = (Path(sys.argv[2]) / "guest.component.wasm").read_text()
    print(json.dumps({"cid": other if mode == "stage" else staged}))
else:
    assert sys.argv[1:4] == ["capsule", "build", "--hermetic"]
    assert "--json" in sys.argv
    src = Path(sys.argv[4])
    out = Path(sys.argv[sys.argv.index("--out") + 1])
    lock = src / "Cargo.lock"
    def refuse(name, cause):
        # A faulty build accepts this input, blames something else, or leaves a bundle behind.
        if mode == "accept-" + name:
            print(json.dumps({"bundle_cid": cid, "component_sha256": "0" * 64}))
            raise SystemExit(0)
        if mode == "leave-" + name:
            out.mkdir()
        raise SystemExit("other cause" if mode == "blame-" + name else cause)
    # The harness may name an image only to see an unpinned one refused.
    if "--builder-image" in sys.argv:
        assert "@sha256:" not in sys.argv[sys.argv.index("--builder-image") + 1]
        refuse("unpinned-image", "expected a builder image REF@sha256:<64 hex digits>")
    if not lock.is_file():
        refuse("no-lockfile", "hermetic builds require a regular Cargo.lock file")
    if (src / "src/extra.rs").is_symlink():
        refuse("symlink", "source symlink at src/extra.rs")
    crate = Path(os.environ["CARGO_HOME"]) / "registry/cache/example/dep-1.0.0.crate"
    if hashlib.sha256(crate.read_bytes()).hexdigest() not in lock.read_text():
        refuse("tampered-crate", "dep-1.0.0.crate checksum does not match Cargo.lock")
    if not shutil.which("podman"):
        refuse("no-engine", "hermetic builds require docker or podman on PATH")
    pin = json.loads((root / "tools/capsule-builder/builder-pin.json").read_text())
    found = list(Path(os.environ["RUSTUP_HOME"]).glob("toolchains/1.0.0-*/lib/rustlib/wasm32-unknown-unknown/lib/core.rlib"))
    if not found:
        refuse("no-library", "Run rustup target add wasm32-unknown-unknown --toolchain 1.0.0")
    if hashlib.sha256(found[0].read_bytes()).hexdigest() != pin["wasm_std_tree_sha256"]:
        refuse("changed-library", "the library does not match builder-pin.json")
    lib = src / "src/lib.rs"
    stat = lib.stat()
    stray = (src / ".DS_Store").exists()
    with (root / "calls").open("a") as log:
        print(json.dumps([str(src), stray, stat.st_mode, stat.st_mtime, lib.read_text()]), file=log)
    if (mode != "constant" and lib.read_text() == '"Ttarter"') or (mode == "drift" and stray):
        cid = other
    out.mkdir()
    if mode == "empty-folder":
        (out / "src").mkdir()
    (out / "capsule.json").write_text(json.dumps({"entrypoint": "guest.component.wasm"}))
    (out / "guest.component.wasm").write_text(cid)
    print(json.dumps({"bundle_cid": cid, "component_sha256": hashlib.sha256(cid.encode()).hexdigest()}))
''')
        cli.chmod(0o755)
        engine = self.root / "engine/podman"
        engine.parent.mkdir()
        engine.write_text("")
        engine.chmod(0o755)
        env = {**os.environ, "CARGO_HOME": str(cargo_home), "RUSTUP_HOME": str(rustup),
               "PATH": f"{engine.parent}:{os.environ['PATH']}"}
        faults = [f"{fault}-{name}" for fault in ("accept", "leave", "blame")
                  for name in ("no-lockfile", "symlink", "unpinned-image", "no-engine", "tampered-crate",
                               "no-library", "changed-library")]
        for mode in ("stage", "constant", "drift", "empty-folder", *faults, "success"):
            output.write_text("receipt of an older run")
            (self.root / "mode").write_text(mode)
            calls = self.root / "calls"
            calls.write_text("")
            result = subprocess.run([script, "build", "--elastos", cli, "--scaffold", scaffold,
                                     "--out-receipt", output], text=True, capture_output=True, env=env)
            self.assertEqual(result.returncode == 0, mode == "success", (mode, result.stderr))
            self.assertEqual(output.exists(), mode == "success")
        receipt = json.loads(output.read_text())
        self.assertLessEqual(MAC.keys(), receipt.keys())
        self.assertEqual(receipt["bundle_cid"], MAC["bundle_cid"])
        self.assertEqual(receipt["builder_image"], IMAGE)
        self.assertIn(receipt["bundle_cid"], result.stdout)
        self.assertIn(receipt["component_sha256"], result.stdout)
        first, second, changed = map(json.loads, calls.read_text().splitlines())
        self.assertNotEqual(len(Path(first[0]).parts), len(Path(second[0]).parts))
        self.assertNotEqual(len(first[0]), len(second[0]))
        self.assertEqual([first[1], second[1]], [False, True])
        self.assertNotEqual(first[2], second[2])
        self.assertNotEqual(first[3], second[3])
        self.assertEqual(first[4], second[4])
        self.assertEqual(first[4], lib.read_text())
        self.assertEqual(changed[4], '"Ttarter"')

        # Compare this build with a receipt from the other system, then change one real input at a time.
        host = {(MAC["host_os"], MAC["host_arch"]): LINUX}.get((receipt["host_os"], receipt["host_arch"]), MAC)
        committed = self.root / "other-system.json"
        committed.write_text(json.dumps(dict(receipt, host_os=host["host_os"], host_arch=host["host_arch"])))
        supported = (receipt["host_os"], receipt["host_arch"]) in {("darwin", "arm64"), ("linux", "x86_64")}

        def against():
            calls.write_text("")
            return subprocess.run([script, "build", "--elastos", cli, "--scaffold", scaffold, "--out-receipt", output,
                                   "--against", committed], text=True, capture_output=True, env=env)

        result = against()
        self.assertEqual(result.returncode == 0, supported, result.stderr)
        if supported:
            self.assertIn("the bundle and component fingerprints match", result.stdout)
            self.assertIn("receipt from a Mac Studio, not a live build", result.stdout)
        edits = (
            ("starter_source_sha256", scaffold / "src/lib.rs", '"Starter"', '"Starter" '),
            ("cargo_lock_sha256", scaffold / "Cargo.lock", "[[package]]", "# changed\n[[package]]"),
            ("builder_pin_sha256", pin, "{", "{ "),
            ("wasm_std_tree_sha256", pin, hashlib.sha256(library).hexdigest(), "ab" * 32),
            ("builder_image", pin, "11" * 32, "12" * 32),
            ("elastos_version", self.root / "version", "1.0.0", "1.0.1"),
        )
        for name, path, old, new in edits:
            with self.subTest(changed=name):
                original = path.read_text()
                self.assertIn(old, original)
                path.write_text(original.replace(old, new, 1))
                result = against()
                path.write_text(original)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("the macOS receipt is stale", result.stderr)
                self.assertIn(f"  {name}: receipt ", result.stderr)
                self.assertIn("--out-receipt tools/capsule-builder/macos-receipt.json", result.stderr)
                self.assertEqual(calls.read_text(), "", "a stale receipt must stop the check before it builds")
                # A changed pin also changes the values read from it. Every other input stands alone.
                named = [line.split(":")[0].strip() for line in result.stderr.splitlines() if ": receipt " in line]
                self.assertEqual(named, [name] if path != pin or name == "builder_pin_sha256"
                                 else ["builder_pin_sha256", name])

    def test_committed_macos_receipt(self):
        repo = CHECK.parents[1]
        receipt = json.loads((repo / "tools/capsule-builder/macos-receipt.json").read_text())
        pin = (repo / "tools/capsule-builder/builder-pin.json").read_bytes()
        self.assertEqual((receipt["host_os"], receipt["host_arch"]), ("darwin", "arm64"))
        self.assertIn("Not a live CI build", receipt["note"])
        remake = "make the macOS receipt again: see scripts/cc2-cross-os-cid-check.sh"
        self.assertEqual(receipt["builder_pin_sha256"], hashlib.sha256(pin).hexdigest(), remake)
        for field in ("builder_image", "wasm_std_tree_sha256"):
            self.assertEqual(receipt[field], json.loads(pin)[field], remake)


if __name__ == "__main__":
    unittest.main()
