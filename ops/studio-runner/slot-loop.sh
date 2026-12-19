#!/bin/bash
# slot-loop.sh <slot>: runs on the orchestrator Mac (Sash's yes, 7 Dec 2026). Each pass clones a FRESH
# VM from the stopped ci-runner template on Studio 1, checks the clone's locks against pinned values,
# mints a one-job (JIT) runner config for this repo, runs exactly one job in that clone, then stops
# and deletes the clone. Nothing a job does outlives it. The GitHub token never leaves this Mac; the
# one-job config goes in on stdin.
slot=$1; R=Elacity/elastos-agent-host-spike; ST="<studio-user>@<studio-host>"; L=/opt/homebrew/bin/limactl
M="<office>/mq-runner"; LOG="$M/slot$slot.log"; A="<office>/chains/heartbeat-alerts.log"
# Pinned locks (sha256): the job-started hook, the no-root sudo shim, and the egress fence rules (iptables + ip6tables OUTPUT).
HOOK_SHA=150091a0ce21c3a47ecdde8b0e0865c44a425600a5276cb0a4bd4cceeca1e5e1
SHIM_SHA=c1a339141e6bc2e84b29a6f4c2549a48b8cd3d15cb480275be5769d00aaadadf
FENCE_SHA=d83f251b4f69fd9864587e894cf92f529e9bdf76d5b9eb2390df5d7139a5e16b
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
  # Lock check before any job (lockcheck.sh, run as root in the clone): hook, shim and fence rules match their pins,
  # exactly one hook line in the runner's .env, no leftover registration, sudo -l saying the runner may not use sudo
  # at all (it reads /etc/sudoers and every group), and the runner in exactly the groups kvm and runner.
  got=$(ssh "$ST" "$L shell $N /usr/bin/sudo bash -s" < "$M/lockcheck.sh" 2>>"$LOG")
  want="$HOOK_SHA $SHIM_SHA $FENCE_SHA hooks=1/1 left=0 denied=1 groups=kvm,runner"
  if [ "$got" != "$want" ]; then
    ssh "$ST" "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1
    pause "SECURITY: Studio runner clone $N failed its lock check (got: $got)"; continue; fi
  jit=$(gh api -X POST "repos/$R/actions/runners/generate-jitconfig" -f name="studio1-$N" -F runner_group_id=1 \
        -f 'labels[]=self-hosted' -f 'labels[]=linux' -f 'labels[]=arm64' -f 'labels[]=elastos-mq' -f work_folder=_work --jq .encoded_jit_config 2>>"$LOG")
  if [ -z "$jit" ]; then log "could not mint a runner config"; ssh "$ST" "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1; sleep 120; continue; fi
  log "$N locks verified; waiting for a merge-queue or claude/ pull-request job"
  printf '%s\n' "$jit" | ssh -o ServerAliveInterval=30 "$ST" "$L shell $N /usr/bin/sudo -u runner bash -c 'umask 022 && ulimit -n 65536 && cd /home/runner/slot1 && read -r J && ./run.sh --jitconfig \"\$J\"'" >> "$LOG" 2>&1
  rc=$?; log "$N runner exited ($rc); hook evidence, then deleting the clone"
  ssh "$ST" "$L shell $N /usr/bin/sudo -u runner timeout 10 find /home/runner/slot1/_diag -maxdepth 1 -type f -name 'Worker_*.log' -exec grep -h -D skip -iE 'job.started|hook' {} +" 2>/dev/null | head -8 >> "$LOG"
  ssh "$ST" "$L stop -f $N; $L delete -f $N" >/dev/null 2>&1
  # Audit: every job this one-job runner took must be a spike/agent-host merge_group run, or a
  # same-repository pull_request whose head branch starts with claude/ in any letter case. Read every run created
  # in the last 25 hours and updated since the clone started (less 10 minutes for clock skew), all pages. A job
  # the audit cannot find (an older re-run, a runner the job killed) counts as unproved, as does a GitHub read
  # failure: the loop pauses whenever no job is found for this runner.
  since=$(date -u -v-25H -j -f %Y-%m-%dT%H:%M:%SZ "$T0" +%Y-%m-%dT%H:%M:%SZ)
  upd=$(date -u -v-10M -j -f %Y-%m-%dT%H:%M:%SZ "$T0" +%Y-%m-%dT%H:%M:%SZ)
  runs=$(gh api --paginate "repos/$R/actions/runs?per_page=100&created=>=$since" --jq ".workflow_runs[] | select(.updated_at >= \"$upd\") | \"\(.id) \(.event) \(.head_branch) \(.head_repository.full_name)\"" 2>>"$LOG") \
    || { pause "Studio runner audit could not read runs after studio1-$N"; continue; }
  bad=""; found=0
  while read -r id ev br repo; do
    [ -n "$id" ] || continue
    j=$(gh api --paginate "repos/$R/actions/runs/$id/jobs?per_page=100&filter=all" --jq ".jobs[] | select(.runner_name == \"studio1-$N\") | .name" 2>>"$LOG") \
      || { bad="audit read failed for run $id"; break; }
    [ -z "$j" ] && continue
    found=$((found+1))
    allowed=0
    case "$ev|$br" in
      "merge_group|gh-readonly-queue/spike/agent-host/pr-"*) allowed=1 ;;
      "pull_request|"[Cc][Ll][Aa][Uu][Dd][Ee]/*) [ "$repo" = "$R" ] && allowed=1 ;;
    esac
    [ "$allowed" = 1 ] || bad="run $id ($ev on $br from ${repo:-unknown}) job $j"
  done <<< "$runs"
  [ -z "$bad" ] && [ "$found" = 0 ] && bad="no job for studio1-$N was found (runner exit $rc)"
  [ -n "$bad" ] && pause "SECURITY: Studio runner studio1-$N audit failed: $bad"
  [ -n "$bad" ] || log "$N audit: $found job(s), all merge-queue or claude/ pull-request"
  sleep 5
done
