set -eu
[ "$1" = --install-only ]
mkdir -p "$HOME/.local/bin" "$HOME"/'Library/Application Support/elastos'
cp /Users/elacitymaster/code/wt-core3-s2a/scripts/tmp3pdv5kt9/setup-argv/current-elastos "$HOME/.local/bin/elastos"
chmod 755 "$HOME/.local/bin/elastos"
