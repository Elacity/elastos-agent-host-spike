#!/bin/bash
# slot-loop.sh <slot>: runs on the orchestrator Mac (Sash's yes, 7 Dec 2026). Each pass clones a FRESH
# VM from the stopped ci-runner template on Studio 1, checks the clone's locks against pinned values,
# mints a one-job (JIT) runner config for this repo, runs exactly one job in that clone, then stops
# and deletes the clone. Nothing a job does outlives it. The GitHub token never leaves this Mac; the
# one-job config goes in on stdin.
slot=$1; R=Elacity/elastos-agent-host-spike; ST="<studio-user>@<studio-host>"; L=/opt/homebrew/bin/limactl
M="<office>/mq-runner"; LOG="$M/slot$slot.log"; A="<office>/chains/heartbeat-alerts.log"
# Pinned locks (sha256): the job-started hook, the no-root sudo shim, and the egress fence rules (iptables + ip6tables OUTPUT).
HOOK_SHA=6153b5cb385e8d257f70571f732a314b8951f3619a105ab1a4abd1d173f22776
SHIM_SHA=a06dbc4df091ea4125a1b08ba782b7d9f7ef549ee84019fb0cc60e6c4cfc4ed6
FENCE_SHA=c9f2e2ee270c90fe22bf6d7b2e822d42a4257579ce6b8338be8feca68985c650
log() { echo "$(date '+%d %b %H:%M') slot$slot $*" >> "$LOG"; }
pause() { echo "$(date '+%d %b %H:%M') ALERT CTO: $*; loop paused" >> "$A"; touch "$M/PAUSE"; }
while :; do
  [ -f "$M/PAUSE" ] && { sleep 60; continue; }
  # Remove any clone of this slot a dropped connection left behind; if that fails, stop and say so.
  ssh "$ST" "for v in \$($L list -q | grep '^mq$slot-'); do $L stop -f \$v; $L delete -f \$v; done; ! $L list -q | grep -q '^mq$slot-'" >/dev/null 2>&1 \
    || { pause "Studio runner slot$slot could not remove an old clone"; continue; }
  N=mq$slot-$(date +%s); T0=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  if ! ssh "$ST" "$L clone ci-runner $N --cpus=16 --memory=96 --tty=false >/dev/null 2>&1 && $L start $N --tty=false >/dev/null 2>&1"; then
    log "could not clone/start $N"; ssh "$ST" "$L delete -f $N" >/dev/null 2>&1; sleep 120; continue; fi
  # Lock check before any job: hook installed and pinned, runner has no root, fence pinned, no leftover registration.
  got=$(ssh "$ST" "$L shell $N /usr/bin/sudo bash -c 'sha256sum </home/runner/mq-only.sh; sha256sum </usr/local/bin/sudo; (iptables -S OUTPUT; ip6tables -S OUTPUT) | sha256sum; grep -cx ACTIONS_RUNNER_HOOK_JOB_STARTED=/home/runner/mq-only.sh /home/runner/slot1/.env; ls -a /home/runner/slot1 | grep -cE \"^[.](credentials|runner)\"; ls /etc/sudoers.d | grep -cvE \"^(README|90-cloud-init-users)\$\"; id -nG runner'" 2>>"$LOG" | awk '{print $1}' | tr '\n' ' ')
  want="$HOOK_SHA $SHIM_SHA $FENCE_SHA 1 0 0 runner "
  if [ "$got" != "$want" ]; then
    ssh "$ST" "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1
    pause "SECURITY: Studio runner clone $N failed its lock check (got: $got)"; continue; fi
  jit=$(gh api -X POST "repos/$R/actions/runners/generate-jitconfig" -f name="studio1-$N" -F runner_group_id=1 \
        -f 'labels[]=self-hosted' -f 'labels[]=linux' -f 'labels[]=arm64' -f 'labels[]=elastos-mq' -f work_folder=_work --jq .encoded_jit_config 2>>"$LOG")
  if [ -z "$jit" ]; then log "could not mint a runner config"; ssh "$ST" "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1; sleep 120; continue; fi
  log "$N locks verified; waiting for a merge-queue job"
  printf '%s\n' "$jit" | ssh -o ServerAliveInterval=30 "$ST" "$L shell $N /usr/bin/sudo -u runner bash -c 'umask 022 && ulimit -n 65536 && cd /home/runner/slot1 && read -r J && ./run.sh --jitconfig \"\$J\"'" >> "$LOG" 2>&1
  log "$N runner exited ($?); hook evidence, then deleting the clone"
  ssh "$ST" "$L shell $N /usr/bin/sudo bash -c \"grep -h -iE 'job.started|hook' /home/runner/slot1/_diag/Worker_*.log 2>/dev/null | head -8\"" >> "$LOG" 2>&1
  ssh "$ST" "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1
  # Audit: every job this one-job runner took must be a spike/agent-host merge_group run. Reads every run
  # created since the clone started (all pages). Any failure to read GitHub counts as unproved: pause.
  runs=$(gh api --paginate "repos/$R/actions/runs?per_page=100&created=>=$T0" --jq '.workflow_runs[] | "\(.id) \(.event) \(.head_branch)"' 2>>"$LOG") \
    || { pause "Studio runner audit could not read runs after studio1-$N"; continue; }
  bad=""
  while read -r id ev br; do
    [ -n "$id" ] || continue
    j=$(gh api --paginate "repos/$R/actions/runs/$id/jobs?per_page=100&filter=all" --jq ".jobs[] | select(.runner_name == \"studio1-$N\") | .name" 2>>"$LOG") \
      || { bad="audit read failed for run $id"; break; }
    [ -z "$j" ] && continue
    case "$ev|$br" in "merge_group|gh-readonly-queue/spike/agent-host/pr-"*) ;; *) bad="run $id ($ev on $br) job $j";; esac
  done <<< "$runs"
  [ -n "$bad" ] && pause "SECURITY: Studio runner studio1-$N audit failed: $bad"
  sleep 5
done
