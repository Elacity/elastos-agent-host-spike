#!/usr/bin/env bash
set -euo pipefail

read_build_meta() {
    python3 - "$MANIFEST" "$ROOT" <<'PY'
import hashlib
import json
import os
import pathlib
import stat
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
wit_bytes = wit_path.read_bytes()
wit_hash = hashlib.sha256(wit_bytes).hexdigest()
declared = manifest.get("wit_world_sha256")
if declared != wit_hash:
    raise SystemExit(f"manifest wit_world_sha256 {declared!r} does not match {wit_hash} for {contract}")

if contract == "elastos:bus@2.0.0":
    try:
        directory = os.open(manifest_path.parent / "wit", os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            if os.listdir(directory) != ["elastos-bus-v2.wit"]:
                raise ValueError("wit/ must contain only elastos-bus-v2.wit")
            fd = os.open("elastos-bus-v2.wit", os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW,
                         dir_fd=directory)
            with os.fdopen(fd, "rb") as local_wit:
                if not stat.S_ISREG(os.fstat(local_wit.fileno()).st_mode):
                    raise ValueError("WIT entry must be a regular file")
                if local_wit.read(len(wit_bytes) + 1) != wit_bytes:
                    raise ValueError("WIT bytes differ from the Bus v2 contract")
        finally:
            os.close(directory)
    except (OSError, ValueError) as error:
        raise SystemExit(f"local Bus v2 WIT: {error}")

print(f"{entrypoint}\t{contract}")

PY
}

resolve_build_home() {
    python3 - <<'PYHOME'
import os, pathlib, pwd
for key in ("HOME", "CARGO_HOME"):
    os.environ.get(key, "").encode("utf-8", errors="strict")
home = os.environ.get("HOME") or pwd.getpwuid(os.getuid()).pw_dir
if not home:
    raise SystemExit("HOME cannot be resolved")
print(pathlib.Path(home).resolve())
PYHOME
}

inspect_v2_metadata() {
    python3 - "$BUILD_ROOT/metadata.json" "$CAPSULE_DIR" <<'PYMETA'
import json
import pathlib
import sys

metadata = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
workspace = metadata.get("workspace_root")
packages = metadata.get("packages")
if not isinstance(workspace, str) or not workspace:
    raise SystemExit("missing workspace_root string")
if not isinstance(packages, list):
    raise SystemExit("missing packages array")
workspace = pathlib.Path(workspace).resolve(strict=True)
capsule = pathlib.Path(sys.argv[2]).resolve(strict=True)
local_roots = {}
package_ids = set()
for package in packages:
    if not isinstance(package, dict):
        raise SystemExit("package must be an object")
    package_id = package.get("id")
    if not isinstance(package_id, str) or not package_id or package_id in package_ids:
        raise SystemExit("package needs a unique id string")
    package_ids.add(package_id)
    if package.get("source") is None:
        manifest = package.get("manifest_path")
        if not isinstance(manifest, str) or not manifest or str(pathlib.Path(manifest).parent) == ".":
            raise SystemExit("local package needs manifest_path with a parent")
        local_roots[package_id] = pathlib.Path(manifest).parent.resolve(strict=True)
# Cargo includes other workspace members and their dependencies in metadata.
# Only the selected capsule's reachable sources affect its compiled identities.
resolve = metadata.get("resolve")
if not isinstance(resolve, dict) or not isinstance(resolve.get("root"), str):
    raise SystemExit("missing resolve root string")
if local_roots.get(resolve["root"]) != capsule:
    raise SystemExit("resolve root must identify the capsule")
nodes = resolve.get("nodes")
if not isinstance(nodes, list):
    raise SystemExit("missing resolve nodes array")
graph = {}
for node in nodes:
    if not isinstance(node, dict) or not isinstance(node.get("id"), str):
        raise SystemExit("resolve node needs id string")
    dependencies = node.get("dependencies")
    if node["id"] in graph or not isinstance(dependencies, list) or any(not isinstance(dep, str) for dep in dependencies):
        raise SystemExit("resolve node needs unique id and dependency strings")
    graph[node["id"]] = dependencies
pending = [resolve["root"]]
reachable = set()
while pending:
    package_id = pending.pop()
    if package_id in reachable:
        continue
    if package_id not in package_ids or package_id not in graph:
        raise SystemExit("missing reachable package or resolve node")
    reachable.add(package_id)
    pending.extend(graph[package_id])
roots = [capsule] + [local_roots[package_id] for package_id in reachable if package_id in local_roots]
needs_staging = False
for root in roots:
    try:
        root.relative_to(workspace)
    except ValueError:
        needs_staging = True
import os
source_root = os.path.commonpath([str(root) for root in roots])
pathlib.Path(sys.argv[1]).with_name("source-root").write_text(source_root)
print("yes" if needs_staging else "no")
PYMETA
}

CALLER_DIR="$PWD"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RAW_ROOT="$ROOT"
ROOT="$(cd "$ROOT" && pwd -P)"
CARGO_BIN="${CARGO_BIN:-cargo}"
RUSTC_BIN="${RUSTC_BIN:-rustc}"
CAPSULE_DIR="${1:-}"

if [[ -z "$CAPSULE_DIR" ]]; then
    echo "usage: $0 <capsule-directory>" >&2
    exit 2
fi

CAPSULE_DIR="$(cd "$CAPSULE_DIR" && pwd)"
RAW_CAPSULE_DIR="$CAPSULE_DIR"
CAPSULE_DIR="$(cd "$CAPSULE_DIR" && pwd -P)"
MANIFEST="$CAPSULE_DIR/capsule.json"
CARGO_MANIFEST="$CAPSULE_DIR/Cargo.toml"
[[ -f "$CARGO_MANIFEST" ]] || { echo "missing $CARGO_MANIFEST" >&2; exit 1; }
[[ -f "$MANIFEST" ]] || { echo "missing $MANIFEST" >&2; exit 1; }

BUILD_META="$(read_build_meta)"
IFS=$'\t' read -r ENTRYPOINT BUS_CONTRACT <<< "$BUILD_META"
[[ -n "$ENTRYPOINT" && -n "$BUS_CONTRACT" ]] || {
    echo "missing component entrypoint or bus contract" >&2; exit 1;
}

# Resolve caller-owned paths for both Bus contracts before building.
caller_path() {
    case "$1" in /*) printf '%s\n' "$1" ;; *) printf '%s/%s\n' "${CALLER_DIR%/}" "$1" ;; esac
}
BUILD_HOME="$(resolve_build_home)"
CARGO_HOME="$(python3 -c 'import pathlib, sys; print(pathlib.Path(sys.argv[1]).resolve())' \
    "$(caller_path "${CARGO_HOME:-$BUILD_HOME/.cargo}")")"
export CARGO_HOME
for variable in COMPONENT_CAPSULE_OUT_DIR CARGO_TARGET_DIR; do
    value="${!variable:-}"
    if [[ -n "$value" ]]; then
        printf -v "$variable" '%s' "$(caller_path "$value")"
    fi
done
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    export HOME="$BUILD_HOME"
    for variable in CARGO_BIN RUSTC_BIN RUNTIME ELASTOS; do
        value="${!variable:-}"
        if [[ "$value" == */* ]]; then
            printf -v "$variable" '%s' "$(caller_path "$value")"
        fi
    done
    for variable in RUNTIME ELASTOS; do
        if [[ "${!variable+x}" == x ]]; then
            value="${!variable}"
            [[ -n "$value" && -f "$value" && -x "$value" ]] || {
                echo "$variable must name an executable builder" >&2; exit 1;
            }
        fi
    done
