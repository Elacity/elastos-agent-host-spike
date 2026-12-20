#!/usr/bin/env bash
set -euo pipefail
# Keep the key path out of tracing and the capsule's build environment.
set +x
if [[ -n "${ELASTOS_SIGN_KEY:-}${ELASTOS_PRIVATE_KEY:-}${ELASTOS_SIGNING_KEY:-}${ELASTOS_KEY:-}${SIGN_KEY:-}${PRIVATE_KEY:-}${SIGNING_KEY:-}" ]]; then
    echo "pass the signing key in a file with ELASTOS_SIGN_KEY_FILE" >&2
    exit 1
fi
if [[ ${ELASTOS_SIGN_KEY_FILE+x} && ( ! -f "${ELASTOS_SIGN_KEY_FILE:-}" || -L "${ELASTOS_SIGN_KEY_FILE:-}" ) ]]; then
    echo "choose a regular signing key file" >&2
    exit 1
fi
sign_file="${ELASTOS_SIGN_KEY_FILE:-}"
unset ELASTOS_SIGN_KEY_FILE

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
manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

wits = {
    "elastos:bus@v1": root / "elastos/wit/elastos-bus-v1.wit",
    "elastos:bus@2.0.0": root / "elastos/wit-bus-v2/elastos-bus-v2.wit",
}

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
if pathlib.PurePosixPath(entrypoint).is_absolute() or ".." in pathlib.PurePosixPath(entrypoint).parts:
    raise SystemExit("component entrypoint must stay within the capsule directory")

wit_path = wits[contract]
wit_hash = hashlib.sha256(wit_path.read_bytes()).hexdigest()
declared = manifest.get("wit_world_sha256")
if declared != wit_hash:
    raise SystemExit(f"manifest wit_world_sha256 {declared!r} does not match {wit_hash} for {contract}")

print(f"{entrypoint}\t{contract}")

PY
)"
ENTRYPOINT="${BUILD_META%%$'\t'*}"
BUS_CONTRACT="${BUILD_META#*$'\t'}"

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

# Production builds write beside the sources. A test sets this so `cargo test`
# can componentize without rewriting the source tree.
OUT_DIR="${COMPONENT_CAPSULE_OUT_DIR:-$CAPSULE_DIR}"
COMPONENTIZE_ARGS=("$CORE_WASM" "$OUT_DIR/$ENTRYPOINT")
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    COMPONENTIZE_ARGS+=("$BUS_CONTRACT")
fi
if [[ -n "$sign_file" ]]; then
    # Sign a bounded snapshot. Only validated names enter the argument list.
    module_names="$(python3 - "$MANIFEST" "$BUILD_ROOT" "$ROOT" "$HOME" "$RUST_SYSROOT" "${CARGO_HOME:-$HOME/.cargo}" <<'PY'
import json, os, pathlib, re, stat, sys

manifest = pathlib.Path(sys.argv[1])
stage = pathlib.Path(sys.argv[2]) / "modules"
root = manifest.parent / "modules"
def valid(name):
    return isinstance(name, str) and re.fullmatch(r"[A-Za-z0-9._-]{1,128}", name) and name.strip(".") == name and ".." not in name

name = json.loads(manifest.read_bytes()).get("name")
if not valid(name):
    raise SystemExit("invalid capsule module name")
print(name)
try:
    fd = os.open(root, os.O_DIRECTORY | os.O_NOFOLLOW)
except FileNotFoundError:
    sys.exit(0)
except OSError:
    raise SystemExit("modules must be a directory without links")
stage.mkdir()
forbidden = {os.fsencode(alias) for path in (manifest.parent, *sys.argv[2:]) if path
             for alias in (path, os.path.realpath(path))}
left = 64 * 1024 * 1024
names = []
with os.scandir(fd) as entries:
    for entry in entries:
        leaf = entry.name
        if not leaf.endswith(".wasm") or not valid(leaf[:-5]):
            raise SystemExit(f"invalid module file name: {leaf}")
        if len(names) == 32:
            raise SystemExit("too many module dependencies")
        if not entry.is_file(follow_symlinks=False):
            raise SystemExit(f"modules/{leaf} must be a regular file")
        with os.fdopen(os.open(leaf, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd), "rb") as f:
            if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                raise SystemExit(f"modules/{leaf} must be a regular file")
            data = f.read(left + 1)
        left -= len(data)
        if left < 0:
            raise SystemExit("bundle exceeds byte budget")
        if any(path in data for path in forbidden):
            raise SystemExit(f"module {leaf[:-5]} contains an unremapped host path")
        (stage / leaf).write_bytes(data)
        names.append(leaf[:-5])
for dep in sorted(names):
    print(dep)
PY
)"
    {
        read -r module_name
        COMPONENTIZE_ARGS+=("--sign-key-file=$sign_file" "--module-name=$module_name")
        while read -r dep; do
            COMPONENTIZE_ARGS+=("--module-dep=$dep=$BUILD_ROOT/modules/$dep.wasm")
        done
    } <<< "$module_names"
fi
mkdir -p "$OUT_DIR/$(dirname "$ENTRYPOINT")"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$BUILD_ROOT/componentize}" "$CARGO_BIN" run \
    --quiet \
    --locked \
    --manifest-path "$ROOT/elastos/tools/componentize/Cargo.toml" \
    -- "${COMPONENTIZE_ARGS[@]}"

python3 - "$OUT_DIR/$ENTRYPOINT" "$ROOT" "$HOME" <<'PY'
import hashlib
import pathlib
import sys

artifact = pathlib.Path(sys.argv[1])
data = artifact.read_bytes()
for forbidden in (sys.argv[2].encode(), sys.argv[3].encode()):
    if forbidden and forbidden in data:
        raise SystemExit(f"{artifact} contains an unremapped host path")
print(f"{hashlib.sha256(data).hexdigest()}  {artifact}")
PY
