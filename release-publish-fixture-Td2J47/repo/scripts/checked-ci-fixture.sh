#!/usr/bin/env bash
# Operator Mac steps between the key-free Release package run and the seed.
#
#   scripts/release-publish.sh prepare RUN_ID VERSION [PLATFORM ...]
#       Verify the run's native inputs and write unsigned signing input for
#       VERSION. Defaults to all three platforms; include aarch64-darwin.
#       A prerelease (X.Y.Z-alpha.N) publishes on canary. A final X.Y.Z
#       publishes on stable, needs all three platforms, tag vX.Y.Z on the
#       source, the source on main with main's tree, and that version in
#       elastos/Cargo.toml. Canary Homes accept the stable head too.
#   scripts/release-publish.sh policy VERSION SIGNER KEY OPENSSL
#       Write the exact signer policy for that unsigned input and print the
#       signing command. SIGNER is the installed release-signer.py copy.
#   scripts/release-publish.sh seed VERSION SIGNED_DIR
#       Print the seed import sequence for that signed set. It uses the seed's
#       signed installed provider and RELEASE_SEED_PUBLISH_RUNTIME (defaults
#       to the installed Runtime).
#   scripts/release-publish.sh seed-upgrade RUN_ID
#       Print the sequence that installs the approved CI publication tool and
#       its source, preserving the seed's signed Runtime/provider installation.
#
# Environment: RELEASE_SEED (ssh host) and RELEASE_SEED_DATA (seed service data
# dir) for prepare; seed also needs RELEASE_SEED_UNIT (service unit),
# RELEASE_SEED_STAGE (seed staging dir) and RELEASE_SEED_RUNTIME (installed
# Runtime path); RELEASE_SEED_PUBLISH_RUNTIME selects the separate publication
# tool after seed-upgrade; seed-upgrade also needs RELEASE_SEED_USER (service user).
# RELEASE_WORK defaults to ~/.local/share/elastos-release. RELEASE_ORIGIN
# defaults to the public origin. See docs/VERSIONING.md "Publishing a release".
# RELEASE_APPROVAL names a pre-existing operator-owned approval outside RELEASE_WORK.
# It pins source H, trusted builder W/tree/ref, the public delivery tuple and gh.
# Historical packages need a new attested build; this tool creates no approval.
# RELEASE_COMMUNITY_DIR (prepare) names the custodian's community-profile output
# for the Community network the approved source pins; unset, the release names none.
set -euo pipefail
umask 077

REPO=elastos/elastos-runtime
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ORIGIN="${RELEASE_ORIGIN:-https://elastos.elacitylabs.com}"
WORK_ROOT="${RELEASE_WORK:-$HOME/.local/share/elastos-release}"
SOURCE_ROOT=/opt/elastos/release-source
PUBLISH_TOOL=/opt/elastos/release-tools/elastos