fi

# Bus v1 callers select guest features through RUSTFLAGS. Bus v2 owns its flags.
CALLER_RUSTFLAGS="${RUSTFLAGS:-}"
# Reproducible builds own compiler controls and intermediates.
unset RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER RUSTC CARGO_BUILD_RUSTC
    for profile_key in $(env | sed -n 's/^\(CARGO_PROFILE_[A-Za-z0-9_]*\)=.*/\1/p'); do
        unset "$profile_key"
    done
fi
export RUSTUP_AUTO_INSTALL=0
BUILD_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/elastos-component-build.XXXXXX")"
BUILD_ROOT="$(cd "$BUILD_ROOT" && pwd -P)"
BUILD_COMPLETE=0
cleanup() {
    local status=$?
    if [[ -n "${BUILD_ROOT:-}" ]]; then
        rm -rf "$BUILD_ROOT" || { [[ "$status" -ne 0 ]] || status=1; }
    fi
    if [[ "$status" -eq 0 && "$BUILD_COMPLETE" != "1" ]]; then
        echo "build-component-capsule.sh exited before writing component" >&2
        status=1
    fi
    exit "$status"
}
trap cleanup EXIT

# Capsule commands own their pin; componentize keeps its own workspace pin.
PINNED_CHANNEL=""
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    python3 - "$CAPSULE_DIR" "$BUILD_ROOT/pinned-channel" <<'PYPIN'
import os, pathlib, re, stat, sys
start = pathlib.Path(sys.argv[1])
for ancestor in (start, *start.parents):
    for name in ("rust-toolchain.toml", "rust-toolchain"):
        path = ancestor / name
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        if not stat.S_ISREG(info.st_mode):
            raise SystemExit("toolchain must be a regular file")
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as source:
            if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
                raise SystemExit("toolchain must be a regular file")
            data = source.read(65537)
        if len(data) > 65536:
            raise SystemExit("toolchain exceeds 64 KiB")
        try:
            text = data.decode()
        except UnicodeDecodeError:
            raise SystemExit("invalid toolchain file")
        if name.endswith(".toml") or text.lstrip().startswith("["):
            try:
                import tomllib
            except ImportError:
                # Python 3.9 hosts accept the toolchain schema's simple literals.
                # Each line must be a table, an exact string, or a string array.
                fields = {}
                table = False
                literal = r"""(?:"[^"\\]*"|'[^']*')"""
                for line in text.splitlines():
                    line = line.strip()
                    if not line or line.startswith("#"):
                        continue
                    if line == "[toolchain]" and not table:
                        table = True
                        continue
                    match = re.fullmatch(r"([a-z-]+)\s*=\s*(.+?)(?:\s+#.*)?", line)
                    if not table or not match or match[1] in fields:
                        raise SystemExit("invalid toolchain file")
                    key, value = match.groups()
                    if not (re.fullmatch(literal, value) or re.fullmatch(r"\[\s*(?:" + literal + r"(?:\s*,\s*" + literal + r")*\s*,?)?\s*\]", value)):
                        raise SystemExit("unsupported toolchain value")
                    fields[key] = value
                if "path" in fields or not re.fullmatch(literal, fields.get("channel", "")):
                    raise SystemExit("missing toolchain channel or path override")
                channel = fields["channel"][1:-1]
            else:
                try:
                    fields = tomllib.loads(text).get("toolchain")
                except tomllib.TOMLDecodeError:
                    raise SystemExit("invalid toolchain file")
                if not isinstance(fields, dict) or not isinstance(fields.get("channel"), str):
                    raise SystemExit("invalid toolchain file")
                if "path" in fields:
                    raise SystemExit("toolchain path is unsupported")
                channel = fields.get("channel", "")
        else:
            channel = text.strip()
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9_-]+)?", channel):
            raise SystemExit("toolchain channel must pin an exact release")
        pathlib.Path(sys.argv[2]).write_text(channel)
        sys.exit(0)
