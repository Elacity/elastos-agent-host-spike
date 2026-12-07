#!/usr/bin/env python3
"""Build Documents with both entry points across distinct source locations.

Run under the repository's heavy-build lease after building the Runtime CLI.
Each Cargo child inherits explicit offline mode. An optional evidence directory
retains components and command receipts; source copies and build outputs expire
with this test.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path, default=ROOT / "elastos/target/debug/elastos")
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    runtime = args.runtime.resolve(strict=True)
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0")
    env = dict(os.environ, CARGO_NET_OFFLINE="true", RUNTIME=str(runtime), CARGO_INCREMENTAL="0")
    hashes = {}
    with tempfile.TemporaryDirectory(prefix=".component-parity-", dir=ROOT) as home_tmp, \
            tempfile.TemporaryDirectory(prefix="component-parity-") as outside_tmp:
        home = Path(home_tmp) / "control"
        outside = Path(outside_tmp) / "checkout"
        for checkout in (home, outside):
            for name in filter(None, files):
                source = ROOT / name
                destination = checkout / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, destination, follow_symlinks=False)
        alias = outside
        # macOS exposes /private/tmp through /tmp. On other hosts, create a
        # separate alias to exercise raw versus canonical caller paths.
        if str(outside).startswith("/private/tmp/"):
            alias = Path(str(outside).replace("/private/tmp/", "/tmp/", 1))
        else:
            alias = Path(outside_tmp) / "alias"
            alias.symlink_to(outside, target_is_directory=True)
        cases = [("cli-home", ROOT, False), ("cli-control", home, False),
                 ("cli-tmp-alias", alias, False), ("cli-tmp-canonical", outside.resolve(), False),
                 ("shell-home", ROOT, True), ("shell-tmp", outside, True)]
        receipts = []
        for name, checkout, shell in cases:
            capsule = checkout / "capsules/documents"
            component = capsule / "documents.component.wasm"
            previous = component.read_bytes() if component.exists() else None
            command = (["bash", str(checkout / "scripts/build-component-capsule.sh")]
                       if shell else [str(runtime), "build-capsule"]) + [str(capsule)]
            try:
                result = subprocess.run(command, cwd=checkout, env=env, capture_output=True, check=False)
                if args.evidence:
                    args.evidence.mkdir(parents=True, exist_ok=True)
                    (args.evidence / f"{name}-r5c.log").write_bytes(result.stdout + result.stderr)
                assert result.returncode == 0, (name, result.stderr.decode(errors="replace"))
                data = component.read_bytes()
                for path in (checkout, checkout.resolve()):
                    assert str(path).encode() not in data, f"{name} leaked {path}"
                hashes[name] = hashlib.sha256(data).hexdigest()
                receipts.append({"name": name, "command": command, "sha256": hashes[name], "bytes": len(data)})
                if args.evidence:
                    (args.evidence / f"documents-{name}-r5c.component.wasm").write_bytes(data)
            finally:
                if previous is None:
                    component.unlink(missing_ok=True)
                else:
                    component.write_bytes(previous)
        assert len(set(hashes.values())) == 1, hashes
        if args.evidence:
            (args.evidence / "parity-r5c.json").write_text(json.dumps(receipts, indent=2) + "\n")
        print(json.dumps(hashes, indent=2))


if __name__ == "__main__":
    main()
