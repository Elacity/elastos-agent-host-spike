#!/bin/bash
# lockcheck.sh: run as root inside each fresh clone, before it gets a runner config (slot-loop.sh feeds it on stdin).
# Prints one line of plain values; slot-loop.sh compares it with pinned values and refuses the clone on any difference.
E=/home/runner/slot1/.env
h=$(sha256sum < /home/runner/mq-only.sh | cut -d' ' -f1)
s=$(sha256sum < /usr/local/bin/sudo | cut -d' ' -f1)
f=$( (iptables -S OUTPUT; ip6tables -S OUTPUT) | sha256sum | cut -d' ' -f1)
hooks=$(grep -c '^ACTIONS_RUNNER_HOOK_JOB_STARTED=' "$E"); exact=$(grep -cx 'ACTIONS_RUNNER_HOOK_JOB_STARTED=/home/runner/mq-only.sh' "$E")
left=$(find /home/runner/slot1 -maxdepth 1 \( -name '.credentials*' -o -name .runner \) | wc -l)
sudo_rules=$(/usr/bin/sudo -l -U runner 2>&1 | grep -c 'may run')
groups=$(id -nG runner | tr ' ' '\n' | sort | paste -sd, -)
echo "$h $s $f hooks=$hooks/$exact left=$left sudo=$sudo_rules groups=$groups"
