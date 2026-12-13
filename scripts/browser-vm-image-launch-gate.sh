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
server=$(cargo test --manifest-path "$elastos" -p elastos-server --features browser-vm-joined-launch --lib --no-run --message-format=json | pick elastos_server true)
test -f "$adapter" && test -f "$supervisor" && test -f "$parser" && test -f "$server"
export ELASTOS_TEST_ADAPTER_BIN="$adapter" ELASTOS_TEST_VZ_SUPERVISOR="$supervisor"
export ELASTOS_TEST_VZ_PARSER="$parser" ELASTOS_TEST_SERVER_LIB_EXE="$server"
log=$(mktemp)
cargo test --manifest-path "$elastos" -p elastos-server --features browser-vm-joined-launch --test browser_vm_joined_launch -- --exact joined_browser_vm_launch --nocapture | tee "$log"
grep -q "test result: ok. 1 passed; 0 failed;" "$log"
