#!/usr/bin/env bash
# The fast source checks: CI (source-gate, release-proofs, production-callers) and
# the local pre-push gate both run this file, so a failure shows locally before it
# shows in CI.
#   test-source-gate.sh           runs every section: quick, then release
#   test-source-gate.sh quick     runs every section but release, side by side
#   test-source-gate.sh SECTION   runs one section (CI names one per step):
#                                 product-data, prepush, product-ui, release,
#                                 redteam, audit, trusted, callers, bus-wit, locks
set -euo pipefail
cd "$(dirname "$0")/.."

# One Python test file, several of its tests at a time.
tests() { python3 scripts/run-python-tests.py "$@"; }

product_data() {
  node scripts/check-public-source.mjs
  python3 scripts/capsule-authority-stable-check.py
  python3 -I scripts/build-freshness-test.py
  python3 -I scripts/capsule-builder-recipe-test.py
  python3 -I scripts/cc2-cross-os-cid-check-test.py
  bash scripts/vendor-ui-tokens.sh --check
  python3 scripts/check-carrier-vendor.py
  python3 scripts/check-carrier-vendor-test.py
  python3 scripts/check-runtime-custody-boundary.py
  python3 scripts/check-runtime-custody-boundary-test.py
  python3 scripts/check-store-undo-safety.py
  python3 scripts/check-store-undo-safety-test.py
  python3 scripts/check-shell-pipe-readers.py
  python3 scripts/check-shell-pipe-readers-test.py
  node scripts/check-product-data.mjs
  node scripts/run-node-tests.mjs scripts/words.test.mjs
  node scripts/demo-truth-check.mjs
  python3 -I scripts/check-generic-runtime-inventory.py
  node scripts/check-elastos-bus-wit.mjs
  node scripts/check-capsule-templates.mjs
  # The developer pages: their tools, then the pages against the source and against what is built from them.
  python3 scripts/developer-site/site_test.py
  python3 scripts/developer-site/check.py
  node scripts/carrier-dependency-generation-check.mjs
  node scripts/run-node-tests.mjs scripts/carrier-dependency-generation-check.test.mjs
  python3 scripts/check-rust-file-size-ratchet-test.py
  # Last: it is red for a long time while old files are made shorter, and nothing after a red check runs.
  python3 scripts/check-rust-file-size-ratchet.py
}

prepush() {
  tests scripts/ci-local-prepush-test.py
  node scripts/run-node-tests.mjs scripts/capsule-script-browser-ci.test.mjs
}

redteam() {
  python3 -I scripts/redteam-gate-test.py
  python3 -I scripts/redteam-gate.py source
  # Every plant's anchor must appear exactly once in its committed target file.
  # This test builds nothing and needs no rustc or wasm32 target, so CI and the
  # local pre-push both run it. A skip is not a pass: unittest exits 0 on an
  # all-skipped run, so the exact run is checked below.
  # The full receipt probe builds three copies and takes 8-11 minutes; it stays
  # a local command, not part of this gate. It needs rustc 1.91.0, the lab
  # lane's own pin, which is older than this repository's. The probe runs
  # rustc from the lane's folder, where rustup picks 1.91.0 by itself; RUSTC
  # names that compiler outright, so that a rustc first on PATH that is not
  # rustup's cannot stand in for it (a wrong version skips the tests, and an
  # all-skipped run exits 0):
  #   RUSTC="$(rustup which --toolchain 1.91.0 rustc)" \
  #     python3 -I -m unittest discover -s lab/redteam/py \
  #     -p test_wasm_capsule_receipt.py -v
  local output status=0
  output="$(python3 -I -m unittest discover -s lab/redteam/py \
    -p test_wasm_capsule_receipt.py \
    -k test_every_plant_anchor_appears_exactly_once -v 2>&1)" || status=$?
  printf '%s\n' "$output"
  (( status == 0 )) || return "$status"
  if [[ "$output" != *"Ran 1 test"* || "$output" == *"skipped"* ]]; then
    echo "redteam: the anchor test did not run; a skip is not a pass" >&2
    return 1
  fi
}

