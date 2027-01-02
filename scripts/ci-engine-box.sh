#!/usr/bin/env bash
# Prove the local AI engine's box on a disposable Home made from built binaries.
# usage: ci-engine-box.sh BINARIES ENGINE_ARCHIVE MODEL_GGUF EVIDENCE [harness options]
# On Ubuntu with the AppArmor limit on user namespaces, the stock refusal is
# proved first, then the documented remedy, on the same binaries.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
binaries="${1:?binaries}" engine="${2:?engine archive}" model="${3:?model}" evidence="${4:?evidence folder}"
shift 4
mkdir -p "$evidence"
# Assistant asks the model here, and it is a program since Home draws the apps itself.
rustup target add wasm32-unknown-unknown
scripts/build-component-capsule.sh capsules/assistant/sealed
# Unix socket paths are short, so the throwaway Homes live directly in /tmp.
root="$(mktemp -d /tmp/ebox.XXXXXX)"
# Only a CI runner deletes the throwaway Homes; anywhere else they stay.
remove=()
[[ "${CI:-}" != true ]] || remove=(--remove-home)
prove() {
    local name="$1"
    shift
    python3 scripts/installed-engine-box.py --binaries "$binaries" --engine "$engine" --model "$model" \
        --home "$root/$name" --out "$evidence/$name.json" ${remove[@]+"${remove[@]}"} "$@"
}
setting=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
if [[ "$(uname -s)" == Linux && -e "$setting" && "${CI:-}" == true ]]; then
    # Whatever happens, the machine leaves with the setting it came with.
    previous="$(cat "$setting")"
    trap 'sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns="$previous"' EXIT
    sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=1
    prove refusal --no-namespaces machine "$@"
    sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0
fi
prove box "$@"
[[ "${CI:-}" != true ]] || rmdir "$root"
