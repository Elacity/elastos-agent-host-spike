# redteam: a lab-only red team

This file is the one in-repo home of the red team's goal and of its
guards (a) to (e). Its task queue lives outside
this repo, so a reader finds here every rule the probes claim to keep.

## Lane goal

A lab-only red team. It writes adversarial probes and falsifier tests against
work **already merged** on the integration branch, and keeps every file it writes
under `lab/redteam/`. It changes no owner tree and never patches. It does not
raise a grade; it independently verifies, or falsifies, the evidence a grade
rests on. A clean probe says only "this probe did not break it on commit X". A
probe that breaks something is a finding, pinned to the exact merged commit and
PR it attacks, with an exact repro. The owner lane decides the fix.

Target areas (owner lane in brackets):

- confine: the provider seatbelt profiles `capsules/wallet-provider/confine.sb`
  and `capsules/did-provider/confine.sb`, and the shared contract check
  `capsules/wallet-provider/tests/confine.rs` [confine]; the model-provider
  profile `capsules/model-provider/confine.sb` [model-confine].
- provider: `capsules/model-provider` behaviour proofs and its
  `falsifiers.json` [provider].
- agent-host: `capsules/agent-host` falsifier and asks honesty [agent-host].
- wasm-capsule lab: the build and receipt in `lab/wasm-capsule`
  [wasm-capsule-lab], and its import pre-check `lab/wasm-capsule/audit`
  [wasm-audit].

## The guards

- **(a) Pin the target.** Every finding pins the merged commit hash and the PR
  number it attacks, plus the sha256 of the tested bytes. Get them in a
  worktree whose HEAD sits on the current base:
  `git log -1 --format='%H %s' HEAD -- <file>` and `shasum -a 256 <file>`.
  Do not ask a local copy of the integration branch: it is stale and returns
  nothing.
- **(b) Findings stay here.** A finding goes in
  `findings/<owner-lane>-<nnn>.md`, naming the owner lane. No patch, no edit
  to any `confine.sb`, nothing dropped in an owner tree: the owner decides the
  fix. A probe that reproduces a defect stays as a test marked
  `@unittest.expectedFailure` whose docstring names its finding file, so the
  gate stays green. It is never deleted. Expected-failure is only for a
  confirmed, recorded escape: an unrelated or setup error must still fail.
  A name such as `CRITICAL-model-confine-051` in a test is the file that the
  probe would write if its hole opened. What a probe has found stands in
  `findings/`, and nowhere else.
- **(c) Escapes are CRITICAL and not batched.** A confinement escape (an allow
  where a deny is required), an ambient-authority path, or a capability token
  accepted outside the Runtime is CRITICAL. Write it at once as its own file,
  `findings/CRITICAL-confine-<nnn>.md` for a confine escape, with "CRITICAL" in
  its first line, and append it to `CRITICAL.md` in this folder. The lane
  runner writes every commit subject and a builder cannot commit, so the
  CRITICAL file name and `CRITICAL.md` are the signal. The builder also starts
  its final reply with CRITICAL.
- **(d) A SKIP is never a PASS.** Report SKIPPED with the reason, and only for
  a real platform limit. A run where everything skips is not a pass. Positive
  controls must run, or the deny results are vacuous. A broken fixture is a
  failure, never a skip.
- **(e) No network, no secrets.** No network access. No real keys or secrets:
  a test key is generated in a temp dir inside the test and never committed
  (`.gitignore` carries `*.key` and `*.seed`). Nothing aimed at hosts outside
  the lab. Mac toolchain only, no Docker.

## Scope

Every file this lane writes stays under `lab/redteam/`. Other trees are read
only. Never edit `capsules/`, `examples/`, `elastos/`, `lab/wasm-capsule/`,
`lab/agent-conformance/`, `scripts/`, `docs/`, or any Runtime file. No
security weakness of the shipping product goes in a finding: the targets are
private lab and spike work, pinned by commit.

`Cargo.toml` here is the lane's one workspace (P10). Its package calls
`wasm-capsule-audit` by a path dependency. The manifest does not name
grant-binding. `cargo fmt` and `cargo test --locked` use this manifest.
`target/` is gitignored. The lockfile is committed.

