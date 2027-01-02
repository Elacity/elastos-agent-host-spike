#!/usr/bin/env bash
# Builds the programs of a Home and shows two Homes on this computer talking: see README.md.
# What stands behind the command goes to show.py, for example --write.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
mkdir -p "$CARGO_TARGET_DIR"
bin="$(mktemp -d "$CARGO_TARGET_DIR/same-computer-programs-XXXXXX")"
trap 'rm -rf "$bin"' EXIT
build() {
  (cd "$root/$1" && cargo build --locked --release --message-format=json-render-diagnostics "${@:2}") |
    python3 "$root/scripts/v3-acceptance/run.py" --collect "$bin"
}
build elastos -p elastos-server --bin elastos
build elastos -p elastos-bundle-identity --bin bundle-cid
build elastos -p elastos-component-worker -p localhost-provider
for provider in $(python3 -c 'import json, sys
print(*(name for name, entry in json.load(open(sys.argv[1]))["external"].items() if entry.get("provider_runtime")))' \
  "$root/components.json"); do
  if [[ -f "$root/capsules/$provider/Cargo.toml" ]]; then build "capsules/$provider"; fi
done
python3 "$root/examples/same-computer/show.py" --bin "$bin" "$@"
