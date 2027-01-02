#!/usr/bin/env bash
# Builds the engine for the sealed app and holds it against the program it was
# made from. GBA_ENGINE_HARNESS names a harness that is built already.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
cargo test --locked
if [[ -z "${GBA_ENGINE_HARNESS:-}" ]]; then
    target="${CARGO_TARGET_DIR:-$PWD/harness/target}"
    cargo build --locked --release --target wasm32-unknown-unknown --manifest-path harness/Cargo.toml --target-dir "$target"
    export GBA_ENGINE_HARNESS="$target/wasm32-unknown-unknown/release/gba_engine_harness.wasm"
fi
node --test compare.test.mjs
