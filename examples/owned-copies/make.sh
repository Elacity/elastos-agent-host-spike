#!/usr/bin/env bash
# Makes the little book and the dice cup as numbered copies, signed with your own publisher key. Nothing is published
# and no Home has to run. It needs this repository, Rust with wasm32-unknown-unknown, and an installed `elastos` with
# the switch on: elastos config set owned_copies true
# ELASTOS=<program> uses another program than the installed one; SHOWN=<name> makes <name>-book and <name>-dice.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
elastos="${ELASTOS:-elastos}"
shown_as="${SHOWN:-shown}"

# make <folder> <title> <what an owner may do>...
make() {
  local shown="$here/$shown_as-$1" from="$here/$1" title="$2"
  shift 2
  if [[ -d "$shown" ]]; then
    echo "$shown is there already. It keeps its edition, because the terms of an edition never change."
  else
    rm -rf "$shown.new"
    mkdir "$shown.new"
    cp -R "$from/Cargo.toml" "$from/Cargo.lock" "$from/capsule.json" "$from/src" "$shown.new/"
    "$elastos" capsule edition "$shown.new" --title "$title" "$@"
    mv "$shown.new" "$shown"
  fi
  mkdir -p "$shown/bundle"
  # The app is compiled after its edition has a name, because its own check compares that name.
  COMPONENT_CAPSULE_OUT_DIR="$shown/bundle" "$here/../../scripts/build-component-capsule.sh" "$shown"
  cp "$shown/capsule.json" "$shown/bundle/capsule.json"
  "$elastos" capsule sign "$shown/bundle"
}

make book "Four seasons" --copies 3 --price 5 --give --lend-days 14 --sell --maker-share 10
make dice "Dice cup" --copies 10 --price 2 --lend-days 7
echo "Both are signed. Get a copy of each: Marketplace, Your copies. Then examples/owned-copies/add.sh adds them to Home."