die() { echo "release-publish: $*" >&2; exit 1; }
need_env() { local name; for name; do [[ -n "${!name:-}" ]] || die "set $name"; done; }
# The Runtime reads dirs::data_dir()/elastos, i.e. $XDG_DATA_HOME/elastos; ELASTOS_DATA_DIR alone is not enough.
need_seed_data() {
    need_env RELEASE_SEED_DATA
    [[ "$RELEASE_SEED_DATA" == /*/elastos ]] \
        || die "RELEASE_SEED_DATA must be an absolute path ending in /elastos, because the Runtime reads \$XDG_DATA_HOME/elastos"
}
sha() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
# One shell word in printed commands, whatever the value holds.
q() { printf '%q' "$1"; }
artifact_prefix() {
    case "$1" in aarch64-darwin) echo release-mac ;; *) echo "release-$1" ;; esac
}

# Bind each artifact ID/digest/name suffix to the approved builder and source.
provenance() {
    need_env RELEASE_APPROVAL
    python3 -I -S "$ROOT/scripts/release-provenance.py" "$@" \
        --approval "$RELEASE_APPROVAL" --work-root "$WORK_ROOT"
}

checked_artifact() {
    local run="$1" prefix="$2" found commit id digest attempt
    found=$(provenance artifact --run "$run" --prefix "$prefix") || die "package producer refused"
    read -r id digest commit attempt <<< "$found"
    [[ "$(gh api "repos/$REPO/compare/$commit...develop" --jq .status)" =~ ^(ahead|identical)$ ]] \
        || die "source $commit is not on develop"
    echo "$found"
}

# Bind the package source to successful CI on develop or its merge queue.
checked_ci() {
    local commit="$1" ci required jobs refused
    ci=$(gh api "repos/$REPO/actions/workflows/ci.yml/runs?head_sha=$commit&per_page=100" \
        --paginate | jq -s --arg commit "$commit" '[.[].workflow_runs[] | select(.head_sha == $commit
        and .path == ".github/workflows/ci.yml"
        and ((.event == "push" and .head_branch == "develop")
          or (.event == "merge_group" and ((.head_branch // "") | startswith("gh-readonly-queue/develop/"))))
        and .status == "completed" and .conclusion == "success")] | sort_by(.id)
        | last | if . == null then empty else {id, url: .html_url} end') || die "cannot read develop CI runs for $commit"
    [[ -n "$ci" ]] || die "source $commit needs a completed successful develop CI run (push or merge group)"
    required=$(gh api "repos/$REPO/branches/develop/protection" --jq \
        '.required_status_checks.contexts | if type == "array" and length > 0 then . else error("required CI jobs missing") end') \
        || die "cannot read develop required jobs"
    jobs=$(gh api "repos/$REPO/actions/runs/$(jq -r .id <<< "$ci")/jobs?filter=latest&per_page=100" \
        --paginate | jq -s '[.[].jobs[] | {name, status, conclusion}]') || die "cannot read develop CI jobs"
    refused=$(jq -nr --argjson required "$required" --argjson jobs "$jobs" '
        $required[] as $name | [$jobs[] | select(.name == $name)] as $matches |
        if ($matches | length) == 0 then "\($name): missing"
        else $matches[] | select(.status != "completed" or .conclusion != "success") |
            "\($name): \(.conclusion // .status)" end') || die "cannot check develop required jobs"
    [[ -z "$refused" ]] || die "develop CI run $(jq -r .id <<< "$ci") required jobs refused: $refused"
    echo "$ci"
}

# CI's update journey at the source starts from its pinned release: the head users run now, or for
# N+1 of a pair the head before N, once the public head is the N this Mac signed from the same run.
checked_update_pin() (
    local run="$1" version="$2" commit="$3" scratch
    scratch=$(realpath "$(mktemp -d)")
    trap 'rm -rf "$scratch"' EXIT
    git -C "$ROOT" fetch -q origin "$commit"
    git -C "$ROOT" show "$commit:scripts/update-hop-previous-release.json" > "$scratch/pin.json" \
        || die "source $commit has no update journey pin (scripts/update-hop-previous-release.json)"
    # Its CI also held the candidate to what the oldest release that updates in System can apply.
    git -C "$ROOT" show "$commit:scripts/update-hop-oldest-release.json" > "$scratch/oldest.json" \
        && jq -e '.schema == "elastos.update-hop.oldest-release/v1"' "$scratch/oldest.json" > /dev/null \
        || die "source $commit has no oldest System-update pin (scripts/update-hop-oldest-release.json)"
    curl -fsS --max-time 20 --max-filesize 262144 "$ORIGIN/release-head.json" > "$scratch/head.json" \
        || die "cannot read the public release head"
    provenance update-pin --run "$run" --version "$version" --pin "$scratch/pin.json" --head "$scratch/head.json" || exit 1
)
# Echo the channel VERSION publishes on: final versions are stable releases.
# A SemVer prerelease is a hyphen before any +build metadata.
release_channel() { [[ "${1%%+*}" == *-* ]] && echo canary || echo stable; }

# A stable release comes from its tag: vVERSION names the exact source commit,
# main contains it and main's tree is the source tree. Echoes the tag ref oid.
checked_tag() {
    local version="$1" commit="$2" tree="$3" ref tag_oid type target main
    ref=$(gh api "repos/$REPO/git/ref/tags/v$version" --jq '.object.type + " " + .object.sha') \
        || die "tag v$version is missing"
    read -r type tag_oid <<< "$ref"
    target="$tag_oid"
    if [[ "$type" == tag ]]; then
        ref=$(gh api "repos/$REPO/git/tags/$tag_oid" --jq 'select(.tag == "v'"$version"'") | .object.type + " " + .object.sha') \
            || die "tag v$version object refused"
        read -r type target <<< "$ref"
    fi
    [[ "$type" == commit && "$target" == "$commit" ]] || die "tag v$version does not name source $commit"
    [[ "$(gh api "repos/$REPO/compare/$commit...main" --jq .status)" =~ ^(ahead|identical)$ ]] \
        || die "source $commit is not on main"
    main=$(gh api "repos/$REPO/git/ref/heads/main" --jq .object.sha) || die "cannot read main"
    [[ "$(gh api "repos/$REPO/git/commits/$main" --jq .tree.sha)" == "$tree" ]] \
        || die "main $main differs from source tree $tree"
    echo "$tag_oid"
}

# Print the same source and run identities at each operator handoff.
checked_ci "$1"
