#!/usr/bin/env bash
# The page tests that open the real app pages in a browser: `just product-ui-browser` and
# CI's page-layouts both run this file.
#
#   product-ui-browser.sh          every page test
#   product-ui-browser.sh desks    one of CI's four rows: desks, screens, market or pages
#
# One after another they took 37 minutes on 1 Jan 2027, and CI ends a row after 25. The rows
# took 11, 10, 9 and 8 minutes. A new page test goes into the list that is the shortest then.
#
# A red test does not stop the others: the end names every red one, and any red one makes
# this script end with 1. No test reads what another one left.
set -euo pipefail
cd "$(dirname "$0")/.."

DESKS=(
  scripts/system-app-desk-smoke.mjs
  scripts/app-screen-desk-smoke.mjs
)
SCREENS=(
  scripts/chat-room-configured-layout-smoke.mjs
  scripts/app-screen-smoke.mjs
  scripts/home-two-screens-smoke.mjs
  scripts/home-small-screens-smoke.mjs
)
MARKET=(
  scripts/marketplace-product-layout-smoke.mjs
  scripts/marketplace-card-states-dom-smoke.mjs
  scripts/marketplace-third-party-install-smoke.mjs
  scripts/marketplace-paid-app-smoke.mjs
  scripts/marketplace-own-copies-smoke.mjs
  scripts/wallet-screens-smoke.mjs
  scripts/wallet-product-layout-smoke.mjs
  scripts/wallet-signin-browser-smoke.mjs
  scripts/walletconnect-storage-smoke.mjs
)
PAGES=(
  scripts/home-desk-sizes-smoke.mjs
  scripts/assistant-reply-layout-browser-smoke.mjs
  scripts/right-to-left-browser.test.mjs
  scripts/people-product-layout-smoke.mjs
  scripts/inbox-product-layout-smoke.mjs
  scripts/inbox-screens-browser.mjs
  scripts/creator-dialog-layout-smoke.mjs
  scripts/isolation-ui-truth-browser-smoke.mjs
  scripts/library-product-layout-smoke.mjs
  scripts/library-menu-smoke.mjs
  scripts/library-photos-smoke.mjs
  scripts/library-shared-cid-smoke.mjs
  scripts/browser-product-layout-smoke.mjs
  scripts/browser-viewer-settings-chromium.test.mjs
  scripts/system-uiux-layout-smoke.mjs
  scripts/system-move.test.mjs
  scripts/home-app-question.test.mjs
  scripts/home-file-chooser.test.mjs
  scripts/system-rights.test.mjs
  scripts/home-frame-layout-smoke.mjs
  scripts/archive-screens-smoke.mjs
  scripts/people-screen-layout-smoke.mjs
  scripts/library-screen-layout-smoke.mjs
  scripts/creator-library-file-smoke.mjs
  scripts/custody-tab-smoke.mjs
  scripts/home-tab-smoke.mjs
  scripts/home-tab-pages-smoke.mjs
  scripts/chat-app-screens.test.mjs
  scripts/home-desk-browser-smoke.mjs
  scripts/home-desk-journeys-smoke.mjs
  scripts/home-desk-places-smoke.mjs
  scripts/elacity-reader-smoke.mjs
  scripts/website-download-browser.test.mjs
)

(( $# <= 1 )) || { echo "usage: $0 [all|desks|screens|market|pages]" >&2; exit 2; }
case "${1-all}" in
  all) files=("${PAGES[@]}" "${DESKS[@]}" "${SCREENS[@]}" "${MARKET[@]}") ;;
  desks) files=("${DESKS[@]}") ;;
  screens) files=("${SCREENS[@]}") ;;
  market) files=("${MARKET[@]}") ;;
  pages) files=("${PAGES[@]}") ;;
  *) echo "usage: $0 [all|desks|screens|market|pages]" >&2; exit 2 ;;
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
