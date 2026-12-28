#!/usr/bin/env bash
# Every test of the file store's helper, also those marked "ignored": they need the real,
# pinned Kubo and a built helper. The holder canary and the local pre-push gate run this.
# Usage: ipfs-provider-kubo-test.sh [<ipfs-provider> <kubo>]
# Without the two programs it builds the helper and gets Kubo itself, under target/.
# KUBO_INPUTS names a folder with Kubo's pinned inputs, for a machine that has them already.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
manifest=capsules/ipfs-provider/Cargo.toml

case $# in
  2) provider=$1 kubo=$2 ;;
  0)
    case "$(uname -s)-$(uname -m)" in
      Linux-x86_64) platform=linux-amd64 ;;
      Linux-aarch64) platform=linux-arm64 ;;
      Darwin-arm64) platform=darwin-arm64 ;;
      *) echo "there is no pinned Kubo for $(uname -s) $(uname -m)" >&2; exit 1 ;;
    esac
    # Folders of its own: a shared one can take another checkout's helper for this one's.
    export CARGO_TARGET_DIR="$PWD/target/ipfs-provider-kubo" CARGO_BUILD_BUILD_DIR="$PWD/target/ipfs-provider-kubo/build"
    cargo build --locked --release --manifest-path "$manifest"
    provider="$CARGO_TARGET_DIR/release/ipfs-provider"
    scripts/seed-kubo-cache.sh "${KUBO_INPUTS:-$CARGO_TARGET_DIR/kubo-inputs}" "$CARGO_TARGET_DIR/kubo" "$platform"
    kubo="$CARGO_TARGET_DIR/kubo/bin/kubo"
    ;;
  *) echo "usage: $0 [<ipfs-provider> <kubo>]" >&2; exit 2 ;;
esac
for program in "$provider" "$kubo"; do
  [[ "$program" == /* && -x "$program" ]] || { echo "not a program with its full path: $program" >&2; exit 1; }
done

# One test makes a repository with Kubo's own command and requires that it is private.
umask 077
export ELASTOS_TEST_KUBO="$kubo" ELASTOS_TEST_KUBO_PATH="$kubo" ELASTOS_TEST_IPFS_PROVIDER_PATH="$provider"
cargo test --locked --manifest-path "$manifest" --features kubo-integration -- --include-ignored
