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

    def test_all_cargo_calls_inherit_policy(self):
        source = (ROOT / "scripts/build-component-capsule.sh").read_text()
        self.assertNotIn("--offline", source)
        self.assertNotIn("CARGO_NET_OFFLINE=", source)


if __name__ == "__main__":
    unittest.main()
