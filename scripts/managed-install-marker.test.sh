#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/install.sh"

root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/legacy" "$root/managed" "$root/unsafe"
installer_mark_managed "$root/legacy" false
[[ ! -e "$root/legacy/managed-install" ]]
installer_mark_managed "$root/managed" true
[[ -d "$root/managed/managed-install" ]]
installer_mark_managed "$root/managed" true
installer_mark_managed "$root/managed" false
[[ -d "$root/managed/managed-install" ]]
ln -s "$root/legacy" "$root/unsafe/managed-install"
if installer_mark_managed "$root/unsafe" true; then
    echo "The installer accepted a symlink as a managed marker" >&2
    exit 1
fi
DATA_DIR="$root/managed" INSTALL_DIR="$root/no-runtime" INSTALL_ONLY=false finish_install >"$root/completion"
[[ "$(cat "$root/completion")" == *"set up the ElastOS system service"* ]]
