#!/usr/bin/env bash
# Rebuilds the bus-v2 conformance fixture from its committed sources in a
# scratch directory and compares the result byte for byte with the committed
# component. Any drift between the committed sources and the committed
# artifact fails the check.
#
# The wasm bytes depend on the producing Rust toolchain build, so the byte
# comparison only runs when the local rustc matches the toolchain recorded in
# the fixture's built-by.txt. A different toolchain fails closed with the
# honest reason instead of reporting a source drift that does not exist.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUSTC_BIN="${RUSTC_BIN:-rustc}"

# The paid app links elastos-common, so its bytes change with code it does not
# use and with the build machine. Its record names the inputs that decide what
# it does. This part needs no toolchain and runs on every machine.
for name in bus-v2-paid bus-v2-witnessed; do
    PAID="$ROOT/elastos/tests/fixtures/components/$name"
    if ! python3 "$ROOT/scripts/paid-fixture-inputs.py" "$name" | cmp -s - "$PAID/built-from.txt"; then
        echo "$name fixture drift: its files no longer match the committed record" >&2
        echo "run $PAID/build.sh and commit the refreshed component and built-from.txt" >&2
        exit 1
    fi
    echo "$name fixture: the committed record matches its inputs (see its stated limit)"
done

FIXTURE="$ROOT/elastos/tests/fixtures/components/bus-v2"

[[ -f "$FIXTURE/capsule.json" ]] || { echo "missing $FIXTURE/capsule.json" >&2; exit 1; }
[[ -f "$FIXTURE/Cargo.toml" ]] || { echo "missing $FIXTURE/Cargo.toml" >&2; exit 1; }

ENTRYPOINT="$(python3 - "$FIXTURE/capsule.json" <<'PY'
import json
import pathlib
import sys

manifest = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
entrypoint = manifest.get("entrypoint")
if not isinstance(entrypoint, str) or not entrypoint:
    raise SystemExit("fixture manifest names no entrypoint")
print(entrypoint)
PY
)"
[[ -f "$FIXTURE/$ENTRYPOINT" ]] || {
    echo "missing committed fixture component $FIXTURE/$ENTRYPOINT" >&2
    exit 1
}

# Toolchain identity gate. The record names the rustc build that produced the
# committed component bytes; this check compares byte for byte only on that
# toolchain.
RECORDED_TOOLCHAIN="$(cat "$FIXTURE/built-by.txt" 2>/dev/null || true)"
LOCAL_TOOLCHAIN="$("$RUSTC_BIN" --version --verbose 2>/dev/null || true)"
if [[ -z "$RECORDED_TOOLCHAIN" ]]; then
    echo "bus-v2 fixture: missing $FIXTURE/built-by.txt; the drift check refuses to guess which toolchain produced the committed component" >&2
    exit 1
fi
if [[ "$LOCAL_TOOLCHAIN" != "$RECORDED_TOOLCHAIN" ]]; then
    {
        echo "bus-v2 fixture: the committed component was built by a different Rust toolchain, so this machine cannot compare the bytes byte for byte."
        echo "recorded in built-by.txt:"
        echo "$RECORDED_TOOLCHAIN"
        echo "this machine (rustc --version --verbose):"
        echo "$LOCAL_TOOLCHAIN"
        echo "The wasm output depends on the producing toolchain build. Refresh the committed component and built-by.txt together on one toolchain:"
        echo "  scripts/build-component-capsule.sh elastos/tests/fixtures/components/bus-v2"
        echo "  rustc --version --verbose > elastos/tests/fixtures/components/bus-v2/built-by.txt"
        echo "and run this check on that same toolchain. This is not a source-drift finding."
    } >&2
    exit 1
fi

SCRATCH="$(mktemp -d "$ROOT/elastos/tests/fixtures/components/.bus-v2-drift.XXXXXX")"
trap 'rm -rf "$SCRATCH"' EXIT

# The fixture's WIT path is relative to the capsule directory, so the scratch
# copy sits at the same depth as the fixture. Copy the build inputs only: the
# committed component and any build output must never feed the rebuild.
for entry in "$FIXTURE"/*; do
    base="$(basename "$entry")"
    case "$base" in
        "$ENTRYPOINT"|target) continue ;;
    esac
    cp -R "$entry" "$SCRATCH/$base"
done

echo "rebuilding the bus-v2 fixture from committed sources"
"$ROOT/scripts/build-component-capsule.sh" "$SCRATCH"

if ! cmp -s "$SCRATCH/$ENTRYPOINT" "$FIXTURE/$ENTRYPOINT"; then
    echo "bus-v2 fixture drift: $FIXTURE/$ENTRYPOINT does not match a rebuild of the committed sources" >&2
    echo "run scripts/build-component-capsule.sh $FIXTURE and commit the refreshed component" >&2
    exit 1
fi
echo "bus-v2 fixture matches a rebuild of the committed sources"
