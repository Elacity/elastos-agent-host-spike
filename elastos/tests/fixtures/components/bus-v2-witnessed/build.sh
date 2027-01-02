#!/usr/bin/env bash
set -euo pipefail

FIXTURE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$FIXTURE_DIR/../../../../.." && pwd)"

"$ROOT/scripts/build-component-capsule.sh" "$FIXTURE_DIR"
# An app built somewhere else, as a test does, leaves the committed record alone.
if [[ -z "${COMPONENT_CAPSULE_OUT_DIR:-}" ]]; then
    python3 "$ROOT/scripts/paid-fixture-inputs.py" bus-v2-witnessed > "$FIXTURE_DIR/built-from.txt"
    rustc --version --verbose > "$FIXTURE_DIR/built-by.txt"
fi
