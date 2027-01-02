#!/usr/bin/env bash
set -euo pipefail

HELLO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${HELLO_DIR}/../.." && pwd)"
MANIFEST="${HELLO_DIR}/capsule.json"
PACKAGES="${REPO_ROOT}/elastos/wit/packages"

python3 -I "${REPO_ROOT}/examples/capsule-kit/scripts/check-manifest.py" \
  "${MANIFEST}" "${PACKAGES}" hello

cargo fmt --manifest-path "${HELLO_DIR}/Cargo.toml" -- --check
cargo test --locked --manifest-path "${HELLO_DIR}/Cargo.toml"
cargo clippy --locked --manifest-path "${HELLO_DIR}/Cargo.toml" --all-targets -- -D warnings
"${REPO_ROOT}/scripts/build-component-capsule.sh" "${HELLO_DIR}"
test -f "${HELLO_DIR}/hello.component.wasm"

echo "hello capsule verification: OK"
