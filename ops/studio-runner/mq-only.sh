#!/bin/bash
# Job-started hook on the Studio runner (Sash's yes, 7 Dec 2026; claude/ pull requests, 19 Dec 2026).
# The repository is public: this machine runs ONLY merge-queue jobs of our fork's spike/agent-host
# branch, and same-repository pull_request jobs whose head ref starts with claude/ in any letter
# case, matching GitHub Actions startsWith. A failing hook fails the job before any of its steps run.
refuse() {
  echo "::error::This runner takes only spike/agent-host merge-queue jobs and same-repository claude/ pull-request jobs; refused ${GITHUB_EVENT_NAME} on ${GITHUB_REF} in ${GITHUB_REPOSITORY}"
  exit 1
}
case "${GITHUB_REPOSITORY}|${GITHUB_EVENT_NAME}|${GITHUB_REF}" in
  "Elacity/elastos-agent-host-spike|merge_group|refs/heads/gh-readonly-queue/spike/agent-host/pr-"*) exit 0 ;;
esac
# Same-repository claude/ pull requests. Repository and event come from the runner environment.
# Head repository and head ref come from the event file the runner wrote. A missing file, a fork,
# a mismatched GITHUB_HEAD_REF, or any other head ref is refused.
if [ "${GITHUB_REPOSITORY}" = "Elacity/elastos-agent-host-spike" ] && [ "${GITHUB_EVENT_NAME}" = "pull_request" ]; then
  case "${GITHUB_REF}" in
    refs/pull/*/merge) ;;
    *) refuse ;;
  esac
  event_file="${GITHUB_EVENT_PATH:-}"
  if [ -z "$event_file" ] || [ ! -f "$event_file" ] || [ ! -r "$event_file" ]; then
    refuse
  fi
  parsed="$(python3 -I -c '
import json, sys
try:
    with open(sys.argv[1], encoding="utf-8") as handle:
        event = json.load(handle)
except (OSError, ValueError, TypeError):
    sys.exit(1)
pull = event.get("pull_request")
if not isinstance(pull, dict):
    sys.exit(1)
head = pull.get("head")
if not isinstance(head, dict):
    sys.exit(1)
repo = head.get("repo")
if not isinstance(repo, dict):
    sys.exit(1)
full_name = repo.get("full_name")
ref = head.get("ref")
if not isinstance(full_name, str) or not isinstance(ref, str) or not full_name or not ref:
    sys.exit(1)
sys.stdout.write(full_name + "\n" + ref + "\n")
' "$event_file")" || refuse
  head_repo="${parsed%%$'\n'*}"
  rest="${parsed#*$'\n'}"
  head_ref="${rest%%$'\n'*}"
  if [ "$head_repo" != "$GITHUB_REPOSITORY" ]; then
    refuse
  fi
  case "$head_ref" in
    [Cc][Ll][Aa][Uu][Dd][Ee]/*) ;;
    *) refuse ;;
  esac
  if [ "${GITHUB_HEAD_REF:-}" != "$head_ref" ]; then
    refuse
  fi
  exit 0
fi
refuse
