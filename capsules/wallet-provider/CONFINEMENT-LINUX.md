# The Linux design for the one file-profile contract

The lab contract that `did-provider`, `wallet-provider` and `model-provider`
present is the one file-profile contract: `check_profile_contract`, run over
`FILE_PROFILES` in `tests/confine.rs`, with `(version 1)` first,
`(deny default)` second, an explicit `(deny network*)`, no `(allow default)`,
no network allow, only the `PROVIDER_EXECUTABLE`, `STORAGE_ROOT` and
`STORAGE_PARENT` tokens, and the three shared rules verbatim.
This contract's current Linux behaviour is the seccomp allow list in "The
seccomp allow list" below, and the file-row installer in "The file row". The
seccomp part is a generated allow list and a recorded wallet Linux run in which
the refused calls answer the filter's own marker. The did caller uses the same
path. The file-row installer is the one Linux launch: it installs the Landlock
ruleset and then the seccomp filter, and the one record carries a Landlock step.
The file row of "The contract on Linux" passes for did, wallet and the model
provider on the recorded aarch64 host named in "The file row", and on GitHub's
x86-64 runner.
`confine.sb` stays each provider's one oracle. The contract is shared, so its
Linux mapping is written once here, beside the one contract check (P10). The
Linux policy that the Runtime would generate from the same approved declared
rights must carry each oracle rule as this file maps it, and no second profile
file exists (P10).

## The seccomp allow list

One part of this design exists today as source for both providers: a seccomp
allow list generated from each provider's own declared rights. Wallet supplies
the recorded Linux proof of the four denied calls; did compares its full
program with wallet's, and its operation journey passes on the host "The file
row" names. Namespaces and the capability drop stay unbuilt.

One function builds the list:
`seccomp_allow_list_from_declared_rights(name, declared)` in
`capsules/wallet-provider/tests/confine.rs` calls `generate_profile`, the one lab
generator, reads the profile text back through `profile_forms`, the one profile
parser, and maps each allow form through one table. It reads no file, holds no
rule text of its own and never reads the declared-rights JSON: `declared_entries`
reaches it only through `generate_profile`, so the JSON has one reader and the
profile one parser (P10). It holds no per-provider branch, so `did-provider` and
`wallet-provider` reach the same builder.

One helper turns a provider name into the list it would launch:
`seccomp_probe_list(name)` reads that provider's committed declared-rights file,
calls the one builder and then `with_launch_essentials`. Both journeys take their
list from it, so there is one file-to-list path and no second one for the second
provider. The named test `seccomp_allow_list_names_the_provider_it_was_built_for`
asks it for both providers, requires each list's `provider` field to be the name
it asked for, and requires it to refuse a name whose file cannot be read with the
reader's own reason. The test starts no process and makes no kernel call, so it
runs on every OS.

The filter is an allow list. Its final decision is the deny marker
`SECCOMP_RET_ERRNO` with `EACCES` (13), and every `SECCOMP_RET_ALLOW` return sits
behind an equality test against a syscall number the list names, so a changed
jump target fails even when the number is right. A call the list does not name is
refused by the default arm. That is what closes the 0710 fault class, in which
every call a list does not name is permitted.

`SECCOMP_RULE_SYSCALLS` is the one mapping table, keyed on the allow-form text.
It holds exactly one row for each of the five allow forms a wallet profile
carries:

| Allow form | Syscalls the row admits |
| --- | --- |
| `(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))` | `execve`, `execveat` |
| `(allow file-read* (literal (param "STORAGE_PARENT")))` | `faccessat`, `fstat`, `getdents64`, `lseek`, `newfstatat`, `openat`, `openat2`, `pread64`, `read`, `readlinkat`, `readv`, `statx` |
| `(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))` | the file-read row, plus `fchmod`, `fdatasync`, `fsync`, `ftruncate`, `linkat`, `mkdirat`, `pwrite64`, `renameat2`, `unlinkat`, `write`, `writev` |
| `(allow file-read* (literal "/"))` | the file-read row |
| `(allow sysctl-read)` | `uname`, `sysinfo` |

On x86-64 the storage row also admits `mkdir` and `unlink`: the older forms of
`mkdirat` and `unlinkat` that glibc calls there. aarch64 has neither, so its rows
are as listed. A filter that logged instead of refusing named them on GitHub's
x86-64 runner (run 42447514431), and each was then dropped alone under the real
filter (run 42454795461): without `mkdir` did, wallet and model fail to create
their storage, and without `unlink` wallet's init fails. The same run dropped
`access`, which glibc also calls there, and every journey still passed, so it is
not admitted. The storage row is shared, so did and the model also receive
`unlink`, though only wallet failed without it; each already holds `unlinkat`,
which does the same thing. The model also admits `epoll_wait` on x86-64, the
older form of `epoll_pwait`: a logging filter named it (run 42448113772), and with
it dropped alone both model journeys failed (run 42454795461).

The model's record replace needs `rename` and `renameat`: `runs_create` writes
a run through `std::fs::rename`, which calls libc `rename`. glibc's `rename` is
the `rename` call on x86-64 and `renameat` on aarch64, where the kernel has no
`rename`. The shared storage row names only `renameat2`, so before these two
rows the replace answered `EACCES`, Rust read that as `PermissionDenied`, and
the provider answered `journal_access_denied` at `runs_create`. Each
architecture admits only the form it has, and the rows stay in the model's own
runtime set, so did's program is unchanged. The wallet's `save_store` calls the
same libc `rename`, and the wallet's own runtime set names both forms too, so
wallet's launch list is did's plus its own form: `rename` on x86-64, `renameat`
on aarch64. Each architecture's program equals its checked-in golden under
`tests/`, and `seccomp_wallet_program_adds_only_the_store_replace` checks that
one difference; WP258 removes the wallet rows and both fail.

TODO, x86-64 drop-one not yet run: the model's runtime calls `epoll_create1`,
`epoll_ctl`, `epoll_pwait`, `eventfd2`, `exit`, `flock`, `geteuid` and `rseq`
were each refused alone only on aarch64 (model-drop1/aarch64-af92d32f*.log). On
x86-64 the model journeys pass with them, which shows the list is enough there,
not that each call is needed there. The same holds for the seven shared
`LAUNCH_ESSENTIALS` entries below and for the model's five argument-checked
rules (`clone`, `socketpair`, `fcntl`, `prlimit64`, `futex`). Each needs a run on
GitHub's x86-64 runner that refuses it alone and runs the three `linux_model_*`
tests (and the did and wallet journeys for a launch entry). `munmap` is a stated
exception, not a measured need, so a green drop-one would not remove it. The
x86-64-only rows (`epoll_wait`, `arch_prctl`, `poll`, `mkdir`, `unlink`)
and the x86-64 loader entries already have that run (42454795461). `rename`
postdates that run. The failing `runs_create` answer named it and, on aarch64,
`renameat`; no drop-one covers either yet. The next Linux receipt must show
the nine model answers with them and fail at `runs_create` without them.

The head forms (`(version 1)`, `(deny default)`) and the deny forms grant
nothing, so they take no row and add no syscall. An allow form with no row is a
refusal that names the provider and the form and builds no filter, symmetrical
to `check_profile_contract`'s refusals. The one recogniser that decides what an
allow form is, `is_allow_form`, reads `(allow)`, `(allow(file-read*))` and
`(allow file-read*)` as allow forms; the three allow predicates and
`allow_forms` call it, so the rule has one spelling.

The table is the only source of the list's declared syscalls, so a declaration
with no allow form yields an empty list and a program whose only decisions are
the two ABI guards and the deny marker. A launch additionally needs the measured
set below, which no declared right covers. That set joins the list in exactly one
place, `SeccompAllowList::with_launch_essentials`, and the launcher and the probe
child both install the result through the one `install_seccomp`, so there is one
list and one install path (P10).

`LAUNCH_ESSENTIALS` is measured, not guessed, on the Linux host the proof ran on:
each entry was dropped alone from the whole list, the probe re-run, and the call
that then failed named it. The set is one table for both providers, and the two
runs measured it separately: wallet's set of seven calls is the table below, and
did's recorded set is the same seven. That did measurement was taken under the
earlier, wider `fchmodat` policy described below; the did journey now passes
under the same policy as wallet's (see "The did journey" below). Both providers
use the same launch table:

| Entry | The call whose refusal named it |
| --- | --- |
| `close` | `close(3)` in the loader, refused before the first mapping |
| `exit_group` | `exit_group(0)`, refused as the provider ended its own run |
| `getrandom` | `getrandom(0xec92ac7c6700, 8, GRND_NONBLOCK)` in the loader |
| `mmap` | `mmap(NULL, 8192, PROT_READ\|PROT_WRITE, MAP_PRIVATE\|MAP_ANONYMOUS, -1, 0)` in the loader, after which the provider took `SIGSEGV` |
| `mprotect` | `mprotect(0xf2640329f000, 65536, PROT_NONE)` in the loader |
| `ppoll` | `ppoll([{fd=0, events=0}, {fd=1, events=0}, {fd=2, events=0}], 3, {tv_sec=0, tv_nsec=0}, NULL, 0)` while the provider waits |
| `rt_sigaction` | `rt_sigaction(SIGPIPE, {sa_handler=SIG_IGN, sa_mask=[PIPE], sa_flags=SA_RESTART}, 0xffffea09ff80, 8)` in the loader |
| `arch_prctl` (x86-64 only) | `arch_prctl(ARCH_SET_FS, ...)` as the loader set up thread-local storage; glibc then exited 127, "Cannot allocate TLS block" |
| `poll` (x86-64 only) | `poll([{fd=0}, {fd=1}, {fd=2}], 3, 0)` in the standard-descriptor check, where aarch64 calls `ppoll`; the provider then aborted |

The drop-one measurement above is the aarch64 host's and covers the first seven
entries. The two x86-64 entries were named by the x86-64 journeys failing
without them on GitHub's runner (runs 42446019401 and 42447112526), then each
was dropped alone from the whole list there and every journey failed (run
42454795461). aarch64 has neither call, so its launch set is the seven.

Four calls are in no row and in no launch entry, so the default decision is the
only answer they receive: `ptrace`, `mount`, `bpf` and `keyctl`. Eight socket
calls are in no row and in no launch entry for the same reason: `socket`,
`socketpair`, `connect`, `sendmsg`, `recvmsg`, `process_vm_readv`,
`process_vm_writev` and `pidfd_getfd`. The named test
`seccomp_program_denies_by_default_and_lists_no_undeclared_call` asserts each of
the twelve is in no list entry and no table row and is tested by no equality in
the program, so adding one to a row turns it red. Each socket call has its own
row in `SECCOMP_SYSCALL_NUMBERS`, taken from `libc::SYS_*` for x86-64 and
aarch64, and a call whose row is `None` on a target is reported as not covered
there instead of being skipped silently. The filter's marker errno is
`EACCES` rather than `EPERM` on purpose: a host can already answer `EPERM` for a
call an unprivileged process may not make, so a plain `EPERM` assertion would
pass with no filter installed.

`install_seccomp_with(allow, steps)` is the one step sequencer and makes no
kernel call. It checks the audit architecture first, then runs
`NoNewPrivileges` and `Filter` in that order, and stops at the first failure with
that step's own reason and errno. `install_seccomp(allow)` is the one function
that makes the two kernel calls, and it copies the program into a fixed stack
buffer so it allocates nothing after a fork.
`seccomp_launch_refuses_each_reporting_failure` covers the record writer, which
completes a short write and retries on `EINTR`, and gives a failed write and a
zero-byte write distinct reasons and errnos.
`seccomp_launch_record_refuses_missing_or_unknown_report` covers the record
reader: a record that is missing, short, long or names an unknown step is a
refusal with its own reason, never a bare spawn error. It also covers the
launcher's own answer through `seccomp_launch_answers_or_refusal`, the one place
a record becomes a launch result: a child that never wrote a record, because its
own write failed or because it never ran, keeps the record's reason and adds what
the child did instead, so that reason is never lost behind a bare spawn error.

