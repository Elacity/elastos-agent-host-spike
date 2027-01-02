# Merge-queue runner controls

CI's `test-elastos` and `test-elastos-agents` jobs (`.github/workflows/ci.yml`)
use the dedicated runner for the configured repository and merge queue.
Use hosted runners for other events.

This folder holds reviewable copies of the host-side files that enforce that:

| File | Where the live copy runs | What it does |
| --- | --- | --- |
| `mq-only.sh` | inside the VM template, as the runner's job-started hook | refuses every job that is not the configured merge-queue run |
| `slot-loop.sh` | on the orchestrator Mac | clones a fresh VM for each job, gives it a one-job registration, deletes it after, then audits which job ran |
| `ci-runner.yaml` | Lima VM recipe on the runner host | the VM template: no host folders, no root for jobs, the fence applied at every boot |
| `fence.sh` | inside the VM, at every boot (as the last provision step of `ci-runner.yaml`) | the egress fence: DNS to Lima's gateway and the internet only |
| `sudo-shim.sh` | inside the VM as `/usr/local/bin/sudo` (embedded in `ci-runner.yaml`) | gives jobs no root: it answers Playwright's dependency request only when every package is already installed, and runs nothing |
| `lockcheck.sh` | inside each fresh clone, as root, fed by `slot-loop.sh` | prints the values the pre-job lock check compares with its pins |

**The live host files must match these copies. Update both together.** A
change to either the live hook or this copy without the other is a bug.

Set `RUNNER_REPOSITORY` to the repository selected by the job hook,
`RUNNER_HOST` to the SSH destination and `RUNNER_STATE_DIR` to the folder
containing `mq-runner` and `chains`. The range `192.168.5.0/24` is Lima's
built-in user network, where `192.168.5.2` is the VM's gateway, its DNS server
and the runner host itself. The rest are the standard private, carrier-grade
NAT, link-local and multicast ranges, not lab addresses. No tokens are in these
files.

## The five locks

A job reaches the runner host only if all of these let it through.

1. **`runs-on` picks the runner host label only for this repo's queue.** In
   `ci.yml`, `test-elastos` and `test-elastos-agents` request the
   `elastos-mq` label only when the event is `merge_group`,
   the repository matches the hook and the ref is a pull request in the
   configured queue. Every other event,
   repository or ref gets `ubuntu-24.04`. `scripts/ci-release-policy-test.py`
   evaluates that expression for each case and checks which jobs
   can request a dedicated runner.
2. **The job-started hook refuses anything else.** A pull request can edit
   `ci.yml` and ask for the label anyway, so lock 1 alone is not enough. The
   runner runs `mq-only.sh` before any step of every job; it exits 0 only for
   the repository and queue prefix pinned in the hook and the event
   `merge_group`. Otherwise it
   exits 1 and the job fails before its first step. These values come from the
   runner itself, not from the workflow file. `ci-release-policy-test.py` runs
   this committed hook against each case.
3. **Each job runs in a fresh VM clone that is deleted after it.**
   `slot-loop.sh` clones the stopped `ci-runner` template, runs exactly one job
   in the clone, then stops and deletes it, so nothing a job does outlives it.
   The VM has no host folders mounted (`mounts: []`). Its firewall
   (`fence.sh`, re-applied as root at every boot) lets the VM open new
   connections only to the internet and to DNS on Lima's gateway. The runner host
   host (`192.168.5.2`, apart from DNS), the rest of Lima's network, the home
   LAN, the tailnet and every other private, link-local or multicast range are
   refused, and so is all IPv6 (the VM has no IPv6 route). The VM can still
   answer connections the host opens to it, which is how `slot-loop.sh` drives
   it. **Jobs have no root**, so a job cannot lift the fence or change the hook:
   the template removes the runner's sudo rule, and `/usr/local/bin/sudo` is
   `sudo-shim.sh`, which runs nothing for a non-root caller (a root caller,
   such as Lima's own boot steps, gets the real `sudo`, which gives root
   nothing new). No VM port is forwarded to the runner host (`portForwards`
   ignores every guest address, port and protocol; checked on a live clone
   with TCP and UDP listeners on IPv4 and IPv6, any address and
   loopback: none appeared on the runner host). Before each job `slot-loop.sh` checks the
   fresh clone against pinned SHA-256 values: the hook file, the shim, the live
   fence rules (`iptables` and `ip6tables`), the hook line in the runner's
   `.env` (exactly one hook line), no leftover runner registration, `sudo -l`
   saying the runner may not use sudo at all (it covers `/etc/sudoers` and
   every group), and the runner in exactly the groups `kvm` and `runner`.
   `lockcheck.sh` stops on any failing command, so a partial answer never
   matches. On any mismatch it deletes the clone, alerts and pauses.
