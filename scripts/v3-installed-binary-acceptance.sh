#!/usr/bin/env bash
# Which v3 checks really work in the program people install? This installs a release build of `elastos`
# in clean temporary Homes and tries the 15 paths of the v3 plan there. No test-only features.
#
# PLUG YOUR TEST IN: edit scripts/v3-acceptance/path-NN-*.py for your path. Nothing else.
#   1. `with Case("YOUR-CHECK") as case:` then `with case.check("YOUR-CHECK") as proven:`.
#   2. `home = case.home().install().start(); home.enrol()` gives a signed Home with an owner and a passkey.
#   3. Do what a user does, with the installed program only: home.run(...), home.post(...), and
#      home.open_from_launcher(...) for an app that a person opens (home.launch(cid) is the developer's way).
#   4. Call `proven("what works")` once, at the end: the only way to PASS, and only if the installed program was used.
#      A failed `assert` is FAIL and must mean the product did wrong. `raise NotConnected("why")`; a wait that runs
#      out is NO RESULT. To prove a refusal use home.refused(bundle, signature, "the_refusal_code").
#   5. Try it: scripts/v3-installed-binary-acceptance.sh --bin DIR --path 4
#
# Usage: v3-installed-binary-acceptance.sh [--tree DIR] [--bin DIR] [--path N]... [--out DIR] [--require-all]
#   --tree DIR     the checkout to build and test (default: this one). Its own path files are used when it has them
#   --bin DIR      programs that are already built, for trying a test out. Nobody can tell which source made
#                  them, so the table names no commit and closes no check (default: build them with cargo)
#   --out DIR      where v3-acceptance.json and v3-acceptance.txt go (default: target/v3-acceptance)
#   --private FILE what the tests saw, in full. Never commit or upload it; refused in CI
#   V3_START=home  in front of the command starts Home as a person does, with `elastos home --browser`. Only that
#                  closes a check; one path at a time on a machine. Without it: `elastos gateway`, the quick way
#   --require-all  exit 1 unless every check passes. Without it the table only reports: exit 0.
set -euo pipefail
umask 077
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="" built=0 tree="$root" out="$root/target/v3-acceptance" paths=() require=()
usage() { sed -n '2,24p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }
while (( $# )); do
  case "$1" in
    --tree) tree="$(cd "$2" && pwd)"; shift 2 ;;
    --private) require+=(--private "$2"); shift 2 ;;
    --bin) bin="$(cd "$2" && pwd)"; shift 2 ;;
    --path) paths+=(--path "$2"); shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --require-all) require+=(--require-all); shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
if [[ -z "$bin" ]]; then
  target="${CARGO_TARGET_DIR:-$tree/target}"
  [[ "$target" == /* ]] || target="$PWD/$target"
  # From inside the tested tree: cargo and rustup read their settings from the current folder, and the build
  # folder in .cargo/config.toml must be this tree's own, never one that another tree also builds in.
  # What git says before the build. run.py compares it with what git says before and after the tests.
  V3_COMMIT="$(V3_BUILT=1 V3_TREE="$tree" python3 "$root/scripts/v3-acceptance/run.py" --source)"
  export V3_COMMIT
  # The programs of this build only: the files Cargo names itself, in a folder that starts empty.
  mkdir -p "$target"
  bin="$(mktemp -d "$target/v3-programs-XXXXXX")"
  build() {
    (cd "$tree/$1" && CARGO_TARGET_DIR="$target" cargo build --locked --release \
      --message-format=json-render-diagnostics "${@:2}") | python3 "$root/scripts/v3-acceptance/run.py" --collect "$bin"
  }
  build elastos -p elastos-bundle-identity --bin bundle-cid
  # The shipped program with its default features, then every helper components.json gives a Home.
  build elastos -p elastos-server --bin elastos
  build elastos -p elastos-component-worker -p shell -p localhost-provider
  for provider in $(python3 -c 'import json, sys
for name, entry in json.load(open(sys.argv[1]))["external"].items():
    if entry.get("provider_runtime"): print(name)' "$tree/components.json"); do
    if [[ -f "$tree/capsules/$provider/Cargo.toml" ]]; then build "capsules/$provider"; fi
  done
  built=1
fi
[[ -x "$bin/bundle-cid" ]] || { echo "bundle-cid is missing in $bin; build it with -p elastos-bundle-identity" >&2; exit 2; }
[[ -x "$bin/elastos" ]] || { echo "elastos is missing in $bin" >&2; exit 2; }
export V3_BUILT="$built" V3_TREE="$tree" V3_BIN="$bin" V3_REAL_HOME="$HOME"
exec python3 "$root/scripts/v3-acceptance/run.py" --out "$out" ${paths[@]+"${paths[@]}"} ${require[@]+"${require[@]}"}
