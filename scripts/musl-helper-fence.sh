#!/usr/bin/env bash
# Start the release musl localhost, object, and chain helpers under the real
# path-allow fence. Run this after scripts/check-release-musl.sh on the same
# target. The step fails when a helper cannot be started.
#
# cargo waits forever for a target-directory lock, and rustc has no deadline.
# Bound every cargo. A stall prints which command and which deadline, then
# exits. The host test process has a shorter bound: its launch and reap calls
# are synchronous, and a Tokio timer does not interrupt them.
#
# There is no outer timeout re-exec. The wall clock is MUSL_FENCE_LIMIT
# (default 39m, under the 40m step). Each command gets min(its cap, remaining
# wall clock). A deadline kills the command's whole process group, and output
# goes to a file rather than a pipe: a stalled rustc or build script cannot
# outlive cargo and hold the step's output open.
set -euo pipefail

# Python exits 124, like GNU `timeout`, after SIGTERM and then SIGKILL reach
# the command's whole session. The message names the command. Cargo does not
# use exit 124, so that code means the deadline fired.
run_bounded() {
  local limit="$1"
  local what="$2"
  shift 2
  local status=0
  python3 - "$limit" "$@" << 'PY' || status=$?
import os, signal, subprocess, sys
limit = sys.argv[1]
scale = {"s": 1, "m": 60, "h": 3600}
if not limit[:-1].isdigit() or limit[-1:] not in scale:
    sys.stderr.write("musl helper fence: bad deadline %s\n" % limit)
    raise SystemExit(2)
seconds = int(limit[:-1]) * scale[limit[-1]]
proc = subprocess.Popen(sys.argv[2:], start_new_session=True, stdin=subprocess.DEVNULL)
def stop(sig):
    try:
        os.killpg(proc.pid, sig)
    except OSError:
        pass
try:
    code = proc.wait(seconds)
except subprocess.TimeoutExpired:
    stop(signal.SIGTERM)
    try:
        proc.wait(15)
    except subprocess.TimeoutExpired:
        stop(signal.SIGKILL)
        proc.wait()
    raise SystemExit(124)
raise SystemExit(code)
PY
  if [[ "$status" -eq 124 ]]; then
    echo "musl helper fence: $what did not finish within $limit" >&2
    return 123
  fi
  return "$status"
}

limit_to_seconds() {
  local limit="$1"
  local unit="${limit: -1}"
  local value="${limit%?}"
  if [[ ! "$value" =~ ^[0-9]+$ ]]; then
    echo "musl helper fence: bad deadline $limit" >&2
    return 2
  fi
  case "$unit" in
    s) echo "$value" ;;
    m) echo $((value * 60)) ;;
    h) echo $((value * 3600)) ;;
    *)
      echo "musl helper fence: bad deadline $limit" >&2
      return 2
      ;;
  esac
}

# One timeout owns the child. The wall clock is FENCE_DEADLINE_SECS from
# SECONDS=0 at the start of the fence body. Cap is the command's own max.
run_with_budget() {
  local cap="$1"
  local what="$2"
  shift 2
  local cap_secs left use
  cap_secs="$(limit_to_seconds "$cap")" || return $?
  left=$((FENCE_DEADLINE_SECS - SECONDS))
  if (( left <= 0 )); then
    echo "musl helper fence: $what missed the ${FENCE_LIMIT} step deadline" >&2
    return 123
  fi
  use=$cap_secs
  if (( left < use )); then
    use=$left
  fi
  run_bounded "${use}s" "$what" "$@"
}

# A failing command inside $(...) does not stop the script under set -e.
# Return the build's own status so a timeout or a cargo error cannot fall
# through to a binary left by an earlier step.
build_one() {
  local manifest_dir="$1"
  local package="$2"
  local name="$3"
  local base="${CARGO_TARGET_DIR:-$manifest_dir/target}"
  local status=0
  (
    cd "$manifest_dir"
    run_with_budget 35m "release build of $name for $target" \
      cargo build --locked --release --target "$target" -p "$package" --bin "$name"
  ) >&2 || status=$?
  if [[ "$status" -ne 0 ]]; then
    return "$status"
  fi
  echo "$base/$target/release/$name"
}

