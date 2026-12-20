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

BUILD_META="$(python3 - "$MANIFEST" "$ROOT" <<'PY'
import hashlib
import json
import pathlib
import sys

manifest_path = pathlib.Path(sys.argv[1])
root = pathlib.Path(sys.argv[2])


def reject_duplicates(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise SystemExit(f"manifest has duplicate JSON key {key!r}")
        result[key] = value
    return result


sys.path.insert(0, str(root / "scripts"))
import standard_app_bundle_budget as budget

raw = budget.read_regular_file(manifest_path, f"{manifest_path}: capsule.json")
digest = hashlib.sha256(raw).hexdigest()
try:
    manifest_text = raw.decode("utf-8")
except UnicodeDecodeError as err:
    raise SystemExit(f"{manifest_path}: cannot read capsule.json: {err}") from err
manifest = json.loads(manifest_text, object_pairs_hook=reject_duplicates)
if not isinstance(manifest, dict):
    raise SystemExit("manifest must be a JSON object")

wits = {
    "elastos:bus@v1": root / "elastos/wit/elastos-bus-v1.wit",
    "elastos:bus@2.0.0": root / "elastos/wit-bus-v2/elastos-bus-v2.wit",
}

role = manifest.get("role")
if role not in ("shell", "app", "viewer", "provider"):
    raise SystemExit(f"manifest role {role!r} must be one of: app, provider, shell, viewer")
if manifest.get("type") != "wasm":
    raise SystemExit("manifest type must be wasm")
if manifest.get("runtime_abi") != "elastos.component/v1":
    raise SystemExit("manifest runtime_abi must be elastos.component/v1")
contract = manifest.get("bus_contract")
if contract not in wits:
    raise SystemExit(f"manifest bus_contract {contract!r} must be one of: {', '.join(sorted(wits))}")
if manifest.get("execution") != "component":
    raise SystemExit("manifest execution must be component")

entrypoint = manifest.get("entrypoint")
if not isinstance(entrypoint, str) or not entrypoint.endswith(".component.wasm"):
    raise SystemExit("component manifest must name a .component.wasm entrypoint")
if (
    entrypoint.startswith("/")
    or "\\" in entrypoint
    or "\0" in entrypoint
    or "\t" in entrypoint
    or "\n" in entrypoint
    or "\r" in entrypoint
    or (len(entrypoint) >= 2 and entrypoint[1] == ":" and entrypoint[0].isalpha())
):
    raise SystemExit("component entrypoint must stay within the capsule directory")
raw_parts = entrypoint.split("/")
is_bus_v2_standard_app = contract == "elastos:bus@2.0.0" and role in ("app", "viewer")
if is_bus_v2_standard_app:
    parts = list(raw_parts)
    if len(parts) > 1 and parts[-1] == "":
        parts = parts[:-1]
    parts = [part for part in parts if part != "."]
    if not parts or any(part in ("", ".", "..") for part in parts):
        raise SystemExit("component entrypoint must stay within the capsule directory")
    entry_parts = parts
else:
    if ".." in raw_parts:
        raise SystemExit("component entrypoint must stay within the capsule directory")
    entry_parts = [part for part in raw_parts if part not in ("", ".")]
    if not entry_parts:
        raise SystemExit("component entrypoint must stay within the capsule directory")
normalized_entrypoint = "/".join(entry_parts)

wit_path = wits[contract]
wit_hash = hashlib.sha256(wit_path.read_bytes()).hexdigest()
declared = manifest.get("wit_world_sha256")
if declared != wit_hash:
    raise SystemExit(f"manifest wit_world_sha256 {declared!r} does not match {wit_hash} for {contract}")

print(f"{normalized_entrypoint}\t{contract}\t{digest}")

PY
)"
# Entrypoint, contract and digest come from the same capsule.json bytes.
# Guarded by test_build_component_capsule_reads_manifest_once_before_cargo.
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

# Fail closed before compiling if any existing segment along OUT_DIR/$ENTRYPOINT
# is a symlink or has an invalid file type.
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
BUILD_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/elastos-component-build.XXXXXX")"
trap 'rm -rf "$BUILD_ROOT"' EXIT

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

