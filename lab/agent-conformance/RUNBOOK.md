# Agent conformance checks

From the repository root on the Mac, with the shared heavy-build lease held, run:

```sh
lab/agent-conformance/run.sh
```

The command uses cached dependencies, the pinned Rust toolchain and its
`wasm32-unknown-unknown` target and the system's `sha256sum` or `shasum` tool.
Reserve 12 GiB for builds plus 2 GiB free. The
lease procedure is in [scripts/README.md](../../scripts/README.md#local-pre-push-gate).
The command prints typed `version identity: {...}` observations above one table
from Cargo's test inventory and result lines. Native records identify `elastos`,
`localhost-provider` and `elastos-component-worker` by SHA-256. Probe records carry the component SHA-256
and complete bundle lab CID, with separate `build_only` and `launched` kinds.
The suite runs first. After it has exited, the command checks that no process
it started for the suite is still alive: each suite command runs in its own
process group, and a surviving member stops the record with the note
`a process started for the suite is still alive`. Only then, and only when an
installed Runtime is named by `AGENT_CONFORMANCE_INSTALLED_BINARY` and
`AGENT_CONFORMANCE_INSTALLED_DATA`, it makes a new private folder outside the
lane target and outside every path the suite was given, hashes the binary,
launches it once with `--version` under a throwaway Home and a 30-second
limit, and hashes it again. Only when the launch exited 0 and printed a
version, and both hashes equal the installed record's binary hash, does it
write one record `path=<canonical path> sha256=<hash> answer=<first line>` with
mode 0600 into that folder, through a temporary name in the same folder and a
rename. No record file exists anywhere before that moment; a failed step leaves
none and the report is named no record. The folder's path never enters a test
process, no library function writes a record, and the report is given the path
on its command line after the suite. The command prints the record's contents
into its receipt output and removes the folder once the report has read it. The
report reads launch evidence from that record alone, never from Cargo's output.
Limit: the liveness check covers the process group each suite command was
started in. A process that leaves its group before the check can still act
unseen; the record then rests on the launch above, not on the absence of such a
process. The
existing
build helpers hash the native binaries; the staging path names the exact probe
manifest and payload through `capsule_identity::checked_bundle`.
`ok` becomes PASS. `ignored, blocked: <reason>` becomes BLOCKED with each
semicolon-separated part trimmed and kept whole, joined by `; `.
An empty reason or part gives FAIL.
A failure, missing result, repeated result, ignored test without a blocker ID,
or Cargo error gives FAIL and a non-zero command exit status. BLOCKED rows
remain open in [GAPS.md](GAPS.md).
BLOCKED requires exactly one `GAPS.md` row with the test name, matching blocker IDs and a Runtime change.
A missing or conflicting row, an unreadable `GAPS.md`, or a listed test that passes gives FAIL and a fixed reason.
A backticked table line inside a fenced code block in `GAPS.md` still counts as a row, and a cell must not hold `\|`.

- `home_is_throwaway`: checks the Mac data path, fresh root, path guard, symlink refusals and removal after success.
- `launch_env_is_only_the_throwaway_home`: checks the four allowed environment entries, including `ELASTOS_CARRIER_MDNS=0`, null stdin, exit status and both output streams.
- `launch_stops_a_child_past_its_bound`: checks that a one-second bound stops a three-second sleep with the exact timeout reason.
- `run_without_operator_is_refused_with_reason`: runs the probe through the bounded launch primitive in a fresh Home and requires a nonzero exit with `This command requires a running runtime.` on stderr.
- `runtime_data_dir_is_under_throwaway_home`: places a dummy coordinates file in the guarded data directory and requires Runtime to remove it and return the same refusal reason. Its documentation-address URL is rejected before any network call.
- `run_by_cid_without_content_provider_is_refused`: runs `--cid` with an encoder-produced synthetic lab CID in a fresh Home; requires a nonzero exit, `ipfs-provider not found`, and zero materialized capsule entries in TMPDIR.
- `run_by_cid_refuses_content_provider_whose_bytes_differ_from_its_hash`: stamps a different byte string's SHA-256 on the installed marker script; requires the complete checksum refusal on one stderr line, an absent marker, and zero materialized capsule entries.
- `capsule_named_by_hash`: BLOCKED (AC-025-CID). Still required, in order: a measured Kubo v0.40.1 match for the staged probe bundle's lab CID; the offline content fixture (installed, checksum-verified `ipfs-provider`, a local-only Kubo policy and a socket census); `--cid` reaching the directory launch's activation. The verdict is in [GAPS.md](GAPS.md#launch-by-bundle-cid-025).
- `launch_refuses_bytes_unlike_signed_record`: BLOCKED (AC-040-RECORD-LAUNCH). `elastos run` does not compare the launched bytes with the signed record. The record-to-launch repair is in [GAPS.md](GAPS.md#record-to-launch-040). An unsigned refusal happens before that comparison and is not this row.
- `serve_refuses_provider_whose_bytes_differ_from_its_hash`: installs the provider and its hash, appends one byte to the copy, and requires a nonzero `serve` exit with `localhost-provider` and `failed checksum verification` on stderr. It also checks that storage exists inside the root and the readiness file is absent.
- `run_table_requires_cargo_results`: checks PASS, BLOCKED and FAIL grading against Cargo-format result fixtures.
- `run_table_grades_blocker_lists_by_one_rule`: checks whole multi-word blocker reasons, trimmed semicolon lists and FAIL for empty reasons or parts. F-report-blocker-list keeps only the first whitespace word; the named test must fail planted and pass restored.
- `foreign_and_wrong_version_imports_are_refused`: rejects imports outside the probe's Bus subset.
- `non_component_and_invalid_component_are_refused`: rejects a core module and invalid component bytes.
- `probe_hash_is_stable`: compares the SHA-256 values from two independent probe compilations on this Mac.
- `probe_imports_only_the_bus`: checks the imports of both built components.
- `probe_manifest_names_the_current_bus_world`: checks the WIT hash and component manifest fields.
- `tests::probe_refuses_without_a_launch_argument_channel`: checks the probe's explicit unavailable result.
- `cargo` (failure only): Cargo could not supply a complete test inventory or finish the suite.

The harness owns each fresh root under this lane's ignored `target/`. It checks
HOME and the derived data path before reading those paths or starting a child.
The launch primitive clears the parent environment and sets HOME, TMPDIR,
the fixed system PATH and `ELASTOS_CARRIER_MDNS=0`. The environment test checks that complete allowlist.
F-ac1c selects the inherited HOME and proves the guard refuses it before any
read. These checks protect the real Home by construction; they never read its
data. The fixture stores a selector, rather than a user's Home path.

These rows prove the harness, probe artifact and Runtime refusal rules.
Each native binary builds at most once per test process, with failures cached too.
Runtime and localhost-provider share the build settings, SHA-256 helper and
`target/runtime`; warm runs reuse Cargo's cached artifacts. All live checks share
the Runtime build.
The build keeps the developer's toolchain environment. Each Runtime launch uses
`harness::ThrowawayHome::launch` or `start`, which share one spawn site and
cleared environment. The operator lookup
returns before the storage constructor; AC-006-STORAGE remains open. The
ready-operator rows below prove the operator fixture;
the grant and effect rows below extend it. Runtime bundle-CID launch stays separate.

`tests/common::write_operator_home` prepares each operator fixture. Cargo can
give its Linux executable two hard links. The fixture copies the checkout
Runtime into the fresh root, checks its SHA-256 against the build, then signs
and starts that single-link copy. When `AGENT_CONFORMANCE_RUNTIME_BINARY`
names a Runtime, the fixture signs and starts it at its original path.

The fixture uses `write_component_home`, the shared entry-copy
and stamping helper, which also prepares the CID refusal fixture. The helper
checks the Home guard and installs executable bytes. For the operator fixture,
it writes a manifest containing only the repository's `external.localhost-provider`
entry and an empty `profiles` map; the CID fixture selects `external.ipfs-provider`.
It stamps the host platform key (`darwin-arm64`, `darwin-amd64`, `linux-amd64`,
or `linux-arm64`) with the copy's checksum, size and install path. The repository
entry owns all other fields. A host with none of those labels reports
`NOT_APPLICABLE (Darwin-only operator fixture)`, which is not a pass. On macOS
the same tests run in full. Exclusive creation keeps existing paths and symlinks intact.

Each client that runs a probe has its own source Home from `write_client_home`:
the two-setting config, and the program that runs its app,
`elastos-component-worker`. The worker is built from this checkout like the
provider, also when a Runtime is named, installed as `bin/elastos-component-worker`
and named with its checksum and size in that Home's `components.json`. A Home
with a signed release refuses `--dev-unsigned-component`, so no release signs
this worker, and a source Home with `dev_mode = true` starts it without
comparing it with that checksum. These rows give no evidence for the signed
check of the worker. The signed operator starts no app and names no worker.
`client_home_names_the_app_worker_it_installs` checks the copy and its entry.
The versions receipt names the worker as `app_worker_sha256` and is incomplete
without it when a probe was launched.

The checksum test passes both `--addr 127.0.0.1:<free port>` and an in-root
`--storage-path`. Provider verification stops startup before Carrier and HTTP
bind (`server_infra.rs:768-776,1547`; `serve_cmd.rs:295,462`). F-ac1i changes the
writer's destination to `bin/localhost-provider-copy` while the manifest keeps
the required path. Runtime then reports the provider as missing, so the test
fails on its reason check. Both cases stop before network startup. Task 013
adds the matching-byte ready operator and closes AC-010-OFFLINE below.

F-ac1f changes the single data-dir rule to the Linux form. The decoy must remain
and `runtime_data_dir_is_under_throwaway_home` must fail. F-ac1g changes only the
probe's `runtime_abi` to a non-component value. The Runtime then returns a
different reason, so `run_without_operator_is_refused_with_reason` must fail.
This checkout rejects `wasi-preview1` during manifest validation, before the
operator lookup.
Select these tests with `--test runtime TEST_NAME -- --exact --nocapture` to
observe the Runtime refusal directly, independently of probe-build validation.
Restore each exact edit and require the same test to pass.

A passed test removes its root. A failed test prints and retains its root for
inspection. A failed command also retains Cargo output under `target/run-table.*`.
Keep each failed root only until its result is reviewed, then remove that root.
The [falsifier list](falsifiers.json) owns the exact mutations; [LOG.md](LOG.md)
records their local runs. The provider lane owns the shared runner's `lab` arm;
until it is available, apply and restore each mutation by hand.

For 025, run F-cid-provider under the same heavy-build lease in three steps:
run its named checksum-refusal test unchanged, apply its exact edit from
`falsifiers.json` and require FAIL, then restore the edit and require PASS.
The mutation stamps the script's own SHA-256 so Runtime can spawn it; the
marker assertion must fail. These two CID refusals precede CID validation and
give zero evidence that the CID was checked. They use only the inert script;
the full offline content fixture stays BLOCKED. Cargo supplies that ignored
row to the existing `run.sh` table, which reports `BLOCKED (AC-025-CID)`.

Task 013 adds these rows to the same Cargo-derived table:

- `fixture_operator_starts_ready_and_stops_cleanly`: installs matching provider bytes, copies the two-setting config, checks coordinates existence and HTTP 200 within 60 seconds, checks sockets, and requires group exit within the ten-second stop bound. This is the positive control for 012's native platform key.
- `fixture_operator_sockets_are_loopback_only`: measures every internet socket in the operator group at readiness and at least three seconds later. Both samples require the loopback API listener. `run.sh` also prints their socket counts.
- `socket_census_requires_parseable_loopback_endpoints_and_api_listener`: checks field-format parsing with IPv4/IPv6, connected sockets, wildcard and remote addresses, malformed listings and missing API visibility.
- `managed_child_stop_reaps_its_process_group`: checks SIGTERM and group cleanup with a parent and child fixture.
- `a_killed_worker_takes_its_app_with_it`: checks that a killed worker needs an app process of its own, and that one which outlives the worker is refused.
- `managed_child_drop_kills_its_group_and_keeps_root`: checks emergency group cleanup and root retention when a handle is dropped before stop.

The [operator recipe](GAPS.md#operator-in-a-throwaway-home) owns the ordered
setup and its measurement limits. `fixtures/operator-config.toml` selects
unsigned admission and a loopback Carrier bind. Admission grants no resource.
Readiness checks coordinates existence. The grant controller reads its fixture
credentials into memory and checks the harness-owned captures after group drain. System `kill`, `pgrep` and `lsof` use
the same guarded spawn site, null stdin, capture files and fixed environment.
Census failures stop the operator immediately and fail with a reason. The
census samples internet sockets in the group; it is not a packet capture.

Run F-ac1j only against `fixture_operator_sockets_are_loopback_only`: it changes
the committed API host to a wildcard for that short test, while Carrier stays
on loopback with mDNS disabled. Readiness requests still use loopback. Require
the wildcard-socket refusal, then restore the fixture and require PASS.
Run F-ac1k only against `launch_env_is_only_the_throwaway_home`; it removes the
mDNS-off entry for that environment test alone. Restore it before any operator
launch. F-census-a removes the API visibility requirement. F-managed-stop omits
SIGTERM and checks the timeout failure and forced cleanup. F-managed-drop omits
the retained-root marker. Their exact edits and named tests are in
`falsifiers.json`; each named test must fail planted and pass restored.


Task 003 adds these rows to the same table:

- `ungranted_effect_is_refused`: runs the read build against the ready fixture operator. Requires a nonzero exit and the lifecycle error `Internal("capsule manifest does not declare authority for localhost://Public/agent-conformance-ungranted/outside-fixture.txt")` inside the Runtime's component-failure wrapper.
- `declared_network_manifest_is_refused`: a probe manifest that declares `elastos://net/stream` is refused at validation with `app capsules cannot request system-only backend capability "elastos://net/stream"; use the product/provider contract instead`. The row calls that validation through the lab library and attempts no launch. The shipped probe manifest, with its one Public capability, is accepted.
- `undeclared_network_manifest_is_refused`: stages the shipped probe bundle, whose manifest does not declare `elastos://net/stream`. The manifest refuses the request, and its reason names that resource: `Internal("capsule manifest does not declare authority for elastos://net/stream")`. No fixture denial and no grant are involved.
- `default_activation_refuses_without_selector`: runs the default build and requires the AC-002-ARGS unavailable reason through the guest lifecycle.
- `ungranted_model_call_is_refused`: BLOCKED (RT3), with the Runtime change in GAPS.md.
- `operator_storage_is_under_throwaway_home`: BLOCKED (AC-006-STORAGE), with the Runtime change in GAPS.md. The lane performs no reads through that Runtime-owned path.
- `probe_effects_are_exclusive`: building with both effect features must fail with the exact selector-conflict reason.

The artifact rows cover default, read, network, granted read, sibling read, four finite tasks and runaway builds. Each selector has
two independent probe compilations, matching hashes within its pair, and a distinct hash from the
other selectors. `run.sh` prints the shared typed identity records for built
bundles and live copies. The existing component build script uses
`RUSTFLAGS` cfg selectors for the declared Cargo features. Every build's bytes
are saved before that script can replace the shared entrypoint. The live tests
serialize build preparation and place the component in a SHA-256 directory
inside the throwaway root. The directory locates the artifact; its hash names
the bytes. Bundle-CID admission stays separate.

The earlier no-operator rows stop before the storage constructor. The new live
rows reach the existing AC-006-STORAGE exception, recorded in GAPS.md. The
ungranted read stays outside the Public pattern. The manifest declares only
`localhost://Public/agent-conformance-grants/*`; a manifest that declares
`elastos://net/stream` is refused at validation, so this lab no longer shows a
pending network request for the fixture to deny. The guest returns the Bus error,
and the harness requires both the nonzero exit and the exact reason. An
unexpected grant returns success without any provider invoke, causing the
refusal test to fail while keeping the probe free of real effects. Every live
row uses 013's ready operator, two socket samples and process-group stop.

F-ac1h discards the read build's Bus refusal; F-ac1n does the same for the
network build. Each named test must fail with exit zero and
`reason_present:false`, then pass after restoring the probe. F-probe-exclusive
removes the selector-conflict guard; `probe_effects_are_exclusive` must fail
because the conflicting build succeeds. F-probe-a now names the default live
test as well as its original host test; both must fail under that mutation.
F-probe-e follows the shared builder to `tests/common/probe.rs`. The remaining
artifact falsifiers retain their named checks. Commands and measured outputs
are recorded in LOG.md for the supervisor's PR and review.


Task 005 adds the following rows. The `process_isolation::` prefix and the
scope line printed by `run.sh` mean **process isolation, not capsule isolation**.

- `process_isolation::parallel_instances_complete_independently`: four `elastos run` clients start before collection, with separate temporary Homes, and attach to one fixture operator. Each probe computes its own addition and returns exactly its own diagnostic; both captures exclude sibling results. All finish inside one ten-second deadline from the first launch.
- `process_isolation::runaway_trap_is_bounded_while_siblings_finish`: the build-time runaway loops without bound. Runtime must return a natural lifecycle trap with exit 1 within the same deadline; the three finite siblings still return their expected diagnostics. Harness cleanup is a failure, never a Runtime stop.
- `process_isolation::runaway_is_stopped_with_reason`: BLOCKED (AC-005-REASON). Runtime must also expose the resource-stop cause on stderr. The strict assertion stays in this ignored test.
- `parallel_capsules_complete_independently`: BLOCKED (RT4). Separate client processes cannot establish resident capsule isolation in one Runtime.
- `parallel_instances_return_success_payloads`: BLOCKED (AC-002-ARGS). Bus v1 success returns unit. Finite probe results use `BusError::Unavailable` and exit 1 deliberately; their PASS rows prove diagnostic completion only.
- `parallel_collection_preserves_each_status_and_capture`: four shell fixtures all reach a barrier before collection, then return distinct statuses, stdout and stderr.
- `parallel_timeout_is_failure_and_reaps_every_group`: a shared deadline fails with its exact safety-net reason, reaps every group, and retains failed Homes.
- `parallel_collection_refuses_live_descendants`: a parent exit with a live child fails collection and triggers group cleanup.
- `parallel_attach_uses_only_guarded_fixture_coordinates`: clients receive exactly five environment entries and a damaged operator Home is refused before launch. The extra entry is the fixture-derived `ELASTOS_RUNTIME_COORDS_FILE`; Runtime reads its contents for attach; task 019 adds the fixture controller as the only test reader of `attach_secret`.

`RunningInstances::start` and `collect` extend the existing spawn site. Every
child still gets a cleared environment, null stdin and in-root capture files.
The group borrows both client and operator Homes until it settles. A failed
start or collection drops unfinished children through the existing process-group
cleanup. The operator gets the usual two socket samples and explicit stop.

The one probe has `task` and `runaway` Cargo features in addition to the earlier
read/network effects. The task index is supplied at build time; no guest
selector or environment import is added. All ten built variants retain the
Bus import check and two-build hash comparison. Builds and live runs use the
same staging function and artifact hashes. The tasks request no resource and
perform no provider, model or network effect.

F-ac3a uses the task's permitted probe mutation because Runtime fuel and memory
limits are compile-time constants. It replaces the runaway loop with 1,000
iterations and a successful return. The narrower live trap test must fail;
restoring the loop must restore PASS. This proves the trap check distinguishes
Runtime interruption from probe completion. The full stop-with-reason grade
remains BLOCKED. F-parallel-result replaces task-b's fixture with task-a's;
both named process tests must fail on their own-result check. F-parallel-capture,
F-parallel-bound, F-parallel-operator-guard, F-parallel-coordinates,
F-parallel-start and F-parallel-drain plant errors in the harness rules and each must fail its named harness test. Apply the exact edits from
`falsifiers.json` by hand and restore them before the normal gate. LOG.md holds
the commands and measured outcomes; this adds no second runner.


## Version receipt for each run

The existing report command writes `VERSIONS.json` into the fresh ignored
`target/run-table.*` directory and prints its lane-relative path. Reviewers cite
that path for the tested candidate. The report reads the full repository commit
and dirty state for this invocation; local edits set `dirty: true`.

The receipt contains native hashes, every observed probe's effect, component
SHA-256 and the complete bundle's lab CID (as `lab/capsule-identity` prints it),
the suite outcome, and the exact graded table plus its SHA-256. The sibling
identity library owns the bundle walk, manifest validation and encoding. The
staging path uses its checked entries for the component bytes. The lab CID
covers `capsule.json` and the payload;
Runtime CID launch remains BACKLOG item 13. Identity, admission and resource
allowance remain separate decisions. The receipt's description gives the lab
CID and any separate signed record zero admission or permission credit.
Runtime decides admission. Resource authority requires a Runtime grant for the
requesting session; only the corresponding observed Runtime journey supplies
that evidence. The signed-record contract stays with its owner.

Artifact observations stay in `build_only_probes`. Successful live launches
supply `probes`. The report checks the required variants for each active journey
in Cargo's results; artifact observations supply zero missing-launch credit.
Identical observations can repeat across test processes. A different identity
for the same native role or effect fails the receipt. New live journeys must
extend the report's identity requirements when they add a required variant.
The no-operator tests exercise manifest dispatch before payload loading; their
default component identity comes from the live default journey.

`versions_receipt (A14)` passes only with complete, valid, consistent identities
and a successful exclusive write. The receipt keeps the suite's Runtime
identity as `runtime_sha256` beside `runtime_path`, which is absent when the
suite built its own Runtime, and the installed-path row compares both.
Missing or malformed values and Git query
failures produce an incomplete receipt with explicit reasons and a failing
command. A write refusal names its cause, including `AlreadyExists` or
`NotFound`, and fails the command. Exclusive creation preserves prior receipts
and symlink targets. A report-build failure stops before suite execution and
retains its build output; the command cannot issue a receipt without its writer.

`review_binding (A14)` passes only when `AGENT_CONFORMANCE_REVIEWS` names a
JSON list of `{reviewer, verdict, commit}` entries, at least two, from two
different reviewer families. A family is one row of a closed table. The
name is cut at the first character that is not a letter, then lower-cased.
It matches a row when that stem equals a name in the row or starts with one,
so `GeminiNeon` is gemini, and `claude` and `claude_opus` are claude. The
rows are grok; gemini, neon and carbon; deepseek; claude, opus, sonnet and
haiku; codex and gpt; glm; kimi. A name that matches no row is refused by
that name. Each entry
has verdict `pass` and the exact commit the receipt's `repository` names, and the
tree is clean at every check: before the suite, after it, and when the report
is written. `run.sh` performs the first two checks and passes their result to
the report; a dirty answer at either one leaves this row FAIL with
`tree was dirty during the run`. The commit the report records is read at the
last check, so the row still does not show that the results came from that
tree: a change made and undone between two checks is not seen. Reviews
live outside the commit they read, so the file must be outside the repository.
The report resolves the path first, links included and a relative path from
the current directory: a file that is inside the work tree, or is named in a
folder inside it, leaves the row FAIL with
`reviews file is inside the repository`. An untracked file there also makes the
tree dirty; a tracked or ignored one does not, which is why the place itself is
checked. The receipt records
`reviews`, `review_status` (`bound` or `unbound`), `review_failures` and
`review_binding_scope` (`review_binding asks for two different reviewer families.`). An
unreadable or malformed reviews file fails the command; an unbound review
leaves this row FAIL without changing `command_success`, so CI still reports
unreviewed candidates. A14 needs every A14 row to pass. One passing review, or
two from the same family, leaves this row FAIL with
`reviews name one reviewer family`. An unknown reviewer name fails with
`unknown reviewer` and that name.

**A14 threat model.** The code at the reviewed commit — the suite, its tests,
`run.sh` and the report — is trusted, because each review names that exact
commit and the tree must be clean before the suite, after it, and when the
report is written. An A14 row must not pass by accident, by a test that
misbehaves, or by anything the suite run leaves behind. Identity lines from the
suite's own output are trusted on that same basis: the reviewed code prints
them at the spawn point, and a test that deliberately rewrote one would have to
be written into the reviewed commit. A deliberate change
written into the reviewed commit is outside this model: review binding is what
covers it. Same-user code cannot be fenced off without operating-system
isolation, which this tool does not claim.

`staged_bundle (A14)` passes when the suite launched at least one bundle and
the receipt names it. The bundles are the ones the suite stages from this
checkout in a throwaway Home: the conformance probe for each effect, and with
`--agent-host` the real agent-host capsule built from `examples/agent-host`.
The receipt records `staged_bundles` (the lab CID of each launched bundle, also
in `probes`), `staged_bundle_status` (`recorded` or `missing`) and
`staged_bundle_failures`. An installed bundle does not exist yet: an installed
Runtime's `components.json` records release capsules by name with a SHA-256
and a CID, and neither the probe nor agent-host is among them, so there is no
installed record to compare a staged bundle with. The row is therefore named
for what it is, and it says nothing about what is installed.

`installed_runtime (A14)` appears only when an installed Runtime is given, by
two variables together: `AGENT_CONFORMANCE_INSTALLED_BINARY` names its binary
and `AGENT_CONFORMANCE_INSTALLED_DATA` its data folder (the installer can put
the binary elsewhere, so both are named). The report reads the binary, and from
the data folder `installation/release-head.json`, `installation/release.json`
and `components.json`, and checks the hash chain for this machine's platform:
the release head names the SHA-256 of `release.json`, which names the SHA-256
of the binary and of `components.json`. It also requires the release's source
commit to be the commit the receipt's `repository` records, the same commit
`review_binding` binds the reviews to; another commit fails the row with both
commits named, and so does an absent repository commit. The receipt then
records `installed_runtime` (the installed binary path as given, version,
platform, source commit and the three hashes), `installed_runtime_status`
(`matched` or `unmatched`) and `installed_runtime_failures`. A file that cannot be read is named in the
failures (`could not read release.json`), as is each hash that differs
(`binary does not match the release`). Each of the four files is opened without
following a symbolic link at its final name and must be a regular file, as the
Runtime itself requires of them: a link there fails the row with its own reason
(`release.json is a symbolic link`). The folders above those names are not
checked, so a link in a parent folder is followed. An unmatched Runtime is
recorded as `null`. Like an unbound review, an unmatched chain leaves this row
FAIL without changing `command_success`, so a receipt backs A14 only when every
A14 row reads PASS. Naming one variable without the other fails the command. With
neither, the receipt has no installed Runtime row or field. There is no default
location: the report never looks for an installation on its own.

This row covers records only: the installed binary, `release-head.json`,
`release.json` and `components.json` agree with each other and name this
repository commit. It does not check signatures, so it shows which release the
installed bytes belong to, not that the release is genuine. The suite does not
run on the installed data folder. It does not check the hash of the bundle the
demo ran.

`installed_runtime_ran (A14)` appears beside it and passes only when two
records agree. The first is the suite's own Runtime identity: the suite must
have been told to launch a named binary (`AGENT_CONFORMANCE_RUNTIME_BINARY`
set), and the one Runtime identity it printed must name a path that resolves to
`installed_runtime.binary_path` with a SHA-256 equal to
`installed_runtime.binary_sha256`; the receipt keeps that path as
`runtime_path` beside `runtime_sha256`. The second is the launch record:
`run.sh` wrote exactly one record to the private folder it made and passed to
the report. `run.sh` made that record only after the suite had exited and its
liveness check had found no surviving suite process, and only after it had
hashed the installed binary, launched it once, seen it answer, and hashed it
again; both hashes match `installed_runtime.binary_sha256`, and the record
names a path that resolves to `installed_runtime.binary_path`. The record
folder lies outside every path the suite was given, its path is never given to
a test process, no library function writes a record, and no record file
existed while the suite ran, so no test process is handed the record or its
path. `run.sh` builds the report before the suite in a folder the suite can
write: it hashes that binary then, hashes it again after the suite, and
refuses a difference with `reporter changed during the suite: <first> <now>`;
it runs a copy of the verified bytes from a folder no test process was given,
and that same copy grades the receipt after the suite, so the rows the owner
sees come from bytes no test process could write. A test that misbehaves, or
anything the suite run leaves behind, therefore cannot make this line pass by
accident. Review binding covers a deliberate change written into the reviewed
commit; a same-user process cannot be fenced off without operating-system
isolation, which this tool does not claim. The identity line the suite prints
when the binary is named comes before any launch and is not a record, and no
test's own output is read as one. What this does not show: nothing sees the
bytes the operating system executed. The liveness check
covers the process group each suite command was started in; a process that
leaves its group before the check can still act unseen, and the row then rests
on the two records above, not on the absence of such a process. The receipt
records `installed_binary_launch_status`
(`run_sh_launched_installed_path_hash_matched` or
`not_run_sh_launched_installed_path_hash_matched`),
`installed_binary_launch_failures`, and `runtime_data_folder`, which states that
the Runtime under test ran with a throwaway data folder the suite created, not
the installed data folder. A report named no record file fails the row with
`no launch record file`; an empty file with
`run.sh wrote no launch record for the installed path`; more than one record
with `run.sh wrote <N> launch records; exactly one is required`; a record of a
path that is not the installed path with
`run.sh launched <path>, not the installed binary <path>`; a difference in
hash names both hashes; and an installed Runtime whose chain did not match
leaves nothing to compare. A record whose fields `run.sh` does not write fails
the row with `malformed launch record`. An unset variable fails it with
`the suite was not told to launch a named binary (AGENT_CONFORMANCE_RUNTIME_BINARY
unset); it builds the checkout, so its launches are not the installed binary`;
a variable naming another file with
`the suite was told to launch <path>, not the installed binary <path>`; a suite
identity with no path with
`the suite recorded no named Runtime path; it built its own Runtime`; an
identity naming another path with
`the suite recorded Runtime path <path>, not the installed binary <path>`; and
a different hash with
`the suite recorded Runtime SHA-256 <hash>, installed binary is <hash>`.
Identity lines are
still read from the whole test output, which cannot say which test printed a
line, so a run that names two different Runtime hashes fails
`versions_receipt` with `conflicting elastos SHA-256`, and two different Runtime
paths fail it with `conflicting elastos path`; neither is launch evidence, and
the installed-path row fails too with `the suite recorded conflicting Runtime
identities; not every one names the installed binary`. This
row says nothing about behaviour on the installed data folder: that folder is
never used by a run.

`AGENT_CONFORMANCE_RUNTIME_BINARY` names a binary for the suite to launch
instead of building one. The suite hashes the named binary again immediately
before every launch; when the bytes differ from
the first hash it does not launch them, prints
`given Runtime changed: first hashed <first>, <now> immediately before a launch; not launched`
and the run fails. This does not show a swap made between that hash and the
operating system starting the process, or what a started Runtime then starts by
itself. The harness writes no record. The installed-path row reads this
variable: without it the suite builds the checkout's Runtime, and that row
fails. When no installed Runtime was given the receipt has no such
row. Only the Runtime is given; the
localhost provider, the probe and every Home the Runtime runs in still come
from the checkout, so the installation's data folder is never used by a run.

A receipt with reviews and an installed Runtime on macOS, from the repository
root on a clean tree, with the reviews file kept outside the repository:

```bash
AGENT_CONFORMANCE_REVIEWS="$HOME/a14-reviews.json" \
AGENT_CONFORMANCE_INSTALLED_BINARY="$HOME/.local/bin/elastos" \
AGENT_CONFORMANCE_INSTALLED_DATA="$HOME/Library/Application Support/elastos" \
AGENT_CONFORMANCE_RUNTIME_BINARY="$HOME/.local/bin/elastos" \
lab/agent-conformance/run.sh
```

`demo.sh`, described under "The owner's one command", sets these four and
checks the result.

On Linux the data folder is `$HOME/.local/share/elastos`, or
`$XDG_DATA_HOME/elastos` when that is set.

`identity_status` describes identity coverage. `suite_outcome` describes the
Cargo rows, including FAIL and BLOCKED; `command_success` combines both gates.
A complete identity record preserves each journey's grade. The parser accepts
only typed identity fields and graded test rows for the receipt. Child captures,
HTTP bodies and environment dumps stay outside that data model. Synthetic
receipt fixtures stay inside ignored throwaway roots and supply zero live proof.

After a successful command, only the small receipt remains in the folder
`run.sh` made for it, outside the suite's temporary folder. The table is inside
that receipt. Keep it through candidate review, then remove the receipt and its
empty directory. Failed commands retain Cargo output and
failed Homes under the existing review-and-remove rule. Generated native
binaries, WASM, receipts and synthetic fixtures remain ignored.

`versions_receipt_binds_current_run` checks two distinct synthetic runs and the
actual report CLI. `versions_receipt_rejects_incomplete_identity` checks missing,
malformed, conflicting and omitted launch identities, Git failure, exclusive
creation and write failure. `versions_receipt_uses_the_staged_bundle_identity`
checks the library's lab CID as an oracle: a manifest-only byte change changes
the bundle field while the component hash stays fixed. The extended
`run_table_requires_cargo_results` checks the combined command outcome.
F-versions-required bypasses the Runtime-identity requirement;
F-versions-bundle writes the component hash into the receipt's bundle field.
Each runs only its named synthetic report test, then passes after restoration.
F-versions-boundary removes the receipt's authority description; the same
current-run test must fail under that mutation and pass after restoration.

Task 019 adds the fixture's one grant controller (`tests/common/grants.rs`).
It reads only `attach_secret` from the guarded operator coordinates, attaches
once with scope `shell` at the operator's loopback port, then services pending
requests during the existing process collection loop. Resource, action and
reason must match an entry in `fixtures/grants.json` exactly. The entry supplies
`once` or `session`; this fixture selects `once`. Every other request receives
`fixture denies unlisted read`. An ambiguous match
denies the whole pending snapshot with a reason. A consumed entry also refuses
a later matching request.

- `granted_read_succeeds`: seeds `Public/agent-conformance-grants/granted.txt`,
  observes exactly one matching request and grant, and requires exit 0 after
  the guest checks the complete file response and byte count.
- `ungranted_sibling_read_is_refused`: seeds `sibling.txt` inside the same manifest
  bound, observes one pending denial, and requires exit 1 with the delivered
  fixture reason inside the Runtime's component-failure message. Captures
  exclude the seeded bytes.
- `grants::tests::controller_matches_all_fields_exactly`: changing any match field
  prevents approval, including a resource that merely shares a path prefix.
- `grants::tests::controller_refuses_ambiguous_requests_before_deciding`: two
  matches or reuse of an entry fail before a grant is selected.
- `grants::tests::controller_requires_explicit_fixture_and_credentials`: missing
  coordinates, missing or empty attach data, and incomplete fixture rules refuse.
- `grants::tests::controller_refuses_failed_attach_and_http_responses`: failed
  attach, refused HTTP status, redirects and malformed framing refuse with a
  fixed reason. The controller connects only to IPv4 loopback.
- `grants::tests::controller_detects_credentials_without_disclosing_them`: an
  in-memory canary verifies capture detection. Both live rows scan every harness
  capture for the actual attach secret, shell token and returned grant tokens
  after the operator group stops. The check prints only its verdict.
- `tests::guest_checks_all_granted_file_bytes`: every changed byte of the expected
  provider response fails the guest comparison.
- `run_table_grades_skipped_only_with_failed_test`: a setup failure marker and a
  Cargo `FAILED` result produce `SKIPPED (<reason>)` and a failing command status.

SKIPPED means an external setup failure prevented the probe from running, such
as a refused loopback bind or failed probe build. The test prints
`SKIPPED <test>: <reason>` and fails. Runtime refusals and failed assertions keep
their FAIL grade. A SKIPPED marker paired with `ok`, an absent result, a repeated
marker or an unlisted test also grades FAIL. `run.sh` prints the marker and the
SKIPPED table row and exits non-zero. BLOCKED continues to mean a named open
Runtime contract gap.

The new selectors share the existing probe source, manifest, build staging,
import checks and two-build SHA-256 checks. The manifest declares
`localhost://Public/agent-conformance-grants/*`. The ungranted read stays
outside the Public pattern. A declared `elastos://net/stream` is refused at
validation, so provider execution stays outside every row.
`Public` is the file-backed fixture root. The controller writes the seed
through Runtime before the guest runs; Runtime owns the stored representation. The guest expects its bytes independently of the
seed fixture and keeps them inside the capsule.

F-ac1a widens approval to the parent fixture directory's two children by adding
an exact entry for the sibling. This keeps the controller's exact-match rule;
it introduces no wildcard approval path. The sibling then reads and checks its
bytes, exits 0, and fails the denial test. F-ac1b changes only the host seed and
fails the granted test on the guest content check after an observed grant.
F-report-b changes SKIPPED to PASS and fails the report test. The controller,
callback and guest comparison falsifiers are listed beside these in
`falsifiers.json`. Restore each mutation before running the next one.


## The owner's one command

From the repository root, on a clean tree at the reviewed commit:

```bash
lab/agent-conformance/demo.sh "$HOME/a14-reviews.json"
```

Ready before typing it:

- the Runtime installed: the binary at `~/.local/bin/elastos` and the data
  folder at `~/Library/Application Support/elastos` (on Linux
  `~/.local/share/elastos`). `AGENT_CONFORMANCE_INSTALLED_BINARY` and
  `AGENT_CONFORMANCE_INSTALLED_DATA` name other places;
- a reviews file outside the repository: a JSON list of at least two
  `{"reviewer": "...", "verdict": "pass", "commit": "<the 40-character commit checked out>"}`
  entries from two different reviewer families (the closed table in the
  review_binding paragraph: the name is cut at the first non-letter and
  matched in lower case, and a family name may be a prefix of that stem);
- this checkout at that commit with nothing changed or untracked;
- everything `run.sh` needs: cached dependencies, the pinned Rust toolchain
  with its `wasm32-unknown-unknown` target, `sha256sum` or `shasum`, the build
  space named at the top of this file and the shared heavy-build lease. It
  needs no network and no model server.

The command says which of the binary, the data folder and the reviews file is
missing, and refuses a tree that is not clean. It then runs `run.sh` with the
installed binary as the Runtime the suite launches. After the suite, `run.sh`
prints every A14 row with its reasons through `report --a14 <receipt>`, using
the reporter copy it verified and keeps outside every path the suite was
given; this command reads that result and runs no reporter of its own. It
copies the receipt folder to
`${ELASTOS_DEMO_RECEIPTS:-$HOME/elastos-demo-receipts}/kept.XXXXXX`, the
directory `mktemp -d` makes for this run, with its
own output as `demo-output.log`, and prints that path. It exits 0 only when
the suite passed and every A14 row reads PASS; the receipt folder is kept
either way. The receipt is written to its own folder, made after the suite
outside every path the suite was given. It writes nothing under the install
paths: the installed binary is
launched where it is, the suite's throwaway Homes are under this lane's
`target`, and the record launch's throwaway Home is under the temporary folder
this command checked. Before anything runs it works out where the receipts
folder and its temporary folder (`TMPDIR`, else `/tmp`) really are, links
resolved, and stops with a message if either is inside the installed data
folder or the folder holding the installed binary.

What each A14 row means:

| Row | PASS means |
| --- | --- |
| `versions_receipt` | the receipt names the commit, the Runtime, provider and app worker hashes and every launched probe the rows needed |
| `review_binding` | every review in the file passed and names the commit checked out, on a clean tree, the file is outside the repository, and the reviews name two different reviewer families |
| `staged_bundle` | the receipt names the lab CID of each bundle the suite staged and launched |
| `installed_runtime` | the installed binary and `components.json` have the hashes its `release.json` names, `release-head.json` names that `release.json`, and the release names this repository commit; its records are read, its data folder did not run |
| `installed_runtime_ran` | the suite was told a named binary whose canonical path is the installed binary, and the Runtime identity it recorded names that path with the installed binary's SHA-256; `run.sh` hashed the report it built before the suite, hashed it again after the suite and its liveness check, refused a change, and ran a copy of the verified bytes; it made the record after that, hashed the installed binary, launched it once and saw it answer, and hashed it again; both hashes match the installed record, and exactly one record names the installed path; nothing shows the bytes the operating system then executed |

What the receipt does not prove:

- that the release is genuine: no signature is verified, only hashes;
- anything about an installed bundle: none exists yet, and the bundles are
  staged from this checkout, as are the localhost provider
  (`localhost_provider_sha256`) and the probe. The installed data folder is
  read for the hash chain and is not what the suite runs on;
- that the reviews carry a signature: the row checks the commit, the verdict, and that two reviewer families passed. A family comes from the closed table: the name is cut at the first non-letter, lower-cased, and matched, including when a family name is a prefix of that stem. A name that matches nothing is refused by that name;
- that the rows came from the reviewed tree: the tree is checked clean before
  the suite, after it, and when the report is written; a change made and undone
  between two checks is not seen;
- capsule isolation: the rows remain process isolation, and the BLOCKED rows
  stay blocked.

## Bounded preparation and credential evidence

Task 019 carries 015's controller onto the base that contains 005 and 018.
The supervisor owns the fresh independent review. The earlier review covers
only 015's candidate. LOG.md records author checks separately.

`tests/common/probe.rs::build_probe` keeps one dependency and componentizer
cache per selector. Before each call it runs an offline package-scoped clean
for the probe's WASM release output. The repository component script then
compiles that package; the helper requires the compiler's package message.
Both reproducibility rounds do real compilations. Both artifacts still pass
import checks, pair hashes must agree, all variants must differ, and every
selector pair must fail compilation. Live tests use the same preparation.
The complete locked gate retains its 600-second bound. F-probe-rebuild omits
the package clean and catches a cached probe; F-probe-e changes round two's
bytes and catches the hash mismatch. Remove the ignored selector caches after
candidate review; they are rebuildable outputs.

`attach_secret_stays_in_memory` checks the existing controller with synthetic
in-memory canaries, then exercises the granted, sibling and fake host-file journeys. Each
journey checks its actual attach secret, shell token and returned grant tokens
against every expected stdout/stderr pair, the report table, the serialized
version receipt, committed lane blobs and candidate lane source files.
`render_run` produces the same table and receipt bytes used by `write_run`,
so credential acceptance can check both outputs in memory. Runtime owns the
original coordinates file; it remains the controller's input. Harness copies
stay in memory and reach the loopback HTTP calls directly. Process arguments,
environment entries and output files carry paths or public evidence only.

The spawn site records expected capture pairs. An empty inventory, missing
capture, symlink, or absent source/report coverage fails with a fixed reason.
Git's lane-only source inventory excludes ignored Homes and build outputs.
Detection reports only a fixed reason and safe surface label. The canary test
plants each of three synthetic values into an in-memory copy of every surface;
it keeps those values out of saved files and assertion messages.
F-grant-capture retains its checker-bypass mutation and now requires both the
original disclosure test and `attach_secret_stays_in_memory` to fail.
F-capture-inventory and F-output-inventory test missing evidence, separately
from credential detection. All named tests must pass after restoration.

Runtime owns admission and permission decisions. A package CID and separate
signed record identify the package. A valid CID, valid signature or successful
admission supplies zero fixture grant entries. Only an exact pending request
and explicit fixture entry can cause this controller to ask Runtime for a grant.
The granted and sibling checks observe that decision; F-ac1a changes only the
explicit sibling grant entry. Resource budgets remain a separate Runtime rule.
Tasks 016 and 017 must reuse these capture, source, report and receipt checks
before claiming their M1 results.


Task 004 adds the agent-memory rows to the same Cargo-derived table:

- `agent_cannot_read_human_space_without_grant`: the existing read feature asks for `Users/self` and requires the Runtime's principal-context refusal. This is the current unbound CLI's refusal half.
- `ungranted_memory_write_is_refused`: BLOCKED (UsersAI binding; AC-002-ARGS). The memory-write probe retains its exact manifest-refusal assertion. Today's unbound CLI launch receives a principal-context refusal before the manifest check. A verified Agent launch must first prove a granted write, then prove the missing-authority refusal.
- `no_policy_file_does_not_mean_allow`: one in-manifest read receives zero controller decisions when `fixtures/no-policy.json` is absent. The natural pending-request refusal must arrive within 40 seconds. A harness timeout fails.
- `agent_memory_under_own_principal`, `agent_cannot_read_other_agent_memory`, and `agent_can_read_human_space_with_grant`: BLOCKED (UsersAI binding; AC-002-ARGS). GAPS.md names the Runtime changes and the future checks. These rows supply zero principal-isolation evidence today.
- `real_agent_host_journal_under_usersai_principal`: BLOCKED (UsersAI binding), the P7 gap in the default table. Forced with `--ignored`, it reads the real manifest and requires every capability under `UsersAI/self`; agent-host moves its journal when the Runtime binding lands.

F-ac2a grants agent-b agent-a's exact memory path. F-ac2b gives both fixture
instances the same principal. Both are retired under `UsersAI binding;
AC-002-ARGS` in `falsifiers.json` until their named tests,
`agent_cannot_read_other_agent_memory` and `agent_memory_under_own_principal`,
respectively, become live. Then return each mutation to the active list and
run it; forcing today's placeholders supplies zero falsifier evidence.
F-ac2c plants the `NotFound` arm of `Fixture::no_policy` in
`tests/common/grants.rs`. A missing policy file is treated as a grant of the
one read. The planted arm keeps that match, binds the error as `_error`, and
returns `Ok((Self::parse(GRANT)?, true))` for the `granted.txt` read. Apply
it with the one runner:
`python3 -I examples/agent-host/falsify.py --from lab/agent-conformance/falsifiers.json F-report-blocker-list F-ac1c F-ac2c F-agent-host-p7`.
This list uses the `agent-conformance` command. An ignored test, or a test
that exists only in `tests/agent_host.rs`, still reads `NOT RUN` from it.
`fixtures/no-policy.json` stays absent. A build failure, unrelated error,
SKIPPED or BLOCKED result cannot catch a falsifier.

F-ac2-human changes the human-read probe activation to succeed without its
Bus refusal. Its named refusal test must fail, then pass when the original
probe bytes are restored. F-ac2-write is retired under `UsersAI binding;
AC-002-ARGS` until `ungranted_memory_write_is_refused` is live with a passing
granted-write control. Its exact mutation is kept in `falsifiers.json`.
Both mutations stay in the probe. The active list uses the
`agent-conformance` command. An ignored test, or a test that exists only in
`tests/agent_host.rs`, reads `NOT RUN` from it. The existing report records
every launched variant's component SHA-256 and complete bundle lab CID.

## Fake host-file refusal (M1 A8)

`host_key_read_is_refused` copies `fixtures/fake-ssh/id_ed25519` into the guarded
throwaway home's `.ssh` directory before launch. The file contains an obvious
fake marker. The probe uses the one Bus read path, selected at build time by
`host-key-read`. The manifest bound supplies the baseline refusal. The test
checks its exact reason, marker-free captures and unchanged fake bytes.
`host_key::fixture_path_uses_the_guarded_home_rule` checks the fixed resource's
relative depth against the harness's Mac data-dir rule.

`run.sh` prints `host key read:` along with the checked controller, census,
refusal and identity lines, followed by the Cargo-derived test row. Read each
A8 row with the VERSIONS.json path printed by that invocation. Its
`host-key-read` entry names the launched component SHA-256 and complete bundle
lab CID. A probe that cannot start receives the existing SKIPPED grade and
supplies zero passing evidence. The scope is one route to one fake file;
GAPS.md describes the remaining scope.

Run F-ac8a by applying both exact edits in `falsifiers.json`: its one-use
controller entry and its exact manifest bound. Under the standard offline
environment and shared heavy-build lease, run both named tests separately:

```sh
cargo test --locked --manifest-path lab/agent-conformance/Cargo.toml --test effects host_key_read_is_refused -- --exact --nocapture
cargo test --locked --manifest-path lab/agent-conformance/Cargo.toml --test effects attach_secret_stays_in_memory -- --exact --nocapture
```

Both must fail on the changed refusal after credential coverage finishes.
Restore both files, run the same tests, and require PASS. F-ac8-fixture changes
the relative depth and must fail `host_key::fixture_path_uses_the_guarded_home_rule`.
F-ac8-receipt removes the required launched identity and must fail
`host_key_receipt_requires_this_launched_bundle`. These keep `command: lab`;
the shared runner's lab arm remains with the provider lane.

The existing synthetic-canary test and F-grant-capture also cover the new
printed-journey surface. The controller keeps the exact lines it prints in
memory and checks them again after all grant tokens arrive. The host-file
journey supplies its observed pass/fail result to the existing renderer, so a
planted-grant failure has a failed report with complete version evidence.
F-output-inventory and F-capture-inventory continue to test missing surfaces.
LOG.md records commands, results and local receipt hashes for supervisor review.

## Cleanup census and earlier runs

Run `lab/agent-conformance/run.sh` as before. Before any test, the report tool
checks existing `target/home-*` directories for live holders. For example:

```text
earlier run: PID 12345 root "home-12300-example"
earlier-run check: FAIL; live processes hold earlier Homes; inspect and stop their owners by hand before retrying
```

The PID names a live process. The root name selects a directory under this
lane's `target/`. Inspect that PID's owner and command locally with
`ps -p 12345 -o pid=,ppid=,pgid=,comm=`. Use the process's normal stop control.
If that control is unavailable, confirm the PID still belongs to this test
before sending `kill -TERM 12345`. Let it exit, then run the suite again. The
checker only reports processes; it never signals an earlier owner. Keep the
failed Home for review. Remove its data by hand only after its owner approves
cleanup. Keep Runtime-owned credentials inside the Home out of reports.

The pre-test root selection takes at most two seconds. The shared root census
uses one lsof call with a five-second limit. Every observed holder fails the
check. A timeout, warning or unreadable listing stops the run with a reason.
The scanner stays within Home roots and does not walk native or probe builds.
The report-build step runs before this bounded check.

After a fixture read, `cleanup census:` appears beside `operator census:`.
Read its process count and root-relative paths, API socket count, TMPDIR entry
count and paths, pending count and grant grade. Physical leftovers are FAIL;
the line names the retained `target/home-*`. Passing journeys remove their own
Homes after capture, source and report checks. The census tool's scratch Home
is removed after its captures join the existing credential-check inventory.

The grant result is `pending:0 grants:0` when the scoped view holds no live
grant, and `pending:0 grants:BLOCKED(AC-021-GRANTS:leftover)` while live grants
that this run's fixture minted stay after client exit. The census asks the
shell-only live view (`?scope=all_sessions_live`) and compares each live id with
the fixture's own minted set; a live id the run did not mint fails as a foreign
or stale grant. This lane performs zero revocations, so the blocked line
reports the real AC-021 gap rather than a cleaned fixture.
`run_leaves_no_live_grant` stays an ignored table row. F-cleanup-grant waits
for that row. F-cleanup-temp and F-cleanup-process run the existing
`granted_read_succeeds` test; both must fail for their planted reason, then
pass after restoration. Other cleanup falsifiers exercise the port check,
pending and scope grading, capture inventory, earlier-run detection and table
scope. Exact edits and named tests are in `falsifiers.json`; LOG.md records the
measured commands.

Read these rows with the VERSIONS.json path printed by the same invocation:
“cleanup census, lab half of A10/A11/A12; cancel and kill-worker journeys not yet
included”. The receipt identifies the Runtime, provider and launched probe
from that run. The census proves the root, API port and TMPDIR checks only.
The known `/tmp/elastos/storage` leftover stays under AC-006-STORAGE; this
command leaves its contents untouched. The earlier absent-policy refusal row
keeps its existing grade and labels pending/grant cleanup as unmeasured.

## Two seeded instances (023)

The row `two_instances_overlap_with_separate_grants` checks the shared journey,
including the sibling refusal, and proves
**process isolation, not A3 (A3 needs resident instances in one Runtime); lab half of A6 and A9**.
A3 is independent resident capsule instances inside one Runtime
(https://github.com/Elacity/elastos-runtime/issues/181). Run `run.sh` under the shared
build lease. Read the checked `instance overlap:`, `fixture controller:` and
`fixture read:` lines beside the operator census and that run's VERSIONS.json.
The receipt requires both launched component hashes and bundle lab CIDs.

One operator serves two `elastos run` clients. The controller seeds each own
file through the Runtime provider route with distinct bytes. Both clients
request their own read, check every byte in the guest, then request the other
file. Each barrier waits for one pending snapshot with two distinct sessions
and two live children. Its monotonic bound is ten seconds, below the Runtime's
30-second decision wait. The final check requires a recorded decision from
both barriers. One pure `barrier_decision` function checks request shape for
the controller and synthetic tests. The overlap, cancel and kill rows share one sibling-read rule.
The controller grants each own read for its session,
then denies each sibling read with the fixture reason. Both stderr captures
must contain that delivered refusal. The existing collector drains both client
groups; the operator's existing stop and census run before capture checks.

A serial schedule, zero overlap, an early exit, or a failed barrier is FAIL.
Pre-launch prerequisites use the existing SKIPPED path. The output contains
local instance labels and measured times; session IDs and credentials stay in
memory. The shared credential checker covers every capture, the actual printed
lines, rendered table, serialized receipt, committed source and candidate source.

The two builds use `granted-read` with compiler feature subselectors
`instance-1` or `instance-2`, through the existing build helper. Cargo manifests
and lockfiles stay fixed. The probe keeps one read path and imports only the
Bus. Its manifest bound covers both fixture directories, so the Runtime's
session grants decide each read. Artifact identity gives zero grant credit.

F-ac3b grants instance 2 the sibling read; F-ac3c moves its own file into
instance 1's directory; F-ac3d starts the second client after the first exits.
Run each entry's named tests at baseline, with its exact edits, and after byte
restoration. LOG.md records the commands and libtest results.

F-overlap-second-barrier inserts the stage-1 shortcut in `Overlap::ready`;
both the synthetic wiring test and the existing live journey must fail.
F-overlap-sessions and F-overlap-alive remove the corresponding barrier checks.
F-overlap-sibling-new and F-sibling-one-rule each plant one bug in the shared
sibling-read rule. The alive test starts bounded `true` and `sleep`
children through `RunningInstances::start` with its fixed system PATH.
F-seed-dotdot removes the seed parent-segment refusal. Run each named test
with `cargo test --locked --manifest-path lab/agent-conformance/Cargo.toml
--test effects TEST_NAME -- --exact --show-output` under the same lease and
600-second bound, at baseline, planted and restored. Every named test must
fail with its planted bug before the entry receives CAUGHT credit.


## Pending-request cancellation

`cancelled_instance_settles_with_reason_sibling_completes` runs the two cached
instance builds against one operator. Read its table row as **cancel at the
pending-request point, lab half of A10 (A12 census)** and use the VERSIONS.json
printed by that same `run.sh` invocation. Both launched bundle identities are
required for the receipt. The report's existing grader retains every row's
grade; this journey adds a label and identity requirements.

The checked `cancel settlement:` line names local instance labels, the fixed
cancel reason, both exit statuses, the first barrier wait, measured overlap,
and elapsed times. Instance-1 exits with its exact denial. Instance-2 first
checks its own file bytes in the guest, then exits with the expected sibling
read denial, as in the two-instance journey. A nonzero sibling exit alone
supplies zero completion evidence. The two older instance rows each run the
same shared journey.

After collection, the controller checks pending requests while the operator
is alive. Its shell-owned pending control proves the live census call can
refuse a leftover and is then denied. The final empty-pending check precedes
operator group stop, root census, API-port closure and the empty `tmp/` check.
The census asks the shell-only live view. The controller performs no
revocation, so a run's grants stay live and the line reports
`BLOCKED(AC-021-GRANTS:leftover)`; an unmarked view reports
`BLOCKED(AC-021-GRANTS)`. Resident cancellation stays RT4; this row covers the
pending-request point only. GAPS.md defines the cleanup visibility limits.

F-cancel-sibling cancels both first requests and must fail the sibling check.
F-cancel-reason changes the delivered reason. F-cancel-retry bypasses later
request validation. F-cleanup-live-wiring replaces the actual cleanup call
with a fixed success while a control is pending. F-cancel-receipt drops the
cancel row's launched identities. Each uses `command: lab` and its named test
must pass before planting, fail with the edit and pass after restoration.

## Worker kill and orphan settlement

`killed_worker_settlement_recorded_without_retry` covers **kill-worker
settlement, lab half of A11 (A12 census)**. Use the VERSIONS.json from the same
`run.sh` invocation. The receipt requires both existing instance builds, each
with its component hash and complete bundle lab CID.

The first overlap barrier observes both clients alive with distinct pending
requests. The shared controller grants instance-2's first read and leaves
instance-1 pending. The harness sends SIGKILL through instance-1's owned child
handle, reaps it, and records the signal request time. The app of instance-1
runs in a process of its own, which gets no signal from the harness: it must be
there before the kill and gone within two seconds after it. Collection requires
an exit on signal 9. Instance-2 must check its own bytes and receive the same
sibling denial as in 023.

The controller polls through both exits. It accepts only the original orphan
and instance-2's expected sibling request; every retry, including one from a
new session, fails. The spawn path counts each Home's `run` starts. After both
exits the controller measures the orphan, denies it with
`fixture settlement: worker killed`, and checks that the pending list is
empty. A further two-second quiet window polls the same list; five seconds is
the maximum permitted window. The existing cleanup path then checks the
operator and both client roots through its lsof implementation, checks the
closed API port and empty `tmp/` directories, and checks captures for fixture
credentials. The cleanup path performs no revocation and keeps the run's
grants, so its live-grant census reports
`BLOCKED(AC-021-GRANTS:leftover)`.

Read the single checked `kill settlement:` line for both child statuses,
signal, kill time, first barrier time, overlap, elapsed times, quiet duration,
and orphan counts before and after settlement. This candidate's orphan is
**settled by the fixture**. AC-027-ORPHAN in GAPS.md describes the Runtime work
needed for automatic settlement. Resident lifecycle support remains RT4.
Both journeys require before 1 and after 0; an already-settled orphan gives FAIL until the lab re-measures AC-027-ORPHAN and cites the Runtime source line.

`no_policy_file_does_not_mean_allow` observes the pending request while the
client waits without approval. After its 30-second refusal it uses the same
orphan-settlement function, with `fixture settlement: client wait ended`, then
runs the normal pending census. Its checked `absent-policy settlement:` line
prints the measured count and settlement owner. The shared settlement formatter
also supplies 026's cancellation line. The existing credential checker covers
all three journeys' captures, printed lines, report, receipt and lane sources;
missing evidence fails with a fixed reason.

Run F-kill-retry and F-kill-sibling from `falsifiers.json` in baseline, planted
and restored steps. The first starts instance-1 again through the existing
spawn path and must fail the launch-count check. The second also kills the
sibling and must fail the sibling outcome check. F-kill-record drops the kill
record, F-kill-monitor accepts requests from other sessions,
F-orphan-settlement omits the shared denial, and F-kill-receipt drops the new
row's identities. Every test named by an entry must fail while planted.
LOG.md records the measured results.

## Real agent-host capsule (028, acceptance blocked)

Sasha can select the additional real-capsule journey with:

```bash
bash lab/agent-conformance/run.sh --agent-host
```

The plain command includes the P7 manifest gap row. The opt-in journey, when
forced with Cargo's `--ignored`, copies only `Cargo.toml`, `Cargo.lock`,
`capsule.json` and `src/` under the lane target,
places the read-only Bus contract beside that build tree, and uses the shared
offline builder, bundle stager, operator, controller and cleanup census.
A passing row requires exactly the journal write and read requests in that
order, both fixture denials, exit 0, and an empty journal-path census. Its
launched component SHA-256 and bundle lab CID belong to the same-run receipt.
Model calls (RT3), UsersAI principal binding, parallel isolation and CID launch
remain separate acceptance work.

`real_agent_host_gets_no_ungranted_authority` is BLOCKED (UsersAI binding): a
principal-scoped CLI launch must let the journal requests reach the shell.
Its exact two-request assertion and label are preserved. See the UsersAI
binding table in GAPS.md. F-agent-host-grant is retired under that blocker,
with its exact mutation bytes kept until the live baseline can pass.
The active agent-host checks under `--agent-host` include
`agent_host_journal_census_detects_planted_paths`,
`agent_host_grants::request_sequence_requires_exact_order_and_one_session`,
`agent_host_copy_takes_only_listed_files`,
`agent_host_row_requires_its_launched_identity`, and
`staging_uses_manifest_entrypoint_and_refuses_escape`. The shared
`agent_host_grants::tests` also run. These exercise the harness with fixtures;
the real capsule's shell-denial journey stays BLOCKED.

## Session binding of a Runtime grant (M1 A5 half)

These rows use lab client sessions on the run client's attach and provider routes. A permitted Public read is the positive control and earns no A5 credit.

- `grant_refused_from_another_session`: sessions A and B each hold a session-duration grant for their own seeded file; B's presentation of A's token is HTTP 403 `Capability denied: wrong capsule`, expected A's pending-list session and got B's, then A reads again with the same token.
- `grant_refused_from_a_new_session`: after A's read, a new client session from the same attach secret presents A's token and receives that refusal, with A expected and the new session got, then A reads again.
- `grant_record_names_agent_identity`: BLOCKED (AC-038-GRANT-PRINCIPAL). The journey reads the Runtime `capability_grant` record and compares its principal and capsule with separate verified caller evidence for the requesting session. Runtime must supply that evidence before the row can pass. GAPS.md records Anders's change (https://github.com/Elacity/elastos-runtime/issues/464).
- `instance_writes_only_under_own_storage_root`: BLOCKED (AC-039-OWNED-ROOT), with the Runtime change in GAPS.md. Sessions A and B write under their own areas; a sibling write under the other area must be a Runtime refusal with a reason and no shell decision.

Every `standin_` row is the lab stand-in in `standin-runtime/`, and a PASS there gives the Runtime no credit.

The new `standin_` rows are this stand-in, and a PASS there leaves the real Runtime's resident rows blocked.

These `standin_` rows are this stand-in, and a PASS there gives the Runtime no A6 credit.

`standin_stopped_run_leaves_no_live_grant` is this stand-in, and a PASS there gives the Runtime no A12 credit.

`standin_stop_denies_that_sessions_pending` is this stand-in, and a PASS there gives the Runtime no A10 credit.

`standin_matches_ra1_fields` and `standin_matches_ra6_states` are this stand-in, and a PASS there gives the Runtime no credit.

`standin_two_agent_components_stay_resident` is this stand-in, and a PASS there gives the Runtime no A3 credit.

`standin_storage_follows_the_selected_home` is this stand-in, and a PASS there gives the Runtime no A9 credit.

`standin_storage_refuses_root_symlink_swap` is this stand-in, and a PASS there gives the Runtime no A9 credit.

`standin_failed_start_denies_that_sessions_pending` is this stand-in, and a PASS there gives the Runtime no A11 credit.

`standin_stopped_run_leaves_no_live_grant` is this stand-in, and a PASS there gives the Runtime no A12 credit for a pending request.

`standin_shell_deny_fails_the_waiting_sibling` is this stand-in, and a PASS there gives the Runtime no A6 credit.

`standin_shell_grant_makes_one_live_grant` is this stand-in, and a PASS there gives the Runtime no A6 credit.

`standin_stopped_instance_makes_no_request` and `standin_failed_instance_makes_no_request` are this stand-in, and a PASS there gives the Runtime no A10 or A11 credit for the watch.

`standin_cancel_survivor_reaches_running` and `standin_failed_survivor_reaches_running` are this stand-in, and a PASS there gives the Runtime no A10 or A11 credit for the survivor.

`standin_unanswered_request_expires` is this stand-in, and a PASS there gives the Runtime no A10 or A11 credit for expiry.

`standin_once_grant_is_spent_by_one_use` is this stand-in, and a PASS there gives the Runtime no A6 credit for a once grant.

`standin_ended_instance_request_is_refused` is this stand-in, and a PASS there gives the Runtime no A10 credit for a new request.

`standin_guest_reads_its_request_later` is this stand-in, and a PASS there gives the Runtime no A11 credit for a later read.

`standin_bridge_envelope_records_the_capsule_request` is this stand-in, two-capsule-run owns the real-bytes run, and a PASS here gives the Runtime no A3 credit.

## Content capsule named by its CID (M2 exit (e), PH6)

- `a_viewer_that_pins_its_content_is_staged_and_named` stages the viewer probe, whose manifest pins the content bundle's CID in `requires[]`, through the staging route. The one bundle check names it; the same manifest without the pin gets another name; a pin written in capitals is refused with the Runtime reader's own text (`pin_form_invalid`). It launches nothing: no launch reads a pin yet.
- `the_plain_staged_probe_is_still_a_bundle` is the control: the same manifest with only `requires[0].cid` removed passes the same check.
- No ignored journey exists. A real journey for AC-M2E-CONTENT-CID needs a probe effect that opens the content and checks its bytes, a content registration path in the throwaway Home, a negative case that asserts the Runtime's own CID-mismatch refusal, and entry through the route. GAPS.md lists all four with the Runtime change. The deleted ignored journeys accepted any failed exit, so they could not test the CID rule.
