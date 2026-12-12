#!/bin/bash
# /usr/local/bin/sudo on the merge-queue runner VM. Jobs get no root: the network fence and
# the hook must stay out of the job's reach. The one place a job asks for root is
# `playwright install --with-deps`, which runs `sudo -- sh -c "apt-get ... install ... <packages>"`.
# Those packages are preinstalled in the template, so this succeeds only when every package
# it names is already installed, and runs nothing. Anything else is refused.
# Root gains nothing from sudo, so a root caller (Lima's own boot steps) gets the real one. EUID is bash's own
# read-only value. A job that makes itself "root" in a user namespace (unshare -Ur) reaches the real sudo only
# inside that namespace, where it grants nothing on the VM.
[ "$EUID" = 0 ] && exec /usr/bin/sudo "$@"
cmd="${*: -1}"
if [ "$1" = "--" ] && [ "$2" = "sh" ] && [ "$3" = "-c" ] && [ $# -eq 4 ] && [[ "$cmd" == *"apt-get"*" install "* ]]; then
  pkgs=$(printf '%s\n' "$cmd" | sed -n 's/.*apt-get[^&]* install \(.*\)$/\1/p' | tr ' ' '\n' | grep -v '^-' | grep -v '^$')
  [ -n "$pkgs" ] || { echo "runner sudo shim: no package list found; refused" >&2; exit 1; }
  missing=""
  for p in $pkgs; do
    dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'install ok installed' || missing="$missing $p"
  done
  [ -z "$missing" ] && { echo "runner sudo shim: all $(echo $pkgs | wc -w) packages are preinstalled; nothing to do"; exit 0; }
  echo "runner sudo shim: not preinstalled in the runner template:$missing (add them to ci-runner.yaml)" >&2; exit 1
fi
echo "runner sudo shim: this merge-queue runner gives jobs no root; refused: $*" >&2
exit 1
