#!/usr/bin/env bash
# The page tests that open the real app pages in a browser: `just product-ui-browser` and
# CI's page-layouts both run this file.
#
#   product-ui-browser.sh          every page test
#   product-ui-browser.sh pages    all but the phone test
#   product-ui-browser.sh phone    the phone and tablet test, which takes as long as the others together
#
# A red test does not stop the others: the end names every red one, and any red one makes
# this script end with 1. No test reads what another one left.
set -euo pipefail
cd "$(dirname "$0")/.."

PHONE=(
  scripts/home-phone-layout-smoke.mjs
)
PAGES=(
  scripts/assistant-reply-layout-browser-smoke.mjs
  scripts/right-to-left-browser.test.mjs
  scripts/people-product-layout-smoke.mjs
  scripts/inbox-product-layout-smoke.mjs
  scripts/marketplace-product-layout-smoke.mjs
  scripts/creator-dialog-layout-smoke.mjs
  scripts/marketplace-card-states-dom-smoke.mjs
  scripts/marketplace-third-party-install-smoke.mjs
  scripts/marketplace-paid-app-smoke.mjs
  scripts/isolation-ui-truth-browser-smoke.mjs
  scripts/library-product-layout-smoke.mjs
  scripts/library-menu-smoke.mjs
  scripts/library-shared-cid-smoke.mjs
  scripts/home-library-open-headless-smoke.mjs
  scripts/browser-product-layout-smoke.mjs
  scripts/browser-viewer-settings-chromium.test.mjs
  scripts/system-uiux-layout-smoke.mjs
  scripts/system-window-policy-browser-smoke.mjs
  scripts/chat-room-configured-layout-smoke.mjs
  scripts/home-frame-layout-smoke.mjs
  scripts/wallet-product-layout-smoke.mjs
  scripts/wallet-signin-browser-smoke.mjs
  scripts/walletconnect-storage-smoke.mjs
  scripts/elacity-reader-smoke.mjs
)

(( $# <= 1 )) || { echo "usage: $0 [all|pages|phone]" >&2; exit 2; }
case "${1-all}" in
  all) files=("${PAGES[@]}" "${PHONE[@]}") ;;
  pages) files=("${PAGES[@]}") ;;
  phone) files=("${PHONE[@]}") ;;
  *) echo "usage: $0 [all|pages|phone]" >&2; exit 2 ;;
esac

red=()
for file in "${files[@]}"; do
  echo "== $file"
  SECONDS=0
  run=(node "$file")
  [[ "$file" != *.test.mjs ]] || run=(node scripts/run-node-tests.mjs "$file")
  verdict=ok
  "${run[@]}" < /dev/null || { verdict=RED; red+=("$file"); }
  echo "== $verdict $file (${SECONDS} s)"
done

if (( ${#red[@]} > 0 )); then
  echo "${#red[@]} of ${#files[@]} page tests are red:" >&2
  for file in "${red[@]}"; do
    [[ "${GITHUB_ACTIONS:-}" != true ]] || echo "::error file=$file::page test $file is red"
    echo "  $file" >&2
  done
  exit 1
fi
echo "All ${#files[@]} page tests passed."