pathlib.Path(sys.argv[2]).write_text("")
PYPIN
    PINNED_CHANNEL="$(cat "$BUILD_ROOT/pinned-channel")"
fi
capsule_cargo() {
    if [[ -n "$PINNED_CHANNEL" ]]; then
        RUSTUP_TOOLCHAIN="$PINNED_CHANNEL" "$CARGO_BIN" "$@"
    else
        "$CARGO_BIN" "$@"
    fi
}

capsule_cargo metadata \
    --no-deps \
    --format-version 1 \
    --manifest-path "$CARGO_MANIFEST" > "$BUILD_ROOT/metadata.json"
TARGET_NAME="$(python3 -c '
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
' "$CARGO_MANIFEST" < "$BUILD_ROOT/metadata.json")"

TARGET="wasm32-unknown-unknown"
STAGED_CAPSULE_DIR="$CAPSULE_DIR"
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    capsule_cargo metadata --locked --filter-platform "$TARGET" --format-version 1 \
        --manifest-path "$CARGO_MANIFEST" > "$BUILD_ROOT/metadata.json"
    # In-workspace fixtures build before CI fetches Runtime dependencies.
    NEEDS_STAGING="$(inspect_v2_metadata)"
    if [[ "$NEEDS_STAGING" == "yes" ]]; then
        BUILDER="${RUNTIME:-${ELASTOS:-}}"
        if [[ -f "$BUILDER" && -x "$BUILDER" ]]; then
            STAGED_CAPSULE_DIR="$("$BUILDER" __prepare-capsule-build \
                "$CAPSULE_DIR" "$BUILD_ROOT/metadata.json" "$BUILD_ROOT/source")"
        else
            STAGED_CAPSULE_DIR="$("$CARGO_BIN" run --quiet --locked \
                --manifest-path "$ROOT/elastos/Cargo.toml" -p elastos-server --bin elastos -- \
                __prepare-capsule-build "$CAPSULE_DIR" "$BUILD_ROOT/metadata.json" "$BUILD_ROOT/source")"
        fi
    fi
