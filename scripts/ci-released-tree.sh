#!/usr/bin/env bash
# Check out the last released Runtime beside the candidate:
#
#   CI_MIXED_VERSION_TAG=v2.0.1 ci-released-tree.sh NEW_FOLDER
#
# The merge line builds this tree and pairs it with the candidate. The nightly builds it
# too, only so that the merge line finds its compiled crates in the cache.
set -euo pipefail
tree="${1:?Name the new folder}"
tag="${CI_MIXED_VERSION_TAG:?Name the released tag}"
# Fork adaptation: this fork never carries v* tags (a v* push would start the release
# jobs), so the released tag is fetched read-only from the upstream repository instead of
# origin. The empty extraheader drops the checkout's token for this one fetch, so the
# public read sends no credentials; nothing is pushed.
python3 -I "$(dirname "$0")/repeat-download.py" \
  git -c http.https://github.com/.extraheader= fetch --no-tags --depth 1 \
  https://github.com/elastos/elastos-runtime.git "refs/tags/$tag:refs/tags/$tag"
git worktree add --detach "$tree" "refs/tags/$tag"
git -C "$tree" rev-parse HEAD
