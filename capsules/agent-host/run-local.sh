#!/usr/bin/env bash
# Run the agent-host guest inside the Runtime's Wasmtime, in this process.
# Does not start `elastos serve` and does not open ~/Library/Application Support/elastos.
set -euo pipefail

HOST_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${HOST_DIR}/../.." && pwd)"

"${HOST_DIR}/build.sh"
cd "${REPO_ROOT}/elastos"
cargo test -p elastos-compute --lib agent_host_imports_only_the_bus_and_does_nothing_without_a_grant -- --ignored
