#!/usr/bin/env bash
# Exercise actual plain providers under the native fence.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
build_root="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
umask 0077
fixture="$(mktemp -d "$build_root/plain-provider-fence.XXXXXXXX")"
trap 'rm -rf -- "$fixture"' EXIT
target_args=(--release)
binary_dir="$fixture/release"
if [ "$#" -gt 0 ]; then
  target_args+=(--target "$1")
  binary_dir="$fixture/$1/release"
fi

for name in net-provider protected-content-decrypt-provider webspace-provider exit-provider ipfs-provider browser-engine-adapter tunnel-provider; do
  (
    cd "$root/capsules/$name"
    CARGO_TARGET_DIR="$fixture" CARGO_BUILD_BUILD_DIR="$fixture/build" \
      cargo build --locked --bin "$name" "${target_args[@]}"
  )
  test -x "$binary_dir/$name"
done

# The release directory is also the checked executable's private-copy root.
if [ -n "$(find "$binary_dir" -prune \( -perm -020 -o -perm -002 \))" ]; then
  printf '%s\n' 'Native provider fixture directory permits group or other writes.' >&2
  exit 1
fi

cd "$root/elastos"
cargo test --locked -p elastos-provider-fence --features test-hooks webspace_
export ELASTOS_TEST_NATIVE_PROVIDER_BIN_DIR="$binary_dir"
export ELASTOS_REQUIRE_NATIVE_PROVIDER_JOURNEYS=1
# The probes measure the native fence. In the musl lane, the real binaries
# above exercise the release libc's syscalls while the test harness stays native.
cargo test --locked -p elastos-runtime --lib -- \
  stdio_provider_plans_confine_the_native_child \
  webspace_provider_plan_confines_the_native_child \
  exit_plan_refusal_creates_no_child \
  ipfs_plan_refusal_creates_no_child \
  browser_engine_plan_refusal_creates_no_child \
  exit_provider_plan_confines_the_native_child \
  ipfs_provider_plan_confines_the_native_child \
  browser_engine_plan_confines_the_native_child \
  content_block_graph_plan_refusal_creates_no_child \
  media_plan_refusal_creates_no_child \
  availability_plan_refusal_creates_no_child \
  custody_plan_refusal_creates_no_child \
  protect_plan_refusal_creates_no_child \
  tunnel_plan_refusal_creates_no_child \
  site_plan_refusal_creates_no_child \
  content_block_graph_plan_confines_the_native_child \
  media_plan_confines_the_native_child \
  availability_plan_confines_the_native_child \
  custody_plan_confines_the_native_child \
  protect_plan_confines_the_native_child \
  tunnel_plan_confines_the_native_child \
  site_plan_confines_the_native_child \
  a_tunnel_stops_in_its_box \
  real_stdio_and_webspace_provider_journeys | tee "$fixture/journeys.log"
grep -Eq '^test result: ok\. 24 passed; 0 failed;' "$fixture/journeys.log"
