#!/usr/bin/env bash
# Adds the two examples that make.sh made to your running Home: add.sh [address of your Home]
# You say yes three times in Home: to your own publisher key, and to each of the two apps. Home adds a paid app only
# for an owner who has a copy, so buy one of each first: Marketplace, Your copies.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
elastos="${ELASTOS:-elastos}"
shown_as="${SHOWN:-shown}"
home="${1:-http://localhost:8090}"

field() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$1" "$2"; }

signature="$here/$shown_as-book/bundle.sig.json"
[[ -f "$signature" ]] || { echo "Run make.sh first." >&2; exit 1; }
secret="$(python3 -c 'import secrets; print(secrets.token_urlsafe(32))')"
curl --fail-with-body --silent --show-error "$home/api/home/publisher-trust/request" -H "Origin: $home" \
  -H 'Content-Type: application/json' \
  --data "{\"did\":\"$(field "$signature" signer_did)\",\"app_name\":\"four-seasons\",\"requester_secret\":\"$secret\"}"
echo
read -r -p "Home asks whether you trust your own publisher key. Say yes there, then press Enter here. "
for name in book dice; do
  bundle="$here/$shown_as-$name/bundle"
  staged="$("$elastos" stage-bundle "$bundle" --signature "$bundle.sig.json")"
  echo "$staged"
  cid="$(printf '%s\n' "$staged" | grep -oE 'baf[a-z2-7]{50,}' | head -1)"
  echo "Home asks whether to install it. Say yes there."
  "$elastos" capsule install "$cid"
done
echo "Both are among your apps. They open for whoever has a copy."
