#!/usr/bin/env bash
# Make room on a hosted runner's disk, and only when room is short.
#
#   ci-free-disk.sh NEEDED_GIB
#
# Deleting the SDKs that come with the runner image took 85 to 126 seconds of every
# job that did it (runs of 23 and 24 Dec 2026), and nobody waited for the space: those
# jobs ended with 85 GiB and more still free and had used 18 GiB at most. So the disk
# is measured first. When GitHub ships a fuller image, or a smaller disk, the folders
# go as before.
set -euo pipefail
needed="${1:?Say how many GiB the job needs}"
[[ "$needed" =~ ^[1-9][0-9]*$ ]] || { echo "ci-free-disk: not a number of GiB: $needed" >&2; exit 2; }

free_gib() { df -Pk / | awk 'NR == 2 { print int($4 / 1024 / 1024) }'; }

free="$(free_gib)"
# An unreadable size is not room.
if [[ "$free" =~ ^[0-9]+$ ]] && (( free >= needed )); then
  echo "ci-free-disk: ${free} GiB free, ${needed} needed: nothing is deleted"
  exit 0
fi
echo "ci-free-disk: ${free:-an unknown number of} GiB free, ${needed} needed: deleting SDKs that no job here uses"
sudo rm -rf /usr/share/dotnet /usr/local/lib/android /opt/ghc /usr/local/.ghcup /opt/hostedtoolcache/CodeQL
sudo docker image prune --all --force || true
echo "ci-free-disk: $(free_gib) GiB free now"