fi
BUILD_SOURCE_ROOT="$ROOT"
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    BUILD_SOURCE_ROOT="$(cat "$BUILD_ROOT/source-root")"
fi
if [[ "$STAGED_CAPSULE_DIR" != "$CAPSULE_DIR" ]]; then
    BUILD_SOURCE_ROOT="$BUILD_ROOT/source"
fi

if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    (cd "$STAGED_CAPSULE_DIR"
        if [[ -n "$PINNED_CHANNEL" ]]; then
            export RUSTUP_TOOLCHAIN="$PINNED_CHANNEL"
        fi
        "$RUSTC_BIN" --version --verbose > "$BUILD_ROOT/compiler"
        python3 - "$PINNED_CHANNEL" "$BUILD_ROOT/compiler" <<'PYVERSION'
import pathlib, sys
fields = dict(line.split(": ", 1) for line in pathlib.Path(sys.argv[2]).read_text().splitlines() if ": " in line)
release = fields.get("release", "")
host = fields.get("host", "")
if sys.argv[1] and sys.argv[1] not in (release, release + "-" + host):
    raise SystemExit("expected rustc " + sys.argv[1] + ", actual release " + release)
PYVERSION
        "$RUSTC_BIN" --print sysroot > "$BUILD_ROOT/sysroot"
    )
    RUST_SYSROOT="$(cat "$BUILD_ROOT/sysroot")"
else
    RUST_SYSROOT="$("$RUSTC_BIN" --print sysroot)"
fi
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    python3 - "$BUILD_SOURCE_ROOT" "$BUILD_HOME" "$CARGO_HOME" "$RUST_SYSROOT" <<'PYREMAP'
import pathlib, sys, tempfile
paths = sys.argv[1:]
for path in paths:
    if not path or "=" in path or "\x1f" in path:
        raise SystemExit("remap path cannot be encoded")
source = pathlib.Path(paths[0]).resolve()
for protected in paths[1:] + [tempfile.gettempdir()]:
    try:
        pathlib.Path(protected).resolve().relative_to(source)
    except ValueError:
        continue
    raise SystemExit("source root is too broad to remap")
PYREMAP
fi
REMAP_FLAGS="--remap-path-prefix=$BUILD_HOME=/home/builder"
REMAP_FLAGS+=" --remap-path-prefix=${CARGO_HOME:-$BUILD_HOME/.cargo}=/cargo"
REMAP_FLAGS+=" --remap-path-prefix=$BUILD_SOURCE_ROOT=/src/elastos-runtime"
REMAP_FLAGS+=" --remap-path-prefix=$RUST_SYSROOT=/rust"

export CARGO_INCREMENTAL=0
export SOURCE_DATE_EPOCH=0
GUEST_RUSTFLAGS="$REMAP_FLAGS"
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    export CARGO_BUILD_BUILD_DIR="$BUILD_ROOT/build"
else
    GUEST_RUSTFLAGS="${CALLER_RUSTFLAGS:+$CALLER_RUSTFLAGS }$REMAP_FLAGS"
fi
CAPSULE_TARGET_DIR="${CARGO_TARGET_DIR:-$BUILD_ROOT/capsule}"
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    ENCODED_FLAGS="--remap-path-prefix=$BUILD_HOME=/home/builder"$'\x1f'
    ENCODED_FLAGS+="--remap-path-prefix=$CARGO_HOME=/cargo"$'\x1f'
    ENCODED_FLAGS+="--remap-path-prefix=$BUILD_SOURCE_ROOT=/src/elastos-runtime"$'\x1f'
    ENCODED_FLAGS+="--remap-path-prefix=$RUST_SYSROOT=/rust"
    (cd "$STAGED_CAPSULE_DIR" &&
        CARGO_ENCODED_RUSTFLAGS="$ENCODED_FLAGS" CARGO_TARGET_DIR="$CAPSULE_TARGET_DIR" capsule_cargo build \
            --locked --manifest-path "$STAGED_CAPSULE_DIR/Cargo.toml" --lib --target "$TARGET" --release)
