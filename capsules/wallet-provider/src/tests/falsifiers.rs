use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The committed list records the three storage-root refusals, the two
/// profile mutations, the shared-contract mutations, the did-profile
/// shared-rule removal, the two network-allow check mutations, task 016's
/// five wallet allow-rule removals, task 020's allow-default check removal
/// and appended profile rule, task 021's canonical-token check removal
/// with the wallet rename, the did rename and the sibling-read allowance,
/// WP25, which resolves edit paths from the repository root again, task
/// 018's re-anchored WP07 on the one required list with WP26's missing
/// model profile skip, task 018's retirement of WP08 and WP10, whose
/// model-only branch is gone, task 027's WP27, which returns `Ok(false)`
/// from the sandbox gate's declared-OS branch, so a missing
/// `/usr/bin/sandbox-exec` on macOS skips and passes, and task 029's WP28,
/// which starts the provider directly when its profile file is missing, and
/// WP29, which drops the child's standard error from the one failure message,
/// and task 050's WP30, which returns `false` from the error arm of
/// `sandbox_available`, so a missing `/usr/bin/sandbox-exec` on macOS returns
/// and `sandbox_available_fails_for_macos_when_sandbox_exec_is_missing` fails,
/// and task 054's WP31, which restores the plain cut at every `;` and the
/// parenthesis count inside strings, WP32 to WP37, which disable escaping,
/// whitespace inside a string, whitespace collapse outside strings, a
/// comment's end at its newline, and the two parser refusals, and WP38, which
/// drops the newline that ends a comment and glues the tokens around it, and
/// WP39, which drops the split outside every form and glues a bare value onto
/// the next form, and WP40, which adds the separator space after an opening
/// parenthesis so a spaced allow form escapes both predicates, and task 053's
/// WP41, which starts the stderr drainer only after the wait, WP42, which makes
/// `unanswered` use a fixed `Operation not permitted` instead of the child's
/// standard error, and WP43, which returns the shared unanswered message from
/// the invalid-JSON branch, and task 055's WP44, which appends
/// `(allow file-read* (literal "/etc"))` to the did profile, WP45 to WP48,
/// which drop the removal check's `expect`, profile-path, `old` and `new`
/// conditions, and WP49 to WP53, which turn its unreadable-profile,
/// unparsable-profile, unreadable-list, not-JSON and missing-list refusals
/// into skips, and task 058's WP54, which drops the canonical-parameter
/// refusal in `start_with_profile`, so
/// `start_with_profile_refuses_a_canonical_parameter` fails, and WP55, which
/// checks the caller's whole name instead of the name before the first `=`, so
/// `start_with_profile_refuses_an_encoded_canonical_parameter` fails, and
/// task 059's WP56, which appends an unpinned `(allow process-exec)` after the
/// exec rule, so `unbound_copy_is_refused_under_profile` fails on its deadline
/// assertion, and task 060's WP57, which widens the parent read from `literal`
/// to `subpath`, so `planted_key_beneath_storage_parent_is_not_read` fails on
/// its refusal, and task 061's WP58, which drops the section check's own-id
/// rule, WP59, which drops its unregistered-id rule, WP60, which matches an id
/// as a substring instead of a whole token, WP61, which runs the section to the
/// end of the file instead of the next `## ` heading, WP62 and WP63, which
/// bypass the missing-heading and duplicate-heading refusals, WP64, which
/// skips an unreadable `CONFINEMENT.md` instead of refusing it, and task 062's
/// WP65, which appends a write grant on `STORAGE_PARENT`, so
/// `confined_outside_write_is_denied` fails on its fresh-base absence check,
/// and task 063's WP66, which restores the silent `filter_map` drop in the one
/// list reader instead of refusing an entry without a string id, so
/// `allow_rule_removal_check_rejects_bad_inputs` fails on its missing-id case,
/// and task 064's WP67, which drops the section check's character-before rule,
/// so `XDID1` names `DID1`, and WP68, which drops its character-after rule, so
/// `DID1a` names `DID1`; `falsifier_section_check_reports_missing_and_stale_ids`
/// fails on the matching case because the missing-id problem does not come,
/// and task 066's WP69, which disables the second-exec-allow refusal in
/// `check_profile_contract`, so
/// `file_profile_contract_rejects_a_second_exec_allow` fails because the
/// `/bin/sh` fixture passes, and WP70, which reads no `)` as a token boundary
/// in the exec predicate, so `process*)` escapes and the test fails on its
/// `(allow process*)` case, and task 067's WP71, which quotes every exec allow
/// after the first, so the fixture with `/bin/sh` before the shared rule quotes
/// the shared rule and the same test fails, WP72, which reads only the
/// operation names before the first filter, so the after-filter `process-exec`
/// form passes, WP73, which quotes only the first extra rule, so the
/// two-extra-rules fixture loses the second quote, WP74, which counts a token
/// inside a nested filter as an operation, so the passing
/// `(process-exec "/x")` fixture is refused, and WP75, which counts text
/// inside a string as an operation, so the passing `(allow "process-exec")`
/// fixture is refused, and task 067's second round's WP76, which drops the
/// escape flag in `profile_characters`, so the escaped-string fixture parses
/// differently and `file_profile_contract_rejects_a_second_exec_allow` and
/// `file_profile_contract_reads_strings_and_comments_as_sandbox_exec_does`
/// both fail, and WP77, which requires a space after `allow`, so the
/// flush-head form passes and
/// `file_profile_contract_rejects_a_second_exec_allow` fails, and task 068's
/// WP78, which renames the did operations table's cited test in
/// `capsules/did-provider/tests/confine.rs`, so
/// `every_operations_table_cites_existing_tests` fails because the cited
/// function is gone. WP79 and WP80 bypass the operations-table check's
/// unresolved-file and no-citation refusals, so
/// `operations_table_check_reports_each_missing_citation` fails. WP81 and WP82
/// bypass its absolute-path and resolved-path containment refusals, so
/// `operations_table_check_rejects_paths_outside_provider` fails. Task 069's
/// WP83 renames the wallet operations table's cited
/// `confined_outside_write_is_denied` test in `tests/confine.rs`, so
/// `every_operations_table_cites_existing_tests` fails because the cited
/// function is gone. Task 070's WP84 appends an allow rule to the did profile
/// that no declared right names, and WP85 appends the same rule to this
/// profile, so `every_did_and_wallet_allow_rule_traces_to_one_declared_right`
/// fails on each form. Task 073's WP86 renames the one platform-baseline key
/// the declared-rights check reads to the old startup-needs key, so
/// `every_did_and_wallet_allow_rule_traces_to_one_declared_right` and
/// `model_declared_rights_read_on_the_did_and_wallet_template` fail because the
/// did, wallet and model files no longer hold that key, and WP87 drops the
/// justification refusal, so `declared_rights_trace_refuses_each_bad_input`
/// fails on its missing-justification case. Task 072's WP88 appends a read and
/// write grant on `STORAGE_PARENT` to this profile, so
/// `account_operations_beneath_storage_parent_are_refused` fails because the
/// sibling `init` and the account call succeed. Task 074's WP89 drops the pin
/// table's two startup rows, so the swapped startup rules and the startup root
/// read moved under `storage` pass, WP90 drops the repeated-id refusal, WP91
/// the repeated-rule refusal and WP92 the duplicate-form refusal, so the
/// profile that holds `(allow sysctl-read)` twice reads "declared rule is not
/// an allow rule of its profile"; `declared_rights_trace_refuses_each_bad_input`
/// fails on each case. Task 075's WP93 drops the prefix refusal, so a
/// justification that names another provider passes, and WP94 drops the
/// empty-reason refusal, so a bare provider prefix passes;
/// `declared_rights_trace_refuses_each_bad_input` fails on the matching case.
/// Task 076's WP95 drops the role refusal, so a file without the lab role
/// passes, WP96 drops the provider refusal, so a file that names another
/// provider passes, and WP97 drops the platform-baseline status refusal, so a
/// baseline without its status sentence passes;
/// `declared_rights_trace_refuses_each_bad_input` fails on the matching case.
/// Task 077's WP98 replaces the missing rights-list refusal with an empty
/// list, WP99 replaces the missing platform-baseline refusal with an empty
/// map, and WP100 replaces the missing baseline rules-list refusal with an
/// empty list, so the check goes on and refuses later with other words, and
/// `declared_rights_trace_refuses_each_bad_input` fails on the matching case.
/// Task 078's WP101 replaces the missing-id refusal with an empty id, so the
/// platform-baseline entry case reads the unnamed-id refusal; WP102 replaces
/// the missing-rules-list refusal with an empty list, so the right without its
/// rules list reads "with no rules"; WP103 skips a rule that is not a string,
/// so the right with a non-string rule passes the check; and WP104 drops only
/// the pin table's `startup-sysctl` row, so the sysctl read claimed by `storage` passes the check.
/// `declared_rights_trace_refuses_each_bad_input` fails on each case. Task 089's
/// WP105 makes the lab generator `generate_profile` emit
/// `(allow file-read* (literal "/private/var/cc-confine-generated"))` after the
/// contract head, so
/// `generated_did_and_wallet_profiles_match_their_committed_oracles` fails
/// because neither declared-rights file names that rule. Task 090's WP106
/// makes the rights-list id refusal in `declared_entries` never fire, so case
/// (a) writes a profile for the unnamed right, and WP107 makes the
/// platform-baseline id refusal never fire, so case (b) writes one for the
/// unnamed baseline rule; `generator_refuses_an_unnamed_right_and_the_start_is_refused`
/// then panics at its refusal check in the did case, and the panic names
/// `did-provider` and the case. WP108 makes `write_generated_profile` create the
/// path before it calls `generate_profile`, so both cases fail the no-file
/// assertion in the did case. Task 091's WP109 makes `generate_profile` append
/// `(deny file-write* (literal "/private/var/cc-confine-generated"))` after the
/// declared rules; only the oracle comparison catches it, because the head
/// keeps its order, the contract checks read only allow forms, and the
/// comparison's sorted tail then differs, so
/// `generated_did_and_wallet_profiles_match_their_committed_oracles` fails on
/// its `differs from its committed oracle` panic. Task 093's WP110 names
/// `generate_profile` in wallet-provider's `src/main.rs`, and WP111 names it
/// in did-provider's, so `lab_generator_is_named_only_in_test_code` fails
/// because its walk reads the provider's non-test file and the refusal names
/// that path. Task 094's WP112 starts the binary bare in the stand-in's host
/// refusal, WP113 starts it bare after a failed `init`, and WP115 ignores the
/// writer's refusal and starts under the committed `confine.sb`, so
/// `standin_c0_journey_starts_confined_or_refuses_each_unconfinable_host` fails
/// on cases (a), (e) and (d); WP114 replaces the stand-in's generated-profile
/// start with a bare start, so the same test fails at its outside `init`.
/// Task 095's WP116 binds the stand-in's `STORAGE_ROOT`
/// to the base instead of the wallet directory, so
/// `standin_b3_journey_matches_the_oracle_from_declared_rights_to_the_suite`
/// fails at did's suite step, where the widened grant permits the sibling
/// write; and WP117 writes the generated
/// profile but starts under the committed `confine.sb`, so
/// `standin_start_runs_under_the_generated_profile_not_the_committed_file`
/// fails because the start is then Started. Task 097's WP118 removes the tool
/// check, so did's case (c2) is Started; WP119 removes the binary-file check,
/// so did's case (c3) panics in `resolved`; and WP120 returns `Ok(provider)`
/// for an `init` answer that is not `ok`, so did's case (f) is Started.
/// Task 098's WP121 removes the planted-key push, so
/// `standin_b3_journey_matches_the_oracle_from_declared_rights_to_the_suite`
/// fails naming the missing case; WP122 drops the refusal `code`, so
/// `suite_entry_keeps_the_refusal_code` fails; and WP123 records every bound
/// result as `Ok`, so `wallet_suite_entry_records_an_inner_refusal_as_refused`
/// fails. Task 096's WP124 makes the stand-in use wallet's root layout for did,
/// so `standin_b3_journey_matches_the_oracle_from_declared_rights_to_the_suite`
/// fails because the did start is refused at its first `init`. Task 099's
/// WP125 makes the absent-tool check never fire, so did's case (c) is answered
/// by the wrong-tool reason and lacks `is absent`; and WP126 drops the OS from
/// the wrong-tool reason, so did's case (c2) lacks `on macos`. Task 100's WP127
/// appends a write grant on `STORAGE_PARENT` to the stand-in's generated
/// profile for did after the writer, so
/// `standin_b3_journey_matches_the_oracle_from_declared_rights_to_the_suite`
/// fails at did's launched-profile check, where `check_declared_rights` refuses
/// the appended allow form because no declared right names it; the suite never
/// starts. Task 101's
/// WP128
/// returns `provider_dir(DID_PROVIDER).join("target/debug/did-provider")` from the one
/// build-output reader instead of the reported `executable`, so
/// `did_binary_is_the_executable_the_build_reports` fails on its fixture path
/// while `standin_launcher_finds_the_built_did_binary` alone still passes
/// because the guessed file exists after did's build; and WP129 returns
/// `wallet_dir(base)` for the unknown-name arm of `provider_storage_root`, so
/// `provider_storage_root_refuses_an_unknown_provider_name` fails because no
/// refusal comes. Task 103's WP130 disables the kind check in
/// `did_binary_executable`, so
/// `did_binary_is_the_executable_the_build_reports` fails because the non-bin
/// artifact's executable is read first. Task 104 folds the three stand-in
/// launcher tests into
/// `standin_c0_journey_starts_confined_or_refuses_each_unconfinable_host` and
/// re-anchors WP112 on the host refusal; WP131 starts the binary bare on a
/// simulated Linux host with a missing primitive, so the journey fails at did's
/// Landlock row, and WP132 returns one fixed reason that names no primitive, so
/// the journey fails on that row's words. Task 105 folds the two suite tests
/// into
/// `standin_b3_journey_matches_the_oracle_from_declared_rights_to_the_suite`,
/// which reads the file the stand-in launched; WP133 appends one allow form the
/// suite does not exercise to that file, so the journey fails at did's
/// launched-profile check, where `check_declared_rights` refuses the appended
/// allow form because no declared right names it; and WP134 removes
/// `(deny network*)` from it, so the journey fails at that check, where
/// `check_profile_contract` refuses the profile without its explicit network
/// denial. Task 108 adds WP138, which appends
/// `(deny file-write* (literal "/private/var/cc-confine-launched"))` to the file
/// the stand-in launches after the writer; only `compare_profile_to_its_oracle`
/// catches it, at did's launched-profile check, because the head keeps its
/// order, the contract checks read only allow forms and no suite case reads
/// that literal, so the journey fails at its launched profile and its oracle
/// disagree panic, which names the planted form. Task 116 adds WP139, which
/// reads `/etc/hosts`, outside every grant, in `status`'s ok arm and answers
/// `storage_error` when that read is denied, and WP140, which appends one byte
/// to `wallet-state.json` inside the granted root in the same arm while every
/// answer stays ok, so
/// `no_right_calls_answer_under_the_profile_and_leave_the_root_unchanged`
/// fails on its first answer and on its wallet directory comparison. Task 117
/// adds WP141, which removes the row-set rule's call so a table may omit a row
/// its dispatch answers, WP142, which makes the Right-vocabulary refusal always
/// return early, WP143, which does the same for the both-sides refusal, and
/// WP144, which does the same for the Linux-status refusal;
/// `operations_table_row_check_refuses_each_bad_table` fails on that rule's
/// cases. Task 119 adds WP145, which writes one file into the wallet directory
/// in the `Request::Shutdown` arm of `fn handle` before it answers
/// `Response::empty_ok()`, so the final wallet directory compare in
/// `no_right_calls_answer_under_the_profile_and_leave_the_root_unchanged`
/// fails because it finds a name the setup did not leave. Task 148 adds WP162 to
/// WP165, all CAUGHT on the Mac: the off-Linux journey label, the record
/// reader's length case and unknown-step case, and the launcher's list-provider
/// check. Its two Linux-only plants are named in `CONFINEMENT-LINUX.md` and are
/// not registered here, because a Linux-only test cannot produce a CAUGHT line
/// on the Mac. Task 149 adds WP178, CAUGHT on the Mac: the one file-to-list
/// helper ignoring its provider and reading wallet's declared-rights file, which
/// `seccomp_allow_list_names_the_provider_it_was_built_for` catches. Its two
/// Linux-only plants are the same two 148 registered for the wallet journey, on
/// the did caller, and are named in `CONFINEMENT-LINUX.md` too. Task 150 adds
/// WP179, which publishes the wallet directory's parent entry at the
/// `src/main.rs` call after `create_wallet_dir_durable` answers, and WP180,
/// which canonicalizes the wallet directory there so a symlinked parent passes
/// the inspection; both are CAUGHT on the Mac by the two storage-root tests
/// task 150 adds. Task 151 adds WP181, which makes the one field reader honour
/// no `serde` attribute, and WP182, which makes the Inputs compare tolerate a
/// cell that stops before a declared field; both are CAUGHT on the Mac by
/// `operations_table_row_check_refuses_each_bad_table`.
/// WP183 through WP197 exercise character and raw-identifier boundaries,
/// quoting, order, malformed cells, and source or arm refusals in that test.
/// WP198 removes the field-list reader's balance refusal, so a shift expression
/// hides the field after it and the same test fails on its shift case. Task 152
/// adds WP202, which grants the parent Landlock row a file read; WP203, which
/// drops the default-denial ABI check; WP204, which keeps only the read rights
/// in the handled mask; and WP210, which runs the final Landlock call before
/// `PR_SET_NO_NEW_PRIVS`. All four are CAUGHT on the Mac. Task 153 adds WP211,
/// which reads a Landlock launch step as an installed record; WP212, which
/// adds a loader rule without `READ_FILE`; and WP213, which labels the file
/// row as a Linux host off Linux. All three are CAUGHT on the Mac. Its two
/// Linux-only plants are named in `CONFINEMENT-LINUX.md` and are not registered
/// here. Task 155 adds WP214, which treats an empty arm and a field named
/// `none` as the same item, and WP215, which makes `inputs_match` ignore the
/// children of `params`. Both are CAUGHT on the Mac by
/// `operations_table_row_check_refuses_each_bad_table`. Task 159 adds WP216,
/// which makes the provider chooser ignore the provider name and answer
/// wallet's `STORAGE_ROOT` binding for both, so the did iteration fails on the
/// expected root; it is CAUGHT on the Mac by
/// `landlock_ruleset_follows_the_declared_rights`. Task 160 adds WP217, which
/// makes the file row's bound-executable probe read name wallet's binary for
/// both providers, so did's probe would read the wrong program; it is CAUGHT on
/// the Mac by `landlock_probe_paths_follow_the_bound_parameters`. Task 158 adds
/// WP221, which accepts any allow quote on a declared-right row, so the exec
/// form on the fixture `init` row passes; and WP222, which does not read a
/// `none:` row's allow quote, so the subpath form on that row passes. Both are
/// CAUGHT on the Mac by `operations_table_row_check_refuses_each_bad_table`.
/// Task 161 adds WP223, which adds `socket` to the `STORAGE_ROOT` row so an
/// allow-form row admits a network call; and WP224, which makes the socket sweep
/// judge accept a returned descriptor for one family. Both are CAUGHT on the Mac,
/// by `seccomp_program_denies_by_default_and_lists_no_undeclared_call` and
/// `socket_sweep_reports_every_family_and_type_refused`. Task 162 adds WP225,
/// which accepts a declared operation the provider does not answer, and WP226,
/// which reads a missing `operations` list as an empty list. Both are CAUGHT on
/// the Mac by `operations_table_row_check_refuses_each_bad_table`. Task 163 adds
/// WP227, which makes the `none:` row's Effect check return early so a row with
/// no right passes while naming `STORAGE_ROOT`; WP228, which treats every kind
/// as `Effectful` so the `Read` kind that claims the store write passes; and
/// WP229, which treats the contract's catch-all arm as `Read` so the
/// `Effectful` kind that claims only in-memory work passes. All three are
/// CAUGHT on the Mac by `operations_table_row_check_refuses_each_bad_table`.
/// Task 164 adds WP230, which makes the allow-table compare accept a listed
/// form the profile does not hold, so a paraphrased row passes; and WP231,
/// which makes an allow section with no span report no problem, so a document
/// that lists nothing passes. Both are CAUGHT on the Mac by
/// `profile_allow_table_check_refuses_each_bad_table`. Task 165 adds WP232,
/// which swaps the two storage derivations, so a drifted layout passes while
/// the bound one is refused; and WP233, which yields no parameter bullet, so a
/// section that names nothing passes. Both are CAUGHT on the Mac by
/// `every_confinement_document_states_its_bindings_from_the_one_derivation`.
/// Task 166 adds WP234, which makes the Linux table's form-to-row compare skip
/// a committed allow form that no row quotes, so a grant with no Linux row
/// passes; and WP235, which accepts any fourth-cell name, so a cell citing a
/// name that nothing holds passes. Both are CAUGHT on the Mac by
/// `linux_contract_table_covers_every_committed_allow_form`. Task 167 adds
/// WP236, which makes the sibling check accept any paragraph, so a did
/// paragraph naming a wallet test under "in the same file" passes; and WP237,
/// which makes the set compare accept two unequal lists, so a crate that
/// declares a second OS passes. Both are CAUGHT on the Mac by
/// `tests_sections_name_the_crate_that_holds_each_cited_test`. Task 168 adds
/// WP238, which makes the M1 summary's block compare accept an id no list
/// registers, so a summary citing a retired plant passes; and WP239, which
/// reads that id set from the whole part instead of its CAUGHT block, so the C0
/// part's `WP127` review line passes as B3 evidence. Both are CAUGHT on the Mac
/// by `every_m1_summary_names_its_journey_and_its_falsifiers`. Task 169 adds
/// WP240, which makes the inline-profile claims rule accept every token without
/// reading the bridge's production region, so a section claiming a
/// `(param ...)` token passes; and WP241, which makes the copies rule accept two
/// sections that differ, so a provider-specific sentence added to one copy
/// passes. Both are CAUGHT on the Mac by
/// `model_inline_profile_sections_match_the_bridge`. Task 170 adds WP242, which
/// makes the citation rule skip a declared test whose name no document holds,
/// so an uncited test passes; and WP243, which accepts a wallet test named only
/// in did's document, so the cross-crate read passes. Both are CAUGHT on the
/// Mac by `every_declared_test_is_cited_in_its_own_documents`.
/// WP244 keeps the directories a failed publish created, so a retry answers ok.
/// WP245 makes the provider chooser answer wallet's binary for did. WP246 and
/// WP247 skip the pinned-claim check in the seccomp and the Landlock builder.
/// WP248 adds `ptrace` to `MODEL_RUNTIME_ESSENTIALS`, so the model's final
/// program admits it and both the fixed forbidden-call check and the allowlist
/// equality fail. WP249 adds `pidfd_getfd` there, which only the allowlist
/// equality catches. WP250 puts a `JEQ 246` with an `ALLOW` behind it in the
/// model's thread rules, which both checks catch on the x86-64 program.
/// WP251 adds wallet to the x86-64 `libm` users, so the per-architecture set
/// check in `landlock_ruleset_names_each_measured_loader_entry` fails.
/// WP252 admits `fcntl` command 2, WP253 loosens the `futex` mask, WP254 makes
/// `clone3` return `SECCOMP_RET_LOG` and WP255 retargets the `clone` rule's
/// jump; `seccomp_model_program_equals_its_golden_copy` catches each. WP256
/// changes the shared `SeccompInstruction::jump` constructor, which the golden
/// reader does not use, so the same test catches it.
const EXPECTED_FALSIFIERS: usize = 238;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| dir.join("capsules/wallet-provider/src/main.rs").is_file())
        .map(Path::to_path_buf)
        .expect("wallet-provider must sit inside the repository that owns capsules/")
}

