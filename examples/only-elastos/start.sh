#!/usr/bin/env bash
# Start the image in a virtual machine on this Mac: examples/only-elastos/start.sh DISK [STICK]
# DISK is elastos-VERSION-MACHINE.img of the builder. STICK is the .stick file of a newer version, to try `update`.
# It installs nothing. Everything that the box changes stays in DISK and in DISK.firmware.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
[[ "$(uname -s) $(uname -m)" == "Darwin arm64" ]] || { echo "this example needs a Mac with Apple silicon" >&2; exit 2; }
[[ $# -ge 1 && $# -le 2 ]] || { sed -n '2,4p' "$0" | cut -c3- >&2; exit 2; }
work="$(mktemp -d)"
trap 'rm -f "$work/vm"; rmdir "$work"' EXIT
swiftc -O -o "$work/vm" "$here/vm.swift"
"$here/../../scripts/dev/sign-elastos-vz/sign.sh" "$work/vm" 2>/dev/null
"$work/vm" "$@"