else
RUSTFLAGS="$GUEST_RUSTFLAGS" CARGO_TARGET_DIR="$CAPSULE_TARGET_DIR" capsule_cargo build \
    --locked \
    --manifest-path "$STAGED_CAPSULE_DIR/Cargo.toml" \
    --lib \
    --target "$TARGET" \
    --release
fi

CORE_WASM="$CAPSULE_TARGET_DIR/$TARGET/release/$TARGET_NAME.wasm"
[[ -f "$CORE_WASM" ]] || { echo "missing built core module $CORE_WASM" >&2; exit 1; }

# Production builds write beside the sources. A test sets this so `cargo test`
# can componentize without rewriting the source tree.
OUT_DIR="${COMPONENT_CAPSULE_OUT_DIR:-$CAPSULE_DIR}"
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    python3 - "$OUT_DIR" "$ENTRYPOINT" <<'PYOUTPUT'
import pathlib, sys
root = pathlib.Path(sys.argv[1]).resolve()
cursor = root
for part in pathlib.PurePosixPath(sys.argv[2]).parts:
    cursor = cursor / part
    if cursor.is_symlink():
        raise SystemExit("component entrypoint crosses a symlink")
    try:
        cursor.resolve().relative_to(root)
    except ValueError:
        raise SystemExit("component entrypoint leaves the output directory")
PYOUTPUT
fi
mkdir -p "$OUT_DIR/$(dirname "$ENTRYPOINT")"
# A fresh private output makes a successful no-op fail even with an old entrypoint.
BUILT_COMPONENT="$BUILD_ROOT/built.component.wasm"
COMPONENTIZE_ARGS=("$CORE_WASM" "$BUILT_COMPONENT")
if [[ "$BUS_CONTRACT" == "elastos:bus@2.0.0" ]]; then
    COMPONENTIZE_ARGS+=("$BUS_CONTRACT")
fi
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$BUILD_ROOT/componentize}" "$CARGO_BIN" run \
    --quiet \
    --locked \
    --manifest-path "$ROOT/elastos/tools/componentize/Cargo.toml" \
    -- "${COMPONENTIZE_ARGS[@]}"

[[ -f "$BUILT_COMPONENT" && ! -L "$BUILT_COMPONENT" ]] || {
    echo "missing built component $BUILT_COMPONENT" >&2; exit 1;
}

python3 - "$BUILT_COMPONENT" "$ROOT" "$BUILD_HOME" "${CARGO_HOME:-$BUILD_HOME/.cargo}" "$RUST_SYSROOT" "$CAPSULE_DIR" "$BUILD_SOURCE_ROOT" "$RAW_ROOT" "$RAW_CAPSULE_DIR" "$CAPSULE_TARGET_DIR" "$BUILD_ROOT/metadata.json" "$OUT_DIR/$ENTRYPOINT" <<'PY'
import hashlib
import pathlib
import sys

artifact = pathlib.Path(sys.argv[1])
data = artifact.read_bytes()
import json
metadata = json.loads(pathlib.Path(sys.argv[-2]).read_text())
raw_roots = list(sys.argv[2:-2])
raw_roots += [str(pathlib.Path(package["manifest_path"]).parent)
          for package in metadata["packages"] if package["source"] is None]
import os
roots = set()
for root in raw_roots:
    if os.path.isabs(root) and len(pathlib.Path(root).parts) > 1:
        roots.add(os.path.normpath(root))
    roots.add(str(pathlib.Path(root).resolve()))
for root in roots:
    forbidden = root.encode()
    destinations = ("/home/builder", "/cargo", "/rust", "/src/elastos-runtime", "/src/deps")
    remapped = any(root == dest or root.startswith(dest + "/") for dest in destinations)
    if len(pathlib.Path(root).parts) > 1 and not remapped and forbidden in data:
        raise SystemExit(f"{artifact} contains an unremapped host path")
print(f"{hashlib.sha256(data).hexdigest()}  {sys.argv[-1]}")
PY
mv -f "$BUILT_COMPONENT" "$OUT_DIR/$ENTRYPOINT"
[[ -f "$OUT_DIR/$ENTRYPOINT" && ! -L "$OUT_DIR/$ENTRYPOINT" ]] || {
    echo "missing built component $OUT_DIR/$ENTRYPOINT" >&2; exit 1;
}
BUILD_COMPLETE=1
