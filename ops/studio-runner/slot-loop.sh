#!/bin/bash
# slot-loop.sh <slot>: runs on the orchestrator Mac (Sash's yes, 7 Dec 2026). Each pass clones a FRESH
# VM from the stopped ci-runner template on Studio 1, mints a one-job (JIT) runner config for this
# repo, runs exactly one job in that clone, then stops and deletes the clone. Nothing a job does
# outlives it. The GitHub token never leaves this Mac; the one-job config goes in on stdin.
slot=$1; R=Elacity/elastos-agent-host-spike; ST="<studio-user>@<studio-host>"; L=/opt/homebrew/bin/limactl
M="<office>/mq-runner"; LOG=$M/slot$slot.log; A="<office>/chains/heartbeat-alerts.log"
log() { echo "$(date '+%d %b %H:%M') slot$slot $*" >> $LOG; }
while :; do
  [ -f $M/PAUSE ] && { sleep 60; continue; }
  # Remove any clone of this slot a dropped connection left behind; if that fails, stop and say so.
  ssh $ST "for v in \$($L list -q | grep '^mq$slot-'); do $L stop -f \$v; $L delete -f \$v; done; ! $L list -q | grep -q '^mq$slot-'" >/dev/null 2>&1 \
    || { echo "$(date '+%d %b %H:%M') ALERT CTO: Studio runner slot$slot could not remove an old clone; loop paused" >> $A; touch $M/PAUSE; continue; }
  N=mq$slot-$(date +%s)
  if ! ssh $ST "$L clone ci-runner $N --cpus=16 --memory=96 --tty=false >/dev/null 2>&1 && $L start $N --tty=false >/dev/null 2>&1"; then
    log "could not clone/start $N"; ssh $ST "$L delete -f $N" >/dev/null 2>&1; sleep 120; continue; fi
  jit=$(gh api -X POST repos/$R/actions/runners/generate-jitconfig -f name="studio1-$N" -F runner_group_id=1 \
        -f 'labels[]=self-hosted' -f 'labels[]=linux' -f 'labels[]=arm64' -f 'labels[]=elastos-mq' -f work_folder=_work --jq .encoded_jit_config 2>>$LOG)
  if [ -z "$jit" ]; then log "could not mint a runner config"; ssh $ST "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1; sleep 120; continue; fi
  log "$N waiting for a merge-queue job"
  printf '%s\n' "$jit" | ssh -o ServerAliveInterval=30 $ST "$L shell $N sudo -u runner bash -c 'umask 022 && ulimit -n 65536 && cd /home/runner/slot1 && read -r J && ./run.sh --jitconfig \"\$J\"'" >> $LOG 2>&1
  log "$N runner exited ($?); hook evidence, then deleting the clone"
  ssh $ST "$L shell $N sudo bash -c \"grep -h -iE 'job.started|hook' /home/runner/slot1/_diag/Worker_*.log 2>/dev/null | head -8\"" >> $LOG 2>&1
  ssh $ST "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1
  # Audit: the job this one-job runner took must be a spike/agent-host merge_group run. Any failure
  # to read GitHub counts as unproved: pause and alert rather than carry on.
  runs=$(gh api "repos/$R/actions/runs?per_page=60" --jq '.workflow_runs[] | "\(.id) \(.event) \(.head_branch)"' 2>>$LOG) \
    || { echo "$(date '+%d %b %H:%M') ALERT CTO: Studio runner audit could not read runs after studio1-$N; loop paused" >> $A; touch $M/PAUSE; continue; }
  bad=""
  while read -r id ev br; do
    j=$(gh api "repos/$R/actions/runs/$id/jobs?per_page=100&filter=all" --jq ".jobs[] | select(.runner_name == \"studio1-$N\") | .name" 2>>$LOG) \
      || { bad="audit read failed for run $id"; break; }
    [ -z "$j" ] && continue
    case "$ev|$br" in "merge_group|gh-readonly-queue/spike/agent-host/pr-"*) ;; *) bad="run $id ($ev on $br) job $j";; esac
  done <<< "$runs"
  [ -n "$bad" ] && { echo "$(date '+%d %b %H:%M') ALERT CTO: SECURITY: Studio runner studio1-$N audit failed: $bad. Loop paused." >> $A; touch $M/PAUSE; }
  sleep 5
done
