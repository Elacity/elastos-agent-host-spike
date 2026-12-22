#!/usr/bin/env python3
"""Run after cargo build --locked --release -p elastos-server -p elastos-component-worker -p shell in elastos/."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKER = "elastos-component-worker"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "elastos/target")).resolve()


class WorkerInstall(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="worker Home ")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name).resolve()
        data = "Library/Application Support" if sys.platform == "darwin" else ".local/share"
        self.data = self.home / data / "elastos"
        self.env = dict(PATH=os.environ["PATH"], HOME=str(self.home), TMPDIR=str(self.home),
                        XDG_DATA_HOME=str(self.home / ".local/share"),
                        CARGO_TARGET_DIR=str(TARGET), ELASTOS_NODE_BIN=shutil.which("node"),
                        RUSTUP_HOME=os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")))
        self.built = TARGET / "release" / WORKER
        self.installed = self.data / "bin" / WORKER
        self.manifest = self.data / "components.json"

    def command(self, *args, stdin="", expected=0, timeout=30, **env):
        # One foreground group at a time. The worker's 5 s frame wait fits inside 30 s.
        with subprocess.Popen(args, cwd=ROOT, env={**self.env, **env}, start_new_session=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True) as child:
            try:
                output, error = child.communicate(stdin, timeout=timeout)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                raise
            self.assertEqual(child.returncode, expected, error + output)
            return error if expected else output

    def test_a_command_that_hangs_is_ended_at_its_deadline(self):
        with self.assertRaises(subprocess.TimeoutExpired):
            self.command("/bin/sleep", "2", timeout=1)

    def setup_cli(self, manifest, *args):
        return self.command(TARGET / "release/elastos", "setup", *args,
                            ELASTOS_COMPONENTS_MANIFEST=str(manifest))

    def status(self, expected, manifest=None):
        listing = self.setup_cli(manifest or self.manifest, "--list")
        rows = [line.split()[:2] for line in listing.splitlines() if line.split()[1:2] == [WORKER]]
        self.assertEqual(rows, [[f"[{expected}]", WORKER]])
        print(f"[{expected}] {WORKER}")
        return listing

    def test_worker_missing_source(self):
        # A same-named capsule and a warm Cargo output cannot replace the worker crate.
        shadow = self.home / "capsules" / WORKER
        shadow.mkdir(parents=True)
        (shadow / "Cargo.toml").touch()
        error = self.command("/bin/bash", "-c", r"""
            source scripts/publish-release.sh
            cd "$HOME"
            SKIP_BUILD=true
            RELEASE_PREPARE_LOCKED=true
            build_support_binary "$worker" host
        """, worker=WORKER, expected=1)
        self.assertIn(f"Source directory not found for support asset '{WORKER}'", error)
        (self.data / "bin").mkdir(parents=True)
        error = self.command("/bin/bash", "-c", r"""
            source scripts/setup-source-home.sh
            ROOT="$HOME"
            install_source_home_binary "$worker"
        """, worker=WORKER, expected=1)
        self.assertEqual(error.strip(), f"source-home binary manifest not found for {WORKER}")
        self.assertFalse(self.installed.exists())

    def test_worker_install(self):
        template = ROOT / "components.json"
        listing = self.status("available", template)
        platform = listing.split("Platform: ")[1].splitlines()[0]
        manifest = json.loads(template.read_text())
        self.assertEqual(manifest["profiles"]["home"]["components"].count(WORKER), 1)
        self.assertNotIn(WORKER, manifest["capsules"])
        component = manifest["external"][WORKER]
        self.assertNotIn("provider_runtime", component)
        self.assertEqual(component["install_path"], f"bin/{WORKER}")
        for key in ("linux-amd64", "linux-arm64", "darwin-arm64"):
            info = component["platforms"][key]
            self.assertEqual(info["install_path"], f"bin/{WORKER}")
            self.assertEqual(info["release_path"], f"{WORKER}-{key}")

        # Use the actual release builder with its already-built input.
        release = json.loads(self.command("/bin/bash", "-c", r"""
            source scripts/publish-release.sh
            printf '%s\n' "${SUPPORT_BINARY_ASSETS[@]}" | grep -Fx "$worker" >/dev/null
            test "$(resolve_capsule_dir "$worker")" = "elastos/crates/$worker"
            SKIP_BUILD=true
            RELEASE_PREPARE_LOCKED=true
            updates=$(stage_support_binary '{}' "$worker" "$HOME" "$platform" "$platform" '' false)
            stamp_direct_assets "$platform" "$updates"
        """, worker=WORKER, platform=platform))
        info = release["external"][WORKER]["platforms"][platform]
        digest = "sha256:" + hashlib.sha256(self.built.read_bytes()).hexdigest()
        self.assertEqual(info["checksum"], digest)
        self.assertEqual(info["size"], self.built.stat().st_size)
        self.assertEqual(info["install_path"], f"bin/{WORKER}")
        self.assertEqual(info["release_path"], f"{WORKER}-{platform}")
        # Use a local transport for this one unsigned release artifact.
        info.update(strategy="local-copy", source=str(self.home / info["release_path"]))
        release["schema"] = manifest["schema"]
        selected = [name for name in manifest["profiles"]["home"]["components"] if name in release["external"]]
        release["profiles"] = {"home": {"components": selected}}
        release_path = self.home / "components.json"
        release_path.write_text(json.dumps(release))
        self.setup_cli(release_path)
        self.verify_install(digest, platform)
        self.installed.unlink()
        self.status("available")
        error = self.verify_checksum(expected=1)
        self.assertEqual(error.strip(), f"[installed-provider-verify] missing installed binary for {WORKER}: {self.installed}")

        # Narrow the source stamp to the worker and the mandatory shell.
        self.command("/bin/bash", "-c", r"""
            source scripts/setup-source-home.sh
            test "$(source_home_binary_manifest_path "$worker")" = "$ROOT/elastos/crates/$worker/Cargo.toml"
            SOURCE_HOME_BINARY_NAMES_JSON=$(jq -ce --arg w "$worker" 'map(select(. == $w)) |
                select(. == [$w])' <<< "$SOURCE_HOME_BINARY_NAMES_JSON")
            APP_CAPSULES_JSON='[]'
            install -m 755 "$CARGO_TARGET_DIR/release/shell" "$DATA_DIR/bin/shell"
            install_source_home_binary "$worker"
            stamp_source_home_components_manifest
        """, worker=WORKER)
        stamped = json.loads(self.manifest.read_text())
        self.assertIn(WORKER, stamped["profiles"]["source-home"]["components"])
        self.verify_install(digest, platform)
        with self.installed.open("r+b") as f:
            first = f.read(1)[0]
            f.seek(0)
            f.write(bytes([first ^ 1]))
        self.status("stale")
        error = self.verify_checksum(expected=1)
        self.assertEqual(error.splitlines()[0], f"[installed-provider-verify] checksum mismatch for {WORKER}")
        # Reapplying Home support must replace the stale file and restore its pin.
        self.setup_cli(release_path)
        self.verify_install(digest, platform)

    def verify_checksum(self, expected=0):
        return self.command("/bin/bash", "scripts/installed-provider-verify.sh", "--require-verified",
                            WORKER, ELASTOS_DATA_DIR=str(self.data), expected=expected)

    def verify_install(self, digest, platform):
        info = json.loads(self.manifest.read_text())["external"][WORKER]["platforms"][platform]
        self.assertEqual(info["checksum"], digest)
        self.assertEqual(info["size"], self.built.stat().st_size)
        self.assertEqual("sha256:" + hashlib.sha256(self.installed.read_bytes()).hexdigest(), digest)
        self.status("installed")
        print(self.verify_checksum().strip())
        self.assertEqual(self.command(self.installed, stdin='{"op":"launch_verified"}\n'),
                         '{"ready":true}\n')
        print(f"{platform} {digest} ready=true")


if __name__ == "__main__":
    unittest.main()
