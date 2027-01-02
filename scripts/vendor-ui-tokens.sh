#!/usr/bin/env bash
# Vendors the shared UI token sheet (capsules/_shared/elastos-ui.css) and the
# Inter font into each participating capsule's browser dir. Capsules stay
# self-contained: no gateway route, no runtime sharing — just identical files
# stamped from one source (Principle 10: one canonical path; Principle 12:
# drift is contract drift).
#
#   ./scripts/vendor-ui-tokens.sh          # sync copies from the source
#   ./scripts/vendor-ui-tokens.sh --check  # fail (exit 1) if any copy drifted
set -euo pipefail

cd "$(dirname "$0")/.."

SOURCE_CSS="capsules/_shared/elastos-ui.css"
SOURCE_JS="capsules/_shared/elastos-theme.js"
SOURCE_KEYBOARD_JS="capsules/_shared/elastos-keyboard.js"
SOURCE_PICKER_JS="capsules/_shared/elastos-accent-picker.js"
FONT_FILES=(Inter-latin-var.woff2 Inter-SOURCE.txt OFL.txt)
HEADER="/* GENERATED from ${SOURCE_CSS} — do not edit. Run \`just vendor-ui\`. */"
JS_HEADER="/* GENERATED from ${SOURCE_JS} — do not edit. Run \`just vendor-ui\`. */"
KEYBOARD_JS_HEADER="/* GENERATED from ${SOURCE_KEYBOARD_JS} — do not edit. Run \`just vendor-ui\`. */"
PICKER_JS_HEADER="/* GENERATED from ${SOURCE_PICKER_JS} — do not edit. Run \`just vendor-ui\`. */"

# Capsules that consume the shared tokens today. Extend as apps migrate: a
# capsule joins this list in the same change that makes it reference the tokens,
# so no capsule ships assets it does not use.
# Entries are the browser-serving dir relative to capsules/ — most apps serve
# from a browser/ subdir; viewer-style capsules serve straight from their root.
# home/browser is the shell host (unlock surface), and the
# desktop and the apps that it draws use the same files. Former pages keep the same assets for regression tests.
# home-cli stays out: it is a sealed app that Home draws, without a
# page of its own. The vendored theme runtime owns no browser-profile
# storage, so it is safe in an opaque capsule; only the host installs a
# persistence adapter, in its own non-vendored file.
FORMER=../scripts/fixtures/former-pages
TARGETS=(
  browser/browser
  home/browser
  "$FORMER"/assistant/browser
  home/browser/settings
  "$FORMER"/library/browser
  creator/browser
  custody/browser
  "$FORMER"/marketplace/browser
  wallet/browser
  wallet-walletconnect/browser
  ../examples/gba-viewer/page/browser
  file-viewer/browser
)

MODE="${1:-sync}"
FAILED=0

stamped_source() {
  printf '%s\n' "$HEADER"
  cat "$SOURCE_CSS"
}

stamped_js_source() {
  printf '%s\n' "$JS_HEADER"
  cat "$SOURCE_JS"
}

stamped_keyboard_js_source() {
  printf '%s\n' "$KEYBOARD_JS_HEADER"
  cat "$SOURCE_KEYBOARD_JS"
}

stamped_picker_js_source() {
  printf '%s\n' "$PICKER_JS_HEADER"
  cat "$SOURCE_PICKER_JS"
}

for target_dir in "${TARGETS[@]}"; do
  browser_dir="capsules/${target_dir}"
  css_target="${browser_dir}/elastos-ui.css"

  if [[ ! -d "$browser_dir" ]]; then
    echo "[vendor-ui] MISSING capsule browser dir: ${browser_dir}" >&2
    exit 1
  fi

  js_target="${browser_dir}/elastos-theme.js"
  keyboard_js_target="${browser_dir}/elastos-keyboard.js"
  picker_js_target="${browser_dir}/elastos-accent-picker.js"

  if [[ "$MODE" == "--check" ]]; then
    if [[ ! -f "$css_target" ]] || ! diff -q <(stamped_source) "$css_target" >/dev/null 2>&1; then
      echo "[vendor-ui] DRIFT: ${css_target} does not match ${SOURCE_CSS}" >&2
      FAILED=1
    fi
    if [[ ! -f "$js_target" ]] || ! diff -q <(stamped_js_source) "$js_target" >/dev/null 2>&1; then
      echo "[vendor-ui] DRIFT: ${js_target} does not match ${SOURCE_JS}" >&2
      FAILED=1
    fi
    if [[ ! -f "$keyboard_js_target" ]] || ! diff -q <(stamped_keyboard_js_source) "$keyboard_js_target" >/dev/null 2>&1; then
      echo "[vendor-ui] DRIFT: ${keyboard_js_target} does not match ${SOURCE_KEYBOARD_JS}" >&2
      FAILED=1
    fi
    if [[ ! -f "$picker_js_target" ]] || ! diff -q <(stamped_picker_js_source) "$picker_js_target" >/dev/null 2>&1; then
      echo "[vendor-ui] DRIFT: ${picker_js_target} does not match ${SOURCE_PICKER_JS}" >&2
      FAILED=1
    fi
  else
    stamped_source > "$css_target"
    stamped_js_source > "$js_target"
    stamped_keyboard_js_source > "$keyboard_js_target"
    stamped_picker_js_source > "$picker_js_target"
    echo "[vendor-ui] stamped ${css_target}"
  fi
