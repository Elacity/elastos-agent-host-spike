#!/usr/bin/env bash
# Builds the five programs of this example. Each one becomes a folder that its
# maker signs and an owner adds: the program and a capsule.json that names it.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
made="$here/target/wasm32-unknown-unknown/release"
parts="$here/target/parts"

for project in "$here" "$here/other-maker"; do
  cargo build --release --locked --target wasm32-unknown-unknown \
    --target-dir "$here/target" --manifest-path "$project/Cargo.toml"
done
for name in wall drawn shelf stuck warm-camera; do
  mkdir -p "$parts/$name"
  cargo run --quiet --locked --manifest-path "$root/elastos/tools/componentize/Cargo.toml" -- \
    "$made/${name//-/_}.wasm" "$parts/$name/$name.wasm"
  cat > "$parts/$name/capsule.json" <<JSON
{
  "schema": "elastos.capsule/v1",
  "name": "$name",
  "version": "0.1.0",
  "role": "content",
  "type": "data",
  "projections": ["content"],
  "entrypoint": "$name.wasm"
}
JSON
  echo "$parts/$name"
done
