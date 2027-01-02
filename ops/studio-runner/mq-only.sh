#!/bin/bash
# Job-started hook on the dedicated merge-queue runner.
# The repository is public: this machine runs ONLY merge-queue jobs of the configured branch,
# whatever a workflow file says. A failing hook fails the job before any of its steps run.
case "${GITHUB_REPOSITORY}|${GITHUB_EVENT_NAME}|${GITHUB_REF}" in
  "Elacity/elastos-agent-host-spike|merge_group|refs/heads/gh-readonly-queue/spike/agent-host/pr-"*) exit 0 ;;
esac
echo "::error::This runner takes only spike/agent-host merge-queue jobs; refused ${GITHUB_EVENT_NAME} on ${GITHUB_REF} in ${GITHUB_REPOSITORY}"
exit 1
