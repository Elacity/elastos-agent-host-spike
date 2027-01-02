#!/usr/bin/env bash
# Mac and Linux run the same journeys for every change. They cover a person's first day, a paid app, writing to a
# friend and an agent that works for its owner. The required check in ci.yml stops a change if a journey fails.
# A builder runs the same command on a machine of their own.
#
# It builds what a release ships, once, then walks the journeys in a real browser with Home started as a person starts it,
# and asks scripts/v3-acceptance/journey_gate.py whether each run is green. Nothing is tried again: a red run stays red.
#
# Usage: ci-journeys.sh OUT [--times N] [--private] [--handed FILE SHA256]...
#        ci-journeys.sh --programs FILE [--share NAME]
#   OUT         the table of run 1, 2 ... goes to OUT/1, OUT/2 ...
#   --times N   walk them N times in a row with the same programs, to see whether they are steady (default: 1)
#   --private   also keep what the tests saw, in OUT/N/private.txt. Never commit or upload it; refused in CI
#   --programs  only build, and put the programs into FILE. CI does that in a job of its own, so that neither the build nor
#               the walk needs the time of both. --share runtime or helpers builds only these, for two jobs side by side
#   --handed    build nothing: walk with the programs of FILE. It has to have this SHA-256, and to be from this very commit
#               and system. Once for the file of each share
#
# The change has to be committed: the result names the commit. The machine needs Rust, node and Playwright's Chromium
# (scripts/v3-installed-binary-acceptance.sh says how it finds them), port 8090, and the pinned AI engine and model of path 14
# (V3_ENGINE_ARCHIVE and V3_ENGINE_MODEL).
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
usage() { sed -n '2,21p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit 2; }
out="${1:-}" times=1 private="" programs="" handed=() only="" share=()
if [[ "$out" == --programs ]]; then
  [[ $# == 2 || ( $# == 4 && "$3" == --share && "$4" =~ ^(runtime|helpers)$ ) ]] && [[ -n "$2" && "$2" != -* ]] || usage
  only=1 programs="$2" out="" share=("${@:3}")
  shift $#
else
  [[ -n "$out" && "$out" != -* ]] || usage
  shift
fi
while (( $# )); do
  case "$1" in
    --times) [[ "${2:-}" =~ ^[1-9][0-9]*$ ]] || usage; times="$2"; shift 2 ;;
    --private) private=1; shift ;;
    --handed) [[ -n "${2:-}" && "$2" != -* && "${3:-}" =~ ^[0-9a-f]{64}$ ]] || usage; handed+=(--handed "$2" "$3"); shift 3 ;;
    *) usage ;;
  esac
done
[[ -z "$private" || -z "${CI:-}${GITHUB_ACTIONS:-}" ]] || { echo "--private is refused in CI: its logs and uploads are public" >&2; exit 2; }
export V3_BUILD=shipped
acceptance="$root/scripts/v3-installed-binary-acceptance.sh" gate="$root/scripts/v3-acceptance/journey_gate.py"
paths=()
for number in $(python3 "$gate" --paths); do paths+=(--path "$number"); done
if [[ -n "$only" ]]; then
  unset V3_START  # nothing is walked here, so this machine needs no browser
  rm -f "$programs"  # an older file is never taken for this one
  exec "$acceptance" --build-only --hand-on "$programs" ${share[@]+"${share[@]}"} "${paths[@]}"
fi
export V3_START=home
mkdir -p "$out"
out="$(cd "$out" && pwd)"
target="${CARGO_TARGET_DIR:-$root/target}"
[[ "$target" == /* ]] || target="$PWD/$target"
commit="$(git -C "$root" rev-parse --verify HEAD)"
# Without a browser no journey has a result. In CI the runner says that only at the end, after the long build.
CI='' V3_TREE="$root" python3 "$root/scripts/v3-acceptance/run.py" --ready "${paths[@]}"
own=""
if [[ ${#handed[@]} == 0 ]]; then
  own=1 programs="$target/v3-journeys/programs.tar"
  rm -f "$programs"  # what a run that was stopped left there is not what this one builds
  "$acceptance" --build-only --hand-on "$programs" "${paths[@]}"
  handed=(--handed "$programs" "$(python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$programs")")
fi
# What the machine has left. Home rightly refuses to go on with a full disk, and an agent's model without memory. The journeys
# are red then as well, and this line is what tells such a machine from a change that broke something.
left() { python3 -c 'import os, shutil, sys
words = f"{shutil.disk_usage(sys.argv[1]).free >> 30} GB of disk"
if os.path.exists("/proc/meminfo"):
    words += " and {} GB of memory".format(next(int(line.split()[1]) >> 20 for line in open("/proc/meminfo") if line.startswith("MemAvailable:")))
print(f"{sys.argv[2]}: this machine has {words} free")' "$out" "$1"; }
red=()
for (( number = 1; number <= times; number++ )); do
  place="$out/$number"
  rm -f "$place/v3-acceptance.json" "$place/v3-acceptance.txt"  # a table of an earlier time is no result of this one
  left "journeys, run $number of $times"
  words=(--out "$place" "${handed[@]}" "${paths[@]}")
  [[ -z "$private" ]] || words+=(--private "$place/private.txt")
  "$acceptance" "${words[@]}" || true  # the judge says what is missing
  python3 "$gate" "$commit" "$place/v3-acceptance.json" || { red+=("$number"); left "after this red run"; }
done
[[ -z "$own" ]] || rm -f "$programs"
green=$(( times - ${#red[@]} ))
if (( times == 1 )); then verb=is; else verb=are; fi
echo "$green of $times runs $verb green.${red[*]:+ Red: ${red[*]}}"
(( green == times ))
