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
# The installed program is not on the PATH here, so each step must name its place.
mkdir "$root/bin"
printf '#!/bin/sh\n' >"$root/bin/elastos"
chmod +x "$root/bin/elastos"
DATA_DIR="$root/managed" INSTALL_DIR="$root/bin" INSTALL_ONLY=false finish_install >"$root/completion"
# Runtime now starts Home itself, so no system service is named.
for step in "run: $(display_path "$root/bin/elastos") setup" "open Home with: $(display_path "$root/bin/elastos") home --browser"; do
    if [[ "$(cat "$root/completion")" != *"$step"* ]]; then
        echo "Managed install did not say: $step" >&2
        exit 1
    fi
done
# The choice to stay out of the shared room must survive the printed next step.
PATH="$root/bin:$PATH" DATA_DIR="$root/managed" INSTALL_DIR="$root/bin" INSTALL_ONLY=false ISOLATED=true finish_install >"$root/completion"
if [[ "$(cat "$root/completion")" != *"run: elastos setup --isolated"* ]]; then
    echo "Managed install dropped --isolated from the next step" >&2
    exit 1
fi
managed_home_notice >"$root/notice"
if [[ "$(cat "$root/notice")" != *"no sign-in, no passphrase, no private files"* ]]; then
    echo "Managed install did not say what it does not do yet" >&2
    exit 1
fi