if [[ "${1:-}" == "--self-test" ]]; then
  FENCE_LIMIT=5s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  if ! run_with_budget 5s "self-test true" true; then
    echo "musl helper fence: self-test failed on a command that finishes" >&2
    exit 1
  fi
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=1s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  run_with_budget 30s "self-test sleep" sleep 30 >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 123 ]] ||
    ! grep -q "musl helper fence: self-test sleep did not finish within 1s" "$log"; then
    echo "musl helper fence: self-test failed (status $status)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # Remaining budget must shrink: with 1s already spent of a 2s wall, a long
  # sleep is killed by the leftover second, not by its 30s cap. SECONDS is set
  # directly so the check does not depend on sleep wall-clock jitter.
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=2s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=1
  run_with_budget 30s "self-test remaining" sleep 30 >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 123 ]] ||
    ! grep -q "musl helper fence: self-test remaining did not finish within 1s" "$log"; then
    echo "musl helper fence: self-test remaining-budget failed (status $status)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # A deadline kills the whole session. A child that outlives its parent must
  # not keep the step open: `wait` holds the shell alive, and both it and the
  # sleep share the session, so one group kill ends both.
  log="$(mktemp)"
  status=0
  FENCE_LIMIT=1s
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  run_with_budget 30s "self-test group" bash -c 'sleep 30 & wait' >"$log" 2>&1 || status=$?
  elapsed=$SECONDS
  if [[ "$status" -ne 123 ]] || [[ "$elapsed" -ge 10 ]]; then
    echo "musl helper fence: self-test group failed (status $status elapsed ${elapsed}s)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # A cargo that exits must fail the build capture. The sleep case above does
  # not cover that path.
  fail_dir="$(mktemp -d)"
  printf '%s\n' '#!/bin/sh' 'exit 9' > "$fail_dir/cargo"
  chmod +x "$fail_dir/cargo"
  target="self-test"
  FENCE_LIMIT=35m
  FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
  SECONDS=0
  status=0
  out="$(PATH="$fail_dir:$PATH" build_one "$fail_dir" pkg name)" || status=$?
  rm -rf "$fail_dir"
  if [[ "$status" -ne 9 ]]; then
    echo "musl helper fence: self-test swallowed a failed build (status $status out $out)" >&2
    exit 1
  fi
  exit 0
fi

target="${1:?usage: musl-helper-fence.sh <target>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

# Under the workflow step timeout, so this message is printed before GitHub
# kills the step. The default 39m leaves a minute inside the 40m step.
FENCE_LIMIT="${MUSL_FENCE_LIMIT:-39m}"
FENCE_DEADLINE_SECS="$(limit_to_seconds "$FENCE_LIMIT")"
SECONDS=0

localhost="$(build_one "$root/elastos" localhost-provider localhost-provider)" || exit $?
object="$(build_one "$root/capsules/object-provider" object-provider object-provider)" || exit $?
chain="$(build_one "$root/capsules/chain-provider" chain-provider chain-provider)" || exit $?

for binary in "$localhost" "$object" "$chain"; do
  if [ ! -f "$binary" ]; then
    echo "musl helper fence: missing $binary" >&2
    exit 1
  fi
done

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
limit=180s
status=0
(
  cd "$root/elastos"
  export ELASTOS_MUSL_HELPER_FENCE=1 ELASTOS_MUSL_LOCALHOST="$localhost"
  export ELASTOS_MUSL_OBJECT="$object" ELASTOS_MUSL_CHAIN="$chain"
  # Cargo builds the host test here. The runner bounds only the test process,
  # including synchronous launch and reap calls a Tokio timer cannot interrupt.
  host="$(rustc -vV | awk '/^host: / {print $2}' | tr '[:lower:]-' '[:upper:]_')"
  export "CARGO_TARGET_${host:?missing Rust host}_RUNNER=timeout --verbose --kill-after=5s $limit"
  echo "musl helper fence: building host test ($limit execution limit)"
  run_with_budget 39m "host test compile and run for $target" \
    cargo test --locked -p elastos-server --lib -- --exact --nocapture confine_helper_tests::musl_release_helpers_start_under_the_fence
) >"$log" 2>&1 || status=$?
# A regular file, not a pipe: a rustc or helper left behind by a killed cargo
# cannot hold this step open after its deadline. Show what was written.
cat "$log"
# 123 is a cargo deadline above. The runner's own timeout is cargo exit 101,
# and its verbose line is what distinguishes that from a test failure.
if [[ "$status" -eq 123 ]]; then
  exit 123
fi
if grep -q "timeout: sending signal" "$log"; then
  echo "musl helper fence: $target test timed out after $limit" >&2
  exit 124
fi
if [[ "$status" -ne 0 ]]; then
  exit "$status"
fi
grep -q "musl helper fence: started" "$log"
