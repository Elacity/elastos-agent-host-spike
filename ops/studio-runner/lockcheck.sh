#!/bin/bash
# lockcheck.sh: run as root inside each fresh clone, before it gets a runner config (slot-loop.sh feeds it on stdin).
# Prints one line of plain values; slot-loop.sh compares it with pinned values and refuses the clone on any
# difference. Any failing command stops the script, so a partial line never matches. LOCKCHECK_ROOT and
# LOCKCHECK_SUDO exist only for ci-release-policy-test.py; slot-loop.sh sets neither (and sudo clears the environment).
set -euo pipefail
export LC_ALL=C
R=${LOCKCHECK_ROOT:-}; SUDO=${LOCKCHECK_SUDO:-/usr/bin/sudo}; E=$R/home/runner/slot1/.env
h=$(sha256sum < "$R/home/runner/mq-only.sh" | cut -d' ' -f1)
s=$(sha256sum < "$R/usr/local/bin/sudo" | cut -d' ' -f1)
# Each read on its own line, so either failing stops the script (a subshell would report only the last one).
v4=$(iptables -S OUTPUT); v6=$(ip6tables -S OUTPUT)
f=$(printf '%s\n%s\n' "$v4" "$v6" | sha256sum | cut -d' ' -f1)
hooks=$(grep -c '^ACTIONS_RUNNER_HOOK_JOB_STARTED=' "$E" || true)
exact=$(grep -cx 'ACTIONS_RUNNER_HOOK_JOB_STARTED=/home/runner/mq-only.sh' "$E" || true)
left=$(find "$R/home/runner/slot1" -maxdepth 1 \( -name '.credentials*' -o -name .runner \) | wc -l | tr -d ' ')
# Positive proof, not the absence of a phrase: sudo must say the runner is not allowed at all.
denied=$("$SUDO" -l -U runner 2>&1 | grep -c '^User runner is not allowed to run sudo on ' || true)
groups=$(id -nG runner | tr ' ' '\n' | sort | paste -sd, -)
echo "$h $s $f hooks=$hooks/$exact left=$left denied=$denied groups=$groups"