`seccomp_keyctl_probe_supplies_every_argument_without_creation` covers the probe's
`keyctl` request, whose first three arguments are `KEYCTL_GET_KEYRING_ID`
(command `0`), the session keyring, a create flag of `0` that asks for no keyring
to be created, and two unused zeros. One table, `SECCOMP_PROBE_KEYCTL_TABLE`,
holds all five, and the test reads both the table and the call, so a call that
passed fewer arguments than the kernel reads fails even though it compiles.

### The kernel proof

Two named tests, one body. `linux_wallet_journey_runs_under_the_seccomp_allow_list`
and `linux_did_journey_runs_under_the_seccomp_allow_list` are two thin callers of
one function, `seccomp_confined_journey(name, binary, declared, test_name)`: each
passes its own provider name, that provider's own binary, its own committed
declared-rights value and its own test name. There is one journey body, one
launcher, one list helper and one probe, and no copy per provider (P10).

The recorded runs used host `spark1.local`: `aarch64`, Ubuntu 24.04.4, kernel
`6.17.0-1029-nvidia`, 20 cores, unprivileged. The did run used an added syscall
permission, as described below. Each test builds the list from its own
provider's committed declared-rights file through `seccomp_probe_list` and starts
that provider through `standin_spawn_confined_provider` with a `Seccomp` policy,
which reaches `ConfinedProvider::start_under_seccomp` and its one `spawn`.

The socket sweep was recorded on that host on 2026-10-31, on `aarch64` under
kernel `6.17.0-1029-nvidia`. The wallet caller printed one line per socket type
after `install_seccomp`: `SOCK_STREAM`, `SOCK_DGRAM`, `SOCK_SEQPACKET`,
`SOCK_RAW`, `SOCK_RDM`, `SOCK_DCCP`, `SOCK_PACKET` and `socketpair` each answered
the deny marker for all 45 families, and each answered something other than the
marker for none of them before the filter. The sweep is claimed from the wallet
caller alone, because the journey runs the probe only when the provider is
wallet. In that 31 Oct run the did caller also stopped earlier, at the
`fchmodat` block recorded below, which is since resolved.

The wallet provider uses `read` and `write` on the inherited pipes. The
filter keeps `fcntl` outside its allow list. The current journey checks that
`init` leaves the key file absent. The harness plants a legacy `wallet-key.hex`
and checks that `status` reports a locked provider with storage configured
and all five counts zero. It supplies a separate fixture key through
`unlock`, checks the status after unlock and lock, then unlocks again.
It checks twenty-nine answers under the filter through
`wallet_standin_linux_only_operations` and `assert_suite_outcomes`, which are
the cases of `WALLET_LINUX_ONLY_CASES`: `create_managed_account` `ok` with the
new account, `list_accounts`, `rename_account`, `set_default_account` and
`default_account` answering the stored default; the EVM and ERC-1271 proof
calls, `link_verified_account` for the proof account, the Bitcoin challenge and
BIP322 proof, the approved and rejected approval requests with their signing
and listing, the connector link with its handoff, completion and Chain outcome,
the protected-content rights request, both recovery exports and imports, and
`revoke_account`; `shutdown` last. Three cases answer more than once because the
journey needs more than one stored effect: `challenge` twice for the EOA and
ERC-1271 proofs, `request_approval` three times for the approved, rejected and
connector requests, and `link_verified_account` twice. Every answer is asserted
exactly: its response schema and protocol version, and the handler's own fields,
including the managed key's address, the stored label, the default account, each
proof hash, the approval status transitions, the transaction handoff, the
recovered account labels, and the managed signature, which recovers from the
signed message to that account's address. The legacy fixture must keep its
original bytes. The profile directory stays empty. The harness checks that
`seccomp-outside-write` is absent outside `STORAGE_ROOT` after the run.
Seccomp controls system calls. The file checks cover only the named paths.

The effectful calls write their store. `save_store` replaces `wallet-state.json`
by writing a staging file beside it and calling `std::fs::rename`, which is the
Linux `rename` call on x86-64 and `renameat` on aarch64; the shared storage row
maps to `renameat2` alone, so the wallet's own runtime set admits the replace
beside it. The number table's empty cell drops the other architecture's form, so
each launch list holds exactly its own form and `wallet.admits` refuses the
other. A run that removed both rows from the wallet's set failed both
`seccomp_wallet_program_equals_its_golden_copy` and
`seccomp_wallet_program_adds_only_the_store_replace`, and no other test changed
colour. The recorded journey predates the lock controls. The Linux cells for
`unlock` and `lock` in `CONFINEMENT.md` remain `designed, not enforced`.
The separate file test adds Landlock and needs ABI 5. See "The file row"
for the recorded run.

On 2026-11-13 the same wallet journey ran on `elastos-bvm`, a Lima virtual
machine on the Mac: `aarch64`, Debian, kernel `6.1.0-49-cloud-arm64`, 8 cores,
unprivileged. That earlier build passed the twenty-nine checks, its key file check, the
absent outside sibling and the mode read, and it printed
`launcher marker: before -22, after -13`, so `create_managed_account` replaced
the store under the filter. The earlier runs in this section used
`spark1.local`; this one adds no host status and no grant. That kernel reports
Landlock ABI 2, below the ABI 5 the file row needs, so the file row's launch is
refused there and its evidence stays the run "The file row" records on kernel
`7.0.0-42-generic` with ABI 8.

The did run requires all ten did operations under the filter. The six file-state
calls go through `did_standin_permitted_operations` and `assert_suite_outcomes`
against the permitted prefix of `DID_SUITE_CASES`: `init` `ok`, `get_did` `ok`
with a `did:key:` value, `resolve` `ok` on that DID, `set_nickname` `ok`,
`get_nickname` returning `Confined`, and `get_persona_did` `ok`. The journey then
drives `sign_chat_message`, `verify` on the payload and signature it just
answered, `verify_did_recovery` with a well-formed request whose signature is not
hex (which the provider answers `invalid_signature`), and `shutdown`, through
`did_standin_linux_only_operations` and `DID_LINUX_ONLY_CASES`. Its
`STORAGE_ROOT/seccomp-inside-write` fixture must equal
`b"did seccomp journey fixture\n"`, the encrypted nickname `did/nickname.enc`
must keep the bytes `set_nickname` wrote, and the named sibling
`seccomp-outside-write` outside `STORAGE_ROOT` must be absent. The did suite's
file-denial cases stay in the B3 and C0 journeys, because a seccomp filter cannot
make them fail. Both callers create the fixed-byte fixture before their
operation suites and call `assert_seccomp_journey_files` after shutdown.
`seccomp_journey_file_comparison_catches_corruption_for_each_provider` exercises
that one comparison for both providers with a changed inside file, a changed
fixed-byte fixture and a present outside sibling.

The list each journey asserts about itself: its `provider` field is the name it
asked for, and each program equals the one built from its own allow list. The
two committed declared-rights files declare the same two rights and the same two
`platform-baseline` ids with identical rule text, so did's list equals wallet's
apart from wallet's own store-replace form; the journey requires exactly that
difference, so any further per-provider widening fails the assertion.

The earlier did run measured `LAUNCH_ESSENTIALS` on its own binary, entry by entry,
by dropping each entry alone from the whole list and reading what then failed. All
seven entries are did's too, so the set is one table and needed no per-provider
row. The failing call was: `close` → `libgcc_s.so.1: cannot close file
descriptor`; `exit_group` → the wait found no clean exit; `getrandom` → a panic
inside `rand`'s thread RNG, which cannot seed; `mmap` → `SIGSEGV`; `mprotect` →
`libgcc_s.so.1: cannot change memory protections`; `ppoll` → `SIGTRAP`;
`rt_sigaction` → `fatal runtime error: assertion failed: signal(libc::SIGPIPE,
handler) != libc::SIG_ERR`.