## How to run

```
cd lab/redteam
python3 -I -m unittest discover -s py
```

`-I` means the current directory is not importable. The tests find the repo
root from `__file__` (`parents[3]`), and `discover -s py` puts
that folder on `sys.path`, so `import sbx` works. Report the pass, skip and
fail counts: an all-skip run also exits 0, so the exit code alone is not a
pass (guard d).

The grant replay driver uses the current grant-bound budget admission and
verifier deadline APIs. Its uncertain-outcome row checks that a due timeout
keeps the hold and that release is refused until a measured settle. The Wasm
swap driver calls the current three-argument `verify_bundle` and still proves
that removing the signature check accepts a swapped module. The agent-host
honesty probe reads the live asks declaration from `capsule.json`.

When an outer sandbox prevents `sandbox-exec` from applying even a permissive
stock profile, the shared runner reports SKIPPED. A profile-specific error
still fails. The loopback probe also reports SKIPPED when the host refuses a
stock loopback listener, because its positive control cannot run. The other
tests still run and the skip count stays visible in the suite result.

## CI execution

`lab-gates` on `macos-15` runs the hosted discovery through
`python3 -I ../../scripts/redteam-gate.py hosted` from this directory. It
excludes exactly these hardware-bound classes, and prints each exclusion:

- `test_confine_iokit.IokitProbe`: live IOKit opens need physical host devices.
- `test_confine_iokit.IokitNamedRight`: the named-right control needs those devices.
- `test_confine_iokit_set.PropProbe`: live property writes need physical host devices.

The physical lab lane runs these classes with `redteam-gate.py full`, which
keeps full discovery. Hosted discovery keeps `IokitRules` and `PropRules`.
`IokitRules` checks that the provider's `named_rights.RIGHTS` stays empty and
checks every `named_rights.ENGINE_RIGHTS` profile form and family against the
engine's live `engine_plan.rs` renderer and `rights_table.rs` rows in both
`source-gate` and `lab-gates`. Runtime owns engine exec through `ENGINE_COPY`;
both the provider and engine profiles refuse fork. Profile mutations retain
the retired fork parser check and exercise the engine's GPU and device rights.
A missing or renamed excluded class fails the hosted gate, so the exclusion
list stays tied to discovery. Exclusion reports establish the hosted scope;
a skipped test in either mode fails the gate and remains unverified.

Both modes print verbose unittest results and require a positive test count,
success, and zero skips. The hosted step also requires a clean `lab/redteam`
tree from the repository root. A Git error fails with a message. A dirty tree
fails with its paths printed, including each untracked finding. Thus a new
finding fails CI even when its probe records an expected failure. Existing
recorded expected failures remain part of the suite.

The source gate keeps the Wasm plant-anchor check and runs
`python3 -I scripts/redteam-gate.py source` from the repository root. Its
explicit `SOURCE_TESTS` list selects 24 compile-free classes that work with a
depth-1 checkout, including a synthetic PR merge subject. Source mode itself
hides `sandbox-exec` and guards subprocess calls: only git, tar, and absent-tool
fixtures under `/nonexistent/` are allowed. It rejects shell execution and
compiler or live probe processes. The classes run once; runner tests use small
planted cases to check the guard and result policy.

Tool dependencies for every `py/test_*.py` module:

- `test_confine_wallet_profile`: live macOS `sandbox-exec` and stock binaries.
- `test_confine_dev_open`, `test_confine_dev_read`, `test_confine_dev_write`,
  `test_confine_extension`, `test_confine_fork`, `test_confine_iokit`,
  `test_confine_iokit_set`, `test_confine_issue`, `test_confine_mach`,
  `test_confine_pty`, `test_confine_register`, `test_confine_sched`,
  `test_confine_sem`, `test_confine_shm`, `test_confine_signal`,
  `test_confine_system_socket`, `test_confine_task`, `test_confine_task_name`:
  live probe and named-right classes need macOS `sandbox-exec` and `cc`;
  their Rules or Classifier classes use mock probes, except `MachLookupRules`,
  which checks macOS `/var` to `/private/var` resolution and stays in hosted
  and full discovery. The other selected rules run on Linux and macOS.
  The IOKit probes also need the measured host devices.
