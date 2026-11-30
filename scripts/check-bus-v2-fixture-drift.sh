#!/usr/bin/env bash
# Rebuilds the bus-v2 conformance fixture from its committed sources in a
# scratch directory and compares the result byte for byte with the committed
# component. Any drift between the committed sources and the committed
# artifact fails the check.
#
# Usage: scripts/check-bus-v2-fixture-drift.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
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