done

# Keep the subset and both notices together, including standalone copies.
font_dirs=(website/elastos/assets)
for target_dir in "${TARGETS[@]}" "$FORMER"/chat-room/browser "$FORMER"/inbox/browser; do
  font_dirs+=("capsules/$target_dir/assets/fonts")
done
for font_dir in "${font_dirs[@]}"; do
  files=("${FONT_FILES[@]}")
  # The example has one UPSTREAM.md for all of its packaged notices.
  if [[ "$font_dir" == capsules/../examples/gba-viewer/page/browser/assets/fonts ]]; then
    files=(Inter-latin-var.woff2)
  fi
  for file in "${files[@]}"; do
    source="capsules/_shared/fonts/$file"
    if [[ "$MODE" == "--check" ]]; then
      if ! cmp -s "$source" "$font_dir/$file"; then
        echo "[vendor-ui] DRIFT: $font_dir/$file does not match $source" >&2
        FAILED=1
      fi
    else
      mkdir -p "$font_dir"
      cp "$source" "$font_dir/$file"
    fi
  done
done

example_record=examples/gba-viewer/page/browser/UPSTREAM.md
example_notices() {
  cat capsules/gba-emulator/engine/UPSTREAM.md
  printf '\n## MPL-2.0.txt\n\n'
  cat capsules/gba-emulator/engine/MPL-2.0.txt
  printf '\n## Inter-SOURCE.txt\n\n'
  cat capsules/_shared/fonts/Inter-SOURCE.txt
  printf '\n## OFL.txt\n\n'
  cat capsules/_shared/fonts/OFL.txt
}
if [[ "$MODE" == "--check" ]]; then
  if ! cmp -s <(example_notices) "$example_record"; then
    echo "[vendor-ui] DRIFT: $example_record" >&2
    FAILED=1
  fi
else
  example_notices > "$example_record"
fi

# File sizes and transfer progress share one source in every consuming capsule.
for target_dir in home/browser "$FORMER"/assistant/browser home/browser/settings "$FORMER"/library/browser "$FORMER"/marketplace/browser browser/browser; do
  assets=(byte-format.js)
  case "$target_dir" in
    "$FORMER"/assistant/browser|home/browser/settings|"$FORMER"/library/browser|"$FORMER"/marketplace/browser) assets+=(transfer-progress.js transfer-progress.css) ;;
  esac
  for asset in "${assets[@]}"; do
    source="capsules/_shared/$asset"
    target="capsules/$target_dir/$asset"
    if [[ "$MODE" == "--check" ]]; then
      if ! cmp -s "$source" "$target"; then
        echo "[vendor-ui] DRIFT: $target" >&2
        FAILED=1
      fi
    else
      cp "$source" "$target"
    fi
  done
done

# Every page that asks a yes-or-no question uses the one shared helper.
for target_dir in home/browser wallet/browser "$FORMER"/library/browser home/browser/settings "$FORMER"/marketplace/browser creator/browser file-viewer/browser; do
  sheet_target="capsules/$target_dir/yes-no-sheet.js"
  if [[ "$MODE" == "--check" ]]; then
    if ! cmp -s capsules/_shared/yes-no-sheet.js "$sheet_target"; then
      echo "[vendor-ui] DRIFT: $sheet_target" >&2
      FAILED=1
    fi
  else
    cp capsules/_shared/yes-no-sheet.js "$sheet_target"
  fi
done

# Every drawing of an app's window is held by the same calls, and asks in the same way.
for target_dir in home/browser; do
  for asset in drawing-mount.js drawing-layers.js; do
    drawing_target="capsules/$target_dir/$asset"
    if [[ "$MODE" == "--check" ]]; then
      if ! cmp -s "capsules/_shared/$asset" "$drawing_target"; then
        echo "[vendor-ui] DRIFT: $drawing_target" >&2
        FAILED=1
      fi
    else
      cp "capsules/_shared/$asset" "$drawing_target"
    fi
  done
done

# The older page of Wallet says what a payment moves.
for target_dir in wallet/browser; do
  text_target="capsules/$target_dir/transaction-text.js"
  if [[ "$MODE" == "--check" ]]; then
    if ! cmp -s capsules/_shared/transaction-text.js "$text_target"; then
      echo "[vendor-ui] DRIFT: $text_target" >&2
      FAILED=1
    fi
  else
    cp capsules/_shared/transaction-text.js "$text_target"
  fi