python3 - "$STAGED_COMPONENT" "$ROOT" "$HOME" <<'PY'
import pathlib
import sys

artifact = pathlib.Path(sys.argv[1])
data = artifact.read_bytes()
for forbidden in (sys.argv[2].encode(), sys.argv[3].encode()):
    if forbidden and forbidden in data:
        raise SystemExit(f"{artifact} contains an unremapped host path")
PY

# PERF-1: Bus v2 app/viewer bundles must stay within standard_app_bundle_mib.
# Source-home and release builds documents through this script, not capsule build.
# Check the staged component before promoting into OUT_DIR so an oversized build
# never writes or clobbers OUT_DIR/$ENTRYPOINT or prints a digest.
# Refuse a rewritten manifest first: the helper measures the current
# capsule.json, while promotion still writes the entrypoint captured above.
# Guarded by test_build_component_capsule_refuses_a_manifest_changed_during_build.
python3 - "$MANIFEST" "$MANIFEST_SHA256" "$ENTRYPOINT" "$ROOT" <<'PY'
import hashlib
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(sys.argv[4]) / "scripts"))
import standard_app_bundle_budget as budget

path = pathlib.Path(sys.argv[1])
expected = sys.argv[2]
entrypoint = sys.argv[3]
raw = budget.read_regular_file(path, f"{path}: capsule.json")
if hashlib.sha256(raw).hexdigest() != expected:
    raise SystemExit(
        f"{path}: capsule.json changed during the build; refusing to write {entrypoint}"
    )
PY
python3 "$ROOT/scripts/standard_app_bundle_budget.py" \
    "$CAPSULE_DIR" "$ROOT" "$STAGED_COMPONENT" "$BUILD_ROOT"

python3 - "$STAGED_COMPONENT" "$OUT_DIR" "$ENTRYPOINT" <<'PY'
import hashlib
import os
import pathlib
import secrets
import stat
import sys

staged = pathlib.Path(sys.argv[1])
out_dir = pathlib.Path(sys.argv[2])
entrypoint = sys.argv[3]

parts = entrypoint.split("/")
if (
    not parts
    or entrypoint.startswith("/")
    or "\\" in entrypoint
    or "\0" in entrypoint
    or any(part in ("", ".", "..") for part in parts)
):
    raise SystemExit(f"{out_dir}: component entrypoint {entrypoint!r} must stay within the output directory")

out_dir.mkdir(parents=True, exist_ok=True)
out_root = out_dir.resolve()
cursor = out_root
for part in parts[:-1]:
    cursor = cursor / part
    try:
        meta = cursor.lstat()
    except FileNotFoundError:
        os.mkdir(cursor, 0o755)
        meta = cursor.lstat()
    if stat.S_ISLNK(meta.st_mode):
        raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must not be a symlink")
    if not stat.S_ISDIR(meta.st_mode):
        raise SystemExit(f"{out_dir}: entrypoint {entrypoint} has a non-directory parent")

dest = cursor / parts[-1]


def check_dest() -> None:
    try:
        meta = dest.lstat()
    except FileNotFoundError:
        return
    if stat.S_ISLNK(meta.st_mode):
        raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must not be a symlink")
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit(f"{out_dir}: entrypoint {entrypoint} must be a regular file")


check_dest()
data = staged.read_bytes()
tmp_path = cursor / f".component-stage-{os.getpid()}-{secrets.token_hex(6)}.tmp"
flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
if hasattr(os, "O_NOFOLLOW"):
    flags |= os.O_NOFOLLOW
fd = os.open(tmp_path, flags, 0o644)
promoted = False
try:
    with os.fdopen(fd, "wb") as handle:
        handle.write(data)
    check_dest()
    os.replace(tmp_path, dest)
    promoted = True
finally:
    if not promoted:
        try:
            os.unlink(tmp_path)
        except FileNotFoundError:
            pass

print(f"{hashlib.sha256(data).hexdigest()}  {out_dir / entrypoint}")
PY