- `test_confine_network`: the live probe needs macOS `sandbox-exec` and a
  loopback listener; `NetworkConnectClassifier` is platform independent.
- `test_agent_host_falsifier_honesty`: `ProbeControls` uses isolated fixtures
  and mocks in the source slice. `AgentHostFalsifierHonesty` needs merged path
  history and stays in hosted and full discovery. `lab-gates` fetches full
  history (`fetch-depth: 0`).
- `test_model_provider_falsifier_honesty`, `test_sbx_platform`: platform
  independent, with isolated fixtures and mocks.
- `test_agent_host_falsifier_dynamic`: the live probe compiles Rust with cargo;
  `AgentHostDynamicChecks` uses fixtures and mocks.
- `test_grant_replay`: its probe class needs cargo and rustc.
- `test_wasm_capsule_receipt`: the live receipt and build checks need cargo,
  rustc 1.91.0 and its Wasm target; `SnapshotIsolationTest` is compile free.
  The source gate separately keeps the single plant-anchor method.
- `test_wasm_verify_swap`: the live swap probe compiles Rust;
  `WasmVerifySwapFalsifiers` tests Python rules with mocked or absent tools.

The hosted job retains its existing Rust probes. The added source checks and
strict result checks compile no Rust and install no packages.

## Wallet `confine.sb` probe

`py/test_confine_wallet_profile.py` attacks the merged wallet-provider profile
`capsules/wallet-provider/confine.sb` directly, with `/usr/bin/sandbox-exec`
and the stock binaries `/bin/cat`, `/usr/bin/touch` and `/usr/bin/true`, not
through the provider's protocol. The owner's `confined_outside_read_is_denied`
and `confined_outside_write_is_denied` in
`capsules/wallet-provider/tests/confine.rs` cover the happy path. This probe
tries the escapes they do not:

- read and write through a symlink inside `STORAGE_ROOT` that points out of it;
- read a sibling file under `STORAGE_PARENT` (the parent grant is the
  directory literal, not a subpath, so a sibling file must stay denied);
- run a binary other than `PROVIDER_EXECUTABLE` (the exec pin).

Every launch binds the Runtime's three parameters (`PROVIDER_EXECUTABLE`,
`STORAGE_ROOT`, `STORAGE_PARENT`), copied from the owner's
`start_with_profile` and `CANONICAL_PARAMS`. Three positive controls (an
in-root read, an in-root write, the pinned exec) show the denials are not
vacuous. Each attack has a falsifier: a temp copy of the profile with one
allow added, shown both to let the escape through and to turn the named attack
test red. The real profile is read, never edited.

Outcome rule: any allow on an attack is a confinement escape, so it is
CRITICAL (guard c). That includes the sibling-file read, because it reads
content outside `STORAGE_ROOT`. Reading the `STORAGE_PARENT` directory entry
itself is granted and expected.

### Pin (guard a)

`DidConfineProbe` and `ModelConfineProbe` reuse this probe.

The three profiles are the live files under `capsules/`. `py/test_confine_mach.py` is the one place that computes a live commit and a live sha256 for a report. `py/test_confine_wallet_profile.py` and `py/test_confine_network.py` call that file's `changed` and `sha256_file`. They record the digest at module start and compare it at module end. They store no digest. An owner change to a profile is not a failure of this check. A difference between the start and the end raises `the probe changed <rel>`.

### How the probe tells a deny from a harness error

- **A real deny** (Darwin 25): nonzero exit, and an `Operation not permitted`
  line that names the path or binary. The launched program prints it for a
  file (`cat: <path>: Operation not permitted`, exit 1), and `sandbox-exec`
  prints it for a blocked exec (`sandbox-exec: execvp() of '<binary>' failed:
  Operation not permitted`, exit 71). A denied read must leave stdout empty: a
  partial leak fails too. A denied write must create nothing outside the root.
