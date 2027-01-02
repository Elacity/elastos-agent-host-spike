#!/bin/sh
# Make the example app in C as a project of your own, build it, sign it with
# your own key, and open it in your browser.
#
#   examples/c-app/start.sh [folder]
#
# ELASTOS names another program than the installed `elastos`.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
project=${1:-c-desk}
elastos=${ELASTOS:-elastos}
if [ -e "$project" ]; then
    echo "$project exists already. Name another folder: $0 my-desk" >&2
    exit 1
fi
"$elastos" capsule init "$(basename "$project")" --dir "$(dirname "$project")" --language c --with-part >/dev/null
cp "$here/src/app.c" "$project/src/app.c"
mkdir -p "$project/parts/sums/src"
cp "$here/parts/sums/src/sums.c" "$project/parts/sums/src/sums.c"
cp "$here/parts/words/src/words.c" "$project/parts/words/src/words.c"
cd "$project"
"$elastos" capsule build
"$elastos" capsule sign
[ "${START_ONLY_BUILDS:-}" ] || exec "$elastos" capsule dev
