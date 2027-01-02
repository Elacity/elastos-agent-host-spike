#!/usr/bin/env bash
# Which v3 checks really work in the program people install? This installs a release build of `elastos`
# in clean temporary Homes and tries the paths of the v3 plan there. No test-only features.
#
# PLUG YOUR TEST IN: edit scripts/v3-acceptance/path-NN-*.py for your path. Nothing else.
#   1. `with Case("YOUR-CHECK") as case:` then `with case.check("YOUR-CHECK") as proven:`.
#   2. `home = case.home().install().start(); home.enrol()` gives a signed Home with an owner and a passkey.
#   3. Do what a user does, with the installed program only: home.run(...), home.post(...), and
#      home.open_from_launcher(...) for an app that a person opens (home.launch(cid) is the developer's way).
#   4. Call `proven("what works")` once, at the end: the only way to PASS, and only if the installed program was used.
#      A failed `assert` is FAIL and must mean the product did wrong. `raise NotConnected("why")`; a wait that runs
#      out is NO RESULT. To prove a refusal use home.refused(bundle, signature, "the_refusal_code").
#   5. Try it: scripts/v3-installed-binary-acceptance.sh --bin DIR --path 4
#
# Usage: v3-installed-binary-acceptance.sh [--tree DIR] [--bin DIR] [--path N]... [--out DIR] [--require-all]
#          [--build-only [--hand-on FILE] [--share NAME]...] [--part N] [--handed FILE SHA256]...
#   --tree DIR     the checkout to build and test (default: this one). Its own path files are used when it has them
#   --bin DIR      programs that are already built, for trying a test out. Nobody can tell which source made
#                  them, so the table names no commit and closes no check (default: build them with cargo)
#   --out DIR      where v3-acceptance.json and v3-acceptance.txt go (default: target/v3-acceptance)
#   --build-only   build the programs and stop, so that a run that has to wait for its turn holds nothing up
#   --hand-on FILE with --build-only: put the programs into FILE for other machines, and print its SHA-256
#   --share NAME   with --build-only: only this share of the programs, so that several machines build them side by side:
#                  runtime (elastos and its worker), helpers (everything else of this commit), earlier or later (the other
#                  releases that path 10 starts from and goes to). Without it: all of them
#   --handed FILE SHA256  build nothing: try, or with --perf measure, the programs of that file. It must have that SHA-256 and be from this very
#                  commit, system and V3_BUILD, so the table names the commit and can close a check as any other. Once for
#                  the file of each share
#   --part N       only the paths of part N of a divided run (PARTS in run.py). combine.py takes all parts together
#   --private FILE what the tests saw, in full. Never commit or upload it; refused in CI
#   V3_START=home  in front of the command starts Home as a person does, with `elastos home --browser`. Only that
#                  closes a check; one path at a time on a machine. Without it: `elastos gateway`, the quick way
#   V3_BUILD=shipped  builds what a release ships: its list of programs, its target and its settings, all read from
#                  the tested tree's scripts/publish-release.sh. Only that closes a check. Without it: a quick build
#   V3_RUNTIME=glibc  with V3_BUILD=shipped on Linux: `elastos` is the release's second Runtime, for the C library of
#                  the system, which can load connection modules (CARRIER-1). Every other program stays the static one
#   --perf         measure PERF-1's four limits (scripts/perf-gate.py) instead of trying the paths
#   --release DIR  with --perf, install the programs and component apps from the release used by combine.py
#   --require-all  exit 1 unless every check passes. Without it the table only reports: exit 0.
set -euo pipefail
umask 077
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="" built=0 only="" onward="" handed=() shares=() part="" perf="" tree="$root" out="$root/target/v3-acceptance" paths=() require=()
release=()
usage() { sed -n '2,39p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }
while (( $# )); do
  case "$1" in
    --tree) tree="$(cd "$2" && pwd)"; shift 2 ;;
    --private) require+=(--private "$2"); shift 2 ;;
    --bin) bin="$(cd "$2" && pwd)"; shift 2 ;;
    --path) paths+=(--path "$2"); shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --build-only) only=1; shift ;;
    --hand-on) onward="$2"; shift 2 ;;
    --share) shares+=("$2"); shift 2 ;;
    --handed) handed+=("$2" "$3"); shift 3 ;;
    --part) part="$2"; shift 2 ;;
    --perf) perf=1; shift ;;
    --release) release=(--release "$2"); shift 2 ;;
    --require-all) require+=(--require-all); shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
