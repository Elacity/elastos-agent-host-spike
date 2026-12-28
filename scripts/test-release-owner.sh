#!/bin/bash
# The two moments of a test release that belong to its owner alone: making the key, and signing with it. docs/TEST_RELEASE.md
#
#   test-release-owner.sh folder DIR VERSION ADDRESS BUNDLE_CID PLATFORM=INPUT...
#       In the lab: puts this script, the source and the inputs of all systems into DIR, which goes to the owner's Mac.
#   DIR/start.sh
#       The owner's one command, both times. Without a key it makes one on the stick KEY1. With it, it signs the files.
#
# The key stays on the stick. It is never shown, and never copied to this computer.
set -euo pipefail
umask 077
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
NAME=elastos-test-release.key
VOLUMES="${TEST_RELEASE_VOLUMES:-/Volumes}"
RESULT="${TEST_RELEASE_RESULT:-$HOME/Desktop/ElastOS test release}"

stop() { printf '\nSTOPPED. %s\nNothing was published.\n' "$*" >&2; exit 1; }

folder() {
    [[ $# -ge 5 ]] || { sed -n '4,7p' "${BASH_SOURCE[0]}" >&2; exit 2; }
    local dir="$1" version="$2" address="$3" bundle_cid="$4" root value; shift 4
    root="$(cd "$HERE/.." && pwd -P)"
    [[ ! -e "$dir" ]] || stop "$dir exists already."
    [[ -z "$(git -C "$root" status --porcelain)" ]] || stop "The source has changes that are not committed."
    mkdir -p "$dir/inputs"
    git clone -q --depth 1 "file://$root" "$dir/source"
    for value in "$@"; do cp -R "${value#*=}" "$dir/inputs/${value%%=*}"; done
    cp "$bundle_cid" "$dir/bundle-cid"
    printf '%s\n' "$version" > "$dir/version"
    printf '%s\n' "$address" > "$dir/address"
    cp "$root/scripts/test-release-owner.sh" "$dir/start.sh"
    chmod -R go-w "$dir"
    echo "Ready for the owner: $dir"
}

# A stick that keeps no owner for its files (the way that sticks are sold) cannot keep a key private.
private() { [[ "$(ls -l "$1")" == -rw-------* ]]; }

make_key() {
    local stick="$VOLUMES/KEY1" second="$VOLUMES/KEY2"
    [[ -d "$stick" && -d "$second" ]] || stop "There is no key yet. Plug in both sticks, KEY1 and KEY2, and run this again."
    /usr/bin/python3 -B "$HERE/source/scripts/test-release.py" key "$stick/$NAME" > /dev/null || stop "The key could not be written to KEY1."
    # The copy takes over the rights that the first stick shows, so it is private only when both can be.
    if ! cp -p "$stick/$NAME" "$second/$NAME" || ! private "$second/$NAME"; then
        rm -f "$stick/$NAME" "$second/$NAME"
        stop "A stick has the wrong format, so the key would not be private. Erase KEY1 and KEY2 in Disk Utility with the format APFS (Encrypted), and run this again."
    fi
    sync
    printf '\nDONE. The key is on KEY1, and its copy is on KEY2.\nEject both sticks and put them in two different places.\n'
}

sign() {
    local key="$1" version address free inputs=() input
    version="$(cat "$HERE/version")" address="$(cat "$HERE/address")"
    # Signing wants the committed source. A copy over a stick in the usual format changes the rights of every file.
    [[ -z "$(git -C "$HERE/source" status --porcelain 2>&1)" ]] || stop "The folder from the lab was changed on its way here. Ask the lab for a new one."
    [[ ! -e "$RESULT" ]] || stop "The folder \"$(basename "$RESULT")\" is on your desktop already. Move it to the Trash and run this again."
    free="$(df -Pk "$(dirname "$RESULT")" | awk 'NR == 2 { print int($4 / 1048576) }')"
    [[ "$free" -ge 5 ]] || stop "This Mac has $free GB free, and this needs 5."
    for input in "$HERE"/inputs/*; do inputs+=("$(basename "$input")=$input"); done
    printf '\nSigning ElastOS %s for %s systems. This takes about a minute.\n\n' "$version" "${#inputs[@]}"
    /usr/bin/python3 -B "$HERE/source/scripts/test-release.py" pack --version "$version" --key "$key" \
        --program "$HERE/inputs/aarch64-darwin/artifacts/elastos-aarch64-darwin" --bundle-cid "$HERE/bundle-cid" \
        --address "$address" --output "$RESULT" "${inputs[@]}" || stop "The files were not signed."
    (cd "$RESULT" && shasum -a 256 -c SHA256SUMS > /dev/null) || stop "The files on your desktop are damaged. Move the folder to the Trash and run this again."
    printf '\nDONE. The %s files are in the folder "%s" on your desktop.\nEject the stick with the key now.\n' \
        "$(find "$RESULT" -type f | wc -l | tr -d ' ')" "$(basename "$RESULT")"
}

if [[ "${1:-}" == folder ]]; then shift; folder "$@"; exit; fi
[[ -d "$HERE/source" && -f "$HERE/version" ]] || stop "This is not the folder that the lab made."
if [[ "$(uname -s)" == Darwin ]] && ! /usr/bin/xcode-select -p > /dev/null 2>&1; then
    /usr/bin/xcode-select --install > /dev/null 2>&1 || :
    stop "This Mac needs Apple's Command Line Tools once. Press Install in Apple's window, wait until it says that it is done, and run this again."
fi
keys=()
for stick in "$VOLUMES"/KEY1 "$VOLUMES"/KEY2; do [[ ! -f "$stick/$NAME" ]] || keys+=("$stick/$NAME"); done
if [[ ${#keys[@]} -eq 0 ]]; then
    # A stick without a key may be the wrong one. A second key would leave every tester of the first one behind.
    [[ ! -e "$HERE/key-was-made" ]] || stop "The key was made already, and it is not on a stick that is plugged in. Plug in KEY1, or its copy KEY2, type its password, and run this again."
    make_key
    touch "$HERE/key-was-made"
else
    [[ ${#keys[@]} -eq 1 ]] || cmp -s "${keys[@]}" || stop "KEY1 and KEY2 hold two different keys. Ask the lab before you go on."
    sign "${keys[0]}"
fi
