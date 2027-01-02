#!/usr/bin/env bash
# Maya takes her things from Ben's Home to her own. Three installed Homes on this computer, each in a folder of its own.
#
#   examples/move-home/try.sh                people do it in real browsers, and pictures of each step are kept
#   examples/move-home/try.sh --by-hand      the Homes run, and you click yourself
#   --bin DIR                                programs that are built already (elastos, bundle-cid and the helpers)
set -euo pipefail
umask 077
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
bin="" hand=()
while (( $# )); do
  case "$1" in
    --bin) bin="$(cd "$2" && pwd)"; shift 2 ;;
    --by-hand) hand=(--by-hand); shift ;;
    *) sed -n '2,6p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
  esac
done
if [[ -z "$bin" ]]; then
  # The programs of this checkout, built as scripts/v3-installed-binary-acceptance.sh builds its quick ones.
  bin="$root/target/move-home-programs"
  mkdir -p "$bin"
  build() {
    (cd "$root/$1" && cargo build --locked --release --message-format=json-render-diagnostics "${@:2}") \
      | V3_TREE="$root" python3 "$root/scripts/v3-acceptance/run.py" --collect "$bin"
  }
  build elastos -p elastos-bundle-identity --bin bundle-cid
  build elastos -p elastos-server --bin elastos
  build elastos -p elastos-component-worker -p localhost-provider
  for provider in $(python3 -c 'import json, sys
print(*(name for name, entry in json.load(open(sys.argv[1]))["external"].items() if entry.get("provider_runtime")))' \
    "$root/components.json"); do
    if [[ -f "$root/capsules/$provider/Cargo.toml" ]]; then build "capsules/$provider"; fi
  done
fi
export V3_BIN="$bin" V3_TREE="$root"
exec python3 "$root/examples/move-home/homes.py" ${hand[@]+"${hand[@]}"}
