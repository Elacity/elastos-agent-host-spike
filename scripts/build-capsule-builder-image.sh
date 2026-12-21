#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# The first local build precedes publication of the builder_image digest.
python3 -I scripts/capsule-builder-recipe-test.py BuilderRecipe.test_recipe
builder=tools/capsule-builder
channel=$(python3 -I -c 'import json, sys; print(json.load(sys.stdin)["rust_channel"])' < "$builder/builder-pin.json")
image="elastos/capsule-builder:local-$channel-amd64"
docker buildx build --platform linux/amd64 --load --tag "$image" "$builder"

run=(docker run --rm --pull=never --platform linux/amd64 --network=none "$image")
version=$("${run[@]}" rustc --version)
if [[ "$version" != "rustc $channel "* ]]; then
    echo "Expected rustc $channel, got $version" >&2
    exit 1
fi
targets=$("${run[@]}" rustup target list --installed)
if ! grep -Fx wasm32-unknown-unknown <<< "$targets" > /dev/null; then
    echo "The builder is missing the wasm32-unknown-unknown target" >&2
    exit 1
fi
printf 'Verified %s with %s and wasm32-unknown-unknown\n' "$image" "$version"