done

# Connection windows and Home use the same pure presentation assets.
for target_dir in wallet-walletconnect/browser home/browser; do
  for asset in wallet-connection-loading.mjs wallet-connection-view.mjs wallet-connection-screens.mjs wallet-connection-view.css connection-wallet.png connection-walletconnect.png connection-metamask.png connection-unisat.png connection-SOURCE.md; do
    if [[ "$target_dir" == "home/browser" && ( "$asset" == "wallet-connection-view.css" || "$asset" == "wallet-connection-loading.mjs" ) ]]; then continue; fi
    if [[ "$MODE" == "--check" ]]; then
      if ! cmp -s "capsules/_shared/$asset" "capsules/$target_dir/$asset"; then
        echo "[vendor-ui] DRIFT: capsules/$target_dir/$asset" >&2
        FAILED=1
      fi
    else
      cp "capsules/_shared/$asset" "capsules/$target_dir/$asset"
    fi
  done
done

# Home mounts the same connection screens in a scoped dialog.
signin_css="capsules/home/browser/wallet-signin-connection.css"
if [[ "$MODE" == "--check" ]]; then
  if ! { printf '@scope (.signin-dialog) {\n'; cat capsules/_shared/wallet-connection-view.css; printf '}\n'; } | cmp -s - "$signin_css"; then
    echo "[vendor-ui] DRIFT: $signin_css" >&2
    FAILED=1
  fi
else
  { printf '@scope (.signin-dialog) {\n'; cat capsules/_shared/wallet-connection-view.css; printf '}\n'; } > "$signin_css"
fi

# Marketplace uses only the controller; its compact rows take Marketplace's own list styles.
for model_target in "$FORMER"/marketplace/browser/model-management.js home/browser/settings/model-management.js home/browser/settings/model-management.css; do
  model_source="capsules/_shared/${model_target##*/}"
  model_target="capsules/$model_target"
  if [[ "$MODE" == "--check" ]]; then
    if ! cmp -s "$model_source" "$model_target"; then
      echo "[vendor-ui] DRIFT: $model_target" >&2
      FAILED=1
    fi
  else
    cp "$model_source" "$model_target"
  fi
done

# Marketplace and Assistant present the same provider-owned model facts.
model_facts_source="scripts/fixtures/former-pages/assistant/browser/model-contract.js"
model_facts_target="scripts/fixtures/former-pages/marketplace/browser/model-contract.js"
if [[ "$MODE" == "--check" ]]; then
  if ! cmp -s "$model_facts_source" "$model_facts_target"; then
    echo "[vendor-ui] DRIFT: $model_facts_target" >&2
    FAILED=1
  fi
else
  cp "$model_facts_source" "$model_facts_target"
fi

# Elacity Reader and Viewer read PDFs and packed files with the same programs.
for asset in zip.js vendor/pdfjs/LICENSE vendor/pdfjs/README.md vendor/pdfjs/pdf.min.mjs vendor/pdfjs/pdf.worker.min.mjs; do
  reader_source="capsules/elacity-reader/browser/$asset"
  reader_target="capsules/file-viewer/browser/reading/$asset"
  if [[ "$MODE" == "--check" ]]; then
    if ! cmp -s "$reader_source" "$reader_target"; then
      echo "[vendor-ui] DRIFT: $reader_target" >&2
      FAILED=1
    fi
  else
    mkdir -p "$(dirname "$reader_target")"
    cp "$reader_source" "$reader_target"
  fi
done

# The phone push drawer ships only to capsules whose sidebar uses it.
for target_dir in "$FORMER"/marketplace/browser home/browser/settings custody/browser; do
  drawer_target="capsules/$target_dir/elastos-drawer.js"
  if [[ "$MODE" == "--check" ]]; then
    if ! cmp -s capsules/_shared/elastos-drawer.js "$drawer_target"; then
      echo "[vendor-ui] DRIFT: $drawer_target" >&2
      FAILED=1
    fi
  else
    cp capsules/_shared/elastos-drawer.js "$drawer_target"
  fi
done

for target_dir in "$FORMER"/assistant/browser; do
  model_target="capsules/$target_dir/model-selection.js"
  if [[ "$MODE" == "--check" ]]; then
    if ! cmp -s capsules/_shared/model-selection.js "$model_target"; then
      echo "[vendor-ui] DRIFT: $model_target" >&2
      FAILED=1
    fi
  else
    cp capsules/_shared/model-selection.js "$model_target"
  fi
done

if [[ "$MODE" == "--check" ]]; then
  if [[ "$FAILED" -ne 0 ]]; then
    echo "[vendor-ui] FAIL — run \`just vendor-ui\` and commit the result" >&2
    exit 1
  fi
  node scripts/check-notices.mjs
  echo "[vendor-ui] OK"
else
  node scripts/check-notices.mjs --write
fi
