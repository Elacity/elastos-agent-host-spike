#!/usr/bin/env python3
"""An app of Home that is one byte over the limit is not built for a release, and the words say what is large."""
import json
import os
from pathlib import Path
from runpy import run_path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
SIZE = run_path(str(ROOT / "scripts/app-size.py"))
LIMIT = 2 * 1024 * 1024


class AppSize(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.app = Path(self.folder.name).resolve() / "notes"
        for name in ("icons", "modules", "src", "target"):
            (self.app / name).mkdir(parents=True)
        self.card = json.dumps({"execution": "component", "entrypoint": "notes.component.wasm", "icon": "icons"})
        (self.app / "capsule.json").write_text(self.card)
        (self.app / "icons/icon-64.png").write_bytes(b"i" * 1000)
        (self.app / "modules/part.wasm").write_bytes(b"m" * 2000)
        self.room = LIMIT - len(self.card) - 3000

    def asked(self, *words):
        done = subprocess.run([sys.executable, str(ROOT / "scripts/app-size.py"), *map(str, words)], capture_output=True, text=True)
        return done.returncode, done.stderr

    def test_the_limit_is_the_one_of_the_gate(self):
        gate = run_path(str(ROOT / "scripts/perf-gate.py"))
        self.assertEqual((SIZE["limit"](), gate["limits"]()["package"]), (LIMIT, LIMIT))

    def test_a_finished_app_is_weighed_with_every_file(self):
        program = self.app / "notes.component.wasm"
        program.write_bytes(b"w" * self.room)
        self.assertEqual(self.asked(self.app), (0, ""))
        (self.app / "extra").write_bytes(b"x")
        code, said = self.asked(self.app)
        self.assertEqual(code, 1)
        self.assertIn("notes is too large: its files have 2,097,153 bytes together, 1 more than the 2,097,152 bytes", said)
        self.assertLess(said.index("notes.component.wasm"), said.index("modules/part.wasm"))

    def test_of_a_source_folder_only_what_home_installs_counts(self):
        (self.app / "src/lib.rs").write_bytes(b"s" * LIMIT)
        (self.app / "target/old").write_bytes(b"t" * LIMIT)
        program = Path(self.folder.name) / "made.wasm"
        program.write_bytes(b"w" * self.room)
        self.assertEqual(self.asked("--built", program, self.app), (0, ""))
        program.write_bytes(b"w" * (self.room + 1))
        code, said = self.asked("--built", program, self.app)
        self.assertEqual(code, 1)
        self.assertIn("notes.component.wasm 2,09", said)

    def test_the_emulator_counts_its_shipped_notices_before_packaging(self):
        folder = ROOT / "capsules/gba-emulator"
        with tempfile.TemporaryDirectory() as temp:
            program = Path(temp) / "gba-emulator.component.wasm"
            program.write_bytes(b"program")
            sizes = SIZE["files"](folder, program)
            for notice in ("UPSTREAM.md", "MPL-2.0.txt"):
                self.assertEqual(sizes[notice], (folder / "engine" / notice).stat().st_size)
            self.assertEqual(sizes[program.name], len(b"program"))

    def test_an_app_that_cannot_be_read_is_not_called_small(self):
        for words in ((self.app / "nowhere",), ("--built", self.app / "nowhere", self.app), ()):
            self.assertNotEqual(self.asked(*words)[0], 0, words)

    def test_a_release_weighs_what_it_packs_and_packs_nothing_too_large(self):
        """The packing step of the release itself, with the program that it puts into Terminal."""
        source = (ROOT / "scripts/publish-release.sh").read_text()
        names = ("capsule_manifest_field", "build_packaged_capsule_archive")
        functions = "\n".join(name + "() {" + source.split(name + "() {", 1)[1].split("\n}\n", 1)[0] + "\n}\n" for name in names)
        (self.app / "capsule.json").write_text(json.dumps(dict(json.loads(self.card), type="wasm")))
        renderer = Path(self.folder.name) / "renderer"
        renderer.write_bytes(b"r" * 1000)
        renderer.chmod(0o755)
        script = functions + """
die() { echo "$*" >&2; exit 1; }
resolve_capsule_dir() { echo "$SOURCE"; }
stage_wasm_capsule() { mkdir -p "$3"; printf '{}' > "$3/capsule.json"; head -c "$SIZE" /dev/zero > "$3/home.wasm"; }
create_capsule_tar() { echo packed > "$1"; }
build_packaged_capsule_archive any home-cli "$RENDERER"
"""
        for size, code in ((LIMIT - 1002, 0), (LIMIT - 1001, 1)):
            with tempfile.TemporaryDirectory() as made:
                done = subprocess.run(["bash", "-euc", script], cwd=ROOT, capture_output=True, text=True, env={
                    **os.environ, "TMPDIR": made, "SOURCE": str(self.app), "SIZE": str(size), "RENDERER": str(renderer)})
                self.assertEqual((done.returncode, "home-cli is too large" in done.stderr), (code, bool(code)), done.stderr)
                self.assertEqual((Path(made) / "support-assets-any/home-cli.tar.gz").exists(), not code)

    def test_a_refused_component_build_leaves_the_earlier_program(self):
        """The size check runs after the new program is written. A refusal must not take the earlier one away."""
        self.check_component_build()

    def check_component_build(self):
        capsule = Path(self.folder.name) / "documents"
        capsule.mkdir()
        for name in ("capsule.json", "Cargo.toml"):
            (capsule / name).write_bytes((ROOT / "capsules/documents" / name).read_bytes())
        (capsule / "icons").mkdir()
        for size in (32, 64, 128, 256):
            (capsule / f"icons/icon-{size}.png").write_bytes(
                (ROOT / f"capsules/documents/icons/icon-{size}.png").read_bytes())
        earlier = capsule / "documents.component.wasm"
        room = LIMIT - sum(path.stat().st_size for path in (capsule / "capsule.json", *capsule.glob("icons/*.png")))
        earlier.write_bytes(b"earlier-program")
        tools = Path(self.folder.name) / "tools"
        tools.mkdir()
        (tools / "rustc").write_text("#!/bin/sh\necho /rust\n")
        (tools / "cargo").write_text("""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
if args[:1] == ["metadata"]:
    manifest = Path(args[args.index("--manifest-path") + 1]).resolve()
    json.dump({"packages": [{"manifest_path": str(manifest),
        "targets": [{"name": "documents", "crate_types": ["cdylib"]}]}]}, sys.stdout)
    raise SystemExit(0)
if args[:1] == ["build"]:
    target = Path(os.environ["CARGO_TARGET_DIR"]) / "wasm32-unknown-unknown/release"
    target.mkdir(parents=True, exist_ok=True)
    (target / "documents.wasm").write_bytes(b"core")
    raise SystemExit(0)
if args[:1] == ["run"]:
    Path(args[args.index("--") + 2]).write_bytes(b"n" * int(os.environ["PROGRAM_BYTES"]))
    raise SystemExit(0)
raise SystemExit("unexpected cargo " + " ".join(args))
""")
        for name in ("cargo", "rustc"):
            (tools / name).chmod(0o755)
        env = {**os.environ, "CARGO_BIN": str(tools / "cargo"), "RUSTC_BIN": str(tools / "rustc")}
        for key in ("CARGO_TARGET_DIR", "COMPONENT_CAPSULE_OUT_DIR", "ELASTOS_SIGN_KEY_FILE"):
            env.pop(key, None)

        def build(size):
            return subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"), str(capsule)],
                                  capture_output=True, text=True, env=dict(env, PROGRAM_BYTES=str(size)))

        done = build(room + 1)
        self.assertNotEqual(done.returncode, 0, done.stderr)
        self.assertIn("too large", done.stderr)
        self.assertIn("1 more than", done.stderr)
        self.assertEqual(earlier.read_bytes(), b"earlier-program")
        # A refusal writes nothing even if the output went elsewhere. Prove the destination on success too.
        done = build(room)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(earlier.read_bytes(), b"n" * room)

    def test_a_refused_component_build_ignores_the_caller_s_build_folders(self):
        """A caller's CARGO_TARGET_DIR or COMPONENT_CAPSULE_OUT_DIR must not take part in this test."""
        shared = Path(self.folder.name) / "shared-target"
        marker = shared / "wasm32-unknown-unknown/release/documents.wasm"
        marker.parent.mkdir(parents=True)
        marker.write_bytes(b"real-compiled-program")
        elsewhere = Path(self.folder.name) / "elsewhere"
        elsewhere.mkdir()
        planted = {"CARGO_TARGET_DIR": str(shared), "COMPONENT_CAPSULE_OUT_DIR": str(elsewhere),
                   "ELASTOS_SIGN_KEY_FILE": str(Path(self.folder.name) / "missing-key")}
        with mock.patch.dict(os.environ, planted):
            self.check_component_build()
        self.assertEqual(marker.read_bytes(), b"real-compiled-program")
        self.assertEqual(list(elsewhere.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
