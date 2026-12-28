#!/usr/bin/env bash
# Compile Home's own compiled apps once, for all systems of one release. Compilers of two systems make other bytes of the
# same source, and a release carries one file of each app for every system.
# Usage: build-release-components.sh VERSION OUTPUT_DIR    (from a clean checkout; OUTPUT_DIR must be absent)
# prepare-release-platform.sh --components OUTPUT_DIR takes it on every system.
set -euo pipefail

CALLER_DIR="$PWD"
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/publish-release.sh"

[[ $# == 2 && -n "$1" && -n "$2" ]] || { sed -n '2,5p' "${BASH_SOURCE[0]}" >&2; exit 2; }
VERSION="$1" OUTPUT="$2"
scripts/check-versioning.sh "$VERSION"
[[ "$OUTPUT" == /* ]] || OUTPUT="$CALLER_DIR/$OUTPUT"
[[ ! -e "$OUTPUT" && ! -L "$OUTPUT" ]] || die "Output already exists: $OUTPUT"
[[ -z "$(git status --porcelain --untracked-files=normal)" ]] || die "Source checkout must be clean"
SOURCE_COMMIT=$(git rev-parse HEAD) SOURCE_TREE=$(git rev-parse 'HEAD^{tree}')

umask 077
TMPDIR=$(mktemp -d "${TMPDIR:-/tmp}/release-components.XXXXXX")
trap 'rm -rf "$TMPDIR"' EXIT
export TMPDIR ELASTOS_RELEASE_VERSION="$VERSION"
mkdir "$TMPDIR/out"
apps=$(universal_component_apps)
for app in $apps; do
    archive=$(build_packaged_capsule_archive universal "$app")
    cp "$archive" "$TMPDIR/out/$app.capsule.tar.gz"
done
[[ -z "$(git status --porcelain --untracked-files=normal)" ]] || die "The source changed during the build"
python3 - "$TMPDIR/out" "$VERSION" "$SOURCE_COMMIT" "$SOURCE_TREE" <<'PY'
import hashlib, json, pathlib, sys
root, version, commit, tree = sys.argv[1:]
root = pathlib.Path(root)
files = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in sorted(root.iterdir())}
(root / "release-components.json").write_text(json.dumps({"schema": "elastos.release-components/v1", "version": version,
    "source": {"commit": commit, "tree": tree}, "files": files}, indent=2) + "\n")
PY
check_release_components "$TMPDIR/out" "$VERSION" "$SOURCE_COMMIT" "$SOURCE_TREE"
mkdir -p "$(dirname "$OUTPUT")"
mv "$TMPDIR/out" "$OUTPUT"
info "Compiled once for every system: $(tr '\n' ' ' <<< "$apps")-> $OUTPUT"