4. **The post-job audit pauses the loop on any non-queue job.** After each job,
   `slot-loop.sh` reads every workflow run created in the last 25 hours and
   updated since the clone started (all pages; a job can come from a run
   queued earlier, and re-runs keep their creation time) and asks GitHub which
   job the one-job runner took. If no job is found for the runner at all (an
   older re-run, or a runner the job killed), that counts as unproved too. If it was not a
   `merge_group` run on the configured queue branch, or if
   GitHub cannot be read, the loop writes an alert and pauses itself (the
   `PAUSE` file) until a person looks.
5. **Outside contributors need approval for every workflow run.** The repo
   setting requires a maintainer's approval before any workflow run from an
   external contributor's pull request. The check:

   ```
   $ gh api "repos/$RUNNER_REPOSITORY/actions/permissions/fork-pr-contributor-approval"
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
runs without root in a throwaway VM that cannot reach the lab. What is left is
a kernel or hypervisor escape from inside the VM, the same class of risk as any
VM-based CI.

### Building the template

1. `limactl create --name ci-runner ci-runner.yaml` and start it. The first
   boot installs the packages, the shim and the fence.
2. Install the runner by hand: GitHub's `actions-runner` for linux-arm64,
   unpacked in `/home/runner/slot1` and owned by `runner`, with
   `ACTIONS_RUNNER_HOOK_JOB_STARTED=/home/runner/mq-only.sh` in its `.env`,
   and `mq-only.sh` copied to `/home/runner/mq-only.sh`. Do not register it;
   `slot-loop.sh` gives each clone its own one-job registration.
3. Restart the VM. This boot installs Playwright's browser packages with the
   runner's own Node 20, at the version `ci.yml` pins.
4. Stop it. It is now the template the slots clone from.

The pre-job lock check in `slot-loop.sh` verifies the hook, the shim, the
fence and the runner's settings on every clone, so a stale or altered template
is caught before any job.

### Known limits

- The first full ARM64 `test-elastos` run in the queue has not happened yet.
  Earlier ARM64 runs covered the Rust suites; the Playwright, content-sandbox
  and end-to-end steps are first proven by that queue run. If an ARM64-only step
  fails, the job fails and the queue stops (it never passes silently); the fix
  then is either a test fix or reverting the `runs-on` line.
- If the runner host is down, queue runs wait for it. There is no hosted fallback.

## Journey tests on macOS

Every CI run checks a person's first day, a paid app from another person and an agent working for its owner.
Two jobs do that on the Mac. `v3-journeys-programs-macos` builds the programs in two parts, `elastos` and all others, and
`v3-journeys-macos` walks with them. Both use the self-hosted Mac for the merge queue and GitHub's `macos-15` runner for all other runs.
The `required` check needs successful journeys on the Mac and on both Linux architectures.
A failed, cancelled or skipped journey job stops the change.

What it needs from the Mac machine, beside what the three jobs use already:

- it downloads Node 24 and 26 (`actions/setup-node`), Playwright's Chromium, the pinned AI engine from GitHub's releases
  and the pinned stand-in model from its maker. The machine may reach them, and nothing is installed as root;
- port 8090, which is free in a machine that runs one job;
- about 25 GB of free disk for the build, and three jobs more for each change in the queue.

Try it by hand in a fresh clone of the template, as the user `runner`, before the change that adds the job enters the queue. A Mac
that cannot walk the journeys would hold up every change:

```bash
git clone --branch <branch> <repository> tree && cd tree
rustup target add wasm32-unknown-unknown --toolchain 1.95.0
# Then the four steps of the job before the last two, by hand, and:
scripts/ci-journeys.sh "$HOME/journeys" --times 3 --private
```

To let the journeys report without stopping anything, take `v3-journeys-linux`, `v3-journeys-macos` and the two jobs that
build their programs out of `needs` of `required` in `ci.yml`, and out of the lists in `scripts/ci-release-policy-test.py`.
