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

# An app of ElastOS 2.0.2 names its one interface file. Every other app names each package that it uses.
wits = {"elastos:bus@v1": root / "elastos/wit/elastos-bus-v1.wit"}

if manifest.get("runtime_abi") != "elastos.component/v1":
    raise SystemExit("manifest runtime_abi must be elastos.component/v1")
contract = manifest.get("bus_contract")
pins = manifest.get("wit_interfaces", {})
if not isinstance(pins, dict):
    raise SystemExit("wit_interfaces must be an object")
if not pins and contract not in wits:
    raise SystemExit("the manifest must name its interfaces in wit_interfaces")
if manifest.get("execution") != "component":
    raise SystemExit("manifest execution must be component")

entrypoint = manifest.get("entrypoint")
if not isinstance(entrypoint, str) or not entrypoint.endswith(".component.wasm"):
    raise SystemExit("component manifest must name a .component.wasm entrypoint")
if pathlib.PurePosixPath(entrypoint).is_absolute() or ".." in pathlib.PurePosixPath(entrypoint).parts:
    raise SystemExit("component entrypoint must stay within the capsule directory")

if pins:
    packages = {"elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2", "elastos:ui@0.3": "ui-0.3",
                "elastos:modules@0.1": "modules-0.1", "elastos:messaging@0.1": "messaging-0.1",
                "elastos:home-view@0.1": "home-view-0.1", "elastos:webspace@0.1": "webspace-0.1",
                "elastos:carrier@0.1": "carrier-0.1", "elastos:access@0.1": "access-0.1"}
    if "elastos:core@0.1" not in pins or "bus_contract" in manifest or "wit_world_sha256" in manifest:
        raise SystemExit("pin core and omit the legacy contract and hash")
    for pin, digest in pins.items():
        if pin not in packages:
            raise SystemExit(f"unknown WIT package {pin}")
        # Apps of this release that have not moved yet name the earlier text.
        # Home refuses an app that mixes the two.
        texts = [root / "elastos/wit" / folder / packages[pin] / "package.wit" for folder in ("packages", "packages-earlier")]
        if digest not in [hashlib.sha256(path.read_bytes()).hexdigest() for path in texts]:
            raise SystemExit(f"incorrect WIT digest for {pin}")
    contract = "+".join(sorted(pins))
    print(f"{entrypoint}\t{contract}")
    sys.exit(0)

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
# Write beside the build, not over an earlier program: a refusal must leave that one.
BUILT="$BUILD_ROOT/$ENTRYPOINT"
mkdir -p "$(dirname "$BUILT")"
COMPONENTIZE_ARGS=("$CORE_WASM" "$BUILT")
if [[ "$BUS_CONTRACT" != "elastos:bus@v1" ]]; then
    COMPONENTIZE_ARGS+=("$BUS_CONTRACT")
fi
if [[ -n "$sign_file" ]]; then
    # The componentizer reads and signs the same bounded snapshot as capsule build.
    module_name="$(python3 - "$MANIFEST" <<'PYNAME'
import json, pathlib, re, sys

name = json.loads(pathlib.Path(sys.argv[1]).read_bytes()).get("name")
if not (isinstance(name, str) and re.fullmatch(r"[A-Za-z0-9._-]{1,128}", name)
        and name.strip(".") == name and ".." not in name):
    raise SystemExit("invalid capsule module name")
print(name)
PYNAME
)"
    COMPONENTIZE_ARGS+=("--sign-key-file=$sign_file" "--module-name=$module_name"
        --capsule-modules "$CAPSULE_DIR" "$ROOT" "$RUST_SYSROOT" "$CAPSULE_TARGET_DIR" "$BUILD_ROOT")
else
    mkdir -p "$OUT_DIR/$(dirname "$ENTRYPOINT")"
fi
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$BUILD_ROOT/componentize}" "$CARGO_BIN" run \
    --quiet \
    --locked \
    --manifest-path "$ROOT/elastos/tools/componentize/Cargo.toml" \
    -- "${COMPONENTIZE_ARGS[@]}"

python3 "$ROOT/scripts/app-size.py" --built "$BUILT" "$CAPSULE_DIR"
python3 - "$BUILT" "$ROOT" "$HOME" <<'PY'
import pathlib
import sys

artifact = pathlib.Path(sys.argv[1])
data = artifact.read_bytes()
for forbidden in (sys.argv[2].encode(), sys.argv[3].encode()):
    if forbidden and forbidden in data:
        raise SystemExit(f"{artifact} contains an unremapped host path")
PY
mkdir -p "$OUT_DIR/$(dirname "$ENTRYPOINT")"
mv "$BUILT" "$OUT_DIR/$ENTRYPOINT"
python3 - "$OUT_DIR/$ENTRYPOINT" <<'PY'
import hashlib
import pathlib
import sys

artifact = pathlib.Path(sys.argv[1])
print(f"{hashlib.sha256(artifact.read_bytes()).hexdigest()}  {artifact}")
PY
