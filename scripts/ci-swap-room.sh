#!/usr/bin/env bash
# Say how much of the runner's swap this job's Rust compiles needed, and warn while there
# is still room: a job that passes says nothing about how close it came to the end.
#
#   ci-swap-room.sh CGROUP_DIRECTORY [MEMINFO_FILE]
#
# On 23 Dec 2026 musl-check-linux passed with 10.0 of 11.8 GB in use; two days of new
# tests later its compile was killed.
set -euo pipefail
group="${1:?Say which cgroup held the compiles}"
meminfo="${2:-/proc/meminfo}"
peak="$(cat "$group/memory.swap.peak" 2>/dev/null || true)"
total="$(awk '$1 == "SwapTotal:" { printf "%.0f", $2 * 1024 }' "$meminfo" 2>/dev/null || true)"
# A number nobody could read is not room.
if [[ ! "$peak" =~ ^[0-9]+$ || ! "$total" =~ ^[1-9][0-9]*$ ]]; then
  echo "::warning::could not read how much swap the Rust compiles needed (peak: ${peak:-unknown}, swap: ${total:-unknown})"
  exit 0
fi
percent=$((peak * 100 / total))
echo "Rust compiles needed $((peak / 1048576)) of $((total / 1048576)) MiB of swap at most (${percent} %)"
if (( percent >= 75 )); then
  echo "::warning::the Rust compiles needed ${percent} % of the swap; at 100 % they are killed. Make /ci-swapfile larger, or the elastos-server lib-test smaller"
fi
