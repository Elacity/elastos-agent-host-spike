#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
  echo "browser vm joined launch gate requires darwin arm64" >&2
  exit 1
fi
pick() {
  jq -s --arg name "$1" --argjson test "$2" -r \
    'map(select(.reason=="compiler-artifact" and .target.name==$name and .executable!=null and .profile.test==$test)) | last.executable' \
    | grep -v '^null$'
}
elastos="$root/elastos/Cargo.toml"
adapter=$(cargo build --manifest-path "$root/capsules/browser-engine-adapter/Cargo.toml" --bin browser-engine-adapter --message-format=json | pick browser-engine-adapter false)
supervisor=$(cargo build --manifest-path "$elastos" -p elastos-vz --bin browser-vz-engine-supervisor --message-format=json | pick browser-vz-engine-supervisor false)
parser=$(cargo test --manifest-path "$elastos" -p elastos-vz --bin browser-vz-engine-supervisor --no-run --message-format=json | pick browser-vz-engine-supervisor true)
test -f "$adapter" && test -f "$supervisor" && test -f "$parser"
export ELASTOS_TEST_ADAPTER_BIN="$adapter" ELASTOS_TEST_VZ_SUPERVISOR="$supervisor"
export ELASTOS_TEST_VZ_PARSER="$parser"
log=$(mktemp)
trap 'rm -f "$log"' EXIT
cargo run --manifest-path "$elastos" -p elastos-server --features browser-vm-joined-launch --example joined_browser_vm_launch 2>&1 | tee "$log"
grep -q "joined browser vm launch: ok" "$log"
