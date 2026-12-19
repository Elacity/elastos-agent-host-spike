# Studio merge-queue runner: host-side controls

CI's `test-elastos-shard` job runs on our own Mac Studio for merge-queue runs of this
fork's `spike/agent-host` branch, and for same-repository pull requests whose head
branch starts with `claude/` (`.github/workflows/ci.yml`, jobs `test-elastos-shard`
and `musl-check-linux-arm64`). Everything else stays on GitHub's hosted runners. The
repository is public, so the runner must never take any other job.

This folder holds reviewable copies of the host-side files that enforce that:

| File | Where the live copy runs | What it does |
| --- | --- | --- |
| `mq-only.sh` | inside the VM template, as the runner's job-started hook | refuses every job that is not this repo's `spike/agent-host` merge-queue run or a same-repository `claude/` pull request |
| `slot-loop.sh` | on the orchestrator Mac | clones a fresh VM for each job, gives it a one-job registration, deletes it after, then audits which job ran |
| `ci-runner.yaml` | Lima VM recipe on the Studio | the VM template: no host folders, no root for jobs, the fence applied at every boot |
| `fence.sh` | inside the VM, at every boot (as the last provision step of `ci-runner.yaml`) | the egress fence: DNS to Lima's gateway and the internet only |
| `sudo-shim.sh` | inside the VM as `/usr/local/bin/sudo` (embedded in `ci-runner.yaml`) | gives jobs no root: it answers Playwright's dependency request only when every package is already installed, and runs nothing |
| `lockcheck.sh` | inside each fresh clone, as root, fed by `slot-loop.sh` | prints the values the pre-job lock check compares with its pins |

**The live host files must match these copies. Update both together.** A
change to either the live hook or this copy without the other is a bug.

Private details are replaced by placeholders: `<studio-user>@<studio-host>` is
the Studio's SSH login and `<office>` is the orchestrator's office folder. The
address ranges in `fence.sh` are kept as they are: `192.168.5.0/24` is Lima's
built-in user network, where `192.168.5.2` is the VM's gateway, its DNS server
and the Studio host itself. The rest are the standard private, carrier-grade
NAT, link-local and multicast ranges, not lab addresses. No tokens are in these
files.

## The five locks

A job reaches the Studio only if all of these let it through.

1. **`runs-on` picks the Studio label only for this repo's queue and for
   same-repository `claude/` pull requests.** In `ci.yml`,
   `test-elastos-shard` asks for `[self-hosted, linux, arm64, elastos-mq]`
   when the event is `merge_group`, the repository is
   `Elacity/elastos-agent-host-spike`, and the ref starts with
   `refs/heads/gh-readonly-queue/spike/agent-host/pr-`, and also when the
   event is `pull_request`, the repository is that same fork, the head
   repository equals the repository, and the head branch starts with
   `claude/`. `musl-check-linux-arm64` asks for those same labels only on
   that pull-request case; its merge-queue runs stay on `ubuntu-22.04-arm`.
   Every other event, repository, fork or head branch stays on the hosted
   runner that job already used. `scripts/ci-release-policy-test.py` and
   `scripts/ci-pr-studio-test.py` evaluate those expressions.
2. **The job-started hook refuses anything else.** A pull request can edit
   `ci.yml` and ask for the label anyway, so lock 1 alone is not enough. The
   runner runs `mq-only.sh` before any step of every job; it exits 0 only for
   repository `Elacity/elastos-agent-host-spike` and either event `merge_group`
   with a ref starting `refs/heads/gh-readonly-queue/spike/agent-host/pr-`, or
   event `pull_request` whose event file names that same repository as the
   head repository and a head ref starting with `claude/` in any letter case,
   matching GitHub Actions `startsWith`. Otherwise it exits 1 and the job fails
   before its first step. These values come from the runner itself, not from
   the workflow file. `ci-release-policy-test.py` and
   `scripts/ci-pr-studio-test.py` run this committed hook against each case.
3. **Each job runs in a fresh VM clone that is deleted after it.**
   `slot-loop.sh` clones the stopped `ci-runner` template, runs exactly one job
   in the clone, then stops and deletes it, so nothing a job does outlives it.
   The VM has no host folders mounted (`mounts: []`). Its firewall
   (`fence.sh`, re-applied as root at every boot) lets the VM open new
   connections only to the internet and to DNS on Lima's gateway. The Studio
   host (`192.168.5.2`, apart from DNS), the rest of Lima's network, the home
   LAN, the tailnet and every other private, link-local or multicast range are
   refused, and so is all IPv6 (the VM has no IPv6 route). The VM can still
   answer connections the host opens to it, which is how `slot-loop.sh` drives
   it. **Jobs have no root**, so a job cannot lift the fence or change the hook:
   the template removes the runner's sudo rule, and `/usr/local/bin/sudo` is
   `sudo-shim.sh`, which runs nothing for a non-root caller (a root caller,
   such as Lima's own boot steps, gets the real `sudo`, which gives root
   nothing new). No VM port is forwarded to the Studio (`portForwards`
   ignores every guest address, port and protocol; checked on a live clone on
   7 Dec 2026 with TCP and UDP listeners on IPv4 and IPv6, any address and
   loopback: none appeared on the Studio). Before each job `slot-loop.sh` checks the
   fresh clone against pinned SHA-256 values: the hook file, the shim, the live
   fence rules (`iptables` and `ip6tables`), the hook line in the runner's
   `.env` (exactly one hook line), no leftover runner registration, `sudo -l`
   saying the runner may not use sudo at all (it covers `/etc/sudoers` and
   every group), and the runner in exactly the groups `kvm` and `runner`.
   `lockcheck.sh` stops on any failing command, so a partial answer never
   matches. On any mismatch it deletes the clone, alerts and pauses.
4. **The post-job audit pauses the loop on any job that is not allowed.** After each job,
   `slot-loop.sh` reads every workflow run created in the last 25 hours and
   updated since the clone started (all pages; a job can come from a run
   queued earlier, and re-runs keep their creation time) and asks GitHub which
   job the one-job runner took. If no job is found for the runner at all (an
   older re-run, or a runner the job killed), that counts as unproved too. If it was not a
   `merge_group` run on a `gh-readonly-queue/spike/agent-host/` branch, and not a
   same-repository `pull_request` whose head branch starts with `claude/` in
   any letter case, or if GitHub cannot be read, the loop writes an alert and
   pauses itself (the `PAUSE` file) until a person looks.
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

A merge-queue run, and a same-repository pull request whose head branch starts
with `claude/`, execute that pull request's own content, including its workflow
file. Anyone who can add a pull request to the queue, or open such a branch
(write access), can therefore run code on the runner. That is why locks 3 and 4
exist: the code runs without root in a throwaway VM that cannot reach the lab.
What is left is a kernel or hypervisor escape from inside the VM, the same
class of risk as any VM-based CI.

### Building the template

1. `limactl create --name ci-runner ci-runner.yaml` and start it. The first
   boot installs the packages, the shim and the fence. Later boots install
   `musl-tools` whenever `musl-gcc` is missing, so an existing template still
   gets the compiler `musl-check-linux-arm64` needs.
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

- The first full ARM64 `test-elastos-shard` run in the queue has not happened yet.
  Earlier ARM64 runs covered the Rust suites; the Playwright, content-sandbox
  and end-to-end steps are first proven by that queue run. If an ARM64-only step
  fails, the job fails and the queue stops (it never passes silently); the fix
  then is either a test fix or reverting the `runs-on` line.
- If the Studio is down, queue runs wait for it. There is no hosted fallback.
