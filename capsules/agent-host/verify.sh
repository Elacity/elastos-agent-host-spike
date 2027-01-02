#!/usr/bin/env bash
set -euo pipefail

HOST_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${HOST_DIR}/../.." && pwd)"
MANIFEST="${HOST_DIR}/capsule.json"
PACKAGES="${REPO_ROOT}/elastos/wit/packages"

python3 - "${MANIFEST}" "${PACKAGES}" <<'PY'
import hashlib
import json
import pathlib
import sys

manifest_path = pathlib.Path(sys.argv[1])
packages = pathlib.Path(sys.argv[2])
manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

expected = {
    "schema": "elastos.capsule/v1",
    "name": "agent-host",
    "role": "app",
    "type": "wasm",
    "runtime_abi": "elastos.component/v1",
    "execution": "component",
    "entrypoint": "agent-host.component.wasm",
}

for key, value in expected.items():
    actual = manifest.get(key)
    if actual != value:
        raise SystemExit(f"{manifest_path}: expected {key}={value!r}, got {actual!r}")

named = {
    name: hashlib.sha256((packages / folder / "package.wit").read_bytes()).hexdigest()
    for name, folder in (("elastos:core@0.1", "core-0.1"), ("elastos:ui@0.2", "ui-0.2"))
}
if manifest.get("wit_interfaces") != named:
    raise SystemExit(f"{manifest_path}: wit_interfaces is not {named}")
PY

cargo fmt --manifest-path "${HOST_DIR}/Cargo.toml" -- --check
cargo test --locked --manifest-path "${HOST_DIR}/Cargo.toml"
cargo clippy --locked --manifest-path "${HOST_DIR}/Cargo.toml" --all-targets -- -D warnings
"${REPO_ROOT}/scripts/build-component-capsule.sh" "${HOST_DIR}"
test -f "${HOST_DIR}/agent-host.component.wasm"

echo "agent-host capsule verification: OK"
