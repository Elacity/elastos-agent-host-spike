#!/usr/bin/env bash
# The tests of the elastos-server library, in two halves that two CI jobs run side by side.
#
# test-elastos and test-elastos-agents both build this one large test program, with the same
# features: agents belong to the default features. Each ran all of its 8,600 tests, one job
# with nothing new to say. Now each test runs once:
#
#   names   the half of test-elastos-agents, as test filters
#   skips   the same names for test-elastos, which runs the whole workspace without them
#   check   compares the three lists of names: together the halves are the whole, and a
#           name that also stands in another program of the workspace is refused
#
# Both forms come from the one list below, and libtest matches both in the same way (the
# name contains the text), so a new test always belongs to exactly one half. The names are
# chosen by time: this half takes about seven tenths of the suite, because test-elastos
# also tests every other program. Tests that need the built programs stay over there.
# A documentation test is named after its module too and runs only in test-elastos, so no
# name may fit one: "carrier::" would also skip those of collaboration_carrier.
set -euo pipefail

HALF=(
  api::
  bundle_start_tests::
  carrier::community_core_tests::
  carrier::relay::
  carrier::tests::
  collaboration_contact_store::
  collaboration_core::tests::
  collaboration_direct_messages::
  custody_consent::
  protected_content_runtime::
  worker_load_home::
  worker_load_installed_tests::
)

count() { awk '/: test$/ { n++ } END { print n + 0 }' "$1"; }

case "${1:-}" in
  names) printf '%s\n' "${HALF[@]}" ;;
  skips) printf -- '--skip\n%s\n' "${HALF[@]}" ;;
  check)
    # Runs in elastos/, where both programs are built already; listing starts no test.
    lists="$(mktemp -d)"
    trap 'rm -rf "$lists"' EXIT
    self="${BASH_SOURCE[0]}"
    cargo test --workspace -- --list > "$lists/all"
    # shellcheck disable=SC2046  # one word per name, and no name has a space
    cargo test --workspace -- --list $(bash "$self" skips) > "$lists/rest"
    # shellcheck disable=SC2046
    cargo test --locked -p elastos-server --lib --features prototype-agents -- --list $(bash "$self" names) > "$lists/half"
    all="$(count "$lists/all")" rest="$(count "$lists/rest")" half="$(count "$lists/half")"
    echo "Workspace listed tests: ${all} (${rest} here, ${half} in test-elastos-agents)"
    if (( all == 0 || rest == 0 || half == 0 )); then
      echo "::error::a list of tests is empty" >&2
      exit 1
    fi
    # Equal as sorted lists, not only as numbers.
    if ! grep ': test$' "$lists/all" | LC_ALL=C sort > "$lists/whole" ||
       ! grep -h ': test$' "$lists/rest" "$lists/half" | LC_ALL=C sort | diff "$lists/whole" - >&2; then
      echo "::error::the two halves of the elastos-server suite are not the whole suite" >&2
      exit 1
    fi
    ;;
  *) echo "usage: $0 names|skips|check" >&2; exit 2 ;;
esac
