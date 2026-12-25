#!/usr/bin/env bash
# Build this checkout's elastos on an Apple Silicon Mac, run the whole CC-2 check with it and
# write tools/capsule-builder/macos-receipt.json. Needs Rust 1.95.0 with the wasm32 target, a
# running Docker or Podman that can run linux/amd64, and the image pinned in builder-pin.json.
# It pulls no image and commits nothing.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s) $(uname -m)" != "Darwin arm64" ]]; then
    echo "The macOS receipt must be made on an Apple Silicon Mac" >&2
    exit 1
fi
work=$(mktemp -d)  # A few small files. The system clears its temporary folder.
(cd elastos && cargo build --locked -p elastos-server --bin elastos)
cli=$(cd elastos && cargo metadata --locked --no-deps --format-version 1 |
    python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/debug/elastos
(cd "$work" && "$cli" init cc2-app --type bus2 > /dev/null)
cargo fetch --locked --manifest-path "$work/cc2-app/Cargo.toml"
scripts/cc2-cross-os-cid-check.sh build --elastos "$cli" --scaffold "$work/cc2-app" --out-receipt "$work/receipt.json"
# Replace the committed receipt only after every check passed.
mv "$work/receipt.json" tools/capsule-builder/macos-receipt.json
echo "CC-2: wrote tools/capsule-builder/macos-receipt.json. Review and commit it."
echo "KIT-1: the apps of path 15 have a record too, scripts/v3-acceptance/kit_sealed.json. Run paths 11 and 15 as well."
