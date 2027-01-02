#!/bin/bash
# Build the club's program: WebAssembly that imports nothing. Its file names no
# folder of this computer. The program goes to target/readers_club.wasm.
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd ../.. && pwd -P)
export RUSTFLAGS="--remap-path-prefix=$root=/elastos --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$(rustc --print sysroot)=/rust"
cargo build --release --locked --target wasm32-unknown-unknown
mkdir -p target
built=${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/readers_club.wasm
[ "$built" -ef target/readers_club.wasm ] || cp "$built" target/readers_club.wasm
echo "Built $(pwd)/target/readers_club.wasm"