kind="${V3_BUILD:-quick}"
[[ ${#release[@]} == 0 || ( -n "$perf" && -z "$only" ) ]] || { echo "--release needs a --perf run" >&2; exit 2; }
[[ ${#release[@]} == 0 || -z "$bin${V3_RUNTIME:-}" ]] || { echo "--release supplies its own programs and Runtime" >&2; exit 2; }
[[ "$kind" == quick || "$kind" == shipped ]] || { echo "V3_BUILD is $kind; it can be quick or shipped" >&2; exit 2; }
runtime="${V3_RUNTIME:-}"
[[ -z "$runtime" || ( "$runtime" == glibc && "$kind" == shipped && -z "$bin" && "$(uname -s)" == Linux ) ]] \
  || { echo "V3_RUNTIME can only be glibc, on Linux, for a build with V3_BUILD=shipped" >&2; exit 2; }
[[ -z "$onward" || -n "$only" && -z "$bin" ]] || { echo "--hand-on needs --build-only, and no --bin" >&2; exit 2; }
for share in ${shares[@]+"${shares[@]}"}; do
  [[ -n "$only" && -z "$bin" && "$share" =~ ^(runtime|helpers|earlier|later)$ ]] \
    || { echo "--share is runtime, helpers, earlier or later, with --build-only and no --bin" >&2; exit 2; }
done
wants() { [[ ${#shares[@]} == 0 || " ${shares[*]} " == *" $1 "* ]]; }
[[ ${#handed[@]} == 0 || -z "$bin$only" && ${#release[@]} == 0 ]] || { echo "--handed goes with none of --bin, --build-only and --release" >&2; exit 2; }
chosen=(${paths[@]+"${paths[@]}"})  # what run.py is told; a part knows its own paths
if [[ -n "$part" ]]; then
  [[ ${#paths[@]} == 0 ]] || { echo "--part names its paths itself; use it without --path" >&2; exit 2; }
  numbers="$(python3 "$root/scripts/v3-acceptance/run.py" --paths-of "$part")" || { echo "there is no part $part" >&2; exit 2; }
  for number in $numbers; do paths+=(--path "$number"); done
  chosen=(--part "$part")
fi
# What the browser steps need, asked before the build.
V3_TREE="$tree" V3_MEASURES="$perf" python3 "$root/scripts/v3-acceptance/run.py" --ready ${paths[@]+"${paths[@]}"}
later="$kind${runtime:+-$runtime}"  # the later releases of path 10 are kept for each kind of program
if [[ -n "$bin" ]]; then
  kind=given
else
  target="${CARGO_TARGET_DIR:-$tree/target}"
  [[ "$target" == /* ]] || target="$PWD/$target"
  # From inside the tested tree: cargo and rustup read their settings from the current folder, and the build
  # folder in .cargo/config.toml must be this tree's own, never one that another tree also builds in.
  # What git says before the build. run.py compares it with what git says before and after the tests.
  V3_COMMIT="$(V3_BUILT=1 V3_TREE="$tree" python3 "$root/scripts/v3-acceptance/run.py" --source)"
  export V3_COMMIT
  # The programs of this build only: the files Cargo names itself, in a folder that starts empty.
  mkdir -p "$target"
  bin="$(mktemp -d "$target/v3-programs-XXXXXX")"
fi
if [[ ${#handed[@]} != 0 ]]; then
  rm -rf "$target/v3-later-$later" "$target/v3-earlier"
  for (( at = 0; at < ${#handed[@]}; at += 2 )); do
    V3_BUILT=1 V3_BUILD="$kind" V3_TREE="$tree" python3 "$root/scripts/v3-acceptance/run.py" --take "${handed[at]}" "${handed[at + 1]}" \
      "$bin" "$target/v3-later-$later" "$target/v3-earlier" || { rm -rf "$bin" "$target/v3-later-$later" "$target/v3-earlier"; exit 2; }
  done
  built=1
  [[ ! -f "$target/v3-earlier/release.tar" ]] || export V3_EARLIER="$target/v3-earlier"
elif [[ "$kind" != given ]]; then
  compile() {
    (cd "$1" && CARGO_TARGET_DIR="$target" cargo build --locked --release \
      --message-format=json-render-diagnostics "${@:3}") | python3 "$root/scripts/v3-acceptance/run.py" --collect "$2"
  }
  build() { compile "$tree/$1" "$bin" "${@:2}"; }
  # Stage the worker Cargo just named before building the runtime that embeds it. It lies in one place for all runs and
  # is written only when it changed: Cargo makes the whole runtime again for another name or a newer file, and a run
  # that built ahead would do that while it holds Home's port.
  preview_worker() {
    local worker="$bin/elastos-component-worker" kept="$target/v3-preview-worker"
    unset ELASTOS_PREVIEW_WORKER
    build elastos "$@" -p elastos-component-worker --bin elastos-component-worker || return
    if [[ ! -f "$worker" ]]; then
      rm -f "$kept"  # one of an older build is never taken for it
    elif ! cmp -s "$worker" "$kept"; then
      cp "$worker" "$kept.new" && mv -f "$kept.new" "$kept" || return
    fi
    export ELASTOS_PREVIEW_WORKER="$kept"
  }
  # The connection module that a Runtime brings when it can load one. An older tree has none.
  direct_line() {
    ! declare -F build_direct_line > /dev/null || (cd "$tree" && CARGO_TARGET_DIR="$target" build_direct_line "$@" \
      && printf %s "$ELASTOS_DIRECT_LINE_LIBRARY" > "$bin/.direct-line") || { echo "the Direct line module was not built" >&2; exit 2; }
    [[ ! -f "$bin/.direct-line" ]] || { ELASTOS_DIRECT_LINE_LIBRARY="$(cat "$bin/.direct-line")"; export ELASTOS_DIRECT_LINE_LIBRARY; rm "$bin/.direct-line"; }
  }
  version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$tree/elastos/Cargo.toml" 2>/dev/null || true)"
  # Path 10 installs two later releases too: this source with the next version, and the same with one planted line, so
  # that its Home never becomes ready. They are built like the program itself and before it, so that Cargo's last
  # program is the one under test, and they are kept for this commit: a run that built ahead has them when it holds the
  # port. The arguments are the target's. Without them only path 10 has no result. A measurement tries no path.
  later() {
    [[ -z "$perf" ]] && wants later || return 0
    [[ ${#paths[@]} == 0 || " ${paths[*]} " == *" 10 "* ]] || return 0
    local made="$target/v3-later-$later" next name folder
    [[ "$V3_COMMIT" =~ ^[0-9a-f]{40}$ && -n "$version" ]] || return 0
    [[ "$(cat "$made/commit" 2>/dev/null)" != "$V3_COMMIT" ]] || return 0
    rm -rf "$made"
    mkdir "$made" \
      && next="$(cd "$tree" && python3 scripts/update-hop-compare.py later-source "$made/work" --target-version "$version" \
        | python3 -c 'import json, sys; print(json.load(sys.stdin)["version"])')" \
      && for name in next never-ready; do
        folder="$tree/elastos"
        [[ "$name" == next ]] || folder="$made/work/never-ready-source/elastos"
        ELASTOS_RELEASE_VERSION="$next" compile "$folder" "$made/work/$name" "$@" -p elastos-server --bin elastos \
          && cp "$made/work/$name/elastos" "$made/$name" || return 1
      done && rm -rf "$made/work" && echo "$V3_COMMIT" > "$made/commit"
  }
  # Path 10 also starts from an earlier release that it compiles from that release's own source. That source never changes,
  # so a machine keeps what it made once, beside path 10's other inputs. Without it one half of UPG-1 has no result.
  earlier() {
    [[ -z "$perf" ]] && wants earlier || return 0
    [[ ${#paths[@]} == 0 || " ${paths[*]} " == *" 10 "* ]] || return 0
    local inputs="${RUNNER_TEMP:-$HOME/.cache}/elastos-v3-acceptance/inputs" folder
    folder="$(python3 "$tree/scripts/update-hop-compare.py" keep-source-release "$inputs/source-release" "$target/v3-earlier-work" \
      --kubo-cache "$inputs/kubo" | python3 -c 'import json, sys; told = sys.stdin.read(); print(json.loads(told)["folder"]) if told else sys.exit(1)')" \
      && export V3_EARLIER="$folder" || echo "the earlier release of path 10 was not built" >&2
  }
  later_too() { later "$@" || { rm -rf "$target/v3-later-$later"; echo "the two later releases of path 10 were not built" >&2; }; }
  ! wants helpers || build elastos -p elastos-bundle-identity --bin bundle-cid
  # Everything a release builds for this system, with the list, the target and the settings of the release itself.
  shipped() {
    cd "$tree"
    source scripts/publish-release.sh
    declare -F release_build_settings >/dev/null \
      || { echo "this commit does not say how a release is built; merge main" >&2; exit 2; }
    local platform name directory
    case "$(uname -s):$(uname -m)" in
      Linux:x86_64) platform=linux-amd64 ;;
      Linux:aarch64) platform=linux-arm64 ;;
      Darwin:arm64) platform=darwin-arm64 ;;
      *) echo "no release is built for $(uname -s) $(uname -m)" >&2; exit 2 ;;
    esac
    # What this shell or machine sets for its own builds would make other programs than the release job makes.
    local setting
    for setting in $(compgen -e); do
      case "$setting" in
        CARGO_PROFILE_* | CARGO_BUILD_TARGET | CARGO_TARGET_*_LINKER | CARGO_UNSTABLE_* | *RUSTFLAGS | RUSTC* | \
          ELASTOS_RELEASE_* | MACOSX_DEPLOYMENT_TARGET | CC | CC_* | CXX | CXX_* | AR | AR_* | LDFLAGS | CPPFLAGS | \
          CFLAGS* | CXXFLAGS* | SDKROOT) unset "$setting" ;;
      esac
    done
    for setting in "${CARGO_HOME:-$HOME/.cargo}"/config "${CARGO_HOME:-$HOME/.cargo}"/config.toml; do
      if [[ -e "$setting" ]] && grep -qE '^[[:space:]]*\[(profile|build|target|env|unstable)|rustflags' "$setting"; then
        echo "$setting changes how this machine builds, so this would not be the shipped build" >&2
        exit 2
      fi
    done
    release_build_settings "$platform"
    # A release always names its version; without it the program calls itself a development build.
    export ELASTOS_RELEASE_VERSION="$version"
    set -- ${RELEASE_TARGET_ARGS[@]+"${RELEASE_TARGET_ARGS[@]}"}
    unset ELASTOS_DIRECT_LINE_LIBRARY
    if ! wants runtime && ! wants later; then
      :
    elif [[ "$runtime" == glibc ]]; then
      # Linked with the C library of this machine, which is at least as new as the release's own baseline.
      (release_glibc_settings "$platform" && direct_line "${RELEASE_TARGET_ARGS[@]}" \
        && preview_worker "${RELEASE_TARGET_ARGS[@]}" && later_too "${RELEASE_TARGET_ARGS[@]}" \
        && { ! wants runtime || build elastos "${RELEASE_TARGET_ARGS[@]}" -p elastos-server --bin elastos; })
    else
      [[ "$platform" != darwin-* ]] || direct_line
      preview_worker "$@"
      later_too "$@"
      ! wants runtime || build elastos "$@" -p elastos-server --bin elastos
    fi
    wants helpers || return 0
    release_programs "$platform" > "$bin/.programs"
    while IFS= read -r name; do
      directory="$(resolve_capsule_dir "$name")"
      build "$directory" "$@"
    done < "$bin/.programs"
    rm "$bin/.programs"
    # As in build_supported_direct_assets: a program of its own, signed on a Mac.
    if jq -e --arg platform "$platform" '.external["browser-vz-engine-supervisor"].platforms[$platform]' \
        components.json >/dev/null; then
      build elastos "$@" -p elastos-vz --bin browser-vz-engine-supervisor
      if [[ "$platform" == darwin-arm64 ]]; then
        cp "$bin/browser-vz-engine-supervisor" "$bin/.signed"  # Cargo's own file stays as it is
        scripts/dev/sign-elastos-vz/sign.sh "$bin/.signed"
        mv -f "$bin/.signed" "$bin/browser-vz-engine-supervisor"
      fi
    fi
  }
  # The program with its default features, then every helper components.json gives a Home.
  quick() {
    [[ -z "$version" ]] || export ELASTOS_RELEASE_VERSION="$version"  # an update names it, so a quick build does too
    # Without the names of its functions, as a release: with them it is larger than the updaters that people have take.
    export CARGO_PROFILE_RELEASE_STRIP=symbols
    if wants runtime || wants later; then
      if [[ -f "$tree/elastos/crates/elastos-direct-line/Cargo.toml" ]]; then
        cd "$tree"
        source scripts/publish-release.sh
        direct_line
      fi
      preview_worker
      later_too
      ! wants runtime || build elastos -p elastos-server --bin elastos
    fi
    wants helpers || return 0
    build elastos -p elastos-home-icon -p localhost-provider
    for provider in $(python3 -c 'import json, sys
print(*(name for name, entry in json.load(open(sys.argv[1]))["external"].items() if entry.get("provider_runtime")))' \
      "$tree/components.json"); do
      if [[ -f "$tree/capsules/$provider/Cargo.toml" ]]; then build "capsules/$provider"; fi
    done
  }
  # With --release only bundle-cid is built here. The gate checks and stages the release itself.
  if [[ ${#release[@]} == 0 ]]; then
    earlier
    ("$kind")
    wants runtime || rm -f -- "$bin/elastos-component-worker"  # the later releases needed it; it goes with the runtime
  fi
  built=1
fi
# Path 10's own programs, and where git keeps the record of the tested tree when that is not in the tree.
if [[ "$built" == 1 && "$(cat "$target/v3-later-$later/commit" 2>/dev/null)" == "$V3_COMMIT" ]]; then export V3_LATER="$target/v3-later-$later"; fi
export V3_GIT_DIR="${GIT_DIR:-}"
export V3_BUILD="$kind" V3_BUILT="$built" V3_TREE="$tree" V3_BIN="$bin" V3_REAL_HOME="$HOME" V3_RUNTIME="$runtime"
if [[ -n "$only" && "$kind" != given ]]; then
  ended=0
  [[ -z "$onward" ]] || python3 "$root/scripts/v3-acceptance/run.py" --hand-on "$onward" || ended=$?
  rm -f -- "$bin"/*; rmdir "$bin"; exit "$ended"  # the links; Cargo keeps the programs
fi
[[ -x "$bin/bundle-cid" ]] || { echo "bundle-cid is missing in $bin; build it with -p elastos-bundle-identity" >&2; exit 2; }
[[ ${#release[@]} != 0 || -x "$bin/elastos" ]] || { echo "elastos is missing in $bin" >&2; exit 2; }
[[ -z "$perf" ]] || exec python3 "$tree/scripts/perf-gate.py" "$out" ${release[@]+"${release[@]}"}
exec python3 "$root/scripts/v3-acceptance/run.py" --out "$out" ${chosen[@]+"${chosen[@]}"} ${require[@]+"${require[@]}"}