product_ui() {
  node --version
  node scripts/check-system-esp-projections.mjs
  node scripts/run-node-tests.mjs capsules/home/browser/settings/*.test.mjs
  node scripts/marketplace-product-behavior-smoke.mjs
  bash scripts/browser-source-home-config-smoke.sh
  node scripts/check-chat-ui-artifacts.mjs check
  node scripts/home-shell-bridge-smoke.mjs
  node scripts/home-shell-recovery-smoke.mjs
  node scripts/home-shell-auth-gate-smoke.mjs
  node scripts/home-fresh-passkey-authority-smoke.mjs
  node scripts/run-node-tests.mjs scripts/home-people-frame.test.mjs
  node scripts/run-node-tests.mjs scripts/walletconnect-capsule.test.mjs
  node scripts/run-node-tests.mjs scripts/web-access-request.test.mjs
  node scripts/home-clipboard-source-gate.mjs
  node scripts/run-node-tests.mjs scripts/home-clipboard-source-gate.test.mjs
  node scripts/run-node-tests.mjs scripts/chat-summary-smoke-client.test.mjs
  node scripts/run-node-tests.mjs scripts/guest-save-notice.test.mjs
  node scripts/public-copy-entropy-check.mjs
  node scripts/run-node-tests.mjs scripts/lib/community-recovery-copy.test.mjs
  node scripts/library-product-behavior-smoke.mjs
  node scripts/run-node-tests.mjs scripts/gba-launch-page.test.mjs
}

audit() {
  # An ignored advisory whose re-review date has passed fails here and names
  # that advisory. The check reads elastos/.cargo/audit.toml and does not fetch.
  python3 -I scripts/audit-re-review.py
  python3 -I scripts/audit-re-review-test.py
}

trusted() {
  python3 -I scripts/trusted-code-test.py
  # trusted-code.py names a missing file, library, or program on stdout, then
  # exits 1. Show that text. A passing run stays quiet.
  local output status=0
  output="$(python3 -I scripts/trusted-code.py)" || status=$?
  if (( status != 0 )); then
    printf '%s\n' "$output" >&2
    return "$status"
  fi
}

callers() {
  # Every v3 module and entry point needs a caller the shipped program reaches.
  # CALLERS_BASE names the base commit, so the list of known cases cannot grow.
  # It reads Cargo.toml with tomllib, which Python has from 3.11 on; macOS ships 3.9.
  local python
  for python in python3.12 python3.11 python3 ""; do
    [[ -z "$python" ]] || ! "$python" -I -c 'import tomllib' 2>/dev/null || break
  done
  if [[ -z "$python" ]]; then
    echo "production callers: NOTHING WAS CHECKED. This needs Python 3.11 or later, and there is none here" >&2
    return 1
  fi
  "$python" -I scripts/check-production-callers-test.py
  "$python" -I scripts/check-production-callers.py ${CALLERS_BASE:+--base "$CALLERS_BASE"}
  # The installed-program table must never turn a missing or broken test into a pass.
  # One after another they take about nine of the ten minutes that the job has.
  python3 -I scripts/run-python-tests.py scripts/v3-installed-binary-acceptance-test.py
  python3 -I scripts/v3-walks-test.py
  # Nor may the journeys that stop a change be green when one of them is not.
  python3 -I scripts/v3-journey-gate-test.py
}

locks() {
  # Asks the package index, so it needs a network or an index that is there already.
  bash scripts/check-lock-files.sh
}

bus_wit() {
  node scripts/check-elastos-bus-wit.mjs
  node scripts/run-node-tests.mjs scripts/check-elastos-bus-wit.test.mjs
  # What a release froze for apps stays as it is, and a limit does not fall.
  python3 -I scripts/lasting-check-test.py
  python3 -I scripts/lasting-check.py
}

release() {
  bash scripts/managed-install-marker.test.sh
  # test-behaviour.sh runs ci-installed-home-navigation.test.mjs with Chromium.
  node scripts/run-node-tests.mjs scripts/ci-model-package.test.mjs scripts/ci-installed-home-failure.test.mjs scripts/ci-installed-home-launch.test.mjs scripts/ci-installed-home-model-stop.test.mjs scripts/ci-installed-two-home.test.mjs scripts/lib/e2e-journey-common.test.mjs scripts/lib/test-wallet.test.mjs scripts/lib/real-browser-website.test.mjs
  python3 scripts/holder-canary-fixture-test.py
  python3 -I scripts/home-icon/package-test.py
  python3 scripts/record-installed-apps-test.py
  python3 -I scripts/holder-idle-ci-test.py
  # Bounded-cargo fence: every cargo has a deadline; --self-test must run here.
  bash scripts/musl-helper-fence.sh --self-test
  python3 -I scripts/run-python-tests-test.py
  tests scripts/ci-release-policy-test.py
  python3 -I scripts/run-python-tests.py scripts/repeat-failed-test-test.py
  python3 scripts/ci-installed-app-paths-test.py
  python3 -I scripts/pr-substance-test.py
  python3 scripts/app-worker-facts-test.py
  python3 scripts/app4-inventory-test.py
  python3 scripts/ci-archive-viewer-paths-test.py
  python3 scripts/ci-cc2-macos-paths-test.py
  python3 scripts/ci-installed-two-home-test.py
  python3 scripts/journey-friend-test.py
  python3 scripts/journey-paid-app-test.py
  python3 scripts/perf-gate-test.py
  python3 scripts/perf1-baseline-test.py
  python3 scripts/perf1-gate-test.py
  python3 -I scripts/fixed-host-watch-test.py
  python3 scripts/build/test_build_only_elastos_image.py
  python3 scripts/app-size-test.py
  python3 -I scripts/home-server-check-test.py
  python3 scripts/wci-quorum-evidence-test.py
  python3 -I scripts/installed-engine-box-test.py
  python3 scripts/ci-download-cache-test.py
  python3 -I scripts/run-python-tests.py scripts/ci-download-repeat-test.py
  python3 scripts/components-release-integrity-check.py --self-test
  tests scripts/publish-platform-artifacts-test.py
  python3 scripts/fixture-git-env-test.py
  python3 scripts/release-platform-input-test.py
  python3 scripts/release-upstream-deadline-test.py
  python3 scripts/test-release-test.py
  tests scripts/prepare-release-platform-test.py
  python3 scripts/browser-vm-linux-network.test.py
  python3 scripts/browser-rootfs-pool-lifetime.test.py
  python3 scripts/browser-x11-geometry.test.py
  python3 scripts/package-browser-vm-image-test.py
  python3 scripts/build/browser-vm-initrd-modules-test.py
  python3 scripts/build/browser-audio-queue-diagnostic.test.py
  python3 scripts/build/browser-vz-ice-lifetime-repro.test.py
  python3 scripts/browser-root-helper.test.py
  python3 scripts/owned-removal-test.py
  tests scripts/setup-source-home-native-browser-test.py
  python3 scripts/build-and-setup-source-home-test.py
  python3 scripts/discover-source-bootstrap-test.py
  bash scripts/setup-source-home-browser-artifacts-smoke.sh
  python3 scripts/media-tools-build-test.py
  python3 scripts/media-tools-fetch-cleanup-test.py
  python3 scripts/media-tools-retry-test.py
  python3 scripts/verify-linux-arm64-package-test.py
  python3 scripts/verify-glibc-runtime-test.py
  python3 scripts/verify-linux-engine-test.py
  tests scripts/update-hop-compare-test.py
  python3 .github/scripts/release-mac-capacity-test.py
  python3 scripts/local-carrier-setup-smoke-redactor.test.py
}

# Each section in a process of its own, with a temporary folder of its own, all at once. The
# output comes section by section, in the order given. Every section must say that it passed.
side_by_side() {
  local folder section pid pids="" failed=""
  folder="$(mktemp -d /tmp/source-gate.XXXXXX)"
  # Each section leads a process group, so that stopping this script stops what it started.
  set -m
  for section in "$@"; do
    mkdir "$folder/$section.tmp"
    { TMPDIR="$folder/$section.tmp" bash scripts/test-source-gate.sh "$section" && echo passed > "$folder/$section.verdict"; } \
      > "$folder/$section.log" 2>&1 < /dev/null &
    pids="$pids $!"
  done
  # Their folder goes when they have ended: until then they still write there.
  trap 'for pid in '"$pids"'; do kill -TERM -- "-$pid" 2>/dev/null || true; done; wait || true; rm -rf "'"$folder"'"; exit 143' INT TERM HUP
  wait
  trap - INT TERM HUP
  set +m
  for section in "$@"; do
    echo "== source gate: $section"
    cat "$folder/$section.log"
    [[ "$(cat "$folder/$section.verdict" 2>/dev/null)" == passed ]] || failed="$failed $section"
  done
  rm -rf "$folder"
  [[ -z "$failed" ]] || { echo "source gate: failed:$failed" >&2; return 1; }
}

# The release section makes and removes folders inside the checkout, so it does not run beside these.
quick() { side_by_side product-data prepush product-ui redteam audit trusted callers bus-wit locks; }

case "${1:-all}" in
  product-data) product_data ;;
  prepush) prepush ;;
  product-ui) product_ui ;;
  release) release ;;
  redteam) redteam ;;
  audit) audit ;;
  trusted) trusted ;;
  callers) callers ;;
  bus-wit) bus_wit ;;
  locks) locks ;;
  quick) quick ;;
  all) quick; release ;;
  *) echo "usage: $0 [quick|product-data|prepush|product-ui|release|redteam|audit|trusted|callers|bus-wit|locks]" >&2; exit 2 ;;
esac