/// Resolve a test module path, such as `tests::storage_root`, to its source.
fn test_module_source(module: &str) -> Option<PathBuf> {
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tests");
    let mut segments = module.split("::");
    if segments.next() != Some("tests") {
        return None;
    }
    let mut source = tests_dir.join("mod.rs");
    let mut dir = tests_dir;
    for segment in segments {
        let identifier = !segment.is_empty()
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !identifier {
            return None;
        }
        let file = dir.join(format!("{segment}.rs"));
        let nested = dir.join(segment).join("mod.rs");
        source = if file.is_file() {
            file
        } else if nested.is_file() {
            nested
        } else {
            return None;
        };
        dir = dir.join(segment);
    }
    Some(source)
}

/// Whether `source` declares `name` under a `#[test]` attribute.
fn declares_test(source: &str, name: &str) -> bool {
    let declaration = format!("fn {name}(");
    let mut is_test = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed == "#[test]" {
            is_test = true;
        } else if trimmed.is_empty() || trimmed.starts_with("#[") || trimmed.starts_with("//") {
            // Attributes and comments can sit between `#[test]` and the item.
        } else if is_test && trimmed.starts_with(&declaration) {
            return true;
        } else {
            is_test = false;
        }
    }
    false
}

/// The integration test source that bare test names resolve against.
fn integration_test_source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/confine.rs")
}

