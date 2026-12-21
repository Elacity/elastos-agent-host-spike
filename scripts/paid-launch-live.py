"""Run the signed paid resident test on the build host, under its build lease."""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKSPACE = ROOT / "elastos"
TEST = "bundle_start_tests::paid_live::paid_resident_binds_home_device"


def run(*args, cwd=WORKSPACE, timeout=1800, **env):
    # Bound each build separately. The live run has 1200 s for two 545 s
    # managed checks and cleanup. ProviderBridge owns its provider groups.
    with subprocess.Popen(args, cwd=cwd, env={**os.environ, **env},
                          start_new_session=True, stdout=subprocess.PIPE, text=True) as child:
        try:
            output, _ = child.communicate(timeout=timeout)
        except BaseException:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            raise
        if child.returncode:
            raise RuntimeError(f"{args[0]} failed ({child.returncode})\n{output}")
        return output


def guest(directory):
    # Build a variant of the existing conformance crate, away from the
    # checked-in signed fixtures. Use the product WIT and verifier.
    source = WORKSPACE / "tests/fixtures/components/bus-v2"
    (directory / "src").mkdir()
    (directory / "wit").symlink_to(WORKSPACE / "wit-bus-v2")
    shutil.copy(WORKSPACE / "crates/elastos-server/tests/fixtures/paid_guest.rs",
                directory / "src/lib.rs")
    shutil.copy(source / "Cargo.lock", directory)
    manifest = (source / "Cargo.toml").read_text()
    (directory / "Cargo.toml").write_text(manifest + f"""
[dependencies.elastos-common]
path = "{WORKSPACE}/crates/elastos-common"
[dependencies.capsule-kit-guest]
path = "{ROOT}/examples/capsule-kit/guest"
default-features = false
[dependencies.serde_json]
version = "1"
""")
    run("cargo", "build", "--offline", "--release", "--target",
        "wasm32-unknown-unknown", cwd=directory)


class PaidLaunch(unittest.TestCase):
    def test_paid_resident_verifies_home_proof(self):
        target = Path(os.environ["CARGO_TARGET_DIR"])
        if not target.is_absolute() or ROOT in (target.resolve(), *target.resolve().parents):
            self.fail("Choose an external CARGO_TARGET_DIR")
        target = target.resolve()
        os.environ["CARGO_BUILD_BUILD_DIR"] = str(target / "build")
        with tempfile.TemporaryDirectory() as scratch:
            home = Path(scratch).resolve()
            guest(home)
            for name in ("chain-provider", "wallet-provider"):
                run("cargo", "build", "--locked", cwd=ROOT / "capsules" / name)
            run("cargo", "build", "--locked", "-p", "elastos-server", "--bin", "elastos")
            artifacts = run("cargo", "test", "--locked", "-p", "elastos-server",
                            "--lib", "--no-run", "--message-format=json")
            binary, = [item["executable"] for item in map(json.loads, artifacts.splitlines())
                       if item.get("executable") and item["profile"]["test"]]
            isolated = dict(HOME=str(home), XDG_DATA_HOME=str(home / "data"))
            config = run(target / "debug/elastos", "config", "set", "dev_mode", "false",
                         timeout=30, **isolated)
            path = Path(config.strip().split("Set dev_mode in ")[1]).resolve()
            self.assertIn(home, path.parents)
            result = run(binary, "--exact", TEST, "--nocapture", timeout=1200,
                         ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR=str(path.parent),
                         ELASTOS_TEST_PAID_TARGET=str(target), **isolated)
            print(result)
            self.assertIn("1 passed", result)
            self.assertIn("Paid item 7 verified in WASM", result)


if __name__ == "__main__":
    unittest.main()