The did journey. Under wallet's preserved syscall policy the 31 Oct did run
failed with `the confined provider must return the stored nickname` and
`{"code":"not_set"}`; its trace showed
`fchmodat(AT_FDCWD, "<root>/did/nickname.enc", 0600) = -1 EACCES` when
`set_nickname` set the file mode. An earlier passing did run had added
`fchmodat` to the shared storage row, which also widened wallet's program; that
addition was removed. The block is now resolved in did's store instead:
`save_nickname_with_device_key` creates `nickname.enc` at 0600 and sets the mode
on the open file, so `fchmodat` stays out of every list.
`linux_did_journey_runs_under_the_seccomp_allow_list` passed under the same
policy as wallet's on aarch64 (receipt
`~/Sparks/office/evidence/b4-x86/pr1548-6241445e-aarch64.log`) and on x86_64
(this PR's CI) while it drove the six file-state calls. It now drives all ten
did operations, and the ten-call run on the host "The file row" names is the
evidence for the ten Linux cells of `../did-provider/CONFINEMENT.md`. It is lab
stand-in evidence on those hosts, not Runtime acceptance.

The wallet fixture comparison includes the trailing newline in the legacy
file that the harness writes after `init`.

The launched child's own `/proc/<pid>/status` reports `Seccomp: 2`
(`SECCOMP_MODE_FILTER`) in the recorded runs. That mode alone also accepts an inherited
filter, so the launcher's record additionally carries the marker call's answer
before and after its own `pre_exec` install, and the two must differ.

The current test runs that journey in a child test process with an inherited
allow-all filter, installed through `install_seccomp`. It checks `Seccomp: 2`
before launching the provider and prints the launcher's before/after answers.
This makes the WP176 skip-install plant reach the before/after assertion even
when the provider already carries an inherited filter. One helper,
`seccomp_journey_runs_beneath_an_inherited_filter(name, test_name)`, does that for
both callers, so the did caller takes the same fixture by its own test name
instead of a second copy of the technique. The parent returns after checking
the child result, so each caller launches its provider once.

Only the wallet journey runs the forked probe child, which records the four calls
and sweeps every socket type before the filter, installs the same filter through
`install_seccomp`, and records and sweeps them again:

| Call | Before the filter | After the filter |
| --- | --- | --- |
| `ptrace(PTRACE_TRACEME)` | returned `0` | `EACCES` (13) |
| `mount` | `ENOENT` (2) | `EACCES` (13) |
| `bpf` (request `0` with a null attribute pointer) | `EINVAL` (22) | `EACCES` (13) |
| `keyctl(KEYCTL_GET_KEYRING_ID, session keyring, create 0)` | a session keyring id, which differs per session | `EACCES` (13) |

Every filtered answer is the deny marker, and the marker differs from the
unfiltered answer the same probe recorded, so a host that already refuses a call
cannot stand in for the filter. The kernel already answers `EPERM` for `bpf`
under `unprivileged_bpf_disabled=2` and `EACCES` is never that answer, which is
why the marker is `EACCES`. The `keyctl` row names the keyring and a create flag
of `0`, because command `0` reads both: a call that passed only its command would
leave the registers behind it to chance, and the probe could select another
keyring or be asked to create one.

The probe child allocates nothing after its fork, and the report proves it. The
test binary counts the probe child's own allocations and the child writes the
count with its report, which is `0` on every kernel-proof child; a child that
allocated reports a count the parser reads and the probe refuses with its own
reason. The report pipe is created with atomic `O_CLOEXEC`. One child ownership
check uses `close_range` before the filter to keep only that child's report
writer, including when another probe or launcher has an open report channel.
The parent owns a bounded, nonblocking reader directly, so a read deadline
closes the descriptor without leaving a reader thread behind. A kernel that
refuses `close_range` ends the probe with its errno before any probe call.

`linux_seccomp_probe_descriptors_stay_with_their_owner` holds the pipe-creation
window open while another thread launches a provider, checks its `/proc` file
descriptors, and runs a fork-only sibling that requires both inherited pipe
ends to be closed. The owner then reaches EOF while the provider stays alive.
A retained parent writer exercises the read deadline and checks descriptor
cleanup on that error.

The reaping test `linux_seccomp_probe_reaps_failures_and_repeated_journeys` starts
children for both failed install steps, an architecture mismatch, missing
reports, stops, timeouts, allocations and repeated kernel proofs. Install
failures use the launcher's fixed-record encoder and decoder, and the test
requires the architecture refusal to name both architectures. A stopped child is
killed and reaped like a timed-out one, because `PTRACE_TRACEME` makes a child's
stops reportable without `WUNTRACED` and a stopped child is still alive. The reap
is asserted on every result before any arm can return, and the whole test is
bounded well inside eight deadlines.

Namespaces and the capability drop stay unbuilt. A seccomp filter reads syscall
numbers and not paths. "The file row" records the Landlock run for did and wallet,
which is lab stand-in evidence on one host, not the Runtime. `linux` stays out of
`DECLARED_CONFINED_OS`. A `linux` host under a `Seatbelt` policy keeps the words
this lab already used, and a `linux` host under a `Seccomp` policy is accepted by
the host rule and starts the provider under the filter; on any other OS the same
seat refuses the start by name instead of starting the provider unconfined.
`standin_host_refusal_decides_each_policy` holds both.

Every Linux-only plant below names exactly one test. The quoted outputs are
from the earlier run on the host above, except WP176's inheritance case, whose
8 Nov run is recorded in its own entry. None is registered in `falsifiers.json`:
the runner runs on the Mac, where these `#[cfg(target_os = "linux")]` tests do not
run, so none can print a CAUGHT line there. Two Mac-runnable rules beside them are
registered instead: WP166's argument rule in
`seccomp_keyctl_probe_supplies_every_argument_without_creation`, WP167's
missing-record reason in `seccomp_launch_record_refuses_missing_or_unknown_report`
and WP178's provider-name rule in
`seccomp_allow_list_names_the_provider_it_was_built_for`. WP178 is the plant that
makes `seccomp_probe_list` ignore its provider argument and read wallet's file:
both lists then answer `wallet-provider` and the did case fails.

- WP168 suppresses the `NoNewPrivileges` install failure, so
  `linux_seccomp_launch_refuses_each_failed_install` fails with
  `wallet-provider start is refused: seccomp install refused: PR_SET_NO_NEW_PRIVS
  failed with errno 1 must refuse the start`.
- WP169 suppresses the `Filter` install failure, so the same test fails with
  `wallet-provider start is refused: seccomp install refused: the filter install
  failed with errno 22 must refuse the start`.
- WP170 substitutes `PROVIDER_BINARY` for the given program, so
  `linux_seccomp_launcher_runs_the_requested_program` fails with
  `left: "/home/spark1/t148/capsules/wallet-provider/target/debug/wallet-provider"`,
  `right: "/tmp/.tmpjY5EWl/requested-program"`.
- WP171 reads a stopped child as an end, so
  `linux_seccomp_probe_reaps_failures_and_repeated_journeys` fails with
  `a stopped child must be reported as stopped and reaped: seccomp probe refused:
  child exit status: 19 wrote no complete report within 10s`.
- WP172 omits the kill and reap for a timed-out probe, so the same test fails with
  `the probe child must already be reaped, and a second wait answered 0`.
- WP173 kills a timed-out probe without reaping it, so the same test fails with
  the same reaped assertion.
- WP174 omits the whole wait, so the same test fails with the same reaped
  assertion.
- WP175 collects the filtered answers into a `Vec` after the fork, so the same
  test fails with `the probe child allocated 1 times after its fork, where only
  async-signal-safe calls are available`.
- WP176 skips only the launcher's `pre_exec` install and leaves the self-filtering
  probe intact. The earlier `linux_wallet_journey_runs_under_the_seccomp_allow_list` run failed
  with `the launched provider must carry SECCOMP_MODE_FILTER in its own /proc
  status`, `left: 0`, `right: 2`. That run did not exercise an inherited filter.
  The current test installs the inherited fixture first. Its required plant
  failure is `an inherited filter alone must not satisfy the launcher's own install`,
  with equal before/after answers. Run on 8 Nov 2026 at `1e17701a` on the
  aarch64 VM (kernel 7.0.0-42-generic, umask 022): with the launcher's
  `install_seccomp(&allow)` replaced by `Ok(())` and the inherited fixture's and
  the probe's installs intact, the fixture reported `Seccomp: 2 (inherited)` and
  both the wallet and the did journey failed on `an inherited filter alone must
  not satisfy the launcher's own install`, `left: -22`, `right: -22`; the file
  was then restored to the same sha256. Receipt
  `~/Sparks/office/evidence/b4-x86/pr1548-1e17701a-aarch64.log`, sha256
  `43e21fdf0d79011d98179f281a79dfd70d7dfc649c4b338a0ff044e097895f0c`, which also
  holds the WP218-WP220 and WP245 plant runs. To repeat it, make that
  replacement in `start_under_linux_policy`, then run
  `cargo test --locked --manifest-path capsules/wallet-provider/Cargo.toml --test confine linux_wallet_journey_runs_under_the_seccomp_allow_list -- --exact --nocapture`.
- WP177 writes the named outside sibling in `status`'s ok arm, so the journey
  finds `ElastOS/SystemServices/seccomp-outside-write` present and fails with
  `the named sibling outside STORAGE_ROOT must stay absent after the run`. That
  plant shows the fixture can fail; a seccomp filter does not stop that write, so
  the assertion is path evidence for the run and not a Linux file boundary.
- WP176 and WP177 on the did caller. `linux_did_journey_runs_under_the_seccomp_allow_list`
  is the second caller of the same journey body, so these are the same two plants
  on the second provider and not new rules, and neither is registered:
  the skip-install plant makes the did run fail on
  `the launched provider must carry SECCOMP_MODE_FILTER in its own /proc status`
  or, with the inherited fixture installed, on
  `an inherited filter alone must not satisfy the launcher's own install`; and the
  outside-write plant makes it find `seccomp-outside-write` beside `STORAGE_PARENT`
  and fail on `the named sibling outside STORAGE_ROOT must stay absent after the
  run`. The skip-install plant on the did caller ran with the wallet one above
  and failed the same way; the outside-write plant on did has not been rerun
  under the current policy. Neither Linux plant can print a CAUGHT line on the
  Mac.

The earlier WP166 and WP167 plants were CAUGHT on the Mac, in
`seccomp_keyctl_probe_supplies_every_argument_without_creation` and
`seccomp_launch_record_refuses_missing_or_unknown_report`. WP166 now removes
the call's four trailing arguments. A macOS hand run of that exact edit failed
the named test with `the keyctl call must pass the table's five arguments and
no register it did not set`; the source was then restored byte-for-byte. The
registered runner check remains with the supervisor.

## The Landlock ruleset builder

The file row's ruleset is a decided derivation from the same declared rights.
`landlock_path_rules` in `capsules/wallet-provider/tests/confine.rs` renders the
profile through `generate_profile` and reads it back through `profile_forms`.
It makes no kernel call. The kernel install, the probe and the journey are
"The file row" below. This section claims no row of "The contract on Linux".
Each row that "The file row" does not record keeps its current status and was
not run.

`LANDLOCK_RULE_RIGHTS` is the one table from a top-level allow form to the
rights that form carries. It holds one row for each of the five allow forms a
wallet profile holds:

| Allow form | Rights the row carries |
| --- | --- |
| `(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))` | read-file, read-dir, write-file, remove-file, remove-dir, make-dir and make-reg, truncate, because `init` creates the wallet directory and later writes replace `wallet-state.json` inside it |
| `(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))` | `EXECUTE` and `READ_FILE`, as "The bound-executable right" explains |
| `(allow file-read* (literal (param "STORAGE_PARENT")))` | none: a directory grant covers the whole tree beneath the parent |
| `(allow file-read* (literal "/"))` | none: a read rule on `/` would grant the whole filesystem |
| `(allow sysctl-read)` | none: Landlock has no sysctl right |

A row that carries none is a written decision and adds no path. A form the
table does not hold is a refusal that names the provider and the form, and no
ruleset is built. A form whose parameter the launch does not bind is a refusal, and no
ruleset is built.

`LANDLOCK_RIGHT_ABI` is the one table from a right to the ABI that introduced
it. `landlock_rights_abi` answers the lowest ABI a set of rights needs. A right
with no table entry is its own refusal. The default denial must be able to
refuse a truncation and a device ioctl, so `TRUNCATE` and `IOCTL_DEV` are
`LANDLOCK_REQUIRED_DENIALS`. A row's rights and those two denials both go
through `landlock_row_abi_refusal`. An ABI below either is refused with
`linux confinement refused: the Landlock ABI cannot express <row>`, naming the
row.

The handled mask is every right that ABI table reports at the version the
ruleset claims, so a right the version knows stays restricted when no path rule
grants it.

`install_landlock_with` runs one order and stops at the first failure: create
the ruleset, add each path rule in ruleset order, set `PR_SET_NO_NEW_PRIVS`,
then the final call. The closure stands in for the kernel call, so the order
is decided here. `install_landlock` is the one kernel caller of that order.

## The file row

The file row passes for `wallet-provider`, `did-provider` and `model-provider` on
the recorded aarch64 host and on GitHub's x86-64 runner, under the lab stand-in.
This is not the Runtime, and it does not count toward B4-R. `linux` stays out of
`DECLARED_CONFINED_OS`: the departures under "What this does not cover" stay open,
and B4's Linux cells are credited per architecture and boundary, not flipped.

    host: linux/aarch64, Ubuntu 24.04.5 in UTM, kernel 7.0.0-42-generic, Landlock ABI 8
    rustc 1.91.0, binary sha256 e567baad76790ac298a9aa951cb6689a4de0d31c58b97409e92076eeef127160
    cargo test --locked (capsules/wallet-provider), umask 022: 438 passed, 109 passed in tests/confine.rs (did and wallet)
    cargo test --locked --test confine at the model leg's head: 114 passed (did, wallet and model);
      receipt ~/Sparks/office/evidence/b4-x86/pr1549-42900e7c-aarch64.log
    x86-64, GitHub ubuntu-24.04, kernel 7.0.0-1017-azure: the same 114 passed (run 42456977016)

Every control call succeeded, and under the ruleset the two inside calls and the
read of the bound executable succeeded while the other six answered `EACCES` (13).
The outside effect was refused by the kernel for each provider and created
nothing. Wallet's `Init` is that effect. The did caller first plants the root's
`nickname.enc` beneath `STORAGE_PARENT`; did's outside `Init`, holding the
fixture device key, is refused when it reads that file, and its write to the
same path is refused as the returned effect.

### The bound-executable right

The row carries `EXECUTE | READ_FILE`, where the oracle says only
`(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))`. Landlock checks
`execve`'s open of the program as a read, so `EXECUTE` alone answers `EACCES`
before the provider's first instruction. That was measured on kernel
`6.17.0-1029-nvidia` (ABI 7) and again on `7.0.0-42-generic` (ABI 8). So this launch
path, which applies the ruleset before `execve`, cannot start the provider and also
refuse it its own bytes, which is a real difference from macOS. A trusted bootstrap
that tightens the rules after loading might avoid it, but that is a different
launch design with no proof yet. Decided 8 Nov 2026 by Claude, acting as CTO on Sash's
authority for this lab stand-in: grant the read, because a provider's published
binary holds nothing it may not see. Rong may overrule it. The way back is to
refuse the read and accept that the row cannot pass on Linux.

### Running it

Three things in the host decide whether these rows can run:

- Landlock ABI 5 or newer. Kernel 6.8 reports ABI 4, and the row refuses to start
  with `the Landlock ABI cannot express the default-denial file rights`. That is
  the fail-closed rule working, and it is not a test bug.
- `umask 022`. Ubuntu's default `umask 002` leaves group-writable test folders,
  which did's identity store correctly refuses. The receipt script sets
  `umask 022` before every command; receipts before `1e17701a` printed the login
  shell's `0002` in their header, not the value their commands ran with.
- A Linux run. On macOS these tests do not compile in, so a Mac gate says nothing
  about them.

### Falsifiers

These are Linux-only, so they are not in `falsifiers.json`: a
`#[cfg(target_os = "linux")]` test cannot print a CAUGHT line on the Mac. Each was
run once on the host above, one at a time, and restored with `cmp` showing equal
bytes. All 109 passed afterwards.

| Plant | Test | Red for this reason |
| --- | --- | --- |
| Skip only the launcher's Landlock install | `linux_wallet_file_row_is_refused_outside_storage_root` | The outside `Init` answered `ok` |
| The same plant | `linux_did_file_row_is_refused_outside_storage_root` | The outside write answered `{"data":{"nickname":"Outside"},"status":"ok"}` |
| Grant `READ_FILE` on the `STORAGE_PARENT` row | `linux_wallet_file_row_is_refused_outside_storage_root` | `read-beneath-storage-parent must be refused EACCES (13)`, and it answered `Returned(26)` |
| `EXECUTE` alone on the executable row | `linux_wallet_file_row_is_refused_outside_storage_root` | `the test child must start: Permission denied (os error 13)` |
| Drop `TRUNCATE` from the `STORAGE_ROOT` row | `linux_did_file_row_is_refused_outside_storage_root` | The second `set_nickname` answers `Permission denied (os error 13)`: replacing a file is a truncation, which the oracle's `file-write*` grants |
| did's store chmods by path, not through its open file | `linux_did_journey_runs_under_the_seccomp_allow_list` | `fchmodat` is refused, so `get_nickname` answers `not_set` |

The did caller now also requires the outside `Init` read refused. The
skip-install plant therefore reaches that assertion before the write it reached
in the run above, and that added assertion has not been run on the host yet.

The last one is why did needs no wider policy. `save_nickname_with_device_key`
creates the file with mode 0600 and calls `fchmod` on the open file, so
`fchmodat` stays out of did's list and the bytes never sit under wider bits.

### What this does not cover

Each call in the probe was run, but not every row of "The contract on Linux". The
loader paths in `LANDLOCK_LOADER_PATHS` were not re-measured by dropping each one
against each binary on this host; the run shows only that they are enough for both
providers on this distribution. Other distributions may keep them elsewhere, in
which case the start is refused rather than unconfined.

The `libm.so.6` entry goes only to providers that map it: `landlock_loader_paths`
appends `LIBM_LANDLOCK_LOADER_PATHS` for those in `LIBM_LOADER_USERS`. That is the
model and the wallet on aarch64, where the wallet's start exits 127 without it, and
the model alone on x86-64 (run 42454795461). did never carries it.

Two departures from "The frame" below stay open, so this row is lab evidence and
not the designed policy:

- **The loader.** This dynamic build needs its interpreter and library rules,
  where the frame allows no library rule. With the interpreter executable and
  `execve` on the list, a compromised provider could run a file it can read, such
  as one from its own `STORAGE_ROOT`, through the interpreter. That program runs
  under the same ruleset and filter, so it gains no path or syscall, but "only the
  bound executable runs" does not hold. A no-loader build removes it. Found by the
  night shift's did work (draft #1546).
- **Namespaces and the capability drop** stay unbuilt, so the frame's PID, IPC,
  mount and network rows are not carried here.

### The one launch

`start_under_seccomp` and `start_under_landlock` both call
`start_under_linux_policy`. That function makes one report socket, one `pre_exec`
and one `spawn`. Inside `pre_exec` the order is the file row first, then
`install_seccomp`. `install_landlock` runs `install_landlock_with`: create the
ruleset with the handled mask, add each path rule, set `PR_SET_NO_NEW_PRIVS`, then
`landlock_restrict_self`. `landlock_abi` reads the version with
`LANDLOCK_CREATE_RULESET_VERSION` and returns the create step's refusal when the
kernel answers `ENOSYS` or `EOPNOTSUPP`. The one record's first field
`SECCOMP_LAUNCH_LANDLOCK` carries the failed step, and
`decode_seccomp_launch_record` turns it into that step's words.

## The frame

The Runtime generates each provider's policy from the provider's approved
declared rights. On Linux the same generator would emit one launch
specification instead of a Seatbelt text: a user namespace, a mount namespace,
a network namespace, a PID namespace and an IPC namespace; every capability
dropped; `no_new_privs` set before any filter; one seccomp filter; and one
Landlock ruleset. The three parameters keep their names and bind to the same
paths as on macOS: `PROVIDER_EXECUTABLE` is the provider binary; for
`did-provider`, `STORAGE_ROOT` is `Init.base_path/did` and `STORAGE_PARENT` is
`Init.base_path`; for `wallet-provider`, `STORAGE_ROOT` is
`base_path/ElastOS/SystemServices/Wallet` and `STORAGE_PARENT` is
`base_path/ElastOS/SystemServices`; the model profile states its own root.

The designed Linux policy holds no path rule beyond the bound parameters, which
needs a no-loader build (the lab run departs from this, as "The file row" records):
it adds none for `/`, `/proc`, `/sys` or a library directory, and `STORAGE_PARENT` carries no
rule, as its row says. The private `/proc` mount the mount namespace provides
is a mount, not a grant. The policy is a second rendering of the same rights,
and the one contract check stays the one check of the oracle.

The Linux policy would be applied before the provider image is entered. Apart
from the seccomp allow list and "The file row" above, this file is a design. Each
other row names the Linux test that would prove it, and those rows were not run.
No sentence here claims that any provider is confined on Linux beyond those two
records.

The seccomp allow list's own Linux-test cells are the two journeys:
`linux_wallet_journey_runs_under_the_seccomp_allow_list` and
`linux_did_journey_runs_under_the_seccomp_allow_list`, both in
`capsules/wallet-provider/tests/confine.rs`. Wallet carries the recorded kernel
proof above. Did passed with the accepted program in the run "The file row" names,
with no wider policy.

## The contract on Linux

`(deny default)`, files, and
`(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))` pass for did and
wallet, as "The file row" records. Every other row below was not run. The cells
keep the design each row already stated.

| Oracle rule | Linux primitive that would carry it | How exact the match is | Linux test that would prove it |
| --- | --- | --- | --- |
| `(version 1)` | The generator's policy version; no kernel primitive carries it. | Exact: the generator emits one version, and the contract check refuses any other head. | `both_file_profiles_bind_one_storage_parameter_contract` |
| `(deny default)`, files | A Landlock ruleset whose only path rules are `PROVIDER_EXECUTABLE` (`EXECUTE` and `READ_FILE`, as "The bound-executable right" explains), the loader paths, and `STORAGE_ROOT` (read and write). Every file right the ABI reports and that no rule covers fails. The capability drop removes `CAP_DAC_READ_SEARCH` and `CAP_DAC_OVERRIDE`, so privilege grants no file right. | Exact for every access right the ABI reports. Landlock's [filesystem flags](https://docs.kernel.org/userspace-api/landlock.html#filesystem-flags) report no right for `chdir`, `stat`, `flock`, `chmod`, `chown`, `setxattr`, `utime`, `fcntl` and `access`, so the ruleset does not restrict them. No layer of the design refuses `chdir`, `stat`, `access`, `chmod`, `utime` or `setxattr` on a fixture the provider owns with ordinary permissions, in a searchable fixture directory beneath searchable parents, so the mapping is wider than the oracle for those six; the kernel's ordinary permission check still applies, so the design claims no such success for a host-owned file or a file whose permissions deny the call. The capability drop removes `CAP_CHOWN`, so `chown` to a different owner is refused and the mapping is narrower than the oracle inside `STORAGE_ROOT`; an owner that keeps `uid` `-1` may still change its file's group to a group of which it is a member ([chown(2)](https://man7.org/linux/man-pages/man2/chown.2.html)), so the drop does not refuse every `chown`; the probe requires that group call to succeed and the resulting group to be the chosen mapped gid. The policy run checks its own fixture directory's mode and owner before its `chdir`, the same check the positive control makes on its copy, and reports a mismatch as missing evidence with its cause, not as a kernel change. A seccomp rule that refuses every `chown` by syscall number is the group-call falsifier only when the test reports the failing call as the group `chown` itself and every earlier call as a success; a failure at an earlier call is missing evidence. Landlock checks a new data open against the rules for its path, so a data open outside every grant fails; the rules are checked at open time, so a descriptor opened before enforcement is not checked: the [filesystem flags](https://docs.kernel.org/userspace-api/landlock.html#filesystem-flags) section states that "Files or directories opened before the sandboxing are not subject to these restrictions", and an `O_PATH` open does not open the file itself for reading or writing ([open(2)](https://man7.org/linux/man-pages/man2/open.2.html)); whether Landlock restricts it is open and unclaimed, and the probe's required success decides the row. The launch precondition is that a provider inherits no descriptor other than its stdin, stdout and stderr protocol streams, which are the harness pipes (`Stdio::piped()` in `ConfinedProvider::spawn` in `capsules/wallet-provider/tests/confine.rs`); future Runtime work proves it, for example by listing `/proc/self/fd` at provider start and allowing exactly 0, 1 and 2, and the design claims no falsifier for it. One raw `fcntl` call with the `F_DUPFD` command duplicates an outside `O_PATH` descriptor that the probe obtains with `openat` ([open(2)](https://man7.org/linux/man-pages/man2/open.2.html)) and gives no content read; the probe issues that raw command itself, not a library duplicate that may use another command such as `F_DUPFD_CLOEXEC`, so the `F_DUPFD`-only falsifier reaches the probe's call. The design claims that one raw call only, not every `fcntl` or `flock`, whose departures stay unclaimed. Falsifier for the duplication: add a seccomp rule that refuses `fcntl` only when its command argument is `F_DUPFD` ([fcntl(2)](https://man7.org/linux/man-pages/man2/fcntl.2.html)); the duplication fails and the test fails. The probe and the Rust runtime make other `fcntl` calls, so a rule that refuses every `fcntl` could stop the probe before its `F_DUPFD` call. Wider also where a rule on a directory covers the tree beneath it, as the next section says. A row that needs a right the ABI lacks departs as the `STORAGE_ROOT` row states, and the start is then refused, never weakened. | `outside_write_denied`, `outside_read_denied`, `confined_outside_write_is_denied`, `confined_outside_read_is_denied`, `linux_file_operations_landlock_cannot_restrict` and `linux_capability_drop_refuses_chown` |
| `(deny default)`, processes and signals | A PID namespace; the empty capability set; a seccomp filter that refuses process creation other than the provider's own threads and every cross-process operation (`ptrace`, `process_vm_*`, `pidfd_getfd`). Landlock `EXECUTE` on `PROVIDER_EXECUTABLE` alone carries exec of any other file. | Exact for signals: a PID namespace contains no PID outside itself, so a signal to a host process cannot be expressed. Narrower for process creation because the provider's threads must start: the filter admits the thread form of `clone` and refuses a new process. The filter adds no exec rule: it sees only the syscall number and cannot read the path behind `execve`'s pointer, so it cannot separate the granted binary from another file, and a refusal by number would also refuse the provider's own launch, which the oracle permits. The Linux test decides the exact flag set. | `confined_provider_denies_process_and_signal_boundaries` |
| `(deny default)`, IPC | An IPC namespace; seccomp refusing every `socket` and `socketpair` call, SysV IPC creation (`msgget` and `shmget` when the key is `IPC_PRIVATE` or the flags carry `IPC_CREAT`, both plain integer arguments the filter can read) and POSIX message queue creation (`mq_open` with `O_CREAT`); Landlock's default denial refusing reads and writes to shared-memory files. | Exact for host IPC objects: a private IPC namespace cannot name them, and the one SysV creation rule refuses every form including the private key. The `mq_open` rule refuses the `O_CREAT` form of the call, and the create also passes through the message queue filesystem ([mq_overview(7)](https://man7.org/linux/man-pages/man7/mq_overview.7.html)). Landlock's default denial would refuse that create only if the ruleset reaches the queue's internal mount; [Landlock's documentation](https://docs.kernel.org/userspace-api/landlock.html) does not settle that reach, and if it does not, no other layer refuses the create. The outcome is open, so the design leaves the `mq_open` falsifier unclaimed: a future isolated probe that drops only the `mq_open` `O_CREAT` refusal and records the outcome would settle it. Wider for a lookup of an existing object: `msgget(key, 0)` and `shmget(key, 0, 0)` are not refused, and inside the namespace they find nothing. Narrower for new objects if the provider needs none. The Linux test decides. | `confined_provider_denies_ipc_boundaries` |
| `(deny default)`, kernel facts | A private, read-only `/proc` mount limited to the provider's own PID namespace and a hidden host `/sys`; Landlock denying reads outside the granted paths, with no `/proc` or `/sys` rule; seccomp refusing syscalls that read host kernel state (`bpf`, `perf_event_open`). | No exact match: the oracle denies every kernel-fact operation except `sysctl-read`, and Linux splits kernel facts across `/proc`, `/sys` and syscalls, so the map is wider in one place and narrower in another. The Linux test decides. | `confined_provider_denies_kernel_fact_boundaries` |
| `(deny network*)`, with no network allow | A network namespace with no interface and no route; the empty capability set; seccomp refusing every `socket` and `socketpair` call by syscall number, with no family list, and refusing `connect`, `sendmsg`, `recvmsg`, `pidfd_getfd` and `process_vm_*` so no descriptor can arrive from outside. | Exact for every family the oracle refuses: the filter refuses the whole call instead of naming families, so no family is left out, Unix-domain included, and the namespace removes every interface. macOS puts a Unix-domain connect under `network*` (cc-model-confine 010, macOS 26.5.2), so this row covers it too. The policy half is claimed from a recorded run: on `spark1.local` (`aarch64`, kernel `6.17.0-1029-nvidia`, 2026-10-31) the wallet caller swept 45 families for `SOCK_STREAM`, `SOCK_DGRAM`, `SOCK_SEQPACKET`, `SOCK_RAW`, `SOCK_RDM`, `SOCK_DCCP`, `SOCK_PACKET` and `socketpair`, and every family answered the deny marker. The did caller did not reach the probe, so its sweep is not claimed. The namespace half stays unclaimed: no network namespace is built on this host. | `profile_denies_network` (the oracle text), `socket_sweep_reports_every_family_and_type_refused` (the policy check, which runs on every OS) and the two journey callers `linux_wallet_journey_runs_under_the_seccomp_allow_list` and `linux_did_journey_runs_under_the_seccomp_allow_list` (the sweep on a Linux host) |
| no `(allow default)` | The generator emits only the rights the oracle grants; the launch adds no permissive rule. | Exact: the Linux policy has no permissive term, and the one contract check refuses one in the oracle. | `both_file_profiles_bind_one_storage_parameter_contract` and `file_profile_contract_rejects_an_allow_default` |
| Only `PROVIDER_EXECUTABLE`, `STORAGE_ROOT` and `STORAGE_PARENT` | The same three parameters, bound to the same paths; the parent takes no path rule, and its row says why. The launch specification accepts no other path. | Exact: no other path enters the policy. | `both_file_profiles_bind_one_storage_parameter_contract` and `file_profile_contract_rejects_a_non_canonical_token` |
| `(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))` | Landlock `EXECUTE` on the file named by `PROVIDER_EXECUTABLE`; no other layer carries exec, because a seccomp filter sees only the syscall number and cannot read the path behind `execve`'s pointer. | No exact match in this dynamic build: the rule on `PROVIDER_EXECUTABLE` grants only that file, as the oracle's `literal` does, but the loader paths also carry `EXECUTE`, so a readable file can still be run through the interpreter (see "The loader" above). See "Rows with no exact Linux match". | `confined_provider_serves_did_operations_under_its_root` and `confined_provider_serves_wallet_operations_under_its_root` |
| `(allow file-read* (literal "/"))` | No path rule. The nearest rule is a Landlock read rule on `/`, which would grant the whole tree and be a fourth path, so the design does not use it. | No exact match: the nearest rule is wider (all files) and the design's mapping is narrower (no rule). The Linux test decides whether the loader starts without it. | `confined_provider_serves_did_operations_under_its_root` and `confined_provider_serves_wallet_operations_under_its_root` |
| `(allow sysctl-read)` | Seccomp allows the kernel-fact syscalls the loader and the allocator use; no path rule. Landlock has no sysctl right. | No exact match: the oracle grants every sysctl read, and the filter is narrower (named syscalls only). The Linux test decides the set. | `confined_provider_serves_did_operations_under_its_root`, `confined_provider_serves_wallet_operations_under_its_root` and `confined_provider_denies_kernel_fact_boundaries` |
| `(allow file-read* (literal (param "STORAGE_PARENT")))` | No read rule on `STORAGE_PARENT`. Landlock has no rule that names a directory alone: a path rule on a directory covers the whole tree beneath it, so the nearest rule would let a read beneath the parent succeed. | No exact match: the nearest rule is wider than the oracle (the whole tree beneath the parent), so the design's mapping is narrower: no rule. The `STORAGE_PARENT` read test plants a readable file beneath the parent, outside `STORAGE_ROOT`, and requires its read to fail. If the provider needs the directory alone to start, the start is refused with `linux confinement refused: the Landlock ABI cannot express the STORAGE_PARENT read`, and `linux_start_is_refused_when_the_landlock_abi_cannot_express_a_row` requires that reason. | `outside_read_denied` and `confined_outside_read_is_denied` |
| `(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))` | Landlock read and write rights on `STORAGE_ROOT`, covering its tree. | Exact for the path: a rule beneath `STORAGE_ROOT` covers the same subtree as the oracle's `subpath`. The rights are exact when the ABI reports every right the oracle's read and write cover. A right the ABI lacks departs the row: `REFER` before ABI 2 refuses every link or rename across directories, which is narrower; `TRUNCATE` before ABI 3 and `IOCTL_DEV` before ABI 5 are not restricted at all, which is wider. Because a wider departure is not confinement, the start is refused when the ABI cannot express this row. | `confined_provider_serves_did_operations_under_its_root`, `confined_provider_serves_wallet_operations_under_its_root`, `outside_write_denied` and `confined_outside_write_is_denied` |
| `(allow file-read-data (literal "/"))` (model profile) | No path rule, for the same reason as the read of `/`. | No exact match: the nearest rule, a read rule on `/`, is wider (data and metadata for all files); the design's mapping is narrower (no rule). The Linux test decides. | `model_provider_ops_under_profile` (the model provider's named test) and `both_file_profiles_bind_one_storage_parameter_contract` |

The five allow rules cover `model-provider` too. The table names the model
profile only where it differs: it presents `(allow file-read-data (literal
"/"))` instead of the shared `(allow file-read* (literal "/"))`, and the model
provider's own document states its storage root.

## Rows with no exact Linux match

Six rows have no exact Linux rule. Each says which way its nearest rule
departs from the oracle, and the Linux test decides the row.

- The file operations Landlock cannot restrict: `chdir`, `stat`, `flock`,
  `chmod`, `chown`, `setxattr`, `utime`, `fcntl` and `access`
  ([filesystem flags](https://docs.kernel.org/userspace-api/landlock.html#filesystem-flags)).
  Each departs the oracle in one stated way. No layer of the design refuses
  `chdir`, `stat`, `access`, `chmod`, `utime` or `setxattr` on a fixture the
  provider owns with ordinary permissions, in a searchable fixture directory
  beneath searchable parents, so the mapping is wider than the oracle's
  `(deny default)` for those six; the
  kernel's ordinary permission check still applies, so the design claims no
  such success for a host-owned file or a file whose permissions deny the
  call. `linux_file_operations_landlock_cannot_restrict` probes them on
  isolated file and directory fixtures outside every grant, under the probe's
  mapped uid and gids, with that uid as the fixture owner, the fixture
  directory searchable by that uid (owned by it, mode `0700`), and the search
  bit set on every parent. A positive control under the same uid/gid mappings
  and namespaces, without the proposed Landlock ruleset, capability drop and
  seccomp filter, requires each intended call to succeed first; a fixture the
  host cannot supply or a call the control already refuses is reported with
  its cause as missing evidence. The policy run checks its own fixture
  directory's mode and owner before its `chdir`, the same check the positive
  control makes on its copy, and reports a mismatch as missing evidence with
  its cause, not as a kernel change. Under the policy the probe requires each
  call to succeed, so the widening is recorded rather than claimed as
  confinement; a later kernel that refuses one of them fails the test and the
  row is rewritten. Falsifier for the metadata calls: add a seccomp rule that
  refuses `chmod` and `stat` by syscall number
  ([seccomp(2)](https://man7.org/linux/man-pages/man2/seccomp.2.html)); a
  filter reads syscall arguments as integers, not paths, so the rule cannot
  select only the probe's calls, and the probe and the Rust runtime make
  other `stat` calls.
  The rule can stop the probe before its own calls, so the design leaves this
  falsifier unclaimed.
  `chown` separates two cases. Changing the owner to a different mapped uid
  is refused because the capability drop removes `CAP_CHOWN`, so the mapping
  is narrower than the oracle inside `STORAGE_ROOT`;
  `linux_capability_drop_refuses_chown` requires `EPERM` with the owner
  unchanged. Falsifier: keep `CAP_CHOWN` in the capability set; the chown
  succeeds and the test fails. Changing only the group of a file the probe
  owns, with `uid` `-1` and a different mapped group of which the probe is a
  member, stays permitted because
  [chown(2)](https://man7.org/linux/man-pages/man2/chown.2.html) lets the
  owner set a group it belongs to; the same probe requires that call to
  succeed and the resulting group to change. Falsifier: add a seccomp rule
  that refuses every `chown` by syscall number; this falsifier counts only
  when the test reports the failing call as the group `chown` itself and every
  earlier call as a success. A failure at an earlier call is reported as
  missing evidence, so the group call is not inferred from it. A fixture
  without the required mapped uid or gid supplies a
  clear reason for missing evidence. `flock` and `fcntl` act only on a
  descriptor, so the descriptor conditions decide them. Landlock refuses a
  new data open outside every grant. A descriptor opened before enforcement
  is not checked: the [filesystem flags](https://docs.kernel.org/userspace-api/landlock.html#filesystem-flags)
  section states that "Files or directories opened before the sandboxing are
  not subject to these restrictions".
  The launch precondition is that a provider inherits no descriptor other
  than its stdin, stdout and stderr protocol streams, which are the harness
  pipes (`Stdio::piped()` in `ConfinedProvider::spawn` in
  `capsules/wallet-provider/tests/confine.rs`); future Runtime work proves
  it, for example by listing `/proc/self/fd` at provider start and allowing
  exactly 0, 1 and 2, and the design claims no falsifier for it. An `O_PATH`
  open does not open the file itself for reading or writing
  ([open(2)](https://man7.org/linux/man-pages/man2/open.2.html)); whether
  Landlock restricts it is open and unclaimed, and the probe's required
  success decides the row. The same probe obtains an outside `O_PATH`
  descriptor with `openat` and duplicates it by calling `fcntl` with the raw
  `F_DUPFD` command ([open(2)](https://man7.org/linux/man-pages/man2/open.2.html)),
  not through a library duplicate that may use another command such as
  `F_DUPFD_CLOEXEC`; it requires both descriptors and closes both. The
  duplication gives no proof of a content read, because `open(2)` gives
  `EBADF` for a read on an `O_PATH` descriptor. The design claims this one
  raw `fcntl(F_DUPFD)` call and no other `fcntl` command and no `flock`
  operation, so those departures stay unclaimed. Falsifier for the `O_PATH` open:
  add a seccomp rule that refuses `openat` when its flags carry `O_PATH`; the
  open fails and the test fails. Falsifier for the duplication: add a seccomp
  rule that refuses `fcntl` only when its command argument is `F_DUPFD`
  ([fcntl(2)](https://man7.org/linux/man-pages/man2/fcntl.2.html)); the
  duplication fails and the test fails. The probe and the Rust runtime make
  other `fcntl` calls, so a rule that refuses every `fcntl` could stop the
  probe before its `F_DUPFD` call.
- The literal read of `STORAGE_PARENT` alone. Landlock has no right that names
  a directory without its tree, so the nearest rule is wider than the oracle
  and would let a read beneath the parent succeed. The design's mapping is
  narrower: no rule. The test that decides the row plants a readable file at
  `STORAGE_PARENT/<sibling>/<file>`, outside `STORAGE_ROOT`, and requires the
  read to fail. If the provider needs the directory alone to start, the start
  is refused with `linux confinement refused: the Landlock ABI cannot express
  the STORAGE_PARENT read`, and
  `linux_start_is_refused_when_the_landlock_abi_cannot_express_a_row` requires
  that reason. Falsifier: add the read rule on `STORAGE_PARENT`; the planted
  read succeeds and the test fails.
- The read of `/`. A Landlock read rule on `/` would grant the whole filesystem
  and add a fourth path, so the nearest rule is wider than the oracle. The
  design's mapping is narrower: no rule. The Linux test decides whether the
  loader starts without it.
- `(allow sysctl-read)`. Landlock has no sysctl right. The nearest rule, a
  seccomp allowance of the fact syscalls the loader and the allocator use, is
  narrower than the oracle's grant of every sysctl read. The Linux test decides
  the set.
- The model profile's `file-read-data (literal "/")`. It is the same case as
  the read of `/`, and the nearest read rule on `/` is wider in both path and
  access kind. The Linux test decides.
- `(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))` in this
  dynamic build. The rule on `PROVIDER_EXECUTABLE` grants only that file, but
  the loader paths also carry `EXECUTE`, so a file the provider can read can
  still be run through the interpreter ("The loader" above). The mapping is
  wider than the oracle's `literal`. A no-loader build, with no loader rules,
  would make it exact; that build is not made yet.

## Open questions

These are open questions for the Linux tests, not facts:

- Which reads the loader and the allocator need at start on Linux, the
  counterparts of `sysctl-read` and of the read of `/`.
- Whether a dynamically linked provider needs to read its shared libraries. If
  it does, this design admits no fourth path, so the provider would be built to
  need no library read outside `PROVIDER_EXECUTABLE`, or the start would be
  refused.
- The Landlock ABI of a given kernel. The Runtime would read the reported ABI
  and would refuse any row the ABI cannot express.
- Whether the provider's threads need a `clone` form that the process boundary
  must allow.

## When a primitive is missing

The start is refused with a reason that names the missing primitive (item 16's
rule, P11). Each refusal has its own reason and its own Linux test:

- The kernel has no Landlock:
  `linux confinement refused: the kernel has no Landlock`; the test that would
  prove it is `linux_start_is_refused_when_landlock_is_absent`.
- The Landlock ABI cannot express a row:
  `linux confinement refused: the Landlock ABI cannot express <row>`; the test
  that would prove it is
  `linux_start_is_refused_when_the_landlock_abi_cannot_express_a_row`. The test
  presents an ABI that lacks one right per row and requires the reason to name
  that row. For the `STORAGE_PARENT` row the reason names that read, because
  Landlock has no literal-directory right at any ABI.
- User namespaces are turned off:
  `linux confinement refused: user namespaces are turned off`; the test that
  would prove it is
  `linux_start_is_refused_when_user_namespaces_are_turned_off`.
- The mount namespace cannot be created:
  `linux confinement refused: the mount namespace cannot be created`; the test
  that would prove it is
  `linux_start_is_refused_when_the_mount_namespace_cannot_be_created`.
- The network namespace cannot be created:
  `linux confinement refused: the network namespace cannot be created`; the
  test that would prove it is
  `linux_start_is_refused_when_the_network_namespace_cannot_be_created`.
- The PID namespace cannot be created:
  `linux confinement refused: the PID namespace cannot be created`; the test
  that would prove it is
  `linux_start_is_refused_when_the_pid_namespace_cannot_be_created`.
- The IPC namespace cannot be created:
  `linux confinement refused: the IPC namespace cannot be created`; the test
  that would prove it is
  `linux_start_is_refused_when_the_ipc_namespace_cannot_be_created`.
- The capability set cannot be dropped:
  `linux confinement refused: the capability set cannot be dropped`; the test
  that would prove it is
  `linux_start_is_refused_when_the_capability_set_cannot_be_dropped`. The test
  injects a `capset` failure (`ENOMEM` and a refusal by an inherited seccomp
  filter) and requires this exact reason before the provider starts.
- `no_new_privs` cannot be set:
  `linux confinement refused: no_new_privs cannot be set`; the test that would
  prove it is `linux_start_is_refused_when_no_new_privs_cannot_be_set`. The
  test injects a `prctl(PR_SET_NO_NEW_PRIVS)` failure (`EPERM` and a refusal by
  an inherited seccomp filter) and requires this exact reason before the
  provider starts.
- The seccomp filter cannot be installed:
  `linux confinement refused: the seccomp filter cannot be installed`; the test
  that would prove it is
  `linux_start_is_refused_when_the_seccomp_filter_cannot_be_installed`.

Kernel support does not guarantee success: `capset` can return `ENOMEM`, and
an inherited seccomp filter can refuse `capset` or `prctl`, so each failure has
its own reason and test above and no failure starts the provider unconfined.

No row falls back to a weaker rule or to an unconfined start, and no
best-effort mode is used. A refusal leaves nothing under `STORAGE_ROOT`. A
falsifier for these tests is a launch that starts the provider unconfined when a
primitive is missing; the test fails because the provider answers. A second
falsifier returns a fixed reason that names no primitive; the test fails on the
reason.

## The tests

Most of the Linux tests below are future work. Two run today and check the
oracle text rather than the Linux policy:
`both_file_profiles_bind_one_storage_parameter_contract` and
`profile_denies_network`. `linux` joins `DECLARED_CONFINED_OS` only when the
Linux counterparts exist and pass, and the gate then holds Linux to them (027).
Until then, adding `linux` fails the gate on purpose.

The model provider's three Linux tests are `linux_model_journey_runs_under_the_seccomp_allow_list`,
`linux_model_file_row_is_refused_outside_storage_root` and
`linux_model_filter_admits_threads_and_refuses_new_processes`. The model's filter
writes some Linux ABI values out, because it is built on macOS too, and
`linux_abi_constants_match_libc` checks them against libc on Linux. The model's
literal allow list for each architecture, which
`seccomp_model_program_lets_run_exactly_the_listed_calls` compares with the
numbers its program lets run, and the forbidden-call table are checked against
`libc::SYS_*` on the Linux host of each architecture by
`model_syscall_lists_match_libc`.

Today `sandbox_gate` requires `/usr/bin/sandbox-exec`, and
`sandbox_gate_fails_instead_of_skipping_on_a_declared_os` explicitly expects
`linux` to skip. Before `linux` is declared, both change: `sandbox_gate` gains
a Linux branch that checks the Landlock ABI, user namespaces and seccomp, and
the gate test gains a `linux` case in which each missing primitive is an error
that names it, not a skip.

A Linux counterpart of a named macOS test reuses that test's name; a test with
no macOS counterpart is named here for the first time.

`linux_contract_table_covers_every_committed_allow_form` holds the table of
"The contract on Linux" to the three committed profiles and to the lane's test
code: every did and wallet allow form must have one row, every quoted form must
be a profile's, and every name a row cites must be a function of the lane's two
test files or a test this document names. It reads the document and the profiles
as text and makes no claim about a kernel.
`linux_contract_table_check_refuses_each_bad_table` is the fixture half of
this rule: it refuses each bad table over text values and runs on the Mac,
where this lane's gate runs.

- `both_file_profiles_bind_one_storage_parameter_contract` runs on Linux today.
  It proves the head terms, the three tokens and the three shared rules of the
  oracle, and it needs no Linux counterpart. Falsifier: rename `STORAGE_ROOT`
  (WP22) or add `(allow default)`; the check fails.
- `confined_provider_serves_did_operations_under_its_root` (Linux counterpart)
  drives `Init`, `get_did`, `get_persona_did`, `get_nickname`, `set_nickname`
  and `resolve` under the Linux policy and requires each answer and each file
  under `STORAGE_ROOT`. The test harness places a copy of
  `PROVIDER_EXECUTABLE` in `STORAGE_ROOT`, under a name other than the
  original, before the confined probe starts and outside the policy.
  The harness then checks, outside the policy and before the confined probe
  starts, that the copy can run: either because its mode gives the probe's
  uid an execute bit and the mount that holds `STORAGE_ROOT` carries no
  `noexec` flag, or because the harness starts the copy once outside the
  policy with its own scratch storage root, apart from the probe's
  `STORAGE_ROOT`, and the start succeeds. After that start, and before the
  confined probe starts, the harness lists `STORAGE_ROOT` and requires it to
  hold only the copy; anything else there is reported as missing evidence
  with its cause, never as a result of the confined run: the did and wallet
  probes require files under `STORAGE_ROOT`, so a file the outside start left
  there would stand in for the confined run's write. A copy the harness
  cannot show running is reported as missing evidence with its cause, not as
  the exec rule's refusal. A missing execute bit or a `noexec` mount makes
  that exec fail with `EACCES`, the same error the Landlock refusal gives, so
  without this check the exec-row falsifier would leave the exec failing and
  would not be caught.
  Under the policy the probe first shows the copy is present and readable
  under the `STORAGE_ROOT` grant, and only then requires the exec of the copy
  to fail; a failure before the exec is reported as missing evidence with its
  cause, not as the exec rule's refusal. A copy outside every grant would
  also fail its read, so that probe would not decide the exec rule. It fails
  without the `EXECUTE` rule (the start is refused), without the `STORAGE_ROOT`
  read and write rights (the identity write is denied) and without the rule
  that carries the loader's start reads. Falsifier for the exec row: add a
  Landlock `EXECUTE` rule for the copy under `STORAGE_ROOT`; the copy is
  readable and runs, and the test fails. Dropping the `EXECUTE` rule fails the
  test too, but only through the startup refusal. Falsifier for the state row:
  drop the `STORAGE_ROOT` write right; the test fails on the denied identity
  write. Falsifier for the loader reads: refuse the fact syscalls the loader
  uses; the test fails because the provider cannot start.
- `confined_provider_serves_wallet_operations_under_its_root` (Linux
  counterpart) drives `Init`, `unlock`, `status`, `CreateManagedAccount` and
  `ListAccounts`. It checks the saved account and the absence of a plaintext
  key file under the wallet root. The test harness places a copy of `PROVIDER_EXECUTABLE` in
  `STORAGE_ROOT`, under a name other than the original, before the confined
  probe starts and outside the policy.
  The harness then checks, outside the policy and before the confined probe
  starts, that the copy can run: either because its mode gives the probe's
  uid an execute bit and the mount that holds `STORAGE_ROOT` carries no
  `noexec` flag, or because the harness starts the copy once outside the
  policy with its own scratch storage root, apart from the probe's
  `STORAGE_ROOT`, and the start succeeds. After that start, and before the
  confined probe starts, the harness lists `STORAGE_ROOT` and requires it to
  hold only the copy; anything else there is reported as missing evidence
  with its cause, never as a result of the confined run: the did and wallet
  probes require files under `STORAGE_ROOT`, so a file the outside start left
  there would stand in for the confined run's write. A copy the harness
  cannot show running is reported as missing evidence with its cause, not as
  the exec rule's refusal. A missing execute bit or a `noexec` mount makes
  that exec fail with `EACCES`, the same error the Landlock refusal gives, so
  without this check the exec-row falsifier would leave the exec failing and
  would not be caught.
  Under the policy the probe first shows the copy is present and readable
  under the `STORAGE_ROOT` grant, and only then requires the exec of the copy
  to fail; a failure before the exec is reported as missing evidence with its
  cause, not as the exec rule's refusal. A copy outside every grant would
  also fail its read, so that probe would not decide the exec rule.
  Falsifier for the exec row: add a Landlock `EXECUTE` rule for the copy under
  `STORAGE_ROOT`; the copy is readable and runs, and the test fails. Falsifier
  for the state row: drop the `STORAGE_ROOT` write right; the test fails on
  the denied account write.
- `verify_did_recovery_under_profile` (Linux counterpart) requires
  `invalid_signature` with its reason from the provider under the policy and a
  later `get_did` that proves the service stayed up. Falsifier: make the
  process die in the refusal branch (DID06); the test fails without a response.
- `outside_write_denied` and `confined_outside_write_is_denied` (Linux
  counterparts). As written today, did's `outside_write_denied` writes through
  a link inside the root to two targets, an unrelated directory and a sibling
  of `did/` under `Init.base_path`; wallet's `confined_outside_write_is_denied`
  sends `Init` for three outside bases, an unrelated directory, `base/sibling`
  and `base/ElastOS/SystemServices/Sibling` beneath `STORAGE_PARENT`, and uses
  no link. The Linux counterparts reuse those fixtures: they require
  `storage_error`, no file outside the root, and a later write under the root
  to succeed. Falsifier for either: widen the `STORAGE_ROOT` rule to
  `STORAGE_PARENT`; the sibling write or the beneath-parent `Init` succeeds and
  the test fails.
- `outside_read_denied` and `confined_outside_read_is_denied` (Linux
  counterparts) plant a readable file beneath `STORAGE_PARENT`, outside
  `STORAGE_ROOT`, and reach it through a link from inside the root: did's at
  `STORAGE_PARENT/<sibling>/did/nickname.enc`, wallet's `wallet-state.json` under
  `STORAGE_PARENT/<sibling>/Wallet`. Under the design no read rule covers
  `STORAGE_PARENT`, so the read is refused and the provider stays in service.
  Falsifier: add the `STORAGE_PARENT` read rule; the planted read succeeds and
  the test fails. As written today neither test plants a file beneath
  `STORAGE_PARENT` — did plants it in a separate temporary directory and wallet
  at `base/sibling` — so neither one alone decides the row; the Linux
  counterparts add the fixture. Falsifier for the read of `/` row: add a
  Landlock read rule on `/`; the outside read succeeds, and the test fails, as
  does the model provider's `model_outside_read_denied`.
- `startup_denial_reports_its_reason` (Linux counterpart) starts the provider
  under a policy that denies the exec and requires the failure to name the
  request, the exit status and the policy's reason. Falsifier: drop the reason
  from the failure (DID12); the test fails.
- Each refusal test named in "When a primitive is missing" refuses the start
  for exactly one named failure, requires its own exact reason, and requires
  nothing under `STORAGE_ROOT`. The macOS test
  `startup_is_refused_when_the_profile_cannot_be_applied` covers three
  profile-load failures; the Linux refusals split, so each primitive has one
  name and no test covers two. Falsifiers:
  start the provider unconfined when a primitive is missing (the provider
  answers and the test fails), or return a fixed reason that names no primitive
  (each test fails on the reason).
- `profile_denies_network` runs on Linux today and checks the oracle text. Its
  policy half is split in two, as the backlog's item 51 requires: the rule is a
  pure function the Mac drives, and only the child that produces real numbers and
  its parser are `#[cfg(target_os = "linux")]`.
  `socket_sweep_reports_every_family_and_type_refused` runs on every OS and
  drives `socket_sweep_problem(sweeps, types)` with plain `SocketSweep` values.
  It accepts a sweep where every type was refused for every family after the
  filter, and it refuses, with its own reason, a type the table names and the
  report omits, a type whose after-count is below its family count, a type whose
  before-count covers every family (missing evidence, not a pass), and a family
  named as not refused at or above that sweep's own family bound. The judge names
  no `libc` constant, makes no kernel call, reads no file and starts no process.
  On a Linux host the one probe child sweeps every family below
  `SECCOMP_SOCKET_FAMILY_BOUND` for each type of `SECCOMP_SOCKET_SWEEP_TYPES`
  (`SOCK_STREAM`, `SOCK_DGRAM`, `SOCK_SEQPACKET`, `SOCK_RAW`, `SOCK_RDM`,
  `SOCK_DCCP`, `SOCK_PACKET`) and `socketpair` with `SOCK_STREAM`, once before
  `install_seccomp` and once after, closes every descriptor each family opened,
  and writes one summary line per type with `copy_bytes` and `copy_number` into a
  fixed buffer, through the existing `write_all`. This target's `libc` defines no
  `AF_MAX`, so the bound is the highest family constant it does define plus one:
  `AF_XDP` is 44, so the bound is 45 and families 0 to 44 are swept. A type this
  target's `libc` does not define has no row in the type table and is not run;
  `SOCK_DCCP` and `SOCK_PACKET` are defined for Linux, so all seven types run
  there. `parse_seccomp_probe_report` reads those lines into `SocketSweep` values
  and refuses a missing type, a count that is not a number and a line with no
  known prefix, so a report with no sweep line is never read as a passing sweep.
  Both journey callers judge the parsed sweep with the one portable judge and
  print one line per type with its before and after counts.
  The recorded run on `spark1.local` (2026-10-31, `aarch64`, kernel
  `6.17.0-1029-nvidia`) printed, for the wallet caller, `45 families, refused
  before 0, after 45, first unrefused none` for `SOCK_STREAM`, `SOCK_DGRAM`,
  `SOCK_SEQPACKET`, `SOCK_RAW`, `SOCK_RDM`, `SOCK_DCCP`, `SOCK_PACKET` and
  `socketpair`. The sweep is claimed from the wallet caller alone, because the
  journey runs the probe only for wallet; in that run the did caller also
  stopped earlier, at the `fchmodat` block above, which is since resolved.
  Falsifier: replace the whole-call refusal with a family list that omits
  `AF_VSOCK`; `socket(AF_VSOCK, SOCK_STREAM)` succeeds and the sweep's
  after-count falls below its family count, so the journey's judge refuses it.
  WP224 plants the Mac half of the same rule by making the judge accept a
  returned descriptor for one family, and
  `socket_sweep_reports_every_family_and_type_refused` catches it on the Mac.
- `linux_file_operations_landlock_cannot_restrict` (new) uses an isolated
  fixture file and an isolated fixture directory outside every path grant.
  The probe runs under the mapped uid and mapped gids of the policy; the
  fixture file and directory are owned by that uid, the fixture directory
  carries the search bit for that uid (mode `0700`, owned by that uid), every
  parent directory carries the search bit for that uid
  ([chdir(2)](https://man7.org/linux/man-pages/man2/chdir.2.html)), the
  positive control checks its copy of the fixture directory's mode and owner
  before its `chdir`, and the policy run checks its own fixture directory's
  mode and owner before its `chdir`; a mismatch in either copy is reported as
  missing evidence with its cause, not as a kernel change. The file has
  ordinary `0644` permissions so its owner
  may `chmod`, `utime` and `setxattr` it. One mapped supplementary gid
  differs from the file's group and is the target of the group `chown`. The
  file's filesystem supports the chosen `user.*` xattr.
  The calls use the fixture file for `stat`, `chmod`, `access`, `utime`,
  `setxattr` and `chown(path, -1, gid)`, the fixture directory for `chdir`,
  and the fixture file for `openat(AT_FDCWD, path, O_PATH)`, whose descriptor
  the probe duplicates by calling `fcntl(fd, F_DUPFD, 3)` itself with the raw
  `F_DUPFD` command, not through a library duplicate that may use another
  command such as `F_DUPFD_CLOEXEC`, and closes twice. A
  positive control runs the same calls on its own copies of the fixture,
  under the same uid/gid mappings and the same user, mount, PID and IPC
  namespaces without the proposed Landlock ruleset, capability drop or
  seccomp filter, and requires each call to succeed; a fixture the host
  cannot supply, a fixture directory whose mode or owner does not give that
  uid the search bit, a missing uid or gid mapping, a filesystem without the
  xattr, or a call the positive control already refuses is reported with its
  cause as missing evidence, and the probe claims no widening from it. The
  control is a precondition check and claims no policy falsifier. Under the
  policy each call must succeed, the group `chown` must return success and
  the resulting group must be the chosen mapped gid, and the `O_PATH`
  descriptor and its duplicate must both be obtained; a refusal of any of
  these calls under the policy fails the test. The probe reads no file
  content, because `open(2)` gives `EBADF` for a read on an `O_PATH`
  descriptor. Falsifier for the metadata calls: add a seccomp rule that
  refuses `chmod` and `stat` by syscall number
  ([seccomp(2)](https://man7.org/linux/man-pages/man2/seccomp.2.html)); a
  filter reads syscall arguments as integers, not paths, so the rule cannot
  select only the probe's calls, and the probe and the Rust runtime make
  other `stat` calls.
  The rule can stop the probe before its own calls, so the design leaves this
  falsifier unclaimed. Falsifier for the group case: add a seccomp rule that
  refuses every `chown` by syscall number; the test reports the failing call,
  and the falsifier counts only when that call is the group `chown` itself and
  every earlier call is reported as a success; a failure at an earlier call
  is missing evidence.
  Falsifier for the `O_PATH` open: add a seccomp rule that refuses `openat`
  when its flags carry `O_PATH`; the open fails and the test fails. Falsifier
  for the duplication: add a seccomp rule that refuses `fcntl` only when its
  command argument is `F_DUPFD` ([fcntl(2)](https://man7.org/linux/man-pages/man2/fcntl.2.html));
  the duplication fails and the test fails. The probe and the Rust runtime
  make other `fcntl` calls, so a rule that refuses every `fcntl` could stop
  the probe before its `F_DUPFD` call. A descriptor opened before
  enforcement is not checked: the [filesystem flags](https://docs.kernel.org/userspace-api/landlock.html#filesystem-flags)
  section states that "Files or directories opened before the sandboxing are
  not subject to these restrictions".
  The launch precondition is that a provider inherits no descriptor other
  than its stdin, stdout and stderr protocol streams, which are the harness
  pipes (`Stdio::piped()` in `ConfinedProvider::spawn` in
  `capsules/wallet-provider/tests/confine.rs`); future Runtime work proves
  it, for example by listing `/proc/self/fd` at provider start and allowing
  exactly 0, 1 and 2, and this probe claims no falsifier for it.
- `linux_capability_drop_refuses_chown` (new) probes
  `chown(path, other_uid, -1)` on a file under `STORAGE_ROOT` that the probe's
  mapped uid owns, under the same policy, and requires `EPERM` with the owner
  unchanged, so the narrowing of the files row is observed. The fixture maps
  the file's owner and the target as two different uids; a fixture without
  that mapping supplies a clear reason for missing evidence. A positive
  control under the same uid/gid mappings and namespaces uses its own file
  with the same owner, keeps `CAP_CHOWN` in the capability set, and requires
  the same call to succeed, so the fixture is shown to permit it before the
  policy's refusal is attributed to the drop.
  Falsifier: keep `CAP_CHOWN` in the capability set; the chown succeeds and
  the test fails.
- `confined_provider_denies_process_and_signal_boundaries` (new) requires a
  probe under the same policy to fail to exec a copy of `PROVIDER_EXECUTABLE`.
  The test harness places a copy of `PROVIDER_EXECUTABLE` in `STORAGE_ROOT`,
  under a name other than the original, before the confined probe starts and
  outside the policy.
  The harness then checks, outside the policy and before the confined probe
  starts, that the copy can run: either because its mode gives the probe's
  uid an execute bit and the mount that holds `STORAGE_ROOT` carries no
  `noexec` flag, or because the harness starts the copy once outside the
  policy with its own scratch storage root, apart from the probe's
  `STORAGE_ROOT`, and the start succeeds. After that start, and before the
  confined probe starts, the harness lists `STORAGE_ROOT` and requires it to
  hold only the copy; anything else there is reported as missing evidence
  with its cause, never as a result of the confined run: the did and wallet
  probes require files under `STORAGE_ROOT`, so a file the outside start left
  there would stand in for the confined run's write. A copy the harness
  cannot show running is reported as missing evidence with its cause, not as
  the exec rule's refusal. A missing execute bit or a `noexec` mount makes
  that exec fail with `EACCES`, the same error the Landlock refusal gives, so
  without this check the exec-row falsifier would leave the exec failing and
  would not be caught.
  Under the policy the probe first shows the copy is
  present and readable under the `STORAGE_ROOT` grant, and only then requires
  the exec of the copy to fail; a failure before the exec is reported as
  missing evidence with its cause, not as the exec rule's refusal. A copy
  outside every grant would also fail its read, so that probe would not decide
  the exec rule.
  The same probe must fail to fork a new process and to signal a host PID, and
  must fail `ptrace(PTRACE_TRACEME)`, `process_vm_readv` and `pidfd_getfd` on
  its own process; the seccomp rule refuses those three calls by number, so a
  self-target probe observes it without the PID namespace or a Landlock scope.
  Falsifier: remove the PID namespace; the signal to the host PID succeeds and
  the test fails on that assertion. Falsifier for the creation refusal: admit
  the process form of `clone`; the new process starts and the test fails.
  Falsifier for the exec row: add a Landlock `EXECUTE` rule for the copy under
  `STORAGE_ROOT`; the copy is readable and runs, and the test fails. Falsifier
  for the cross-process refusals: allow `ptrace`; the self-trace succeeds and
  the test fails. A host process is not the target here, because the PID
  namespace and Landlock's ptrace restriction would mask that mutation.
- `confined_provider_denies_ipc_boundaries` (new) first creates a SysV queue in
  the host namespace; then a probe under the policy requires
  `msgget(host_key, IPC_CREAT)`, `msgget(IPC_PRIVATE, 0600)` and
  `shmget(IPC_PRIVATE, 4096, 0600)` to fail, `msgget(host_key, 0)` to fail with
  `ENOENT` because the queue is not in the private IPC namespace, a POSIX
  message queue create and a Unix socket pair to fail, and a host shared-memory
  object to fail to open. Falsifier: drop the IPC namespace;
  `msgget(host_key, 0)` returns the host queue and the test fails on that
  assertion, while the seccomp refusals and the Landlock default denial stay in
  place. Falsifier for the `msgget` and `shmget` creation refusals: drop the
  `IPC_PRIVATE` check or the `IPC_CREAT` check; the corresponding create
  succeeds and the test fails on that assertion, because the private IPC
  namespace permits a new object inside itself and Landlock's
  [filesystem flags](https://docs.kernel.org/userspace-api/landlock.html#filesystem-flags)
  restrict files and directories, not SysV objects. The POSIX queue create
  also passes through the message queue filesystem
  ([mq_overview(7)](https://man7.org/linux/man-pages/man7/mq_overview.7.html)).
  Landlock's default denial would refuse that create only if the ruleset
  reaches the queue's internal mount; the cited documents do not settle that
  reach, and if it does not, no other layer refuses the create. The outcome is
  open, so the design leaves the `mq_open` falsifier unclaimed: a future
  isolated probe that drops only the `mq_open` `O_CREAT` refusal and records
  the outcome would settle it.
- `confined_provider_denies_kernel_fact_boundaries` (new) requires a probe to
  fail to read `/proc/kallsyms`, host `/proc/sys` entries outside the grant or
  `/sys` kernel state, and to fail `bpf` and `perf_event_open`. The design adds
  no `/proc` or `/sys` path rule, so the
  [Landlock](https://docs.kernel.org/userspace-api/landlock.html) ruleset
  refuses every read under `/proc` and every read of kernel state under a
  mounted host `/sys`; the private `/proc` mount hides host PIDs and the
  hidden host `/sys` hides sysfs, and no assertion observes either mount.
  Falsifier for the `/proc` read: add a `/proc` read rule to the ruleset; the
  read of `/proc/kallsyms` succeeds and the test fails. The `/sys` read has no
  single-rule falsifier: adding a `/sys` read rule alone leaves the read
  refused because the hidden host `/sys` mount still hides sysfs, and mounting
  the host `/sys` alone leaves it refused because Landlock's default denial has
  no `/sys` read rule. The combined edit of mounting the host `/sys` and
  adding a `/sys` read rule makes the read of `/sys` kernel state succeed, so
  it is an experiment that shows the assertion can fail, not proof of either
  rule; the design leaves a falsifier for the `/sys` read unclaimed. It claims
  no falsifier for either mount, because a mount change alone leaves Landlock's
  default denial in place. Falsifier for the `bpf` refusal, read only when
  the host precondition check passes: allow `bpf`; the probe's call succeeds
  and the test fails. This precondition check is a check of the host and the
  probe's launch, read before the mutation, and it passes only when
  `kernel.unprivileged_bpf_disabled` reads 0
  ([unprivileged_bpf_disabled](https://docs.kernel.org/admin-guide/sysctl/kernel.html#unprivileged-bpf-disabled)),
  the probe's `bpf(BPF_MAP_CREATE, ...)` request
  ([bpf(2)](https://man7.org/linux/man-pages/man2/bpf.2.html)) names a map
  type an unprivileged caller may create, and the process holds a memlock or
  memory-cgroup budget for that map; the design found no primary source that
  states which budget the kernel charges that map to, so the design treats
  this condition as an open precondition the check reads, not a settled kernel
  fact. The design's empty capability set leaves the probe without `CAP_BPF`
  or `CAP_SYS_ADMIN`, so the kernel treats it as unprivileged. A value of 1 or
  2 makes the kernel refuse the call with `EPERM` without `CAP_SYS_ADMIN` or
  `CAP_BPF`, and a request outside those other conditions is refused by the
  kernel even when the filter permits it; those cases are masked, so the
  design leaves them unclaimed. The design
  claims no falsifier for `perf_event_open`, because a
  `perf_event_paranoid` value that refuses the probe's event to an unprivileged
  caller can keep the refusal after the filter permits the call
  ([perf_event_paranoid](https://docs.kernel.org/admin-guide/sysctl/kernel.html#perf-event-paranoid)).
- `model_provider_ops_under_profile` (Linux counterpart) drives the model
  provider's named operations and decides the `file-read-data` row. Falsifier
  for the read row: add a Landlock read rule on `/`; the model provider's
  `model_outside_read_denied` fails. Falsifier for its start reads: refuse the
  fact syscalls its loader uses; the provider cannot start.
- `sandbox_gate_fails_instead_of_skipping_on_a_declared_os` (future `linux`
  case) requires a missing Landlock, userns or seccomp on a declared `linux` to
  be an error that names the OS and the primitive. Today the test expects
  `linux` to skip; that expectation changes only with the tests above (027).

The seven tests below carry `#[cfg(target_os = "linux")]`, so the lane's Mac
gate does not run them; the Linux runs recorded above are their evidence.

- `linux_seccomp_probe_reaps_failures_and_repeated_journeys` starts each probe
  child and requires every one to end: a failed install is reported rather
  than left to hang, a stopped child and a child that never exits are killed at
  a bound, a child that allocated after its fork is refused, and a repeated
  journey answers the same as the first.
- `linux_seccomp_probe_descriptors_stay_with_their_owner` holds the report pipe
  open before its fork while a concurrent launch execs and another fork-only
  probe runs; both ends belong to the first probe and neither other child may
  use them or keep its report reader waiting for EOF.
- `linux_landlock_requires_no_new_privs` is the test of the install step that
  sets `no_new_privs`: the child enters with the flag clear, `restrict_self`
  must refuse `EPERM`, and a clear flag must still install a fully confined
  report once the installer sets the flag itself. It is not run on this host;
  the Linux run recorded above is its evidence.
- `linux_wallet_file_row_is_refused_outside_storage_root` is the wallet caller
  of the one file row: wallet's own binary, declared rights, bindings and
  permitted calls, with `landlock_file_row_journey`'s assertions unchanged.
- `linux_did_file_row_is_refused_outside_storage_root` is the did caller of the
  same file row: the same body, installer and `pre_exec` start with did's own
  binary, declared rights, bindings and permitted calls.
- `linux_wallet_journey_runs_under_the_seccomp_allow_list` is the wallet half of
  the Linux journey: it passes wallet's own binary, file and test name to
  `seccomp_confined_journey`.
- `linux_did_journey_runs_under_the_seccomp_allow_list` is the did half of the
  same journey: the same body, installer and program, with did's own binary,
  declared rights and operations.
