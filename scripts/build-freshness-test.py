"""Use a miniature checkout. The shell function stands in for Cargo and always fails."""
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest


class BuildFreshness(unittest.TestCase):
    def test_helper_launch_uses_the_target_of_its_build(self):
        # Inspect the commands only. These scripts must run on a browser test host.
        for smoke in ("vm-runtime-relay", "vm-guest-control-bridge", "local-exit-orphan-cleanup",
                      "native-proxy-engine", "glide-wallet", "runtime-proxy", "wallet-bridge", "native-youtube"):
            source = Path(__file__).with_name(f"browser-{smoke}-smoke.sh").read_text()
            builds = re.findall(r"^cargo build .*?elastos/tools/([\w-]+)/Cargo.toml(.*)$", source, re.M)
            self.assertEqual(len(builds), 2 if smoke == "native-youtube" else 1)
            for name, options in builds:
                with self.subTest(smoke=smoke, name=name):
                    target = re.search(r'--target-dir "(\$\w+)"', options)
                    self.assertIsNotNone(target)
                    self.assertIn(f'"{target[1]}/debug/{name}"', source)
                    self.assertNotIn(f"{name}/target/debug/{name}", source)

    def test_existing_outputs_still_go_through_cargo(self):
        for folder, name, args in [
            ("elastos", "elastos", ["--runtime"]),
            ("capsules/chain-provider", "chain-provider", ["--capsule", "chain-provider"]),
        ]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                scripts = root / "scripts"
                scripts.mkdir()
                for file in ("build.sh", "resolve-binary.sh"):
                    shutil.copyfile(Path(__file__).with_name(file), scripts / file)
                project = root / folder
                old = project / "target/release" / name
                old.parent.mkdir(parents=True)
                old.write_text("old")
                (project / "Cargo.toml").write_text("changed")
                result = subprocess.run(["/bin/bash", "-c", """
                    cargo() { echo "simulated cargo $*"; return 17; }
                    source scripts/build.sh "$@"
                """, "test", *args], cwd=root, env={"HOME": scratch, "PATH": "/usr/bin:/bin"},
                    text=True, capture_output=True, timeout=5)
                self.assertIn("simulated cargo build", result.stdout, result.stderr)
                self.assertEqual(result.returncode, 17, result.stderr)


class InstalledInputs(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        root = self.root = Path(scratch.name)
        scripts = root / "scripts"
        scripts.mkdir()
        shutil.copyfile(Path(__file__).with_name("ci-installed-journeys.sh"), scripts / "ci-installed-journeys.sh")
        # The first consumer of each journey stops here. Only the input checks run.
        (scripts / "component-worker-install-smoke.py").write_text("raise SystemExit(42)")
        self.helpers = ("ipfs-provider", "webspace-provider", "net-provider", "exit-provider",
                        "content-block-graph-provider", "browser-engine-adapter")
        (scripts / "helper-box-acceptance.py").write_text(
            f"REQUIRED = {self.helpers!r}\nif __name__ == '__main__': raise SystemExit(42)")
        (scripts / "install-source-home-runtime.py").write_text(
            "def source_identity(root): return dict(commit='a', tree='b', clean=True)")
        (scripts / "ci-installed-journeys.py").write_text(
            "import hashlib\ndef digest(path): return hashlib.sha256(path.read_bytes()).hexdigest()")
        data = self.data = root / ("Library/Application Support/elastos" if sys.platform == "darwin" else ".local/share/elastos")
        self.target = root / "target/release"
        self.target.mkdir(parents=True)
        (data / "bin").mkdir(parents=True)
        (data / "receipts").mkdir()
        self.worker = "elastos-component-worker"
        self.doc = data / "capsules/documents/documents.component.wasm"
        self.doc.parent.mkdir(parents=True)
        self.doc.write_bytes(b"current")
        sha = "sha256:" + hashlib.sha256(b"current").hexdigest()
        programs = (self.worker, "localhost-provider", "did-provider", *self.helpers)
        for name in ("elastos", *programs):
            (data / "bin" / name).write_bytes(b"current")
            (self.target / name).write_bytes(b"current")
        manifest = {"external": {name: {"platforms": {"local": {"checksum": sha}}} for name in programs},
                    "capsules": {"documents": {"entrypoint_sha256": sha}}}
        manifest["external"]["did-provider"]["platforms"]["local"]["install_path"] = "bin/did-provider"
        self.manifest = data / "components.json"
        self.manifest.write_text(json.dumps(manifest))
        self.receipt = data / "receipts/source-home-installation.json"
        self.receipt.write_text(json.dumps({
            "platform": "local", "source": dict(commit="a", tree="b", clean=True),
            "runtime": dict(built_sha256=sha, installed_sha256=sha, parity=True),
            "components_sha256": "sha256:" + hashlib.sha256(self.manifest.read_bytes()).hexdigest()}))

    def check_inputs(self, journey, stale):
        env = dict(PATH=f"{Path(sys.executable).parent}:/usr/bin:/bin", CI_SOURCE_HOME=str(self.root),
                   RUNNER_TEMP=str(self.root), CARGO_TARGET_DIR=str(self.target.parent))
        result = subprocess.run(["/bin/bash", "scripts/ci-installed-journeys.sh", journey], cwd=self.root,
                                env=env, capture_output=True, text=True, timeout=5)
        if stale:
            self.assertIn("differs", result.stderr)
            self.assertNotIn(result.returncode, (0, 42))
        else:
            self.assertEqual(result.returncode, 42, result.stderr)

    def test_worker_checks_both_copies_and_the_source_before_use(self):
        self.check_inputs("app-worker", False)
        for path in (self.target / self.worker, self.data / "bin" / self.worker, self.target / "elastos",
                     self.data / "bin/elastos", self.data / "bin/localhost-provider",
                     self.data / "bin/did-provider", self.manifest, self.receipt):
            with self.subTest(path=path.name):
                original = path.read_bytes()
                path.write_bytes(original.replace(b'"tree": "b"', b'"tree": "c"') if path == self.receipt else b"old")
                self.check_inputs("app-worker", True)
                path.write_bytes(original)

    def test_documents_checks_the_component_before_use(self):
        self.check_inputs("documents", False)
        self.doc.write_bytes(b"old")
        self.check_inputs("documents", True)

    def test_documents_checks_helpers_before_the_fixture_replaces_checksums(self):
        for name in (*self.helpers, "localhost-provider", "did-provider"):
            with self.subTest(name=name):
                path = self.data / "bin" / name
                path.write_bytes(b"old")
                try:
                    self.check_inputs("documents", True)
                finally:
                    path.write_bytes(b"current")


if __name__ == "__main__":
    unittest.main()
