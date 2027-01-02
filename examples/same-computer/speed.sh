#!/usr/bin/env bash
# Measures one call between two Homes on this computer, both ways: see README.md.
# Optimised like a release, with the checks of a developer build. Home's test parts, which an example carries, ask for those.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../../elastos"
cargo run --locked --config 'profile.speed.inherits="release"' --config 'profile.speed.debug-assertions=true' \
  --profile speed -p elastos-server --example same_computer_speed
