#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_BIN="${CARGO_BIN:-cargo}"
RUSTC_BIN="${RUSTC_BIN:-rustc}"
CAPSULE_DIR="${1:-}"

if [[ -z "$CAPSULE_DIR" ]]; then
    echo "usage: $0 <capsule-directory>" >&2
    exit 2
fi

CAPSULE_DIR="$(cd "$CAPSULE_DIR" && pwd)"
MANIFEST="$CAPSULE_DIR/capsule.json"
CARGO_MANIFEST="$CAPSULE_DIR/Cargo.toml"
[[ -f "$CARGO_MANIFEST" ]] || { echo "missing $CARGO_MANIFEST" >&2; exit 1; }
[[ -f "$MANIFEST" ]] || { echo "missing $MANIFEST" >&2; exit 1; }

BUILD_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/elastos-component-build.XXXXXX")"
trap 'rm -rf "$BUILD_ROOT"' EXIT

# One Python snapshot reads capsule.json and the WIT once, then Cargo runs.
# Guarded by test_prepare_build_refuses_manifest_drift_before_during_and_after_cargo.
BUILD_META="$(python3 -I "$ROOT/scripts/standard_app_bundle_budget.py" \
    --prepare-build "$CAPSULE_DIR" "$ROOT" "$BUILD_ROOT")"
ENTRYPOINT="${BUILD_META%%$'\t'*}"
BUILD_META_REST="${BUILD_META#*$'\t'}"
BUS_CONTRACT="${BUILD_META_REST%%$'\t'*}"
MANIFEST_SHA256="${BUILD_META_REST#*$'\t'}"
[[ "$MANIFEST_SHA256" =~ ^[0-9a-f]{64}$ ]] || {
    echo "capsule.json digest from the component builder is not a SHA-256 hex digest" >&2
    exit 1
}

# Production builds write beside the sources. A test sets this so `cargo test`
# can componentize without rewriting the source tree.
OUT_DIR="${COMPONENT_CAPSULE_OUT_DIR:-$CAPSULE_DIR}"

python3 - "$OUT_DIR" "$ENTRYPOINT" <<'PY'
import pathlib
import stat
import sys

out_dir = pathlib.Path(sys.argv[1])
entrypoint = sys.argv[2]
try:
    out_meta = out_dir.lstat()
except FileNotFoundError:
    out_meta = None
if out_meta is not None:
    if stat.S_ISLNK(out_meta.st_mode) and not out_dir.exists():
        raise SystemExit(f"{out_dir}: output directory must not be a dangling symlink")
    if not out_dir.is_dir():
        raise SystemExit(f"{out_dir}: output directory must be a directory")
    cursor = out_dir.resolve()
    parts = entrypoint.split("/")
    for index, part in enumerate(parts):
        cursor = cursor / part
        is_leaf = index == len(parts) - 1
        try:
            meta = cursor.lstat()
        except FileNotFoundError:
            break
        if stat.S_ISLNK(meta.st_mode):
            raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must not be a symlink")
        if is_leaf:
            if not stat.S_ISREG(meta.st_mode):
                raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must be a regular file")
        elif not stat.S_ISDIR(meta.st_mode):
            raise SystemExit(f"{out_dir}: entrypoint {entrypoint} has a non-directory parent")
PY

TARGET_NAME="$($CARGO_BIN metadata \
    --no-deps \
    --format-version 1 \
    --manifest-path "$CARGO_MANIFEST" \
    | python3 -c '
import json
import pathlib
import sys

manifest = pathlib.Path(sys.argv[1]).resolve()
packages = [
    package
    for package in json.load(sys.stdin)["packages"]
    if pathlib.Path(package["manifest_path"]).resolve() == manifest
]
if len(packages) != 1:
    raise SystemExit("component Cargo package not found in metadata")
targets = [
    target for target in packages[0]["targets"] if "cdylib" in target["crate_types"]
]
if len(targets) != 1:
    raise SystemExit("component crate must expose exactly one cdylib target")
print(targets[0]["name"].replace("-", "_"))
' "$CARGO_MANIFEST")"

TARGET="wasm32-unknown-unknown"

RUST_SYSROOT="$($RUSTC_BIN --print sysroot)"
REMAP_FLAGS="--remap-path-prefix=$HOME=/home/builder"
REMAP_FLAGS+=" --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
REMAP_FLAGS+=" --remap-path-prefix=$ROOT=/src/elastos-runtime"
REMAP_FLAGS+=" --remap-path-prefix=$RUST_SYSROOT=/rust"

export CARGO_INCREMENTAL=0
export SOURCE_DATE_EPOCH=0
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$REMAP_FLAGS"

CAPSULE_TARGET_DIR="${CARGO_TARGET_DIR:-$BUILD_ROOT/capsule}"
CARGO_TARGET_DIR="$CAPSULE_TARGET_DIR" "$CARGO_BIN" build \
    --locked \
    --manifest-path "$CARGO_MANIFEST" \
    --lib \
    --target "$TARGET" \
    --release

CORE_WASM="$CAPSULE_TARGET_DIR/$TARGET/release/$TARGET_NAME.wasm"
[[ -f "$CORE_WASM" ]] || { echo "missing built core module $CORE_WASM" >&2; exit 1; }

STAGED_COMPONENT="$BUILD_ROOT/staged.component.wasm"
COMPONENTIZE_ARGS=("$CORE_WASM" "$STAGED_COMPONENT")
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    COMPONENTIZE_ARGS+=("$BUS_CONTRACT")
fi
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$BUILD_ROOT/componentize}" "$CARGO_BIN" run \
    --quiet \
    --locked \
    --manifest-path "$ROOT/elastos/tools/componentize/Cargo.toml" \
    -- "${COMPONENTIZE_ARGS[@]}"

# Bounded regular-file scan of the staged component. Guarded by
# test_builder_scan_refuses_fifo_and_oversized_staged_component.
python3 -I "$ROOT/scripts/standard_app_bundle_budget.py" \
    --scan-staged "$STAGED_COMPONENT" "$ROOT" "$HOME"

# Promote only after the snapshot, budget and icon digests still match.
# Guarded by test_promote_build_refuses_icon_inflation_during_cargo.
python3 -I "$ROOT/scripts/standard_app_bundle_budget.py" \
    --promote-build "$CAPSULE_DIR" "$ROOT" "$BUILD_ROOT" "$STAGED_COMPONENT" "$OUT_DIR"
