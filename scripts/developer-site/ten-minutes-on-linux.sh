#!/usr/bin/env bash
# The ten minutes of docs/developers/start.md on a Linux computer of your own, on a clean machine there. It copies the
# committed files, builds elastos with its worker, and runs ten_minutes.py. The receipt comes back.
#
#   scripts/developer-site/ten-minutes-on-linux.sh HOST [--programs DIR] [--rust installed] [--out FILE]
#
#   HOST            a name for ssh; that account needs Rust to build with, python3, and 12 GB for the first build
#   --programs DIR  programs on HOST that are already built, in place of a build. The receipt holds their digests
#   --rust installed  use the Rust of HOST, when it has no way out to rust-lang.org
#   --out FILE      where the receipt goes here (default: target/ten-minutes-HOST.json)
#
# It writes into ~/elastos-build/ten-minutes on HOST and leaves the build there for the next time. The test works in a
# folder of its own in ~/.cache, which it removes.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
usage() { sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }
[[ $# -gt 0 && "$1" != -* ]] || { usage >&2; exit 2; }
host="$1" programs="" out="" rust=(); shift
[[ "$host" =~ ^[A-Za-z0-9][A-Za-z0-9._@-]*$ ]] || { echo "not a name for ssh: $host" >&2; exit 2; }
while (( $# )); do
  case "$1" in
    --programs) programs="$2"; shift 2 ;;
    --rust) [[ "$2" == installed ]] || { usage >&2; exit 2; }; rust=(--rust installed); shift 2 ;;
    --out) out="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
[[ -z "$programs" || "$programs" =~ ^[A-Za-z0-9._/~-]+$ ]] || { echo "not a folder: $programs" >&2; exit 2; }
out="${out:-$root/target/ten-minutes-$host.json}"
[[ -z "$(git -C "$root" status --porcelain)" ]] || { echo "commit first: the receipt names a commit" >&2; exit 2; }
commit="$(git -C "$root" rev-parse HEAD)"
there="elastos-build/ten-minutes/$commit"
remote() { ssh -o BatchMode=yes -o ServerAliveInterval=30 "$host" "$@"; }

remote "mkdir -p '$there/tree' && tar -xf - -C '$there/tree'" < <(git -C "$root" archive "$commit")
if [[ -z "$programs" ]]; then
  programs="$there/programs"
  # The program that people install, without features or hooks for tests. As in the nightly run of the examples, only the
  # link time differs from a release. Only Cargo's own words name the files.
  remote bash -s "$there" <<'BUILD'
set -euo pipefail
umask 022  # an installer lets nobody else write to these files, and Home refuses them otherwise
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$HOME/elastos-build/ten-minutes/target" \
  CARGO_BUILD_BUILD_DIR="$HOME/elastos-build/ten-minutes/build"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$HOME/$1/tree"
[[ "$(df --output=avail -BG "$HOME" | tail -1 | tr -dc 0-9)" -ge 12 ]] || { echo "HOST has under 12 GB of free disk" >&2; exit 2; }
mkdir -p "$HOME/$1/programs"
source scripts/publish-release.sh
build_preview_worker
(cd elastos && nice -n 15 cargo build --locked --release --message-format=json-render-diagnostics -p elastos-server --bin elastos) |
  python3 scripts/v3-acceptance/run.py --collect "$HOME/$1/programs"
BUILD
fi
mkdir -p "$(dirname "$out")"
status=0
remote "cd '$there/tree' && PATH=\$HOME/.cargo/bin:\$PATH TEN_MINUTES_COMMIT=$commit python3 \
  scripts/developer-site/ten_minutes.py $(printf '%s' "$programs" | sed "s#^elastos-build#\$HOME/elastos-build#") \
  --receipt ../receipt.json ${rust[*]:-}" || status=$?
if [[ "$status" == 0 ]]; then
  remote "cat '$there/receipt.json'" > "$out"
  echo "receipt: $out"
fi
exit "$status"
