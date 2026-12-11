#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/install.sh"
# A failed [[ ]] does not stop Bash 3.2 under set -e. Each check exits itself.
set -euo pipefail

root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir "$root/legacy" "$root/managed" "$root/unsafe"
installer_mark_managed "$root/legacy" false
if [[ -e "$root/legacy/managed-install" ]]; then
    echo "The installer created a managed marker without enrollment" >&2
    exit 1
fi
installer_mark_managed "$root/managed" true
if [[ ! -d "$root/managed/managed-install" ]]; then
    echo "The installer did not create a managed marker" >&2
    exit 1
fi
installer_mark_managed "$root/managed" true
installer_mark_managed "$root/managed" false
if [[ ! -d "$root/managed/managed-install" ]]; then
    echo "The installer removed a managed marker" >&2
    exit 1
fi
ln -s "$root/legacy" "$root/unsafe/managed-install"
if installer_mark_managed "$root/unsafe" true; then
    echo "The installer accepted a symlink as a managed marker" >&2
    exit 1
fi
DATA_DIR="$root/managed" INSTALL_DIR="$root/no-runtime" INSTALL_ONLY=false finish_install >"$root/completion"
if [[ "$(cat "$root/completion")" != *"set up the ElastOS system service"* ]]; then
    echo "Managed install did not say to set up the system service" >&2
    exit 1
fi
