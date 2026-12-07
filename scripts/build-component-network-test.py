#!/usr/bin/env python3
"""The shell builder preserves the caller's Cargo network policy."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class NetworkPolicy(unittest.TestCase):
    def test_caller_policy_reaches_cargo(self):
        for offline in (None, "true", "false"):
            with self.subTest(offline=offline), tempfile.TemporaryDirectory() as tmp:
                stub = Path(tmp) / "cargo"
                stub.write_text('''#!/usr/bin/env python3
import os, sys
if '--offline' in sys.argv or os.environ.get('CARGO_NET_OFFLINE') != os.environ.get('EXPECTED_OFFLINE'):
    sys.exit('builder changed caller network policy')
sys.exit('caller policy preserved')
''')
                stub.chmod(0o755)
                env = dict(os.environ, CARGO_BIN=str(stub))
                env.pop("CARGO_NET_OFFLINE", None)
                env.pop("EXPECTED_OFFLINE", None)
                if offline is not None:
                    env.update(CARGO_NET_OFFLINE=offline, EXPECTED_OFFLINE=offline)
                result = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"),
                                         str(ROOT / "lab/agent-conformance/probe")],
                                        env=env, capture_output=True, text=True, check=False)
                self.assertIn("caller policy preserved", result.stderr)
                self.assertNotIn("builder changed", result.stderr)

    def test_release_gate_runs_network_policy(self):
        release = (ROOT / "scripts/test-source-gate.sh").read_text().split("release() {", 1)[1].split("\n}", 1)[0]
        self.assertIn("python3 scripts/build-component-network-test.py", release)

    def test_bus_v1_uses_only_shallow_metadata_and_scopes_guest_flags(self):
        for capsule in ("examples/archive-viewer", "examples/docs-viewer",
                        "examples/photo-viewer", "lab/agent-conformance/probe"):
            with self.subTest(capsule=capsule), tempfile.TemporaryDirectory() as tmp:
                scratch = Path(tmp)
                stub = scratch / "cargo"
                stub.write_text('''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
manifest = pathlib.Path(args[args.index('--manifest-path') + 1])
if args[0] == 'metadata':
    if '--no-deps' not in args:
        sys.exit('Bus v1 requested full workspace metadata')
    if os.environ.get('RUSTFLAGS'):
        sys.exit('guest flags reached metadata')
    print(json.dumps({'packages': [{'manifest_path': str(manifest), 'source': None,
          'targets': [{'crate_types': ['cdylib'], 'name': 'guest'}]}]}))
elif args[0] == 'build':
    if str(pathlib.Path.cwd()) != os.environ['EXPECTED_CWD']:
        sys.exit('Bus v1 changed caller working directory')
    flags = os.environ.get('RUSTFLAGS', '')
    if not flags.startswith('-Dwarnings --cfg feature="network" --remap-path-prefix='):
        sys.exit('guest selectors were dropped')
    if os.environ.get('CARGO_BUILD_BUILD_DIR') != os.environ['EXPECTED_BUILD_DIR']:
        sys.exit('Bus v1 changed caller build directory')
    core = pathlib.Path(os.environ['CARGO_TARGET_DIR']) / 'wasm32-unknown-unknown/release/guest.wasm'
    core.parent.mkdir(parents=True, exist_ok=True)
    core.write_bytes(b'guest')
elif args[0] == 'run':
    if 'componentize' not in str(manifest):
        sys.exit('Bus v1 invoked Runtime staging')
    if os.environ.get('RUSTFLAGS'):
        sys.exit('guest flags reached componentize')
    core, component = args[args.index('--') + 1:]
    pathlib.Path(component).write_bytes(pathlib.Path(core).read_bytes())
else:
    sys.exit('unexpected Cargo call')
''')
                stub.chmod(0o755)
                env = dict(os.environ, CARGO_BIN=str(stub),
                           RUSTFLAGS='-Dwarnings --cfg feature="network"',
                           CARGO_BUILD_BUILD_DIR=str(scratch / "build"),
                           EXPECTED_BUILD_DIR=str(scratch / "build"),
                           EXPECTED_CWD=str(scratch.resolve()),
                           COMPONENT_CAPSULE_OUT_DIR=str(scratch / "out"))
                result = subprocess.run(["bash", str(ROOT / "scripts/build-component-capsule.sh"),
                                         str(ROOT / capsule)], cwd=scratch, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_all_cargo_calls_inherit_policy(self):
        source = (ROOT / "scripts/build-component-capsule.sh").read_text()
        self.assertNotIn("--offline", source)
        self.assertNotIn("CARGO_NET_OFFLINE=", source)


if __name__ == "__main__":
    unittest.main()
