#!/usr/bin/env bash
# Start the release musl localhost, object, and chain helpers under the real
# path-allow fence. Run this after scripts/check-release-musl.sh on the same
# target. The step fails when a helper cannot be started.
#
# cargo waits forever for a target-directory lock, and rustc has no deadline.
# Bound every cargo. A stall prints which command and which deadline, then
# exits. The host test process has a shorter bound: its launch and reap calls
# are synchronous, and a Tokio timer does not interrupt them.
set -euo pipefail

# GNU `timeout` exits 124. Where it is absent, python applies the same
# deadline and the same exit. The message names the command. Cargo does not
# use exit 124, so that code means the deadline fired.
run_bounded() {
  local limit="$1"
  local what="$2"
  shift 2
  local status=0
  if command -v timeout >/dev/null 2>&1 && timeout --version >/dev/null 2>&1; then
    timeout --verbose --kill-after=15s "$limit" "$@" || status=$?
  else
    python3 - "$limit" "$@" << 'PY' || status=$?
import os, signal, subprocess, sys
limit = sys.argv[1]
scale = {"s": 1, "m": 60, "h": 3600}
if not limit[:-1].isdigit() or limit[-1:] not in scale:
    sys.stderr.write("musl helper fence: bad deadline %s\n" % limit)
    raise SystemExit(2)
seconds = int(limit[:-1]) * scale[limit[-1]]
proc = subprocess.Popen(sys.argv[2:], start_new_session=True)
try:
    code = proc.wait(seconds)
except subprocess.TimeoutExpired:
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except OSError:
        pass
    try:
        proc.wait(15)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            pass
        proc.wait()
    raise SystemExit(124)
raise SystemExit(code)
PY
  fi
  if [[ "$status" -eq 124 ]]; then
    echo "musl helper fence: $what did not finish within $limit" >&2
    return 123
  fi
  return "$status"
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
    run_bounded 35m "release build of $name for $target" \
      cargo build --locked --release --target "$target" -p "$package" --bin "$name"
  ) >&2 || status=$?
  if [[ "$status" -ne 0 ]]; then
    return "$status"
  fi
  echo "$base/$target/release/$name"
}

if [[ "${1:-}" == "--self-test" ]]; then
  if ! run_bounded 5s "self-test true" true; then
    echo "musl helper fence: self-test failed on a command that finishes" >&2
    exit 1
  fi
  log="$(mktemp)"
  status=0
  run_bounded 1s "self-test sleep" sleep 30 >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 123 ]] ||
    ! grep -q "musl helper fence: self-test sleep did not finish within 1s" "$log"; then
    echo "musl helper fence: self-test failed (status $status)" >&2
    cat "$log" >&2
    rm -f "$log"
    exit 1
  fi
  rm -f "$log"
  # The CI path re-execs under the deadline. A child that sleeps must die
  # with the same message. MUSL_FENCE_LIMIT is the test override; CI uses 39m.
  log="$(mktemp)"
  status=0
  env -u MUSL_FENCE_BOUNDED MUSL_FENCE_LIMIT=1s "$0" --self-test-sleep >"$log" 2>&1 || status=$?
  if [[ "$status" -ne 123 ]] ||
    ! grep -q "did not finish within 1s" "$log"; then
    echo "musl helper fence: self-test re-exec failed (status $status)" >&2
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

# Under the workflow step's 40 minutes, so this message is printed before
# GitHub kills the step. Passing runs finish sooner (about 30 minutes).
# MUSL_FENCE_LIMIT overrides the deadline for the self-test only.
if [[ -z "${MUSL_FENCE_BOUNDED:-}" ]]; then
  export MUSL_FENCE_BOUNDED=1
  status=0
  run_bounded "${MUSL_FENCE_LIMIT:-39m}" "musl helper fence for $target" "$0" "$@" || status=$?
  exit "$status"
fi

if [[ "$target" == "--self-test-sleep" ]]; then
  sleep 30
  exit 0
fi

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
  run_bounded 39m "host test compile and run for $target" \
    cargo test --locked -p elastos-server --lib -- --exact --nocapture confine_helper_tests::musl_release_helpers_start_under_the_fence
) 2>&1 | tee "$log" || status=$?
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
