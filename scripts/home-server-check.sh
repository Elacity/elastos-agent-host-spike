#!/bin/sh
# Measures how fast and how heavy Home is on this computer, a small ARM home server:
#
#   sh elastos-home-server-check.run
#
# It needs no other program than Python, asks for no password and sends nothing. Everything it unpacks goes away at the
# end, and a Home that is already here is not touched. It writes one file, elastos-home-server-result.json, into the
# folder you are in: numbers and the kind of computer, no name of a person, a computer or a folder. Send that file back.
#
# scripts/home-server-check.py puts what is measured behind the last line of this script.
set -u
umask 077
result="$(pwd)/elastos-home-server-result.json"
number=2
while [ -e "$result" ]; do result="$(pwd)/elastos-home-server-result-$number.json"; number=$((number + 1)); done
none() {
  printf '{"result": "NO RESULT", "why": "%s", "system": "%s"}\n' "$1" "$(uname -sm)" > "$result" || exit 1
  printf '%s\nNothing was measured. Please send this file back all the same:\n  %s\n' "$1" "$result"
  exit 1
}
[ -w "$(pwd)" ] || { echo "This folder cannot be written to. Go to your home folder and run the command there."; exit 1; }
[ "$(uname -s) $(uname -m)" = "Linux aarch64" ] || none "This check is for Linux on a 64-bit ARM computer."
python=""
for name in python3 python3.14 python3.13 python3.12 python3.11 python3.10 python3.9; do
  "$name" -I -c 'import sys; sys.exit(sys.version_info < (3, 9))' 2> /dev/null && { python=$name; break; }
done
[ -n "$python" ] || none "This computer has no Python 3.9 or later. Install it and run the command again."
[ -n "${HOME:-}" ] && [ -d "$HOME" ] && [ -w "$HOME" ] || none "Your account has no home folder that can be written to."
free=$(df -Pk "$HOME" | awk 'NR == 2 {print $4}')
[ "${free:-0}" -ge 4000000 ] || none "Your home folder needs 4 GB of free space for the time of the check."
# Not in .cache: on some systems the account's group may change that folder, and Home's programs do not start there.
work=$(mktemp -d "$HOME/.elastos-check.XXXXXX") || none "No folder could be made in your home folder."
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
# Many reach their home server from another computer. When that connection breaks, the check goes on.
trap '' HUP
echo "Unpacking."
tail -n +@LINES@ "$0" | tar -xzf - -C "$work" 2> /dev/null || none "This file did not arrive whole. Fetch it again."
"$python" -I "$work/scripts/home-server-check.py" run "$result"
exit $?
