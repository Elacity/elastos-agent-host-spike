#!/usr/bin/env bash
# Build the second Linux Runtime: the same source as the static one, linked
# against the system's C library, so that it can load a signed connection module.
set -euo pipefail

CALLER_DIR="$PWD"
SOURCE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$SOURCE_ROOT/scripts/publish-release.sh"

usage() {
    cat <<EOF
Usage: scripts/build-glibc-runtime.sh --version X.Y.Z --output DIR

Build the Linux Runtime for systems with glibc ${RELEASE_GLIBC} or newer from a clean
checkout. The host must have exactly that version, because a program needs at
least the C library it was linked with: use Ubuntu 22.04, as the release's model
engine does. DIR must be absent. It gets elastos-PLATFORM-glibc and its receipt
glibc-runtime.json, the --glibc-runtime input of prepare-release-platform.sh.
CARGO_TARGET_DIR selects the build cache. CARGO_BUILD_JOBS defaults to 4 (max 4).
EOF
}

VERSION=""
OUTPUT=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --version|--output)
            [[ $# -ge 2 && -n "$2" ]] || die "Missing value for $1"
            case "$1" in
                --version) VERSION="$2" ;;
                --output) OUTPUT="$2" ;;
            esac
            shift 2
            ;;
        --help|-h) usage; exit 0 ;;
        *) die "Unknown argument: $1" ;;
    esac
done
[[ -n "$VERSION" && -n "$OUTPUT" ]] || { usage >&2; exit 2; }
[[ "$OUTPUT" == /* ]] || OUTPUT="$CALLER_DIR/$OUTPUT"
[[ ! -e "$OUTPUT" && ! -L "$OUTPUT" ]] || die "Output already exists: $OUTPUT"
for tool in git python3 cargo rustc rustup getconf; do
    command -v "$tool" >/dev/null 2>&1 || die "Required tool not found: $tool"
done
scripts/check-versioning.sh "$VERSION"

case "$(uname -s):$(uname -m)" in
    Linux:x86_64) PLATFORM=x86_64-linux; SETUP_PLATFORM=linux-amd64 ;;
    Linux:aarch64|Linux:arm64) PLATFORM=aarch64-linux; SETUP_PLATFORM=linux-arm64 ;;
    *) die "The second Runtime is built on Linux x86_64 or ARM64" ;;
esac
HOST_GLIBC="$(getconf GNU_LIBC_VERSION 2>/dev/null || true)"
[[ "$HOST_GLIBC" == "glibc ${RELEASE_GLIBC}" ]] \
    || die "Build the second Runtime on a system with glibc ${RELEASE_GLIBC} (this one has ${HOST_GLIBC:-another C library})"
[[ -z "$(git status --porcelain --untracked-files=normal)" ]] || die "Source checkout must be clean"
SOURCE_COMMIT=$(git rev-parse HEAD)
SOURCE_TREE=$(git rev-parse 'HEAD^{tree}')

release_glibc_settings "$SETUP_PLATFORM" || die "No second Runtime for $SETUP_PLATFORM"
installed_targets="$(rustup target list --installed)" || die "Could not list installed Rust targets"
grep -Fxq "$RELEASE_TARGET" <<<"$installed_targets" || die "Required Rust target is not installed: $RELEASE_TARGET"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
case "$CARGO_BUILD_JOBS" in 1|2|3|4) ;; *) die "CARGO_BUILD_JOBS must be between 1 and 4" ;; esac
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SOURCE_ROOT/elastos/target}"
[[ "$CARGO_TARGET_DIR" == /* ]] || CARGO_TARGET_DIR="$CALLER_DIR/$CARGO_TARGET_DIR"
export CARGO_TARGET_DIR ELASTOS_RELEASE_VERSION="$VERSION"
export_release_relay

umask 077
mkdir -p "$(dirname "$OUTPUT")"
WORK_DIR=$(mktemp -d "$(dirname "$OUTPUT")/.glibc-runtime.XXXXXX")
trap 'rm -rf "$WORK_DIR"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
[[ -z "$(git status --porcelain --untracked-files=normal)" ]] || die "Temporary output must be outside the checkout or ignored by Git"

info "Building the ${PLATFORM} Runtime for glibc ${RELEASE_GLIBC} from ${SOURCE_COMMIT}"
build_direct_line "${RELEASE_TARGET_ARGS[@]}" || die "The Direct line module was not built"
build_preview_worker "${RELEASE_TARGET_ARGS[@]}" || die "The preview worker was not built"
(cd elastos && cargo build --locked --release "${RELEASE_TARGET_ARGS[@]}" -p elastos-server --bin elastos)
BUILT="$CARGO_TARGET_DIR/$RELEASE_TARGET/release/elastos"
[[ -x "$BUILT" ]] || die "Built Runtime is missing: $BUILT"
assert_updaters_can_fetch_runtime "$BUILT" "$PLATFORM second"
assert_runtime_binary_embeds_release_version "$BUILT" "$PLATFORM second" "$VERSION"
assert_runtime_brings_preview_worker "$BUILT" "$PLATFORM second"
assert_runtime_brings_direct_line "$BUILT" "$PLATFORM second"
mkdir "$WORK_DIR/output"
install -m 755 "$BUILT" "$WORK_DIR/output/elastos-$PLATFORM-glibc"
python3 scripts/release-platform-input.py record-glibc-runtime \
    --root "$WORK_DIR/output" --platform "$PLATFORM" --version "$VERSION" \
    --source-commit "$SOURCE_COMMIT" --source-tree "$SOURCE_TREE"
[[ ! -e "$OUTPUT" && ! -L "$OUTPUT" ]] || die "Output appeared during the build: $OUTPUT"
mv "$WORK_DIR/output" "$OUTPUT"
info "Second Runtime: $OUTPUT"
