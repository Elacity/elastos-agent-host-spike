#!/usr/bin/env bash
# Is every committed Cargo.lock up to date with its Cargo.toml, and the paid test app's
# record with its files? A crate that gains a dependency changes the lock files of up to 20
# apps, examples and lab programs, and each of them otherwise fails in a job of its own,
# after minutes of compiling.
#
# It compiles nothing and writes nothing. Cargo reads the package index (46 MB without a
# cache, 16 to 36 seconds for 66 lock files); without a network and that index it fails.
set -euo pipefail
cd "$(dirname "$0")/.."

out="$(mktemp -d "${TMPDIR:-/tmp}/check-lock-files.XXXXXX")"
trap 'rm -rf "$out"' EXIT
export CARGO_NET_RETRY=5 CARGO_TERM_COLOR=never OUT="$out"

# --workspace changes nothing but what the manifests ask for, and --locked refuses even that.
check() {
  local folder
  folder="$(dirname "$1")"
  if [[ -f "$folder/Cargo.toml" ]] \
      && cargo update --workspace --locked --manifest-path "$folder/Cargo.toml" > "$OUT/$2.log" 2>&1; then
    echo "$1" > "$OUT/$2.ok"
  else
    { echo "OUTDATED or unreadable: $1"; grep -vE '^ *(Updating|Blocking|note:)' "$OUT/$2.log" | sed -n 1,4p || true; } > "$OUT/$2.red"
  fi
}
export -f check

# The vendored crates are members of no build; nobody resolves their lock files.
listing="$(git ls-files '*Cargo.lock' | grep -v '^elastos/vendor/')"
count="$(wc -l <<< "$listing" | tr -d ' ')"
awk '{ print $0; print NR }' <<< "$listing" | tr '\n' '\0' | xargs -0 -n 2 -P 4 bash -c 'check "$@"' check

red=0
for file in "$out"/*.red; do
  [[ -e "$file" ]] || continue
  red=$((red + 1))
  cat "$file" >&2
done
passed="$(find "$out" -name '*.ok' | wc -l | tr -d ' ')"
if (( red > 0 )); then
  echo "$red of $count lock files are not up to date. In each folder: cargo update --workspace" >&2
fi
record=elastos/tests/fixtures/components/bus-v2-paid/built-from.txt
if ! python3 -I scripts/paid-fixture-inputs.py | cmp -s - "$record"; then
  echo "OUTDATED: $record. Build the app again with its build.sh, which writes the record" >&2
  red=$((red + 1))
fi
(( red == 0 && passed == count && count > 0 )) || exit 1
echo "$count lock files and the paid test app's record are up to date."
