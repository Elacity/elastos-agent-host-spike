#!/usr/bin/env bash
# Build the supervisor test binary, ad hoc sign it for Apple Virtualization,
# and run real_vz_held_boot_and_debugfs. The image paths are only read.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
sign="${root}/scripts/dev/sign-elastos-vz/sign.sh"

for name in ELASTOS_REAL_VZ_KERNEL ELASTOS_REAL_VZ_INITRD ELASTOS_REAL_VZ_ROOTFS ELASTOS_DEBUGFS_BIN; do
  if [[ -z "${!name:-}" ]]; then
    echo "${name} is required" >&2
    exit 2
  fi
  if [[ ! -f "${!name}" ]]; then
    echo "${name} is not a file: ${!name}" >&2
    exit 2
  fi
done

export ELASTOS_REAL_VZ_TEST=1
export CARGO_TERM_COLOR=never

mkdir -p "${root}/target-build"
build_log="${root}/target-build/real-vz-boot-test-build.log"
(
  cd "${root}/elastos"
  cargo test --offline \
    -p elastos-vz \
    --bin browser-vz-engine-supervisor \
    --no-run \
    -- real_vz_held_boot_and_debugfs
) 2>&1 | tee "${build_log}"

line="$(grep 'src/bin/browser-vz-engine-supervisor.rs' "${build_log}" | tail -1)"
binary="$(printf '%s\n' "${line}" | sed -n 's/.*(\(.*\)).*/\1/p')"
if [[ -z "${binary}" ]]; then
  echo "could not find the browser-vz-engine-supervisor test binary" >&2
  exit 1
fi
if [[ "${binary}" != /* ]]; then
  binary="${root}/elastos/${binary}"
fi
if [[ ! -x "${binary}" ]]; then
  echo "test binary is not executable: ${binary}" >&2
  exit 1
fi

"${sign}" "${binary}"
# libtest --exact matches the full name. The short name matches nothing and
# the harness still exits 0, which would hide a skipped boot.
run_log="${root}/target-build/real-vz-boot-test-run.log"
"${binary}" tests::real_vz_held_boot_and_debugfs --exact --nocapture --test-threads=1 \
  | tee "${run_log}"
grep -q 'test result: ok. 1 passed' "${run_log}"
