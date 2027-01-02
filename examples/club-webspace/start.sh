#!/bin/bash
# Walk through a whole stay of the readers' club, in a folder of its own.
# With ELASTOS set to an elastos program, nothing is compiled. Its elastos-component-worker lies beside it.
set -euo pipefail
cd "$(dirname "$0")"
program=fixtures/readers_club.wasm
[ -e target/readers_club.wasm ] && program=target/readers_club.wasm
export RUST_LOG=${RUST_LOG:-elastos_server=warn}  # the steps, without the log lines of Home
run=(webspace built try "$PWD/$program" --about "$PWD/about.json")
if [ -n "${ELASTOS:-}" ]; then
  exec "$ELASTOS" "${run[@]}"
fi
# The club's program runs in the closed process beside elastos, never in elastos itself.
target=${CARGO_TARGET_DIR:-../../elastos/target}
cargo build --quiet --locked --manifest-path ../../elastos/Cargo.toml --target-dir "$target" \
  -p elastos-server --bin elastos -p elastos-component-worker --bin elastos-component-worker
exec "$target/debug/elastos" "${run[@]}"
