# Studio merge-queue runner: host-side controls

CI's `test-elastos` job runs on our own Mac Studio for merge-queue runs of this
fork's `spike/agent-host` branch (`.github/workflows/ci.yml`, job
`test-elastos`). Everything else stays on GitHub's hosted runners. The
repository is public, so the runner must never take any other job.

This folder holds reviewable copies of the host-side files that enforce that:

| File | Where the live copy runs | What it does |
| --- | --- | --- |
| `mq-only.sh` | inside the VM template, as the runner's job-started hook | refuses every job that is not this repo's `spike/agent-host` merge-queue run |
| `slot-loop.sh` | on the orchestrator Mac | clones a fresh VM for each job, gives it a one-job registration, deletes it after, then audits which job ran |
| `ci-runner.yaml` | Lima VM recipe on the Studio | the VM template: no host folders, private address ranges blocked |

**The live host files must match these copies. Update both together.** A
change to either the live hook or this copy without the other is a bug.

Private details are replaced by placeholders: `<studio-user>@<studio-host>` is
the Studio's SSH login and `<office>` is the orchestrator's office folder. The
address ranges in `ci-runner.yaml` are kept as they are: `192.168.5.0/24` is
Lima's built-in user network (the VM's own gateway and DNS), and the rest are
the standard private, carrier-grade NAT and link-local ranges, not lab
addresses. No tokens are in these files.

## The five locks

A job reaches the Studio only if all of these let it through.

1. **`runs-on` picks the Studio label only for this repo's queue.** In
   `ci.yml`, `test-elastos` asks for `[self-hosted, linux, arm64, elastos-mq]`
   only when the event is `merge_group`, the repository is
   `Elacity/elastos-agent-host-spike`, and the ref starts with
   `refs/heads/gh-readonly-queue/spike/agent-host/pr-`. Every other event,
   repository or ref gets `ubuntu-24.04`. `scripts/ci-release-policy-test.py`
   evaluates that expression for each case and checks that no other job in any
   workflow asks for a self-hosted runner.
2. **The job-started hook refuses anything else.** A pull request can edit
   `ci.yml` and ask for the label anyway, so lock 1 alone is not enough. The
   runner runs `mq-only.sh` before any step of every job; it exits 0 only for
   repository `Elacity/elastos-agent-host-spike`, event `merge_group` and a ref
   starting `refs/heads/gh-readonly-queue/spike/agent-host/pr-`. Otherwise it
   exits 1 and the job fails before its first step. These values come from the
   runner itself, not from the workflow file. `ci-release-policy-test.py` runs
   this committed hook against each case.
3. **Each job runs in a fresh VM clone that is deleted after it.**
   `slot-loop.sh` clones the stopped `ci-runner` template, runs exactly one job
   in the clone, then stops and deletes it, so nothing a job does outlives it.
   The VM has no host folders mounted (`mounts: []`), and its firewall rejects outbound traffic to private ranges (home LAN, tailnet,
   other private and link-local ranges); only Lima's own gateway and DNS stay
   open. It can reach the internet, as GitHub's hosted runners can.
4. **The post-job audit pauses the loop on any non-queue job.** After each job,
   `slot-loop.sh` asks GitHub which job the one-job runner took. If it was not a
   `merge_group` run on a `gh-readonly-queue/spike/agent-host/` branch, or if
   GitHub cannot be read, the loop writes an alert and pauses itself (the
   `PAUSE` file) until a person looks.
5. **Outside contributors need approval for every workflow run.** The repo
   setting requires a maintainer's approval before any workflow run from an
   external contributor's pull request. Checked on 7 Dec 2026:

   ```
   $ gh api repos/Elacity/elastos-agent-host-spike/actions/permissions/fork-pr-contributor-approval
   {"approval_policy":"all_external_contributors"}
   ```

### Registration and the token

Each job gets a single-use just-in-time (JIT) registration:
`slot-loop.sh` calls `generate-jitconfig` on this repository (a repository
runner, not an organisation runner) for one runner name, and that runner
takes one job and is removed. The GitHub token that mints it stays on the
orchestrator Mac; only the one-job config goes into the VM, on stdin.

## Trust that remains

A merge-queue run executes the queued pull request's own content, including its
workflow file. Anyone who can add a pull request to the queue (write access)
can therefore run code on the runner. That is why locks 3 and 4 exist: the code
runs in a throwaway VM that cannot reach the lab.