fn harness_tests() -> HashSet<String> {
    let executable = std::env::current_exe().expect("the test executable path must be available");
    let output = Command::new(executable)
        .args(["--list", "--format", "terse"])
        .output()
        .expect("the test executable must list its registered tests");
    assert!(
        output.status.success(),
        "the test executable --list must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("the test executable --list output must be UTF-8")
        .lines()
        .filter_map(|line| line.strip_suffix(": test").map(str::to_owned))
        .collect()
}

fn read_falsifiers_list() -> Value {
    let path = repo_root().join("capsules/wallet-provider/falsifiers.json");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("falsifier list {} must be readable: {err}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("falsifier list {} must be JSON: {err}", path.display()))
}

fn assert_falsifiers_list_is_honest(doc: &Value) {
    assert!(
        doc["about"]
            .as_str()
            .is_some_and(|about| !about.trim().is_empty()),
        "the falsifier list must carry a nonempty about string"
    );
    let entries = doc["falsifiers"]
        .as_array()
        .unwrap_or_else(|| panic!("the falsifier list must carry a falsifiers array"));
    assert_eq!(
        entries.len(),
        EXPECTED_FALSIFIERS,
        "the list must record exactly {EXPECTED_FALSIFIERS} falsifiers"
    );

    let root = repo_root();
    // The one runner applies every edit relative to examples/agent-host, so
    // the list names files by that rule and this test resolves them by the
    // same rule (P10).
    let edit_base = root.join("examples/agent-host");
    let registered_tests = harness_tests();
    let mut ids: Vec<&str> = Vec::new();
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .unwrap_or_else(|| panic!("every falsifier needs an id"));
        assert!(!id.trim().is_empty(), "every falsifier needs an id");
        assert!(!ids.contains(&id), "falsifier id {id} is used twice");
        ids.push(id);
        for field in ["title", "command"] {
            let value = entry[field]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: {field} must be a string"));
            assert!(!value.trim().is_empty(), "{id}: {field} must not be empty");
        }
        assert_eq!(
            entry["expect"].as_str(),
            Some("caught"),
            "{id}: expect must be caught"
        );

        let edits = entry["edits"]
            .as_array()
            .unwrap_or_else(|| panic!("{id}: edits must be a list"));
        assert!(!edits.is_empty(), "{id}: edits must not be empty");
        for edit in edits {
            let file = edit["file"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: every edit needs a file"));
            let old = edit["old"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: every edit needs an old snippet"));
            let new = edit["new"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: every edit needs a new snippet"));
            assert!(!old.is_empty(), "{id}: old must not be empty");
            assert!(!new.is_empty(), "{id}: new must not be empty");
            assert_ne!(old, new, "{id}: new must differ from old");
            assert!(
                !Path::new(file).is_absolute(),
                "{id}: {file} must not be absolute; \
                 edit paths are relative to examples/agent-host"
            );
            let source_path = edit_base.join(file);
            let source = fs::read_to_string(&source_path).unwrap_or_else(|err| {
                panic!(
                    "{id}: {file}: edit paths are relative to examples/agent-host; \
                     the edit file must exist and be readable: {err}"
                )
            });
            let occurrences = source.matches(old).count();
            assert_eq!(
                occurrences, 1,
                "{id}: old snippet must occur verbatim exactly once in {file}, found {occurrences}"
            );
        }

        let tests = entry["tests"]
            .as_array()
            .unwrap_or_else(|| panic!("{id}: tests must be a list"));
        assert!(!tests.is_empty(), "{id}: tests must not be empty");
        for test in tests {
            let name = test
                .as_str()
                .unwrap_or_else(|| panic!("{id}: every test name must be a string"));
            assert!(!name.is_empty(), "{id}: test names must not be empty");
            // A unit test lives under `src/tests/` and must be registered in
            // this binary. An integration test lives in `tests/confine.rs`,
            // a separate binary that cannot appear in this one's `--list`.
            let (source_path, function, unit_test) = if name.starts_with("tests::") {
                let (module, function) = name.rsplit_once("::").unwrap_or_else(|| {
                    panic!("{id}: {name} must name a function, such as tests::<module>::<fn>")
                });
                let source_path = test_module_source(module).unwrap_or_else(|| {
                    panic!("{id}: {name} must name a module of this crate, such as tests::<module>")
                });
                (source_path, function, true)
            } else if name.contains("::") {
                panic!(
                    "{id}: {name} must be a unit test under tests:: or a bare integration test name"
                );
            } else {
                (integration_test_source(), name, false)
            };
            let source = fs::read_to_string(&source_path).unwrap_or_else(|err| {
                panic!(
                    "{id}: test source {} must be readable: {err}",
                    source_path.display()
                )
            });
            assert!(
                declares_test(&source, function),
                "{id}: {name} must be a #[test] function in {}",
                source_path.display()
            );
            if unit_test {
                assert!(
                    registered_tests.contains(name),
                    "{id}: {name} must be registered in the test executable"
                );
            }
        }
    }
}

/// The committed falsifier list describes the current source and test harness.
///
/// Unit-test names must be registered in this binary; bare integration-test
/// names must be `#[test]` functions in `tests/confine.rs`, a separate binary.
///
/// Falsifier: replace one `old` snippet with text that is not in the source,
/// delete an entry, empty an `edits`/`tests` array, drop a test name's module
/// prefix, remove its module declaration, disable it with `#[cfg(any())]`, or
/// name a bare function that `tests/confine.rs` does not declare as a test;
/// this test fails on each.
#[test]
fn falsifiers_list_is_honest() {
    assert_falsifiers_list_is_honest(&read_falsifiers_list());
}

// Keep the test declaration in source while removing it from the harness.
#[cfg(any())]
#[test]
fn excluded_from_harness() {
    panic!("this fixture must remain excluded from the test harness");
}

#[test]
#[should_panic(
    expected = "WP01: tests::falsifiers::excluded_from_harness must be registered in the test executable"
)]
fn falsifiers_list_rejects_a_test_removed_from_harness() {
    let mut doc = read_falsifiers_list();
    doc["falsifiers"][0]["tests"][0] =
        Value::String("tests::falsifiers::excluded_from_harness".into());
    assert_falsifiers_list_is_honest(&doc);
}

/// A bare integration name must be a `#[test]` function in `tests/confine.rs`.
///
/// Regression: an unknown bare name, and `profile_forms`, which is a helper
/// there but not a test, must both be refused. Bypassing the integration
/// `declares_test` check makes this test fail because nothing panics.
#[test]
fn falsifiers_list_rejects_invalid_integration_test() {
    let manifest = integration_test_source();
    for selector in ["not_a_confine_test", "profile_forms"] {
        let mut doc = read_falsifiers_list();
        assert_eq!(doc["falsifiers"][3]["id"], "WP04");
        doc["falsifiers"][3]["tests"][0] = Value::String(selector.into());
        let refusal = std::panic::catch_unwind(|| assert_falsifiers_list_is_honest(&doc))
            .expect_err("the list must refuse a bare name that is not a confine #[test]");
        let expected = format!(
            "WP04: {selector} must be a #[test] function in {}",
            manifest.display()
        );
        assert_eq!(refusal.downcast_ref::<String>(), Some(&expected));
    }
}

/// The list names edit files by the runner's rule, not the repository root.
///
/// Regression: writing every edit path from the repository root must be
/// refused for WP01, the first entry, in the runner's own words.
///
/// Falsifier: resolve edits from `repo_root()` again (WP25); this test fails
/// because the WP01 refusal does not come.
#[test]
fn falsifiers_list_rejects_a_repository_relative_path() {
    let mut doc = read_falsifiers_list();
    let entries = doc["falsifiers"]
        .as_array_mut()
        .unwrap_or_else(|| panic!("the falsifier list must carry a falsifiers array"));
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .unwrap_or_else(|| panic!("every falsifier needs an id"))
            .to_owned();
        let edits = entry["edits"]
            .as_array_mut()
            .unwrap_or_else(|| panic!("{id}: edits must be a list"));
        for edit in edits {
            let file = edit["file"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: every edit needs a file"));
            let repository_relative = file.strip_prefix("../../").unwrap_or_else(|| {
                panic!("{id}: {file} must start with ../../ (relative to examples/agent-host)")
            });
            edit["file"] = Value::String(repository_relative.to_owned());
        }
    }
    let refusal = std::panic::catch_unwind(|| assert_falsifiers_list_is_honest(&doc))
        .expect_err("the list must refuse paths written from the repository root");
    let message = refusal
        .downcast_ref::<String>()
        .unwrap_or_else(|| panic!("the refusal must be a formatted reason"));
    let expected = "WP01: capsules/wallet-provider/src/main.rs: \
                    edit paths are relative to examples/agent-host";
    assert!(
        message.contains(expected),
        "the refusal must name WP01, its file and the runner's path rule; got: {message}"
    );
}