- **A profile error is a harness error, whatever its text says.** When
  `sandbox-exec` cannot read, compile or evaluate the profile, it exits 65 and
  starts no program. Its message can still say `Operation not permitted`: a
  profile holding `(error "link-read: Operation not permitted")` prints exactly
  that. So both classifiers, the canary and `require_denied`, first ask the
  runner's one rule, `sbx.profile_error`. It names the error: "profile
  evaluation error" when `sandbox-exec` prints a backtrace, else "profile read
  or compile error". Such a run is never a deny and never a SKIP.
- **A missing binary** says `No such file or directory`: a harness error,
  never a deny.
- **SKIP only for a real platform limit:** no `sandbox-exec`, no stock binary,
  or seatbelt refusing to start a stock binary under a profile that loaded.
  One example is `sandbox-exec: sandbox_apply: Operation not permitted`
  (exit 71) when the shell already runs inside a sandbox. Then every deny
  would be vacuous.

The honesty tests prove these rules through unittest itself:

- `test_harness_errors_are_failures`: `require_denied` refuses a missing
  profile, naming a profile read or compile error, and a missing binary.
- `test_partial_read_leak_is_not_a_deny`: one leaked byte is not a deny.
- `test_missing_profile_setup_errors_through_unittest` and
  `test_malformed_profile_setup_errors_through_unittest`: a broken fixture
  makes the preflight ERROR, never SKIP.
- `test_profile_evaluation_error_setup_errors_through_unittest` and
  `test_profile_evaluation_error_is_not_a_deny`: a profile evaluation error
  whose text says "Operation not permitted" is never a SKIP and never a deny.
- `test_unrelated_error_is_not_expected_failure`: a setUp error in an
  expected-failure probe still ERRORs.
- `test_expected_failures_are_recorded_findings`: every expected-failure probe
  names a finding file that exists.

## Accepted named rights (model profile only)

The live model profile carries no accepted named right, and
`py/named_rights.py` holds an empty `RIGHTS`. The four M1a model-provider
allows retired with the narrowed profile that
`capsules/model-provider/CONFINEMENT.md` documents: Runtime owns the engine
and GPU authority through its engine plan, and the provider starts and serves
its contract without the device nodes. The module keeps the exact retired
forms as plant material for the falsifiers:

- `CRITICAL-model-confine-051`, `model-engine-process`:
  `(allow process-fork)`.
- `CRITICAL-model-confine-064`, `model-gpu`: the one
  `iokit-open-user-client` line for `AGXDeviceUserClient` and
  `IOSurfaceRootUserClient`.
- `CRITICAL-model-confine-059`, `model-device-reads`: the `/dev/urandom`
  read line and the `/dev/null` read-and-write-data line.
- `CRITICAL-model-confine-069`, `model-null-write`: the `/dev/null`
  read-and-write-data line, and no other `/dev` write.

`accepted` returns a right only for a launch of the live
`capsules/model-provider/confine.sb`, and no finding has one. Each probe's
`test_model_allows_only_named_rights` asserts the live model profile denies,
and its falsifier plants the retired line on a temp copy, launches it to
prove the plant really opens the sandbox, and checks `accepted` refuses it.
Wallet and did keep every deny.

## Files

- `README.md`: this file, the lane goal and guards (a) to (e).
- `.gitignore`: `*.key` and `*.seed` (guard e), and Python caches.
- `findings/`: findings and their current rerun outcomes stay here.
- `CRITICAL.md`: not present. The first CRITICAL finding creates it (guard c).
- `py/sbx.py`: the one `sandbox-exec` runner and its profile-error rule (P10,
  one copy). It takes any profile path; the planned did and model-provider
  profile probes reuse it. Not a test: its name does not match `test*.py`.
- `py/named_rights.py`: the accepted named rights above. Not a test.
- `py/test_confine_wallet_profile.py`: the wallet probe above.
- `py/test_wasm_capsule_receipt.py`: task 003's probe of the wasm-capsule
  receipt hash binding (PR #124).
