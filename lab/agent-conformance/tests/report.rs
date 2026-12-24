use agent_conformance::report::table;

#[test]
fn memory_write_ignore_matches_real_gap_row() {
    let source = include_str!("effects.rs");
    let before_test = source
        .split_once("fn ungranted_memory_write_is_refused()")
        .expect("memory-write test exists")
        .0;
    let reason = before_test
        .rsplit_once("#[ignore = \"")
        .expect("memory-write test has an ignore reason")
        .1
        .split_once("\"]")
        .expect("ignore reason closes")
        .0;
    let output = format!("test ungranted_memory_write_is_refused ... ignored, {reason}\n");
    let (graded, passed) = table(
        "ungranted_memory_write_is_refused: test\n",
        &output,
        true,
        Some(include_str!("../GAPS.md")),
    );
    assert!(passed, "{graded}");
    assert!(graded
        .contains("ungranted_memory_write_is_refused | BLOCKED (UsersAI binding; AC-002-ARGS)\n"));
}

#[test]
fn run_table_requires_cargo_results() {
    let listed = "works: test\nblocked: test\n";
    let output = "test works ... ok\ntest blocked ... ignored, blocked: RT3 model grant\n";
    assert_eq!(
        table(listed, output, true, Some("| `blocked` | RT3 model grant | Fixture change. |")),
        (
            "test | PASS/FAIL/BLOCKED (id)/SKIPPED (reason)/NOT_APPLICABLE (reason)\nblocked | BLOCKED (RT3 model grant)\nworks | PASS\n".into(),
            true
        )
    );
    for result in ["FAILED", "ignored", "ignored, blocked: ", "", "unknown"] {
        let (text, passed) = table(
            "case: test\n",
            &format!("test case ... {result}\n"),
            true,
            Some(""),
        );
        assert!(!passed, "result must fail: {result}");
        assert!(text.contains("case | FAIL\n"));
    }
    for output in ["", "test case ... ok\ntest case ... ok\n"] {
        assert_eq!(
            table("case: test\n", output, true, Some("")),
            (
                "test | PASS/FAIL/BLOCKED (id)/SKIPPED (reason)/NOT_APPLICABLE (reason)\ncase | FAIL\n".into(),
                false
            )
        );
    }
    assert!(!table(listed, output, false, Some("")).1);
    assert!(!table("", "test unlisted ... ok\n", true, Some("")).1);
    assert!(!table("", "", true, Some("")).1);
    assert!(
        !table(
            "case: test\ncase: test\n",
            "test case ... ok\n",
            true,
            Some("")
        )
        .1
    );
    let (blocked, passed) = table(
        "memory: test\n",
        "test memory ... ignored, blocked: UsersAI binding; AC-002-ARGS\n",
        true,
        Some("| `memory` | UsersAI binding; AC-002-ARGS | Fixture change. |"),
    );
    assert!(passed);
    assert!(blocked.contains("memory | BLOCKED (UsersAI binding; AC-002-ARGS)\n"));
    let name = "process_isolation::parallel_instances_complete_independently";
    assert_eq!(
        table(
            &format!("{name}: test\n"),
            &format!("test {name} ... ok\n"),
            true,
            Some("")
        )
        .0,
        format!("test | PASS/FAIL/BLOCKED (id)/SKIPPED (reason)/NOT_APPLICABLE (reason)\n{name} | PASS\n")
    );
    let home = ThrowawayHome::new().unwrap();
    let (observations, git) = synthetic(1, true);
    for (index, (result, cargo_ok, expected, outcome)) in [
        ("ok", true, true, "PASS"),
        ("FAILED", true, false, "FAIL"),
        ("ok", false, false, "FAIL"),
        ("ignored, blocked: RT3 model grant", true, true, "BLOCKED"),
        ("ignored", true, false, "FAIL"),
    ]
    .into_iter()
    .enumerate()
    {
        let path = home.root().join(format!("combined-{index}.json"));
        let evidence = self::output(&observations).replace(
            &format!("test {LIVE} ... ok"),
            &format!("test {LIVE} ... {result}"),
        );
        let combined = write_run(
            &format!("{LIVE}: test\n"),
            &evidence,
            cargo_ok,
            Ok(git.clone()),
            &path,
            Some(&if result.starts_with("ignored, blocked: ") {
                format!("| `{LIVE}` | RT3 model grant | Fixture change. |")
            } else {
                String::new()
            }),
        );
        assert_eq!(combined.passed, expected);
        assert_eq!(read_receipt(&path)["suite_outcome"], outcome);
        assert!(combined.table.contains("versions_receipt (A14) | PASS\n"));
        assert_eq!(read_receipt(&path)["report"]["table"], combined.table);
    }
    let no_identity = write_run(
        "case: test\n",
        "test case ... ok\n",
        true,
        Ok(git),
        &home.root().join("incomplete.json"),
        Some(""),
    );
    assert!(!no_identity.passed);
    assert!(no_identity.table.contains("case | PASS\n"));
    assert!(no_identity
        .table
        .contains("versions_receipt (A14) | FAIL\n"));
    home.finish().unwrap();
}

#[test]
fn run_table_grades_blocker_lists_by_one_rule() {
    for (reason, expected) in [
        ("RT4", "BLOCKED (RT4)"),
        ("UsersAI binding", "BLOCKED (UsersAI binding)"),
        (
            "UsersAI binding; AC-002-ARGS",
            "BLOCKED (UsersAI binding; AC-002-ARGS)",
        ),
        (
            "\t RT4 ; UsersAI binding; AC-002-ARGS \t",
            "BLOCKED (RT4; UsersAI binding; AC-002-ARGS)",
        ),
        ("", "FAIL"),
        (" \t", "FAIL"),
        ("RT4;", "FAIL"),
        (";RT4", "FAIL"),
        ("RT4; \t; AC-002-ARGS", "FAIL"),
    ] {
        assert_eq!(
            table(
                "case: test\n",
                &format!("test case ... ignored, blocked: {reason}\n"),
                true,
                Some(&format!("| `case` | {reason} | Fixture change. |"))
            ),
            (
                format!("test | PASS/FAIL/BLOCKED (id)/SKIPPED (reason)/NOT_APPLICABLE (reason)\ncase | {expected}\n"),
                expected != "FAIL",
            ),
            "blocker reason: {reason:?}",
        );
    }
}

use agent_conformance::harness::ThrowawayHome;
use agent_conformance::identity::{
    sha256, stage_probe, Observation, ProbeIdentity, MANIFEST, PREFIX,
};
use agent_conformance::report::{write_run, GitIdentity};
use serde_json::Value;
use std::{fs, path::Path};

const LIVE: &str = "default_activation_refuses_without_selector";

fn gaps_report(result: &str, gaps: Option<&str>) -> agent_conformance::report::RunReport {
    let (observations, git) = synthetic(1, true);
    agent_conformance::report::render_run(
        "case: test\n",
        &output(&observations)
            .replace(LIVE, "case")
            .replace(" ... ok", &format!(" ... {result}")),
        true,
        Ok(git),
        gaps,
    )
}

fn assert_gap_failure(report: agent_conformance::report::RunReport, reason: &str) {
    assert!(!report.passed, "GAPS mismatch must fail the run");
    assert!(report.table.contains(&format!("case | FAIL | {reason}\n")));
    assert_eq!(report.failures, [reason]);
    let receipt: Value = serde_json::from_slice(&report.receipt_bytes).unwrap();
    assert_eq!(receipt["suite_outcome"], "FAIL");
    assert_eq!(receipt["command_success"], false);
    assert_eq!(receipt["missing_or_invalid"], serde_json::json!([reason]));
}

#[test]
fn blocked_row_needs_gaps_row() {
    for gaps in [
        "",
        "| `source.rs` | RT3 | File description. |",
        "| `unlisted_test` | RT3 | Change. |",
    ] {
        assert_gap_failure(
            gaps_report("ignored, blocked: RT3", Some(gaps)),
            "GAPS.md: case: missing row for blocker IDs: RT3",
        );
    }
    assert_gap_failure(
        gaps_report(
            "ignored, blocked: RT3",
            Some("| `case` | RT3 | Change. |\n| `case` | RT3 | Change. |"),
        ),
        "GAPS.md: case: expected exactly one row for blocker IDs: RT3; found 2",
    );
}

#[test]
fn blocked_row_ids_must_match_gaps() {
    for (ids, missing, extra) in [
        ("RT4", "RT3", "RT4"),
        ("RT3; RT4", "", "RT4"),
        ("", "RT3", "<empty>"),
        ("RT3; ", "", "<empty>"),
    ] {
        assert_gap_failure(
            gaps_report(
                "ignored, blocked: RT3",
                Some(&format!("| `case` | {ids} | Change. |")),
            ),
            &format!(
                "GAPS.md: case: missing blocker IDs: [{missing}]; extra blocker IDs: [{extra}]"
            ),
        );
    }
    assert_gap_failure(
        gaps_report(
            "ignored, blocked: RT3; RT4",
            Some("| `case` | RT3 | Change. |"),
        ),
        "GAPS.md: case: missing blocker IDs: [RT4]; extra blocker IDs: []",
    );
}

#[test]
fn blocked_row_needs_runtime_change() {
    for gaps in ["| `case` | RT3 | \t |", "| `case` | RT3 |"] {
        assert_gap_failure(
            gaps_report("ignored, blocked: RT3", Some(gaps)),
            "GAPS.md: case: missing Runtime change for blocker IDs: RT3",
        );
    }
}

#[test]
fn gaps_listed_test_that_passes_fails() {
    assert_gap_failure(
        gaps_report("ok", Some("| `case` | RT3 | Change. |")),
        "GAPS.md: case: still lists it as blocked",
    );
}

#[test]
fn blocked_row_accepts_reordered_ids_and_ignores_other_rows() {
    let report = gaps_report(
        "ignored, blocked: UsersAI binding; RT3",
        Some("| `source.rs` | RT4 | File. |\n| `unlisted_test` | RT4 | Change. |\n| `case` | RT3; UsersAI binding; RT3 | Change. |"),
    );
    assert!(report.passed, "{:?}", report.failures);
    assert!(report
        .table
        .contains("case | BLOCKED (UsersAI binding; RT3)\n"));
    assert!(report.failures.is_empty());
    assert!(!report.table.contains("unlisted_test"));
    assert!(
        gaps_report(
            "ok",
            Some("| `source.rs` | RT4 | File. |\n| `unlisted_test` | RT4 | Change. |")
        )
        .passed
    );
}

#[test]
fn unreadable_gaps_fails_the_run() {
    let report = gaps_report("ok", None);
    assert!(!report.passed);
    assert_eq!(report.failures, ["could not read GAPS.md"]);
    assert!(report.table.contains("cargo | FAIL\n"));
}

#[test]
fn p7_gap_row_is_blocked_with_label() {
    assert_eq!(
        table(
            "real_agent_host_journal_under_usersai_principal: test\n",
            "test real_agent_host_journal_under_usersai_principal ... ignored, blocked: UsersAI binding\n",
            true,
            Some(include_str!("../GAPS.md")),
        ),
        (
            "test | PASS/FAIL/BLOCKED (id)/SKIPPED (reason)/NOT_APPLICABLE (reason)\nreal_agent_host_journal_under_usersai_principal | BLOCKED (UsersAI binding) | P7 gap: real agent-host journal under Users/self, not UsersAI/self; moves when the UsersAI binding lands\n".into(),
            true,
        )
    );
}

#[test]
fn agent_host_row_requires_its_launched_identity() {
    use agent_conformance::report::render_run;
    let name = "real_agent_host_gets_no_ungranted_authority";
    let (mut observations, git) = synthetic(1, true);
    let listed = format!("{name}: test\n");
    let evidence = |observations: &[Observation], result: &str| {
        let lines = observations
            .iter()
            .map(Observation::line)
            .collect::<Vec<_>>()
            .join("\n");
        format!("{lines}\ntest {name} ... {result}\n")
    };
    let missing = render_run(
        &listed,
        &evidence(&observations, "ok"),
        true,
        Ok(git.clone()),
        Some(""),
    );
    assert!(!missing.passed);
    assert!(missing
        .failures
        .contains(&"missing launched probe identity: agent-host".into()));
    let mut identity = match &observations[2] {
        Observation::Launched { probe } => probe.clone(),
        _ => unreachable!(),
    };
    identity.effect = "agent-host".into();
    observations.push(Observation::BuildOnly {
        probe: identity.clone(),
    });
    assert!(
        !render_run(
            &listed,
            &evidence(&observations, "ok"),
            true,
            Ok(git.clone()),
            Some("")
        )
        .passed
    );
    observations.push(Observation::Launched { probe: identity });
    let passed = render_run(
        &listed,
        &evidence(&observations, "ok"),
        true,
        Ok(git.clone()),
        Some(""),
    );
    assert!(passed.passed);
    assert!(passed.table.contains(&format!(
        "{name} | PASS | real agent-host capsule, deny half; no model call (RT3)"
    )));
    assert!(
        !table("other: test\n", "test other ... ok\n", true, Some(""))
            .0
            .contains(name)
    );
    let failed = render_run(
        &listed,
        &format!(
            "{}FAILURE {name}: expected exit 0, got 1; fixture reason\n",
            evidence(&observations, "FAILED")
        ),
        false,
        Ok(git),
        Some(""),
    );
    assert!(!failed.passed);
    assert!(failed.table.contains(&format!(
        "{name} | FAIL | expected exit 0, got 1; fixture reason"
    )));
}

#[test]
fn staging_uses_manifest_entrypoint_and_refuses_escape() {
    for entrypoint in ["agent-host.component.wasm", "nested/agent.component.wasm"] {
        let home = ThrowawayHome::new().unwrap();
        let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
        manifest["entrypoint"] = entrypoint.into();
        let staged = stage_probe(
            &home,
            b"synthetic component",
            &serde_json::to_vec(&manifest).unwrap(),
            "agent-host",
        )
        .unwrap();
        assert_eq!(
            fs::read(staged.path.join(entrypoint)).unwrap(),
            b"synthetic component"
        );
        assert_eq!(
            staged.identity.bundle_lab_cid,
            capsule_identity::checked_bundle(&staged.path)
                .unwrap()
                .cid()
                .to_string()
        );
        home.finish().unwrap();
    }
    for selected in ["../escape.wasm", "absolute", "", "./escape.wasm"] {
        let home = ThrowawayHome::new().unwrap();
        let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
        let absolute = home.root().join("escape.wasm");
        let entrypoint = if selected == "absolute" {
            absolute.to_str().unwrap()
        } else {
            selected
        };
        manifest["entrypoint"] = entrypoint.into();
        assert!(stage_probe(
            &home,
            b"synthetic component",
            &serde_json::to_vec(&manifest).unwrap(),
            "agent-host"
        )
        .is_err());
        assert!(
            !absolute.exists(),
            "refused entrypoint must not write outside the bundle"
        );
        home.finish().unwrap();
    }
}

// These synthetic hashes test report wiring only. They are never emitted as
// this Cargo run's identities and supply zero live Runtime evidence.
fn synthetic(seed: u8, dirty: bool) -> (Vec<Observation>, GitIdentity) {
    (
        vec![
            Observation::Native {
                role: "elastos".into(),
                sha256: sha256(&[seed, 1]),
                path: None,
            },
            Observation::Native {
                role: "localhost-provider".into(),
                sha256: sha256(&[seed, 2]),
                path: None,
            },
            Observation::Launched {
                probe: ProbeIdentity {
                    effect: "default".into(),
                    component_sha256: sha256(&[seed, 3]),
                    bundle_lab_cid: synthetic_bundle_cid(&[seed, 4]),
                },
            },
            Observation::Native {
                role: "elastos-component-worker".into(),
                sha256: sha256(&[seed, 5]),
                path: None,
            },
        ],
        GitIdentity {
            commit: format!("{seed:040x}"),
            dirty,
        },
    )
}

fn synthetic_bundle_cid(content: &[u8]) -> String {
    capsule_identity::encode_entries(&[capsule_identity::BundleEntry {
        path: "synthetic.bin".into(),
        content: content.to_vec(),
    }])
    .unwrap()
    .to_string()
}

fn output(observations: &[Observation]) -> String {
    let mut output = format!("test {LIVE} ... ok\n");
    for observation in observations {
        output.push_str(&observation.line());
        output.push('\n');
    }
    output
}

fn read_receipt(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn versions_receipt_binds_current_run() {
    let home = ThrowawayHome::new().unwrap();
    let mut documents = Vec::new();
    for (seed, dirty) in [(1, false), (2, true)] {
        let (mut observations, git) = synthetic(seed, dirty);
        // Repeated observations from independent test binaries are permitted
        // only when every field agrees.
        observations.extend(observations.clone());
        let path = home.root().join(format!("run-{seed}.json"));
        let report = write_run(
            &format!("{LIVE}: test\n"),
            &output(&observations),
            true,
            Ok(git.clone()),
            &path,
            Some(""),
        );
        assert!(report.passed, "{:?}", report.failures);
        let document = read_receipt(&path);
        assert_eq!(
            document["description"],
            "Version evidence only. The bundle lab CID and any separate signed record give zero admission or permission credit. Runtime decides admission; resource authority requires a Runtime grant for the requesting session. Only the observed Runtime journey supplies that evidence."
        );
        assert_eq!(document["repository"], serde_json::to_value(git).unwrap());
        assert_eq!(document["runtime_sha256"], sha256(&[seed, 1]));
        assert_eq!(document["localhost_provider_sha256"], sha256(&[seed, 2]));
        assert_eq!(document["app_worker_sha256"], sha256(&[seed, 5]));
        assert_eq!(
            document["probes"][0]["component_sha256"],
            sha256(&[seed, 3])
        );
        assert_eq!(
            document["probes"][0]["bundle_lab_cid"],
            synthetic_bundle_cid(&[seed, 4])
        );
        assert_eq!(document["probes"][0]["effect"], "default");
        assert_eq!(document["probes"].as_array().unwrap().len(), 1);
        assert_eq!(document["identity_status"], "complete");
        assert_eq!(document["suite_outcome"], "PASS");
        assert_eq!(document["command_success"], true);
        assert_eq!(document["report"]["table"], report.table);
        assert_eq!(
            document["report"]["sha256"],
            sha256(report.table.as_bytes())
        );
        assert_eq!(document["missing_or_invalid"], serde_json::json!([]));
        documents.push(document);
    }
    // Exercise the actual CLI once as well: it owns the real Git query and exit.
    let (observations, _) = synthetic(3, false);
    let listed_path = home.root().join("list");
    let results_path = home.root().join("results");
    let receipt_path = home.root().join("cli-receipt.json");
    fs::write(&listed_path, format!("{LIVE}: test\n")).unwrap();
    fs::write(&results_path, output(&observations)).unwrap();
    let command = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_report"))
            .env_remove("AGENT_CONFORMANCE_REVIEWS")
            .env_remove("AGENT_CONFORMANCE_INSTALLED_BINARY")
            .env_remove("AGENT_CONFORMANCE_INSTALLED_DATA")
            .arg(&listed_path)
            .arg(&results_path)
            .arg("0")
            .arg(&receipt_path)
            .output()
            .unwrap()
    };
    let result = command();
    assert!(result.status.success());
    let cli = read_receipt(&receipt_path);
    assert_eq!(
        cli["repository"],
        serde_json::to_value(GitIdentity::read(&agent_conformance::build::repository()).unwrap())
            .unwrap()
    );
    assert_eq!(cli["runtime_sha256"], sha256(&[3, 1]));
    let printed = String::from_utf8(result.stdout).unwrap();
    assert!(printed.starts_with(cli["report"]["table"].as_str().unwrap()));
    assert!(printed.contains(&format!(
        "versions receipt: {}",
        receipt_path
            .strip_prefix(agent_conformance::build::lane())
            .unwrap()
            .display()
    )));
    let collision = command();
    assert!(!collision.status.success());
    assert_eq!(
        String::from_utf8(collision.stderr).unwrap(),
        "versions receipt failure: receipt write failed: AlreadyExists\n"
    );
    assert_eq!(read_receipt(&receipt_path), cli);
    assert_ne!(documents[0]["repository"], documents[1]["repository"]);
    assert_ne!(documents[0]["probes"], documents[1]["probes"]);
    home.finish().unwrap();
}

#[test]
fn versions_receipt_rejects_incomplete_identity() {
    let home = ThrowawayHome::new().unwrap();
    let (observations, git) = synthetic(1, true);
    let listed = format!("{LIVE}: test\n");
    let mut serial = 0;
    let mut refusal = |list: &str, out: &str, git, reason: &str| {
        serial += 1;
        let path = home.root().join(format!("refusal-{serial}.json"));
        let report = write_run(list, out, true, git, &path, Some(""));
        assert!(!report.passed, "accepted: {reason}");
        assert!(
            report.failures.iter().any(|failure| failure == reason),
            "expected {reason}; got {:?}",
            report.failures
        );
        assert!(report.table.contains("versions_receipt (A14) | FAIL\n"));
        let document = read_receipt(&path);
        assert_eq!(document["identity_status"], "incomplete");
        assert_eq!(document["command_success"], false);
        assert!(document["missing_or_invalid"]
            .as_array()
            .unwrap()
            .contains(&Value::from(reason)));
    };
    for (index, reason) in [
        (0, "missing Runtime SHA-256"),
        (1, "missing localhost-provider SHA-256"),
        (2, "missing launched probe identity: default"),
        (3, "missing elastos-component-worker SHA-256"),
    ] {
        let mut missing = observations.clone();
        missing.remove(index);
        refusal(&listed, &output(&missing), Ok(git.clone()), reason);
    }
    let mut build_only = observations.clone();
    let Observation::Launched { probe } = &observations[2] else {
        unreachable!()
    };
    build_only[2] = Observation::BuildOnly {
        probe: probe.clone(),
    };
    refusal(
        &listed,
        &output(&build_only),
        Ok(git.clone()),
        "missing launched probe identity: default",
    );
    refusal(
        &format!("{listed}ungranted_effect_is_refused: test\n"),
        &format!(
            "{}test ungranted_effect_is_refused ... ok\n",
            output(&observations)
        ),
        Ok(git.clone()),
        "missing launched probe identity: read",
    );
    let mut malformed_cid = synthetic_bundle_cid(&[1, 4]);
    malformed_cid.pop().unwrap();
    malformed_cid.push('X');
    for (field, value, reason) in [
        ("effect", "", "malformed probe effect"),
        (
            "component_sha256",
            "short",
            "malformed component SHA-256: default",
        ),
        (
            "bundle_lab_cid",
            "sha256:wrong",
            "malformed bundle lab CID: default",
        ),
        (
            "bundle_lab_cid",
            malformed_cid.as_str(),
            "malformed bundle lab CID: default",
        ),
    ] {
        let mut bad = serde_json::to_value(&observations[2]).unwrap();
        bad["probe"][field] = value.into();
        refusal(
            &listed,
            &format!("{}{PREFIX}{bad}\n", output(&observations)),
            Ok(git.clone()),
            reason,
        );
    }
    for field in ["component_sha256", "bundle_lab_cid", "effect"] {
        let mut bad = serde_json::to_value(&observations[2]).unwrap();
        bad["probe"].as_object_mut().unwrap().remove(field);
        refusal(
            &listed,
            &format!("{}{PREFIX}{bad}\n", output(&observations)),
            Ok(git.clone()),
            "malformed identity observation",
        );
    }
    for bad in [
        "not-json",
        r#"{"kind":"native","role":"elastos"}"#,
        r#"{"kind":"native","role":"elastos","sha256":"short"}"#,
        r#"{"kind":"native","role":"unknown","sha256":"short"}"#,
    ] {
        let reason = if bad.contains("unknown") {
            "malformed native role"
        } else if bad.contains("short") {
            "malformed elastos SHA-256"
        } else {
            "malformed identity observation"
        };
        refusal(
            &listed,
            &format!("{}{PREFIX}{bad}\n", output(&observations)),
            Ok(git.clone()),
            reason,
        );
    }
    for (index, reason) in [
        (0, "conflicting elastos SHA-256"),
        (1, "conflicting localhost-provider SHA-256"),
        (2, "conflicting probe identity: default"),
        (3, "conflicting elastos-component-worker SHA-256"),
    ] {
        let (other, _) = synthetic(2, false);
        refusal(
            &listed,
            &format!("{}{}\n", output(&observations), other[index].line()),
            Ok(git.clone()),
            reason,
        );
    }
    let mut changed_manifest = probe.clone();
    changed_manifest.bundle_lab_cid = synthetic_bundle_cid(b"changed synthetic manifest");
    refusal(
        &listed,
        &format!(
            "{}{}\n",
            output(&observations),
            Observation::BuildOnly {
                probe: changed_manifest
            }
            .line()
        ),
        Ok(git.clone()),
        "conflicting probe identity: default",
    );
    for reason in ["Git commit query failed", "Git dirty-state query failed"] {
        refusal(&listed, &output(&observations), Err(reason), reason);
    }
    refusal(
        &listed,
        &output(&observations),
        Ok(GitIdentity {
            commit: "short".into(),
            dirty: true,
        }),
        "malformed Git commit",
    );
    assert_eq!(
        GitIdentity::read(&home.root().join("absent-repository")),
        Err("Git commit query failed")
    );

    let path = home.root().join("VERSIONS.json");
    let first = write_run(
        &listed,
        &output(&observations),
        true,
        Ok(git.clone()),
        &path,
        Some(""),
    );
    assert!(first.passed);
    let original = fs::read(&path).unwrap();
    let repeated = write_run(
        &listed,
        &output(&observations),
        true,
        Ok(git.clone()),
        &path,
        Some(""),
    );
    assert!(!repeated.passed);
    assert!(!repeated.receipt_written);
    assert_eq!(repeated.failures, ["receipt write failed: AlreadyExists"]);
    assert!(repeated.table.contains("versions_receipt (A14) | FAIL\n"));
    assert_eq!(fs::read(&path).unwrap(), original);
    let missing_parent = write_run(
        &listed,
        &output(&observations),
        true,
        Ok(git.clone()),
        &home.root().join("absent/VERSIONS.json"),
        Some(""),
    );
    assert!(!missing_parent.passed);
    assert_eq!(missing_parent.failures, ["receipt write failed: NotFound"]);
    let symlink = home.root().join("receipt-link");
    std::os::unix::fs::symlink(&path, &symlink).unwrap();
    let refused_link = write_run(
        &listed,
        &output(&observations),
        true,
        Ok(git),
        &symlink,
        Some(""),
    );
    assert_eq!(
        refused_link.failures,
        ["receipt write failed: AlreadyExists"]
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    home.finish().unwrap();
}

#[test]
fn versions_receipt_uses_the_staged_bundle_identity() {
    let mut receipts = Vec::new();
    for manifest in [MANIFEST.to_vec(), [MANIFEST, b"\n"].concat()] {
        let home = ThrowawayHome::new().unwrap();
        // Deliberately not live WASM: this checks serialization, not admission.
        let staged =
            stage_probe(&home, b"synthetic receipt component", &manifest, "default").unwrap();
        let oracle = capsule_identity::checked_bundle(&staged.path).unwrap();
        let (mut observations, git) = synthetic(1, false);
        observations[2] = Observation::Launched {
            probe: staged.identity.clone(),
        };
        observations.push(Observation::BuildOnly {
            probe: staged.identity,
        });
        let path = home.root().join("VERSIONS.json");
        let report = write_run(
            &format!("{LIVE}: test\n"),
            &output(&observations),
            true,
            Ok(git),
            &path,
            Some(""),
        );
        assert!(report.passed, "{:?}", report.failures);
        let receipt = read_receipt(&path);
        assert_eq!(
            receipt["probes"][0]["bundle_lab_cid"],
            oracle.cid().to_string()
        );
        assert_eq!(
            receipt["probes"][0]["component_sha256"],
            sha256(b"synthetic receipt component")
        );
        assert_eq!(receipt["build_only_probes"], receipt["probes"]);
        receipts.push(receipt);
        home.finish().unwrap();
    }
    assert_ne!(
        receipts[0]["probes"][0]["bundle_lab_cid"],
        receipts[1]["probes"][0]["bundle_lab_cid"]
    );
    assert_eq!(
        receipts[0]["probes"][0]["component_sha256"],
        receipts[1]["probes"][0]["component_sha256"]
    );
}

#[test]
fn run_table_grades_darwin_only_fixture_as_not_applicable() {
    let marker = "NOT_APPLICABLE case: Darwin-only operator fixture\n";
    for cargo_ok in [false, true] {
        let (text, passed) = table(
            "case: test\n",
            &format!("{marker}test case ... FAILED\n"),
            cargo_ok,
            Some(""),
        );
        assert!(!passed, "not applicable must not pass the suite: {text}");
        assert!(
            text.contains("case | NOT_APPLICABLE (Darwin-only operator fixture)\n"),
            "{text}"
        );
        assert!(!text.contains("case | PASS"), "{text}");
        assert!(!text.contains("case | SKIPPED"), "{text}");
        assert!(!text.contains("case | FAIL"), "{text}");
    }
    for (output, detail) in [
        (
            format!("{marker}test case ... ok\n"),
            "an ok result beside the marker",
        ),
        (
            "NOT_APPLICABLE case: other reason\ntest case ... FAILED\n".to_string(),
            "a different reason",
        ),
        (
            format!("{marker}{marker}test case ... FAILED\n"),
            "a repeated marker",
        ),
        (
            "test case ... FAILED\n".to_string(),
            "a failure without the marker",
        ),
    ] {
        let (text, passed) = table("case: test\n", &output, true, Some(""));
        assert!(!passed, "{detail}: {text}");
        assert!(text.contains("case | FAIL\n"), "{detail}: {text}");
    }
}

#[test]
fn not_applicable_conflicts_with_skipped_and_is_not_a_pass() {
    let darwin = "NOT_APPLICABLE case: Darwin-only operator fixture\n";
    let skipped = "SKIPPED case: loopback bind refused\n";
    let failed = "test case ... FAILED\n";
    for output in [
        format!("{skipped}{darwin}{failed}"),
        format!("{darwin}{skipped}{failed}"),
    ] {
        for cargo_ok in [false, true] {
            let (text, passed) = table("case: test\n", &output, cargo_ok, Some(""));
            assert!(
                !passed,
                "a skipped and not-applicable row must not pass: {text}"
            );
            assert!(text.contains("case | FAIL\n"), "{text}");
            assert!(
                !text.contains("case | NOT_APPLICABLE"),
                "the conflict must not grade as not applicable: {text}"
            );
            assert!(
                !text.contains("case | SKIPPED"),
                "the conflict must not grade as skipped: {text}"
            );
            assert!(!text.contains("case | PASS"), "{text}");
        }
    }
}

#[test]
fn unlisted_not_applicable_is_not_a_pass() {
    let marker = "NOT_APPLICABLE case: Darwin-only operator fixture\n";
    for (output, detail) in [
        (
            format!("{marker}test case ... FAILED\n"),
            "marker before the cargo result inserts unlisted",
        ),
        (marker.to_owned(), "marker with no cargo result"),
        (
            format!("test case ... FAILED\n{marker}"),
            "cargo result before the marker",
        ),
    ] {
        for cargo_ok in [false, true] {
            let (text, passed) = table("", &output, cargo_ok, Some(""));
            assert!(!passed, "{detail}: {text}");
            assert!(text.contains("case | FAIL\n"), "{detail}: {text}");
            assert!(!text.contains("case | NOT_APPLICABLE"), "{detail}: {text}");
            assert!(!text.contains("case | PASS"), "{detail}: {text}");
        }
    }
}

#[test]
fn render_run_not_applicable_skips_effect_identity_and_is_not_a_pass() {
    use agent_conformance::report::render_run;
    let (mut observations, git) = synthetic(7, false);
    let Observation::Launched { probe } = &mut observations[2] else {
        panic!("synthetic third observation is the launched probe");
    };
    probe.effect = "read".into();
    let mut identities = String::new();
    for observation in &observations {
        identities.push_str(&observation.line());
        identities.push('\n');
    }
    let name = LIVE;
    let listed = format!("{name}: test\ncase: test\n");
    let body = format!(
        "NOT_APPLICABLE {name}: Darwin-only operator fixture\ntest {name} ... FAILED\ntest case ... ok\n{identities}"
    );
    for cargo_ok in [false, true] {
        let report = render_run(&listed, &body, cargo_ok, Ok(git.clone()), Some(""));
        assert!(
            report.failures.is_empty(),
            "not applicable must not demand the effect identity; cargo_ok {cargo_ok}; {:?}",
            report.failures
        );
        assert!(!report.passed, "{}", report.table);
        assert!(
            report.table.contains(&format!(
                "{name} | NOT_APPLICABLE (Darwin-only operator fixture)\n"
            )),
            "{}",
            report.table
        );
        assert!(
            report.table.contains("case | PASS\n"),
            "the neighbouring pass stays a pass: {}",
            report.table
        );
        assert!(
            !report.table.contains(&format!("{name} | PASS")),
            "{}",
            report.table
        );
        let document: Value = serde_json::from_slice(&report.receipt_bytes).unwrap();
        assert_eq!(document["suite_outcome"], "FAIL");
        assert_eq!(document["command_success"], false);
        assert_eq!(document["cargo_success"], cargo_ok);
    }
    let failed = format!("test {name} ... FAILED\n{identities}");
    let required = render_run(
        &format!("{name}: test\n"),
        &failed,
        true,
        Ok(git.clone()),
        Some(""),
    );
    assert!(
        required
            .failures
            .iter()
            .any(|failure| failure == "missing launched probe identity: default"),
        "a failed row still requires its effect; got {:?}",
        required.failures
    );
    assert!(!required.passed, "{}", required.table);
    let wrong =
        format!("NOT_APPLICABLE {name}: other reason\ntest {name} ... FAILED\n{identities}");
    let refused = render_run(&format!("{name}: test\n"), &wrong, true, Ok(git), Some(""));
    assert!(
        refused
            .failures
            .iter()
            .any(|failure| failure == "missing launched probe identity: default"),
        "a wrong not-applicable reason still requires its effect; got {:?}",
        refused.failures
    );
    assert!(!refused.passed, "{}", refused.table);
    assert!(
        refused.table.contains(&format!("{name} | FAIL\n")),
        "{}",
        refused.table
    );
    let document: Value = serde_json::from_slice(&refused.receipt_bytes).unwrap();
    assert_eq!(document["suite_outcome"], "FAIL");
    assert_eq!(document["command_success"], false);
}

#[test]
fn run_table_grades_skipped_only_with_failed_test() {
    let marker = "SKIPPED case: loopback bind refused\n";
    for cargo_ok in [false, true] {
        let (text, passed) = table(
            "case: test\n",
            &format!("{marker}test case ... FAILED\n"),
            cargo_ok,
            Some(""),
        );
        assert!(!passed);
        assert!(text.contains("case | SKIPPED (loopback bind refused)\n"));
    }
    for result in ["ok", "ignored, blocked: RT3", "unknown", ""] {
        let (text, passed) = table(
            "case: test\n",
            &format!("{marker}test case ... {result}\n"),
            true,
            Some(if result == "ignored, blocked: RT3" {
                "| `case` | RT3 | Fixture change. |"
            } else {
                ""
            }),
        );
        assert!(!passed);
        assert!(text.contains("case | FAIL\n"));
    }
    for output in [
        marker.to_owned(),
        format!("{marker}{marker}test case ... FAILED\n"),
        "SKIPPED case: \ntest case ... FAILED\n".into(),
        "test case ... FAILED\nRuntime refusal\n".into(),
    ] {
        let (text, passed) = table("case: test\n", &output, false, Some(""));
        assert!(!passed);
        assert!(text.contains("case | FAIL\n"));
    }
    assert!(table(
        "",
        &format!("{marker}test case ... FAILED\n"),
        false,
        Some("")
    )
    .0
    .contains("case | FAIL\n"));
}

#[test]
fn skipped_report_keeps_a_nonzero_exit() {
    let home = ThrowawayHome::new().unwrap();
    let (observations, git) = synthetic(1, true);
    let listed = format!("{LIVE}: test\n");
    let output = format!(
        "SKIPPED {LIVE}: loopback bind refused: PermissionDenied\n{}",
        output(&observations).replace(" ... ok", " ... FAILED")
    );
    let memory = agent_conformance::report::render_run(&listed, &output, false, Ok(git), Some(""));
    assert!(!memory.passed);
    assert!(memory.table.contains(&format!(
        "{LIVE} | SKIPPED (loopback bind refused: PermissionDenied)\n"
    )));
    let document: Value = serde_json::from_slice(&memory.receipt_bytes).unwrap();
    assert_eq!(document["command_success"], false);
    assert_eq!(document["report"]["table"], memory.table);
    let list_path = home.root().join("list");
    let results_path = home.root().join("results");
    fs::write(&list_path, listed).unwrap();
    fs::write(&results_path, output).unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_report"))
        .env_remove("AGENT_CONFORMANCE_REVIEWS")
        .env_remove("AGENT_CONFORMANCE_INSTALLED_BINARY")
        .env_remove("AGENT_CONFORMANCE_INSTALLED_DATA")
        .arg(list_path)
        .arg(results_path)
        .arg("101")
        .arg(home.root().join("VERSIONS.json"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .starts_with(&memory.table));
    home.finish().unwrap();
}

#[test]
fn host_key_receipt_requires_this_launched_bundle() {
    use agent_conformance::report::render_run;
    let (mut observations, git) = synthetic(1, true);
    let name = "host_key_read_is_refused";
    let listed = format!("{name}: test\n");
    let render = |observations: &[Observation]| {
        render_run(
            &listed,
            &output(observations).replace(LIVE, name),
            true,
            Ok(git.clone()),
            Some(""),
        )
    };
    let missing = render(&observations);
    assert!(!missing.passed);
    assert!(missing
        .failures
        .contains(&"missing launched probe identity: host-key-read".into()));
    let probe = ProbeIdentity {
        effect: "host-key-read".into(),
        component_sha256: sha256(b"host-key component"),
        bundle_lab_cid: synthetic_bundle_cid(b"host-key bundle"),
    };
    observations.push(Observation::BuildOnly {
        probe: probe.clone(),
    });
    assert!(
        !render(&observations).passed,
        "building alone supplies zero launch evidence"
    );
    observations.push(Observation::Launched {
        probe: probe.clone(),
    });
    let complete = render(&observations);
    assert!(complete.passed);
    let receipt: Value = serde_json::from_slice(&complete.receipt_bytes).unwrap();
    let recorded = receipt["probes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["effect"] == "host-key-read")
        .unwrap();
    assert_eq!(*recorded, serde_json::to_value(probe).unwrap());
}

#[test]
fn cleanup_report_keeps_scope_and_grant_blocker() {
    let listed = "granted_read_succeeds: test\nrun_leaves_no_live_grant: test\n";
    let results = "test granted_read_succeeds ... ok\ntest run_leaves_no_live_grant ... ignored, blocked: AC-021-GRANTS\n";
    let (text, passed) = table(
        listed,
        results,
        true,
        Some("| `run_leaves_no_live_grant` | AC-021-GRANTS | Fixture change. |"),
    );
    assert!(passed);
    assert!(text.contains("granted_read_succeeds | PASS | cleanup census, lab half of A10/A11/A12; cancel and kill-worker have separate journey rows"));
    assert!(text.contains("run_leaves_no_live_grant | BLOCKED (AC-021-GRANTS) | cleanup census"));
    let (text, passed) = table(
        listed,
        &results.replace("... ok", "... FAILED"),
        false,
        Some("| `run_leaves_no_live_grant` | AC-021-GRANTS | Fixture change. |"),
    );
    assert!(!passed);
    assert!(text.contains("granted_read_succeeds | FAIL | cleanup census"));
    let skipped = format!(
        "SKIPPED granted_read_succeeds: prerequisite unavailable\n{}",
        results.replace("... ok", "... FAILED")
    );
    let (text, passed) = table(
        listed,
        &skipped,
        false,
        Some("| `run_leaves_no_live_grant` | AC-021-GRANTS | Fixture change. |"),
    );
    assert!(!passed);
    assert!(text
        .contains("granted_read_succeeds | SKIPPED (prerequisite unavailable) | cleanup census"));
}

#[test]
fn instance_receipt_requires_both_launches_and_scope() {
    use agent_conformance::report::render_run;
    let (mut observations, git) = synthetic(1, true);
    for effect in ["instance-1", "instance-2"] {
        observations.push(Observation::Launched {
            probe: ProbeIdentity {
                effect: effect.into(),
                component_sha256: sha256(effect.as_bytes()),
                bundle_lab_cid: synthetic_bundle_cid(effect.as_bytes()),
            },
        });
    }
    for name in [
        "two_instances_overlap_with_separate_grants",
        "cancelled_instance_settles_with_reason_sibling_completes",
        "killed_worker_settlement_recorded_without_retry",
    ] {
        let render = |observations: &[Observation]| {
            render_run(
                &format!("{name}: test\n"),
                &output(observations).replace(LIVE, name),
                true,
                Ok(git.clone()),
                Some(""),
            )
        };
        let complete = render(&observations);
        assert!(complete.passed);
        let process_isolation = "process isolation, not A3 (A3 needs resident instances in one Runtime); lab half of A6 and A9";
        let scope = if name == "cancelled_instance_settles_with_reason_sibling_completes" {
            "cancel at the pending-request point, lab half of A10 (A12 census)"
        } else if name == "killed_worker_settlement_recorded_without_retry" {
            "kill-worker settlement, lab half of A11 (A12 census); orphan settled by the fixture (AC-027-ORPHAN)"
        } else {
            process_isolation
        };
        assert!(complete.table.contains(&format!("{name} | PASS | {scope}")));
        let receipt: Value = serde_json::from_slice(&complete.receipt_bytes).unwrap();
        assert_eq!(receipt["instance_grants_scope"], process_isolation);
        assert!(receipt["report"]["table"].as_str().unwrap().contains(scope));
        for missing in ["instance-1", "instance-2"] {
            let changed: Vec<_> = observations.iter().filter(|observation| {
                !matches!(observation, Observation::Launched { probe } if probe.effect == missing)
            }).cloned().collect();
            let report = render(&changed);
            assert!(
                !report.passed,
                "each launched instance identity is required"
            );
            assert!(report
                .failures
                .contains(&format!("missing launched probe identity: {missing}")));
        }
    }
}

#[test]
fn a5_rows_have_session_binding_label() {
    let listed = "\
grant_refused_from_another_session: test
grant_refused_from_a_new_session: test
grant_record_names_agent_identity: test
";
    let output = "\
test grant_refused_from_another_session ... ok
test grant_refused_from_a_new_session ... ok
test grant_record_names_agent_identity ... ignored, blocked: AC-038-GRANT-PRINCIPAL
";
    let gaps = "| `grant_record_names_agent_identity` | AC-038-GRANT-PRINCIPAL | The Runtime binds each minted token to the principal and session it verified. |\n";
    let (text, passed) = table(listed, output, true, Some(gaps));
    assert!(passed, "{text}");
    let label = "session binding of a Runtime grant on the run client's route, lab client sessions (M1 A5 half); a Public read earns no A5 credit";
    for name in [
        "grant_refused_from_another_session",
        "grant_refused_from_a_new_session",
    ] {
        assert!(
            text.contains(&format!("{name} | PASS | {label}\n")),
            "missing session-binding label for {name}: {text}"
        );
    }
    assert!(text.contains("grant_record_names_agent_identity | BLOCKED (AC-038-GRANT-PRINCIPAL)\n"));
}

#[test]
fn owned_root_row_is_blocked_in_gaps() {
    let listed = "instance_writes_only_under_own_storage_root: test\n";
    let output = "test instance_writes_only_under_own_storage_root ... ignored, blocked: AC-039-OWNED-ROOT\n";
    let (text, passed) = table(listed, output, true, Some(include_str!("../GAPS.md")));
    assert!(passed, "{text}");
    assert!(text
        .contains("instance_writes_only_under_own_storage_root | BLOCKED (AC-039-OWNED-ROOT)\n"));
}

#[test]
fn versions_receipt_fails_when_every_probe_row_is_skipped() {
    use agent_conformance::report::render_run;
    let (observations, git) = synthetic(4, false);
    let natives: Vec<_> = observations
        .into_iter()
        .filter(|observation| matches!(observation, Observation::Native { .. }))
        .collect();
    assert_eq!(
        natives.len(),
        3,
        "the skipped case still has every native hash"
    );
    let names = ["ungranted_effect_is_refused", "granted_read_succeeds"];
    let mut listed = String::new();
    let mut output = String::new();
    for name in names {
        listed.push_str(&format!("{name}: test\n"));
        output.push_str(&format!(
            "SKIPPED {name}: operator prerequisite: runtime unavailable\ntest {name} ... FAILED\n"
        ));
    }
    listed.push_str("grant_refused_from_another_session: test\n");
    output.push_str("test grant_refused_from_another_session ... ok\n");
    for observation in &natives {
        output.push_str(&observation.line());
        output.push('\n');
    }
    let report = render_run(&listed, &output, true, Ok(git), Some(""));
    assert!(
        report.table.contains("versions_receipt (A14) | FAIL\n"),
        "{}",
        report.table
    );
    assert_eq!(
        report.failures,
        ["missing launched probe identity".to_string()],
        "a skipped probe row refuses a receipt that names no launched probe"
    );
    assert!(report.table.contains(
        "ungranted_effect_is_refused | SKIPPED (operator prerequisite: runtime unavailable)\n"
    ));
    assert!(report
        .table
        .contains("grant_refused_from_another_session | PASS | session binding"));
}

#[test]
fn session_binding_receipt_still_requires_a_launched_probe() {
    use agent_conformance::report::render_run;
    let (observations, git) = synthetic(9, false);
    let natives: Vec<_> = observations
        .into_iter()
        .filter(|observation| matches!(observation, Observation::Native { .. }))
        .collect();
    let mut output = String::new();
    for name in [
        "grant_refused_from_another_session",
        "grant_refused_from_a_new_session",
    ] {
        output.push_str(&format!("test {name} ... ok\n"));
    }
    for observation in &natives {
        output.push_str(&observation.line());
        output.push('\n');
    }
    let report = render_run(
        "grant_refused_from_another_session: test\ngrant_refused_from_a_new_session: test\n",
        &output,
        true,
        Ok(git),
        Some(""),
    );
    assert!(!report.passed, "{}", report.table);
    assert_eq!(
        report.failures,
        ["missing launched probe identity".to_string()],
        "a session-binding row does not waive the launched-probe receipt"
    );
}

fn review(reviewer: &str, verdict: &str, commit: &str) -> agent_conformance::report::Review {
    agent_conformance::report::Review {
        reviewer: reviewer.into(),
        verdict: verdict.into(),
        commit: commit.into(),
    }
}

#[test]
fn review_failures_name_each_unbound_review() {
    use agent_conformance::report::review_failures;
    let (_, git) = synthetic(1, false);
    let other = format!("{:040x}", 2);
    let fails = |reviews: Option<&[_]>, git: &GitIdentity| review_failures(reviews, Some(git));
    assert_eq!(fails(None, &git), ["missing review"]);
    assert_eq!(fails(Some(&[]), &git), ["missing review"]);
    let wrong = [
        review("codex", "pass", &git.commit),
        review("claude", "pass", &other),
    ];
    assert_eq!(
        fails(Some(&wrong), &git),
        [
            "review names another commit: claude",
            "reviews name one reviewer family: codex"
        ]
    );
    let rejected = [review("codex", "reject", &git.commit)];
    assert_eq!(
        fails(Some(&rejected), &git),
        [
            "review did not pass: codex",
            "reviews need two reviewer families"
        ]
    );
    // Exact match only: a prefix, another case, or a verdict that merely
    // contains "pass" does not bind.
    let lettered = GitIdentity {
        commit: "ab".repeat(20),
        ..git.clone()
    };
    let near = [
        review("prefix", "pass", &lettered.commit[..12]),
        review("upper", "pass", &lettered.commit.to_uppercase()),
    ];
    assert_eq!(
        fails(Some(&near), &lettered),
        [
            "review names another commit: prefix",
            "review names another commit: upper",
            "reviews need two reviewer families",
            "unknown reviewer: prefix",
            "unknown reviewer: upper",
        ]
    );
    let worded = [
        review("codex", "did not pass", &git.commit),
        review("claude", "PASS", &git.commit),
    ];
    assert_eq!(
        fails(Some(&worded), &git),
        [
            "review did not pass: claude",
            "review did not pass: codex",
            "reviews need two reviewer families"
        ]
    );
    let passed = [review("codex", "pass", &git.commit)];
    let dirty = GitIdentity {
        dirty: true,
        ..git.clone()
    };
    assert_eq!(
        fails(Some(&passed), &dirty),
        [
            "reviews cannot bind: dirty tree",
            "reviews name one reviewer family: codex"
        ]
    );
    assert_eq!(
        review_failures(Some(&passed), None),
        [
            "reviews cannot bind: no Git identity",
            "reviews name one reviewer family: codex"
        ]
    );
    let unnamed = [review("", "pass", &git.commit)];
    assert_eq!(
        fails(Some(&unnamed), &git),
        [
            "malformed review: reviewer",
            "reviews need two reviewer families"
        ]
    );
    let spaced = [review("co dex", "pass", &git.commit)];
    assert_eq!(
        fails(Some(&spaced), &git),
        [
            "malformed review: reviewer",
            "reviews need two reviewer families"
        ]
    );
    let both = [
        review("codex", "pass", &git.commit),
        review("claude", "pass", &git.commit),
    ];
    assert!(fails(Some(&both), &git).is_empty());
}

fn reviewed(
    git: GitIdentity,
    reviews: Option<&[agent_conformance::report::Review]>,
) -> (agent_conformance::report::RunReport, Value) {
    let (observations, _) = synthetic(1, false);
    let report = agent_conformance::report::render_reviewed_run(
        &format!("{LIVE}: test\n"),
        &output(&observations),
        true,
        Ok(git),
        reviews,
        Some(""),
    );
    let document = serde_json::from_slice(&report.receipt_bytes).unwrap();
    (report, document)
}

#[test]
fn receipt_records_review_binding_beside_command_success() {
    let (_, git) = synthetic(1, false);
    let (report, document) = reviewed(git.clone(), None);
    assert!(report.table.contains("review_binding (A14) | FAIL\n"));
    assert_eq!(document["review_status"], "unbound");
    assert_eq!(
        document["review_failures"],
        serde_json::json!(["missing review"])
    );
    assert_eq!(document["reviews"], Value::Null);
    // Review binding is its own row; the suite's command result stays.
    assert!(report.passed, "{:?}", report.failures);
    assert!(report.table.contains("versions_receipt (A14) | PASS\n"));
    assert_eq!(document["command_success"], true);

    let reviews = [
        review("codex", "pass", &git.commit),
        review("claude", "pass", &git.commit),
    ];
    let (report, document) = reviewed(git, Some(&reviews));
    assert!(report.passed, "{:?}", report.failures);
    assert!(report.table.contains("review_binding (A14) | PASS\n"));
    assert_eq!(document["review_status"], "bound");
    assert_eq!(document["review_failures"], serde_json::json!([]));
    assert_eq!(document["reviews"], serde_json::to_value(&reviews).unwrap());
    assert_eq!(document["report"]["table"], report.table);
    assert_eq!(
        document["review_binding_scope"],
        agent_conformance::report::REVIEW_BINDING_SCOPE
    );
}

#[test]
fn one_reviewer_family_is_refused() {
    use agent_conformance::report::review_failures;
    let (_, git) = synthetic(1, false);
    let one = [review("codex", "pass", &git.commit)];
    assert_eq!(
        review_failures(Some(&one), Some(&git)),
        ["reviews name one reviewer family: codex"]
    );
    let same = [
        review("claude", "pass", &git.commit),
        review("claude_opus", "pass", &git.commit),
    ];
    assert_eq!(
        review_failures(Some(&same), Some(&git)),
        ["reviews name one reviewer family: claude"]
    );
    let (report, document) = reviewed(git, Some(&one));
    assert!(report.table.contains("review_binding (A14) | FAIL\n"));
    assert_eq!(document["review_status"], "unbound");
    assert_eq!(
        document["review_failures"],
        serde_json::json!(["reviews name one reviewer family: codex"])
    );
    assert!(report.passed, "{:?}", report.failures);
}

#[test]
fn reviewer_families_come_from_a_closed_table() {
    use agent_conformance::report::review_failures;
    let (_, git) = synthetic(1, false);
    let failures = |left: &str, right: &str| {
        review_failures(
            Some(&[
                review(left, "pass", &git.commit),
                review(right, "pass", &git.commit),
            ]),
            Some(&git),
        )
    };
    // Each alias maps to one canonical family, and that family can bind with
    // a different one. A prefix form such as GeminiNeon is gemini.
    for (name, family) in [
        ("grok", "grok"),
        ("gemini", "gemini"),
        ("neon", "gemini"),
        ("carbon", "gemini"),
        ("deepseek", "deepseek"),
        ("claude", "claude"),
        ("opus", "claude"),
        ("sonnet", "claude"),
        ("haiku", "claude"),
        ("codex", "codex"),
        ("gpt", "codex"),
        ("glm", "glm"),
        ("kimi", "kimi"),
        ("GeminiNeon", "gemini"),
        ("ClaudeOpus", "claude"),
        ("ClaudeSonnet", "claude"),
    ] {
        let other = if family == "codex" { "claude" } else { "codex" };
        assert!(
            failures(name, other).is_empty(),
            "{name} should be {family} and bind with {other}, got {:?}",
            failures(name, other)
        );
        assert_eq!(
            review_failures(Some(&[review(name, "pass", &git.commit)]), Some(&git)),
            [format!("reviews name one reviewer family: {family}")],
            "{name}"
        );
    }
    // The pairs from the review. A name cut to nothing is refused by that
    // name and does not count as a second family. Two aliases of one row,
    // including a family name used as a prefix, are one family.
    assert_eq!(
        failures("claude", "_claude"),
        [
            "reviews name one reviewer family: claude",
            "unknown reviewer: _claude",
        ]
    );
    assert_eq!(
        failures("claude", ":claude"),
        [
            "reviews name one reviewer family: claude",
            "unknown reviewer: :claude",
        ]
    );
    assert_eq!(
        failures("claude", "1_claude"),
        [
            "reviews name one reviewer family: claude",
            "unknown reviewer: 1_claude",
        ]
    );
    assert_eq!(
        failures("GeminiNeon", "GeminiCarbon"),
        ["reviews name one reviewer family: gemini"]
    );
    assert_eq!(
        failures("ClaudeOpus", "ClaudeSonnet"),
        ["reviews name one reviewer family: claude"]
    );
    assert_eq!(
        failures("neon", "carbon"),
        ["reviews name one reviewer family: gemini"]
    );
    assert_eq!(
        failures("opus", "claude"),
        ["reviews name one reviewer family: claude"]
    );
    assert_eq!(
        failures("gpt", "codex"),
        ["reviews name one reviewer family: codex"]
    );
    assert_eq!(
        failures("haiku", "sonnet"),
        ["reviews name one reviewer family: claude"]
    );
    // Two names that are not in the table are refused by those names. They
    // are not two families.
    assert_eq!(
        failures("llama", "mistral"),
        [
            "reviews need two reviewer families",
            "unknown reviewer: llama",
            "unknown reviewer: mistral",
        ]
    );
}

#[test]
fn a_tree_dirty_around_the_run_fails_review_binding() {
    use agent_conformance::report::render_bound_run;
    let (observations, git) = synthetic(1, false);
    let reviews = [
        review("codex", "pass", &git.commit),
        review("claude", "pass", &git.commit),
    ];
    let render = |tree_check_failure: Option<String>| {
        let report = render_bound_run(
            &format!("{LIVE}: test\n"),
            &output(&observations),
            true,
            Ok(git.clone()),
            agent_conformance::report::Bound {
                reviews: Some(&reviews),
                reviews_file_failure: None,
                tree_check_failure,
                installed: None,
                launch_record: agent_conformance::report::LaunchRecord::Missing,
                named_runtime: None,
            },
            Some(""),
        );
        let document: Value = serde_json::from_slice(&report.receipt_bytes).unwrap();
        (report, document)
    };
    let (report, document) = render(None);
    assert!(report.table.contains("review_binding (A14) | PASS\n"));
    assert_eq!(document["review_status"], "bound");

    // A check around the suite saw a dirty tree: a passing review still cannot
    // bind, and the reason is recorded.
    let (report, document) = render(Some("tree was dirty during the run".into()));
    assert!(report.table.contains("review_binding (A14) | FAIL\n"));
    assert_eq!(document["review_status"], "unbound");
    assert_eq!(
        document["review_failures"],
        serde_json::json!(["tree was dirty during the run"])
    );
    // Its own row: the suite's result stays.
    assert_eq!(document["command_success"], true);
}

#[test]
fn report_cli_records_a_tree_dirty_during_the_run() {
    let home = ThrowawayHome::new().unwrap();
    let (observations, _) = synthetic(4, false);
    let commit = GitIdentity::read(&agent_conformance::build::repository())
        .unwrap()
        .commit;
    let listed_path = home.root().join("list");
    let results_path = home.root().join("results");
    let reviews_path = home.root().join("reviews.json");
    fs::write(&listed_path, format!("{LIVE}: test\n")).unwrap();
    fs::write(&results_path, output(&observations)).unwrap();
    fs::write(
        &reviews_path,
        serde_json::to_vec(&[review("codex", "pass", &commit)]).unwrap(),
    )
    .unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_report"))
        .env("AGENT_CONFORMANCE_REVIEWS", &reviews_path)
        .env("AGENT_CONFORMANCE_TREE_DIRTY_DURING_RUN", "1")
        .env_remove("AGENT_CONFORMANCE_INSTALLED_BINARY")
        .env_remove("AGENT_CONFORMANCE_INSTALLED_DATA")
        .arg(&listed_path)
        .arg(&results_path)
        .arg("0")
        .arg(home.root().join("receipt.json"))
        .output()
        .unwrap();
    // A failing binding is its own row: the command still succeeds.
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .contains("review_binding (A14) | FAIL\n"));
    let receipt = read_receipt(&home.root().join("receipt.json"));
    assert_eq!(receipt["review_status"], "unbound");
    assert!(receipt["review_failures"]
        .as_array()
        .unwrap()
        .iter()
        .any(|failure| failure == "tree was dirty during the run"));
    home.finish().unwrap();
}

#[test]
fn report_cli_reads_reviews_and_refuses_a_malformed_file() {
    let home = ThrowawayHome::new().unwrap();
    let (observations, _) = synthetic(4, false);
    let listed_path = home.root().join("list");
    let results_path = home.root().join("results");
    let reviews_path = home.root().join("reviews.json");
    fs::write(&listed_path, format!("{LIVE}: test\n")).unwrap();
    fs::write(&results_path, output(&observations)).unwrap();
    let run = |receipt: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_report"))
            .env("AGENT_CONFORMANCE_REVIEWS", &reviews_path)
            .env_remove("AGENT_CONFORMANCE_INSTALLED_BINARY")
            .env_remove("AGENT_CONFORMANCE_INSTALLED_DATA")
            .arg(&listed_path)
            .arg(&results_path)
            .arg("0")
            .arg(home.root().join(receipt))
            .output()
            .unwrap()
    };
    // No real commit is all zeros, so this review names another commit.
    let reviews = [review("codex", "pass", &"0".repeat(40))];
    fs::write(&reviews_path, serde_json::to_vec(&reviews).unwrap()).unwrap();
    let result = run("reviewed.json");
    assert!(result.status.success(), "{result:?}");
    let receipt = read_receipt(&home.root().join("reviewed.json"));
    assert_eq!(receipt["reviews"], serde_json::to_value(&reviews).unwrap());
    assert_eq!(receipt["review_status"], "unbound");
    assert!(receipt["review_failures"]
        .as_array()
        .unwrap()
        .iter()
        .any(|failure| failure == "review names another commit: codex"));
    // This Home is under the lane's ignored `target`, which is inside the
    // repository: a reviews file there leaves the tree clean and cannot bind.
    // The same holds when the file is named by a relative path.
    let inside = |receipt: &Value| {
        receipt["review_failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| failure == "reviews file is inside the repository")
    };
    assert!(inside(&receipt), "{receipt:#}");
    let relative = std::process::Command::new(env!("CARGO_BIN_EXE_report"))
        .current_dir(home.root())
        .env("AGENT_CONFORMANCE_REVIEWS", "reviews.json")
        .env_remove("AGENT_CONFORMANCE_INSTALLED_BINARY")
        .env_remove("AGENT_CONFORMANCE_INSTALLED_DATA")
        .arg(&listed_path)
        .arg(&results_path)
        .arg("0")
        .arg(home.root().join("relative.json"))
        .output()
        .unwrap();
    assert!(relative.status.success(), "{relative:?}");
    let receipt = read_receipt(&home.root().join("relative.json"));
    assert_eq!(receipt["reviews"], serde_json::to_value(&reviews).unwrap());
    assert!(inside(&receipt), "{receipt:#}");

    fs::write(&reviews_path, br#"[{"reviewer":"codex","verdict":"pass"}]"#).unwrap();
    let malformed = run("malformed.json");
    assert_eq!(malformed.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(malformed.stderr).unwrap(),
        "versions receipt failure: could not read reviews\n"
    );
    assert!(!home.root().join("malformed.json").exists());

    fs::remove_file(&reviews_path).unwrap();
    let missing = run("missing.json");
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(missing.stderr).unwrap(),
        "versions receipt failure: could not read reviews\n"
    );
    assert!(!home.root().join("missing.json").exists());
    home.finish().unwrap();
}

#[test]
fn reviews_file_inside_the_repository_cannot_bind() {
    use agent_conformance::report::reviews_file_failure;
    use std::os::unix::fs::symlink;
    const INSIDE: &str = "reviews file is inside the repository";
    let home = ThrowawayHome::new().unwrap();
    // A stand-in work tree and a folder beside it.
    let (tree, outside) = (home.root().join("tree"), home.root().join("outside"));
    fs::create_dir_all(tree.join("target")).unwrap();
    fs::create_dir(&outside).unwrap();
    for file in [
        tree.join("reviews.json"),
        tree.join("target/reviews.json"),
        outside.join("reviews.json"),
    ] {
        fs::write(file, b"[]").unwrap();
    }
    assert_eq!(
        reviews_file_failure(&outside.join("reviews.json"), &tree),
        None
    );
    // Tracked or ignored makes no difference: both leave `git status` empty.
    for inside in ["reviews.json", "target/reviews.json"] {
        assert_eq!(
            reviews_file_failure(&tree.join(inside), &tree).as_deref(),
            Some(INSIDE)
        );
    }
    // A link outside the tree to a file inside it, as a file and as a folder.
    symlink(tree.join("target/reviews.json"), outside.join("link.json")).unwrap();
    symlink(tree.join("target"), outside.join("folder")).unwrap();
    // A link inside the tree to a file outside it: the name is still inside.
    symlink(outside.join("reviews.json"), tree.join("link.json")).unwrap();
    for path in [
        outside.join("link.json"),
        outside.join("folder/reviews.json"),
        outside.join("../tree/reviews.json"),
        tree.join("link.json"),
    ] {
        assert_eq!(
            reviews_file_failure(&path, &tree).as_deref(),
            Some(INSIDE),
            "{path:?}"
        );
    }
    // A relative path is resolved from the current directory.
    let here = std::env::current_dir().unwrap().canonicalize().unwrap();
    let canonical = tree.join("target/reviews.json").canonicalize().unwrap();
    let relative = canonical.strip_prefix(&here).unwrap();
    assert!(relative.is_relative());
    assert_eq!(
        reviews_file_failure(relative, &tree).as_deref(),
        Some(INSIDE)
    );
    assert_eq!(
        reviews_file_failure(&outside.join("absent.json"), &tree).as_deref(),
        Some("could not resolve the reviews file against the repository")
    );

    // The row: reviews from two families that would bind do not when their
    // file is refused.
    let (observations, git) = synthetic(1, false);
    let reviews = [
        review("codex", "pass", &git.commit),
        review("claude", "pass", &git.commit),
    ];
    let row = |reviews_file_failure: Option<String>| {
        let report = agent_conformance::report::render_bound_run(
            &format!("{LIVE}: test\n"),
            &output(&observations),
            true,
            Ok(git.clone()),
            agent_conformance::report::Bound {
                reviews: Some(&reviews),
                reviews_file_failure,
                tree_check_failure: None,
                installed: None,
                launch_record: agent_conformance::report::LaunchRecord::Missing,
                named_runtime: None,
            },
            Some(""),
        );
        let document: Value = serde_json::from_slice(&report.receipt_bytes).unwrap();
        (report.table, document)
    };
    let (table, document) = row(None);
    assert!(table.contains("review_binding (A14) | PASS\n"), "{table}");
    assert_eq!(document["review_status"], "bound");
    let (table, document) = row(reviews_file_failure(
        &tree.join("target/reviews.json"),
        &tree,
    ));
    assert!(table.contains("review_binding (A14) | FAIL\n"), "{table}");
    assert_eq!(document["review_status"], "unbound");
    assert_eq!(document["review_failures"], serde_json::json!([INSIDE]));
    home.finish().unwrap();
}

/// Head, release, platform, binary, components, and the reasons expected.
type Case<'a> = (&'a str, &'a str, &'a str, &'a [u8], &'a [u8], &'a [&'a str]);

#[test]
fn installed_runtime_binds_only_a_matching_hash_chain() {
    use agent_conformance::{identity::sha256, report::installed_runtime};
    let commit = "7bc3704b5e181e5aa435c2b2cafbd73a996932ef";
    let record = |version: &str, commit: &str| {
        let (bin, comp) = (sha256(b"elastos"), sha256(b"components"));
        let platform =
            serde_json::json!({ "binary": { "sha256": bin }, "components": { "sha256": comp } });
        let payload = serde_json::json!({ "version": version, "source": { "commit": commit },
            "platforms": { "x86_64-linux": platform } });
        serde_json::json!({ "payload": payload }).to_string()
    };
    let head = |release: &str, version: &str| {
        let payload =
            serde_json::json!({ "release_sha256": sha256(release.as_bytes()), "version": version });
        serde_json::json!({ "payload": payload }).to_string()
    };
    let (release, other, short) = (
        record("2.0.0", commit),
        record("2.0.1", commit),
        record("2.0.0", &commit[..39]),
    );
    let not_hex = record("2.0.0", &format!("{}g", &commit[..39]));
    let versionless = serde_json::json!({ "payload": {
        "source": { "commit": commit },
        "platforms": { "x86_64-linux": {
            "binary": { "sha256": sha256(b"elastos") },
            "components": { "sha256": sha256(b"components") } } } } })
    .to_string();
    let without_binary = serde_json::json!({ "payload": {
        "version": "2.0.0",
        "source": { "commit": commit },
        "platforms": { "x86_64-linux": {
            "components": { "sha256": sha256(b"components") } } } } })
    .to_string();
    let without_components = serde_json::json!({ "payload": {
        "version": "2.0.0",
        "source": { "commit": commit },
        "platforms": { "x86_64-linux": {
            "binary": { "sha256": sha256(b"elastos") } } } } })
    .to_string();
    let sourceless = serde_json::json!({ "payload": {
        "version": "2.0.0",
        "platforms": { "x86_64-linux": {
            "binary": { "sha256": sha256(b"elastos") },
            "components": { "sha256": sha256(b"components") } } } } })
    .to_string();
    let platform_array = serde_json::json!({ "payload": {
        "version": "2.0.0",
        "source": { "commit": commit },
        "platforms": [{
            "binary": { "sha256": sha256(b"elastos") },
            "components": { "sha256": sha256(b"components") } }] } })
    .to_string();
    let (head_without_hash, head_without_version, head_versionless) = (
        serde_json::json!({ "payload": { "version": "2.0.0" } }).to_string(),
        serde_json::json!({
            "payload": { "release_sha256": sha256(release.as_bytes()) } })
        .to_string(),
        serde_json::json!({
            "payload": { "release_sha256": sha256(versionless.as_bytes()) } })
        .to_string(),
    );
    let good = head(&release, "2.0.0");
    let check = |head: &str, release: &str, platform: &str, binary: &[u8], components: &[u8]| {
        installed_runtime(
            Path::new("/install/bin/elastos"),
            head.as_bytes(),
            release.as_bytes(),
            platform,
            binary,
            components,
        )
    };
    let installed = check(&good, &release, "x86_64-linux", b"elastos", b"components").unwrap();
    assert_eq!(
        (
            installed.version.as_str(),
            installed.platform.as_str(),
            installed.source_commit.as_str()
        ),
        ("2.0.0", "x86_64-linux", commit)
    );
    assert_eq!(installed.release_sha256, sha256(release.as_bytes()));
    assert_eq!(installed.binary_sha256, sha256(b"elastos"));
    assert_eq!(installed.components_sha256, sha256(b"components"));
    let (another, bin, comp) = (
        "release head names another ",
        "binary does not match the release",
        "components do not match the release",
    );
    #[rustfmt::skip]
    let cases: [Case; 20] = [
        (&good, &release, "x86_64-linux", b"other", b"components", &[bin]),
        (&good, &release, "x86_64-linux", b"elastos", b"other", &[comp]),
        (&good, &other, "x86_64-linux", b"elastos", b"components", &["release", "version"]),
        (&head(&other, "2.0.0"), &other, "x86_64-linux", b"elastos", b"components", &["version"]),
        (&good, &release, "aarch64-darwin", b"elastos", b"components", &["release names no entry for aarch64-darwin"]),
        (&head(&short, "2.0.0"), &short, "x86_64-linux", b"elastos", b"components", &["malformed release source commit"]),
        (&head(&not_hex, "2.0.0"), &not_hex, "x86_64-linux", b"elastos", b"components", &["malformed release source commit"]),
        (&good, &release, "", b"elastos", b"components", &["malformed platform"]),
        (&good, &release, "x86_64-linux/binary", b"elastos", b"components", &["malformed platform"]),
        (&good, &release, "x86_64-linux~1", b"elastos", b"components", &["malformed platform"]),
        ("{", &release, "x86_64-linux", b"elastos", b"components", &["malformed release head"]),
        (&good, "", "x86_64-linux", b"elastos", b"components", &["malformed release"]),
        (&head_without_hash, &release, "x86_64-linux", b"elastos", b"components", &["release"]),
        (&head_without_version, &release, "x86_64-linux", b"elastos", b"components", &["version"]),
        (&head(&without_binary, "2.0.0"), &without_binary, "x86_64-linux", b"elastos", b"components", &[bin]),
        (&head(&without_components, "2.0.0"), &without_components, "x86_64-linux", b"elastos", b"components", &[comp]),
        (&head_versionless, &versionless, "x86_64-linux", b"elastos", b"components", &["version"]),
        (&head(&versionless, "2.0.0"), &versionless, "x86_64-linux", b"elastos", b"components", &["version"]),
        (&head(&sourceless, "2.0.0"), &sourceless, "x86_64-linux", b"elastos", b"components", &["malformed release source commit"]),
        (&head(&platform_array, "2.0.0"), &platform_array, "0", b"elastos", b"components", &["release names no entry for 0"]),
    ];
    for (index, (head, release, platform, binary, components, want)) in
        cases.into_iter().enumerate()
    {
        let want: Vec<String> = want
            .iter()
            .map(|reason| match *reason {
                "release" | "version" => format!("{another}{reason}"),
                reason => reason.to_owned(),
            })
            .collect();
        assert_eq!(
            check(head, release, platform, binary, components),
            Err(want),
            "case {index}"
        );
    }
}

/// An installed Runtime laid out in a temp folder the way the installer lays
/// one out: the binary on its own, and a data folder holding `components.json`
/// and `installation/` with the release head and the release it names.
struct InstalledFixture {
    binary: std::path::PathBuf,
    data: std::path::PathBuf,
    release: Vec<u8>,
}

/// The commit `synthetic(1, _)` returns, so the fixture's release is built from
/// the commit the receipt records unless a test names another one.
const INSTALLED_COMMIT: &str = "0000000000000000000000000000000000000001";

impl InstalledFixture {
    fn new(root: &Path) -> Self {
        Self::at_commit(root, INSTALLED_COMMIT)
    }

    fn at_commit(root: &Path, commit: &str) -> Self {
        let (binary, data) = (root.join("bin/elastos"), root.join("data"));
        let descriptor = |bytes: &[u8]| serde_json::json!({ "sha256": sha256(bytes) });
        let platform = agent_conformance::report::release_platform();
        let release = serde_json::json!({ "payload": {
            "version": "2.0.1",
            "source": { "commit": commit },
            "platforms": { platform: {
                "binary": descriptor(b"installed runtime"),
                "components": descriptor(b"{\"capsules\":{}}") } } } })
        .to_string()
        .into_bytes();
        let head = serde_json::json!({ "payload": {
            "version": "2.0.1", "release_sha256": sha256(&release) } })
        .to_string();
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::create_dir_all(data.join("installation")).unwrap();
        fs::write(&binary, b"installed runtime").unwrap();
        fs::write(data.join("components.json"), b"{\"capsules\":{}}").unwrap();
        fs::write(data.join("installation/release-head.json"), head).unwrap();
        fs::write(data.join("installation/release.json"), &release).unwrap();
        Self {
            binary,
            data,
            release,
        }
    }

    /// The receipt a passing suite gets when this installed Runtime is given.
    fn receipt(&self) -> (agent_conformance::report::RunReport, Value) {
        let installed = agent_conformance::report::read_installed_runtime(
            &self.binary,
            &self.data,
            agent_conformance::report::release_platform(),
        );
        bound(Some(installed))
    }

    /// The same, for a suite that launched a Runtime with these bytes from the
    /// installed path.
    fn receipt_after_running(
        &self,
        runtime: &[u8],
    ) -> (agent_conformance::report::RunReport, Value) {
        self.receipt_after_launching(runtime, Some(&self.binary))
    }

    /// The same, for a suite that launched a Runtime with these bytes from
    /// `path`, or built its own Runtime when `path` is None.
    fn receipt_after_launching(
        &self,
        runtime: &[u8],
        path: Option<&Path>,
    ) -> (agent_conformance::report::RunReport, Value) {
        let installed = agent_conformance::report::read_installed_runtime(
            &self.binary,
            &self.data,
            agent_conformance::report::release_platform(),
        );
        let (mut observations, git) = synthetic(1, false);
        observations[0] = Observation::Native {
            role: "elastos".into(),
            sha256: sha256(runtime),
            path: path.map(|path| path.to_string_lossy().into_owned()),
        };
        // One line in the shape run.sh writes: the resolved path, the hash of
        // those bytes, and the answer the launch printed.
        let records: Vec<String> = path
            .map(|path| record_line(path, runtime))
            .into_iter()
            .collect();
        render(&observations, &records, git, Some(installed))
    }
}

/// One record line in the shape `run.sh` writes. Tests write their own file
/// and name it to the report: the library offers no writer.
fn record_line(path: &Path, bytes: &[u8]) -> String {
    format!(
        "path={} sha256={} answer=elastos 2.0.1",
        fs::canonicalize(path).unwrap().display(),
        sha256(bytes)
    )
}

fn bound(
    installed: Option<Result<agent_conformance::report::InstalledRuntime, Vec<String>>>,
) -> (agent_conformance::report::RunReport, Value) {
    let (observations, git) = synthetic(1, false);
    render(&observations, &[], git, installed)
}

fn render(
    observations: &[Observation],
    records: &[String],
    git: GitIdentity,
    installed: Option<Result<agent_conformance::report::InstalledRuntime, Vec<String>>>,
) -> (agent_conformance::report::RunReport, Value) {
    // The report reads the file `run.sh` wrote and never a test's output.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("launches");
    let text: String = records.iter().map(|record| record.clone() + "\n").collect();
    fs::write(&path, text).unwrap();
    render_record(
        observations,
        agent_conformance::report::LaunchRecord::read(&path),
        git,
        installed,
    )
}

fn render_record(
    observations: &[Observation],
    launch_record: agent_conformance::report::LaunchRecord,
    git: GitIdentity,
    installed: Option<Result<agent_conformance::report::InstalledRuntime, Vec<String>>>,
) -> (agent_conformance::report::RunReport, Value) {
    // The suite was told a named binary only when its Runtime identity names a
    // path; `run.sh` passes the variable through the environment in the same
    // way. A build records no path, so the row then sees no named binary.
    let named_runtime = observations
        .iter()
        .find_map(|observation| match observation {
            Observation::Native { role, path, .. } if role == "elastos" => path.as_ref(),
            _ => None,
        });
    let report = agent_conformance::report::render_bound_run(
        &format!("{LIVE}: test\n"),
        &output(observations),
        true,
        Ok(git),
        agent_conformance::report::Bound {
            reviews: None,
            reviews_file_failure: None,
            tree_check_failure: None,
            installed,
            launch_record,
            named_runtime: named_runtime.map(std::path::PathBuf::from),
        },
        Some(""),
    );
    let document = serde_json::from_slice(&report.receipt_bytes).unwrap();
    (report, document)
}

#[test]
fn receipt_records_a_matching_installed_runtime() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let (report, document) = fixture.receipt();
    assert!(report.table.contains("installed_runtime (A14) | PASS | "));
    assert_eq!(document["installed_runtime_status"], "matched");
    assert_eq!(
        document["installed_runtime_failures"],
        serde_json::json!([])
    );
    assert_eq!(
        document["installed_runtime"],
        serde_json::json!({
            "binary_path": fixture.binary.to_str().unwrap(),
            "version": "2.0.1",
            "platform": agent_conformance::report::release_platform(),
            "source_commit": INSTALLED_COMMIT,
            "release_sha256": sha256(&fixture.release),
            "binary_sha256": sha256(b"installed runtime"),
            "components_sha256": sha256(b"{\"capsules\":{}}"),
        })
    );
    // The row is part of the table the receipt hashes.
    assert_eq!(document["report"]["table"], report.table);
    assert_eq!(
        document["report"]["sha256"],
        sha256(report.table.as_bytes())
    );
    assert!(report.passed, "{:?}", report.failures);
    home.finish().unwrap();
}

#[test]
fn installed_rows_state_exactly_what_is_proven() {
    use agent_conformance::report::{
        INSTALLED_RUNTIME_BINARY_SCOPE, INSTALLED_RUNTIME_SCOPE, RUNTIME_DATA_FOLDER,
    };
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let (report, document) = fixture.receipt_after_running(b"installed runtime");
    assert!(
        report.table.contains(&format!(
            "installed_runtime (A14) | PASS | {INSTALLED_RUNTIME_SCOPE}\n"
        )),
        "{}",
        report.table
    );
    assert!(
        report.table.contains(&format!(
            "installed_runtime_ran (A14) | PASS | {INSTALLED_RUNTIME_BINARY_SCOPE}\n"
        )),
        "{}",
        report.table
    );
    // The receipt says which data folder the Runtime under test used.
    assert_eq!(document["runtime_data_folder"], RUNTIME_DATA_FOLDER);
    home.finish().unwrap();
}

#[test]
fn changed_installed_binary_fails_the_installed_runtime_row() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    fs::write(&fixture.binary, b"another runtime").unwrap();
    let (report, document) = fixture.receipt();
    assert_eq!(
        document["installed_runtime_failures"],
        serde_json::json!(["binary does not match the release"])
    );
    assert!(
        report.table.contains("installed_runtime (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(document["installed_runtime_status"], "unmatched");
    // An unmatched Runtime is not named: the receipt claims no release for it.
    assert_eq!(document["installed_runtime"], Value::Null);
    // Like review binding, this is its own row; the suite's result stays.
    assert!(report.passed, "{:?}", report.failures);
    assert_eq!(document["command_success"], true);
    home.finish().unwrap();
}

#[test]
fn installed_release_binds_to_the_repository_commit() {
    let home = ThrowawayHome::new().unwrap();
    let other = format!("{:040x}", 2);

    // The release names the commit the receipt records: the installed row passes.
    let fixture = InstalledFixture::new(&home.root().join("same"));
    let (report, document) = fixture.receipt();
    assert!(
        report.table.contains("installed_runtime (A14) | PASS | "),
        "{}",
        report.table
    );
    assert_eq!(document["repository"]["commit"], INSTALLED_COMMIT);
    assert_eq!(
        document["installed_runtime"]["source_commit"],
        INSTALLED_COMMIT
    );
    assert_eq!(
        document["installed_runtime_failures"],
        serde_json::json!([])
    );

    // A release of another commit fails the row and names both commits.
    let fixture = InstalledFixture::at_commit(&home.root().join("other"), &other);
    let (report, document) = fixture.receipt();
    assert_eq!(
        document["installed_runtime_failures"],
        serde_json::json!([format!(
            "release source commit {other} differs from repository commit {INSTALLED_COMMIT}"
        )])
    );
    assert!(
        report.table.contains("installed_runtime (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(document["installed_runtime_status"], "unmatched");
    assert_eq!(document["installed_runtime"], Value::Null);
    // Nothing matched is left for the launched-path row to compare.
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["no matched installed Runtime to compare"])
    );

    // Without a recorded repository commit there is nothing to bind to.
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    )
    .unwrap();
    assert_eq!(
        agent_conformance::report::release_commit_failures(&installed, None),
        ["no repository commit to bind the release source to"]
    );
    home.finish().unwrap();
}

#[test]
fn missing_release_record_fails_with_its_own_reason() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    fs::remove_file(fixture.data.join("installation/release.json")).unwrap();
    let (report, document) = fixture.receipt();
    assert_eq!(
        document["installed_runtime_failures"],
        serde_json::json!(["could not read release.json"])
    );
    assert!(report.table.contains("installed_runtime (A14) | FAIL | "));
    assert_eq!(document["installed_runtime_status"], "unmatched");
    assert_eq!(document["installed_runtime"], Value::Null);
    // Every unreadable file is named, and nothing is compared until all are read.
    fs::remove_file(&fixture.binary).unwrap();
    fs::remove_file(fixture.data.join("components.json")).unwrap();
    fs::remove_file(fixture.data.join("installation/release-head.json")).unwrap();
    assert_eq!(
        fixture.receipt().1["installed_runtime_failures"],
        serde_json::json!([
            "could not read components.json",
            "could not read release-head.json",
            "could not read release.json",
            "could not read the installed binary"
        ])
    );
    home.finish().unwrap();
}

#[test]
fn installed_files_are_not_read_through_a_link() {
    use std::os::unix::fs::symlink;
    let home = ThrowawayHome::new().unwrap();
    for (index, (file, name)) in [
        ("data/installation/release-head.json", "release-head.json"),
        ("data/installation/release.json", "release.json"),
        ("bin/elastos", "the installed binary"),
        ("data/components.json", "components.json"),
    ]
    .into_iter()
    .enumerate()
    {
        let root = home.root().join(format!("installed-{index}"));
        let fixture = InstalledFixture::new(&root);
        assert!(fixture
            .receipt()
            .0
            .table
            .contains("installed_runtime (A14) | PASS | "));
        // The same bytes, reached through a link at the installed name: the
        // hash chain would match if the link were followed.
        let (path, moved) = (root.join(file), root.join("moved"));
        fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        let (report, document) = fixture.receipt();
        assert_eq!(
            document["installed_runtime_failures"],
            serde_json::json!([format!("{name} is a symbolic link")])
        );
        assert!(
            report.table.contains("installed_runtime (A14) | FAIL | "),
            "{}",
            report.table
        );
        // A link whose target is missing is refused as a link too.
        fs::remove_file(&moved).unwrap();
        assert_eq!(
            fixture.receipt().1["installed_runtime_failures"],
            serde_json::json!([format!("{name} is a symbolic link")])
        );
        // A folder at the name is not a file to read.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert_eq!(
            fixture.receipt().1["installed_runtime_failures"],
            serde_json::json!([format!("{name} is not a regular file")])
        );
    }
    home.finish().unwrap();
}

fn names_installed_runtime(document: &Value, table: &str) -> bool {
    table.contains("installed_runtime")
        || document
            .as_object()
            .unwrap()
            .keys()
            .any(|key| key.starts_with("installed_runtime"))
}

#[test]
fn no_installed_runtime_leaves_the_receipt_unchanged() {
    let (report, document) = bound(None);
    assert!(
        !names_installed_runtime(&document, &report.table),
        "{document:#}"
    );
    let (_, git) = synthetic(1, false);
    assert_eq!(report.receipt_bytes, reviewed(git, None).0.receipt_bytes);
}

#[test]
fn receipt_without_an_installed_runtime_has_exactly_these_fields() {
    use agent_conformance::report::STAGED_BUNDLE_SCOPE;
    // The whole list, so a field added under any name shows up here.
    const FIELDS: [&str; 25] = [
        "app_worker_sha256",
        "build_only_probes",
        "cargo_success",
        "command_success",
        "description",
        "identity_status",
        "instance_grants_scope",
        "localhost_provider_sha256",
        "missing_or_invalid",
        "probes",
        "report",
        "repository",
        "review_binding_scope",
        "review_failures",
        "review_status",
        "reviews",
        "runtime_path",
        "runtime_sha256",
        "schema",
        "scope",
        "staged_bundle_failures",
        "staged_bundle_scope",
        "staged_bundle_status",
        "staged_bundles",
        "suite_outcome",
    ];
    let fields = |document: &Value| {
        let mut fields: Vec<String> = document.as_object().unwrap().keys().cloned().collect();
        fields.sort();
        fields
    };
    let (report, document) = bound(None);
    assert_eq!(fields(&document), FIELDS);
    assert_eq!(fields(&document["report"]), ["sha256", "table"]);
    let a14: Vec<_> = report
        .table
        .lines()
        .filter(|line| line.contains("(A14)"))
        .collect();
    assert_eq!(
        a14,
        [
            "versions_receipt (A14) | PASS",
            "review_binding (A14) | FAIL",
            &format!("staged_bundle (A14) | PASS | {STAGED_BUNDLE_SCOPE}"),
        ]
    );

    // A given installed Runtime adds its six fields and two rows, no more.
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let (report, document) = fixture.receipt();
    let mut with_installed = FIELDS.map(str::to_owned).to_vec();
    with_installed.extend(
        [
            "installed_runtime",
            "installed_runtime_failures",
            "installed_binary_launch_failures",
            "installed_binary_launch_status",
            "installed_runtime_status",
            "runtime_data_folder",
        ]
        .map(str::to_owned),
    );
    with_installed.sort();
    assert_eq!(fields(&document), with_installed);
    assert_eq!(
        report
            .table
            .lines()
            .filter(|line| line.contains("(A14)"))
            .count(),
        5
    );
    home.finish().unwrap();
}

#[test]
fn report_cli_reads_an_installed_runtime_only_when_given() {
    let home = ThrowawayHome::new().unwrap();
    // The report binds the release to the commit it reads from the repository.
    let commit = GitIdentity::read(&agent_conformance::build::repository())
        .unwrap()
        .commit;
    let fixture = InstalledFixture::at_commit(&home.root().join("installed"), &commit);
    let (mut observations, _) = synthetic(5, false);
    // A suite told a named binary prints its path with its hash; the report
    // reads the variable's value, as run.sh passes it, and the identity line.
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    let listed_path = home.root().join("list");
    let results_path = home.root().join("results");
    fs::write(&listed_path, format!("{LIVE}: test\n")).unwrap();
    fs::write(&results_path, output(&observations)).unwrap();
    let run = |receipt: &str, binary: bool, data: bool, record: Option<&Path>| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_report"));
        command
            .env_remove("AGENT_CONFORMANCE_REVIEWS")
            .env_remove("AGENT_CONFORMANCE_INSTALLED_BINARY")
            .env_remove("AGENT_CONFORMANCE_INSTALLED_DATA")
            .env_remove("AGENT_CONFORMANCE_RUNTIME_BINARY");
        if binary {
            command.env("AGENT_CONFORMANCE_INSTALLED_BINARY", &fixture.binary);
            command.env("AGENT_CONFORMANCE_RUNTIME_BINARY", &fixture.binary);
        }
        if data {
            command.env("AGENT_CONFORMANCE_INSTALLED_DATA", &fixture.data);
        }
        command
            .arg(&listed_path)
            .arg(&results_path)
            .arg("0")
            .arg(home.root().join(receipt));
        // The record is a command argument, as run.sh passes it, not an
        // environment value a test process could see.
        if let Some(record) = record {
            command.arg(record);
        }
        command.output().unwrap()
    };
    let result = run("matched.json", true, true, None);
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .contains("installed_runtime (A14) | PASS | "));
    let receipt = read_receipt(&home.root().join("matched.json"));
    assert_eq!(receipt["installed_runtime_status"], "matched");
    assert_eq!(
        receipt["installed_runtime"]["binary_sha256"],
        sha256(b"installed runtime")
    );
    assert_eq!(
        receipt["installed_runtime"]["release_sha256"],
        sha256(&fixture.release)
    );
    // The command named no record file, so the launch row has no evidence.
    assert_eq!(
        receipt["installed_binary_launch_failures"],
        serde_json::json!(["no launch record file"])
    );

    // The command reads the record from the file it is given, and passes the
    // row when that one record names the installed path and its hash.
    let record = home.root().join("launches");
    let installed_path = fs::canonicalize(&fixture.binary).unwrap();
    fs::write(
        &record,
        format!(
            "path={} sha256={} answer=elastos 2.0.1\n",
            installed_path.display(),
            sha256(b"installed runtime")
        ),
    )
    .unwrap();
    let result = run("launched.json", true, true, Some(&record));
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .contains("installed_runtime_ran (A14) | PASS | "));
    let receipt = read_receipt(&home.root().join("launched.json"));
    assert_eq!(
        receipt["installed_binary_launch_status"],
        "run_sh_launched_installed_path_hash_matched"
    );

    let result = run("absent.json", false, false, None);
    assert!(result.status.success(), "{result:?}");
    let table = String::from_utf8(result.stdout).unwrap();
    let receipt = read_receipt(&home.root().join("absent.json"));
    assert!(!names_installed_runtime(&receipt, &table), "{receipt:#}");

    // Half a location is a mistake in the command, not an absent Runtime.
    for (name, binary, data) in [("binary.json", true, false), ("data.json", false, true)] {
        let result = run(name, binary, data, None);
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(result.stderr).unwrap(),
            "versions receipt failure: an installed Runtime needs both its binary and its data folder\n"
        );
        assert!(!home.root().join(name).exists());
    }

    fs::write(&fixture.binary, b"another runtime").unwrap();
    let result = run("unmatched.json", true, true, None);
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .contains("installed_runtime (A14) | FAIL | "));
    let receipt = read_receipt(&home.root().join("unmatched.json"));
    assert_eq!(receipt["installed_runtime_status"], "unmatched");
    assert_eq!(
        receipt["installed_runtime_failures"],
        serde_json::json!(["binary does not match the release"])
    );
    home.finish().unwrap();
}

#[test]
fn receipt_says_whether_the_suite_launched_the_installed_path() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let (report, document) = fixture.receipt_after_running(b"installed runtime");
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | PASS | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_status"],
        "run_sh_launched_installed_path_hash_matched"
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([])
    );
    assert_eq!(
        document["runtime_sha256"],
        document["installed_runtime"]["binary_sha256"]
    );

    // A suite that launched the installed path with other bytes: the installed
    // chain still matches, and this row alone says so, naming both hashes. The
    // suite's own identity names the same bytes, so it is named as well.
    let (report, document) = fixture.receipt_after_running(b"checkout runtime");
    assert!(report.table.contains("installed_runtime (A14) | PASS | "));
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([
            format!(
                "run.sh launched a Runtime with SHA-256 {}, installed binary is {}",
                sha256(b"checkout runtime"),
                sha256(b"installed runtime")
            ),
            format!(
                "the suite recorded Runtime SHA-256 {}, installed binary is {}",
                sha256(b"checkout runtime"),
                sha256(b"installed runtime")
            )
        ])
    );
    assert!(report
        .table
        .contains("installed_runtime_ran (A14) | FAIL | "));
    assert_eq!(
        document["installed_binary_launch_status"],
        "not_run_sh_launched_installed_path_hash_matched"
    );
    // Its own row: the suite's result stays.
    assert_eq!(document["command_success"], true);

    // An installed Runtime whose chain does not match gives nothing to compare.
    fs::write(&fixture.binary, b"another runtime").unwrap();
    let (report, document) = fixture.receipt_after_running(b"another runtime");
    assert!(report
        .table
        .contains("installed_runtime_ran (A14) | FAIL | "));
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["no matched installed Runtime to compare"])
    );
    home.finish().unwrap();
}

#[test]
fn installed_path_row_needs_the_named_installed_path() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));

    // A checkout build with the installed bytes records no launch: the row
    // fails even though the hashes match, because no launch was recorded, and
    // because the suite was told no named binary and recorded no path.
    let (report, document) = fixture.receipt_after_launching(b"installed runtime", None);
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([
            "run.sh wrote no launch record for the installed path",
            "the suite recorded no named Runtime path; it built its own Runtime",
            "the suite was not told to launch a named binary (AGENT_CONFORMANCE_RUNTIME_BINARY unset); it builds the checkout, so its launches are not the installed binary"
        ])
    );
    assert_eq!(
        document["installed_binary_launch_status"],
        "not_run_sh_launched_installed_path_hash_matched"
    );

    // A named path that is not the installed path fails, naming both paths in
    // the launch record and in the suite's own identity.
    let other = fixture.binary.with_file_name("other-elastos");
    fs::write(&other, b"installed runtime").unwrap();
    let (report, document) = fixture.receipt_after_launching(b"installed runtime", Some(&other));
    assert!(report.table.contains("installed_runtime (A14) | PASS | "));
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    let (other_path, installed_path) = (
        fs::canonicalize(&other).unwrap(),
        fs::canonicalize(&fixture.binary).unwrap(),
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([
            format!(
                "run.sh launched {}, not the installed binary {}",
                other_path.display(),
                installed_path.display()
            ),
            format!(
                "the suite recorded Runtime path {}, not the installed binary {}",
                other_path.display(),
                installed_path.display()
            ),
            format!(
                "the suite was told to launch {}, not the installed binary {}",
                other_path.display(),
                installed_path.display()
            )
        ])
    );
    home.finish().unwrap();
}

#[test]
fn the_installed_path_row_reads_the_suites_named_runtime() {
    use agent_conformance::report::{render_bound_run, Bound, LaunchRecord};
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    );
    let directory = tempfile::tempdir().unwrap();
    let record = directory.path().join("launches");
    fs::write(
        &record,
        record_line(&fixture.binary, b"installed runtime") + "\n",
    )
    .unwrap();
    let (observations, git) = synthetic(1, false);
    let path = fixture.binary.to_string_lossy().into_owned();
    let render = |named: Option<&Path>, bytes: &[u8]| {
        let mut named_observations = observations.clone();
        named_observations[0] = Observation::Native {
            role: "elastos".into(),
            sha256: sha256(bytes),
            path: Some(path.clone()),
        };
        let report = render_bound_run(
            &format!("{LIVE}: test\n"),
            &output(&named_observations),
            true,
            Ok(git.clone()),
            Bound {
                reviews: None,
                reviews_file_failure: None,
                tree_check_failure: None,
                installed: Some(installed.clone()),
                launch_record: LaunchRecord::read(&record),
                named_runtime: named.map(Path::to_path_buf),
            },
            Some(""),
        );
        let document: Value = serde_json::from_slice(&report.receipt_bytes).unwrap();
        (report, document)
    };

    // A named path that resolves to the installed binary, and the installed
    // bytes: the row passes, and the receipt keeps the suite's path beside the
    // hash the row compares.
    let (report, document) = render(Some(&fixture.binary), b"installed runtime");
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | PASS | "),
        "{}",
        report.table
    );
    assert_eq!(document["runtime_path"], serde_json::json!(path));
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([])
    );

    // The suite was told no binary: it builds the checkout, so the row fails
    // even though the identity and the record agree with the installed bytes.
    let (report, document) = render(None, b"installed runtime");
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([
            "the suite was not told to launch a named binary (AGENT_CONFORMANCE_RUNTIME_BINARY unset); it builds the checkout, so its launches are not the installed binary"
        ])
    );

    // The suite's identity names the installed path with other bytes: the row
    // fails, naming both hashes.
    let (report, document) = render(Some(&fixture.binary), b"checkout runtime");
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!([format!(
            "the suite recorded Runtime SHA-256 {}, installed binary is {}",
            sha256(b"checkout runtime"),
            sha256(b"installed runtime")
        )])
    );
    assert_eq!(
        document["runtime_sha256"],
        serde_json::json!(sha256(b"checkout runtime"))
    );
    home.finish().unwrap();
}

#[test]
fn two_runtime_hashes_do_not_show_the_installed_path_was_launched() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = || {
        agent_conformance::report::read_installed_runtime(
            &fixture.binary,
            &fixture.data,
            agent_conformance::report::release_platform(),
        )
    };
    let (observations, git) = synthetic(1, false);
    let elastos = |bytes: &[u8]| Observation::Native {
        role: "elastos".into(),
        sha256: sha256(bytes),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    let launch = |bytes: &[u8]| record_line(&fixture.binary, bytes);
    let ran = |first: &[u8], second: &[u8], records: &[String]| {
        let mut both = observations.clone();
        both[0] = elastos(first);
        both.push(elastos(second));
        render(&both, records, git.clone(), Some(installed()))
    };
    // Whichever hash the identity lines name first, the installed one or the
    // other, two identity lines are no launch evidence. The identity the
    // receipt keeps is the first one, so it also names that hash when it is
    // not the installed binary's.
    for (first, second) in [
        (&b"installed runtime"[..], &b"another runtime"[..]),
        (b"another runtime", b"installed runtime"),
    ] {
        let (report, document) = ran(first, second, &[]);
        assert!(report.table.contains("installed_runtime (A14) | PASS | "));
        assert!(
            report
                .table
                .contains("installed_runtime_ran (A14) | FAIL | "),
            "{}",
            report.table
        );
        let mut expected = vec!["run.sh wrote no launch record for the installed path".to_owned()];
        if first != b"installed runtime".as_slice() {
            expected.push(format!(
                "the suite recorded Runtime SHA-256 {}, installed binary is {}",
                sha256(first),
                sha256(b"installed runtime")
            ));
        }
        expected.push(
            "the suite recorded conflicting Runtime identities; not every one names the installed binary"
                .to_owned(),
        );
        assert_eq!(
            document["installed_binary_launch_failures"],
            serde_json::to_value(&expected).unwrap()
        );
        assert_eq!(
            document["installed_binary_launch_status"],
            "not_run_sh_launched_installed_path_hash_matched"
        );
        assert!(report.table.contains("versions_receipt (A14) | FAIL\n"));
        assert_eq!(
            document["missing_or_invalid"],
            serde_json::json!(["conflicting elastos SHA-256"])
        );
    }
    // The same hash named twice is one hash, and a launch record for the
    // installed path is what the row reads.
    let (report, document) = ran(
        b"installed runtime",
        b"installed runtime",
        &[launch(b"installed runtime")],
    );
    assert!(report
        .table
        .contains("installed_runtime_ran (A14) | PASS | "));
    assert_eq!(document["missing_or_invalid"], serde_json::json!([]));
    home.finish().unwrap();
}

#[test]
fn a_suite_without_a_launch_record_did_not_launch_the_installed_path() {
    use agent_conformance::report::installed_binary_launched_failures;
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    )
    .unwrap();
    assert_eq!(
        installed_binary_launched_failures(
            &agent_conformance::report::LaunchRecord::read(&home.root().join("absent-record")),
            Some(&installed)
        ),
        ["could not read the launch record file"]
    );
    // An empty file is a run.sh run that wrote no record: no evidence.
    let empty = home.root().join("empty-record");
    fs::write(&empty, b"").unwrap();
    assert_eq!(
        installed_binary_launched_failures(
            &agent_conformance::report::LaunchRecord::read(&empty),
            Some(&installed)
        ),
        ["run.sh wrote no launch record for the installed path"]
    );
    let record = home.root().join("launches");
    fs::write(
        &record,
        format!("{}\n", record_line(&fixture.binary, b"installed runtime")),
    )
    .unwrap();
    assert!(installed_binary_launched_failures(
        &agent_conformance::report::LaunchRecord::read(&record),
        Some(&installed)
    )
    .is_empty());
    home.finish().unwrap();
}

#[test]
fn an_identity_line_without_a_launch_record_is_no_launch() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    );
    let (mut observations, git) = synthetic(1, false);
    // The identity line names the installed path and its hash, but the harness
    // never started it: this line is printed when the binary is named.
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    let (report, document) = render(&observations, &[], git, Some(installed));
    assert!(report.table.contains("installed_runtime (A14) | PASS | "));
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["run.sh wrote no launch record for the installed path"])
    );
    assert_eq!(
        document["installed_binary_launch_status"],
        "not_run_sh_launched_installed_path_hash_matched"
    );
    home.finish().unwrap();
}

#[test]
fn a_malformed_launch_record_fails_the_installed_path_row() {
    use agent_conformance::report::LaunchRecord;
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    );
    let (mut observations, git) = synthetic(1, false);
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    // A record file the harness could not have written is no evidence, even
    // when it carries text shaped like a launch.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("launches");
    fs::write(&path, b"runtime launched: path=/tmp/elastos sha256=nope\n").unwrap();
    let (report, document) = render_record(
        &observations,
        LaunchRecord::read(&path),
        git,
        Some(installed),
    );
    assert!(report.table.contains("installed_runtime (A14) | PASS | "));
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["malformed launch record"])
    );
    assert_eq!(
        document["installed_binary_launch_status"],
        "not_run_sh_launched_installed_path_hash_matched"
    );
    assert!(report.table.contains("versions_receipt (A14) | PASS\n"));
    home.finish().unwrap();
}

#[test]
fn test_output_that_looks_like_a_launch_is_not_launch_evidence() {
    use agent_conformance::report::{Bound, LaunchRecord};
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    );
    let (mut observations, git) = synthetic(1, false);
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    let launch = record_line(&fixture.binary, b"installed runtime");
    // A test prints exactly the record run.sh would write, but the record file
    // stays empty: only the file is launch evidence, so the row fails.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("launches");
    fs::write(&path, b"").unwrap();
    let output = output(&observations) + &(launch + "\n");
    let report = agent_conformance::report::render_bound_run(
        &format!("{LIVE}: test\n"),
        &output,
        true,
        Ok(git),
        Bound {
            reviews: None,
            reviews_file_failure: None,
            tree_check_failure: None,
            installed: Some(installed),
            launch_record: LaunchRecord::read(&path),
            named_runtime: Some(fixture.binary.clone()),
        },
        Some(""),
    );
    let document: Value = serde_json::from_slice(&report.receipt_bytes).unwrap();
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["run.sh wrote no launch record for the installed path"])
    );
    assert!(report.table.contains("versions_receipt (A14) | PASS\n"));
    home.finish().unwrap();
}

#[test]
fn a_run_without_a_launch_record_file_has_no_launch_evidence() {
    use agent_conformance::report::LaunchRecord;
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    );
    let (mut observations, git) = synthetic(1, false);
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    let (report, document) =
        render_record(&observations, LaunchRecord::Missing, git, Some(installed));
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["no launch record file"])
    );
    assert_eq!(
        document["installed_binary_launch_status"],
        "not_run_sh_launched_installed_path_hash_matched"
    );
    home.finish().unwrap();
}

#[test]
fn two_launch_records_are_not_evidence() {
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = agent_conformance::report::read_installed_runtime(
        &fixture.binary,
        &fixture.data,
        agent_conformance::report::release_platform(),
    );
    let (mut observations, git) = synthetic(1, false);
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    // run.sh writes exactly one record. A file with two, even two for the
    // installed path and hash, is not that file.
    let (report, document) = render(
        &observations,
        &[
            record_line(&fixture.binary, b"installed runtime"),
            record_line(&fixture.binary, b"installed runtime"),
        ],
        git,
        Some(installed),
    );
    assert!(
        report
            .table
            .contains("installed_runtime_ran (A14) | FAIL | "),
        "{}",
        report.table
    );
    assert_eq!(
        document["installed_binary_launch_failures"],
        serde_json::json!(["run.sh wrote 2 launch records; exactly one is required"])
    );
    home.finish().unwrap();
}

#[test]
fn receipt_names_the_staged_bundles_and_calls_them_staged() {
    use agent_conformance::report::STAGED_BUNDLE_SCOPE;
    let (observations, git) = synthetic(1, false);
    let (report, document) = render(&observations, &[], git.clone(), None);
    assert!(
        report.table.contains(&format!(
            "staged_bundle (A14) | PASS | {STAGED_BUNDLE_SCOPE}\n"
        )),
        "{}",
        report.table
    );
    assert!(STAGED_BUNDLE_SCOPE.contains("not an installed bundle"));
    assert_eq!(document["staged_bundle_status"], "recorded");
    assert_eq!(document["staged_bundle_failures"], serde_json::json!([]));
    assert_eq!(
        document["staged_bundles"],
        serde_json::json!([synthetic_bundle_cid(&[1, 4])])
    );
    assert_eq!(document["staged_bundle_scope"], STAGED_BUNDLE_SCOPE);

    // A bundle that was built and never launched is not a staged bundle the
    // suite ran.
    let built_only: Vec<_> = observations
        .into_iter()
        .map(|observation| match observation {
            Observation::Launched { probe } => Observation::BuildOnly { probe },
            other => other,
        })
        .collect();
    let (report, document) = render(&built_only, &[], git, None);
    assert!(report.table.contains(&format!(
        "staged_bundle (A14) | FAIL | {STAGED_BUNDLE_SCOPE}\n"
    )));
    assert_eq!(document["staged_bundle_status"], "missing");
    assert_eq!(
        document["staged_bundle_failures"],
        serde_json::json!(["suite launched no staged bundle"])
    );
    assert_eq!(document["staged_bundles"], serde_json::json!([]));
}

#[test]
fn a14_rows_pass_only_when_every_row_is_present_and_passes() {
    use agent_conformance::report::a14_rows;
    let home = ThrowawayHome::new().unwrap();
    let fixture = InstalledFixture::new(&home.root().join("installed"));
    let installed = || {
        agent_conformance::report::read_installed_runtime(
            &fixture.binary,
            &fixture.data,
            agent_conformance::report::release_platform(),
        )
    };
    let (mut observations, git) = synthetic(1, false);
    observations[0] = Observation::Native {
        role: "elastos".into(),
        sha256: sha256(b"installed runtime"),
        path: Some(fixture.binary.to_string_lossy().into_owned()),
    };
    let reviews = [
        review("codex", "pass", &git.commit),
        review("claude", "pass", &git.commit),
    ];
    let directory = tempfile::tempdir().unwrap();
    let record_path = directory.path().join("launches");
    fs::write(
        &record_path,
        record_line(&fixture.binary, b"installed runtime") + "\n",
    )
    .unwrap();
    let evidence = output(&observations);
    let receipt = |reviews, installed| {
        agent_conformance::report::render_bound_run(
            &format!("{LIVE}: test\n"),
            &evidence,
            true,
            Ok(git.clone()),
            agent_conformance::report::Bound {
                reviews,
                reviews_file_failure: None,
                tree_check_failure: None,
                installed,
                launch_record: agent_conformance::report::LaunchRecord::read(&record_path),
                named_runtime: Some(fixture.binary.clone()),
            },
            Some(""),
        )
        .receipt_bytes
    };
    let grades = |receipt: &[u8]| -> Vec<(&str, bool, Vec<String>)> {
        a14_rows(receipt)
            .unwrap()
            .into_iter()
            .map(|row| (row.name, row.passed, row.reasons))
            .collect()
    };
    let all = receipt(Some(&reviews[..]), Some(installed()));
    assert_eq!(
        grades(&all),
        [
            ("versions_receipt", true, vec![]),
            ("review_binding", true, vec![]),
            ("staged_bundle", true, vec![]),
            ("installed_runtime", true, vec![]),
            ("installed_runtime_ran", true, vec![]),
        ]
    );
    // No review and no installed Runtime: three rows fail, two as missing.
    assert_eq!(
        grades(&receipt(None, None))[1..],
        [
            ("review_binding", false, vec!["missing review".to_owned()]),
            ("staged_bundle", true, vec![]),
            (
                "installed_runtime",
                false,
                vec!["row missing from the receipt".to_owned()]
            ),
            (
                "installed_runtime_ran",
                false,
                vec!["row missing from the receipt".to_owned()]
            ),
        ]
    );
    // A table edited after the receipt was written is refused outright.
    let edited = String::from_utf8(receipt(None, Some(installed())))
        .unwrap()
        .replace("review_binding (A14) | FAIL", "review_binding (A14) | PASS");
    assert_eq!(
        a14_rows(edited.as_bytes()),
        Err("receipt table does not match its recorded hash".into())
    );
    assert_eq!(a14_rows(b"{"), Err("malformed receipt".into()));

    // The report tool prints the same rows and fails unless all pass.
    let check = |name: &str, bytes: &[u8]| {
        let path = home.root().join(name);
        fs::write(&path, bytes).unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_report"))
            .arg("--a14")
            .arg(path)
            .output()
            .unwrap()
    };
    let passed = check("all.json", &all);
    assert!(passed.status.success(), "{passed:?}");
    assert_eq!(
        String::from_utf8(passed.stdout).unwrap(),
        "versions_receipt (A14) | PASS\nreview_binding (A14) | PASS\nstaged_bundle (A14) | PASS\ninstalled_runtime (A14) | PASS\ninstalled_runtime_ran (A14) | PASS\n"
    );
    fs::write(&fixture.binary, b"another runtime").unwrap();
    let failed = check(
        "changed.json",
        &receipt(Some(&reviews[..]), Some(installed())),
    );
    assert_eq!(failed.status.code(), Some(1));
    let printed = String::from_utf8(failed.stdout).unwrap();
    assert!(
        printed.contains("installed_runtime (A14) | FAIL | binary does not match the release\n"),
        "{printed}"
    );
    assert!(printed.contains(
        "installed_runtime_ran (A14) | FAIL | no matched installed Runtime to compare\n"
    ));
    home.finish().unwrap();
}

#[test]
fn a14_row_passes_only_when_it_appears_once_and_reads_pass() {
    use agent_conformance::report::a14_rows;
    const ROWS: [&str; 5] = [
        "versions_receipt",
        "review_binding",
        "staged_bundle",
        "installed_runtime",
        "installed_runtime_ran",
    ];
    // A receipt holding exactly these table lines, with the hash that matches.
    let receipt = |lines: &[String]| {
        let table: String = lines.iter().map(|line| format!("{line}\n")).collect();
        serde_json::to_vec(&serde_json::json!({
            "report": { "table": table, "sha256": sha256(table.as_bytes()) }
        }))
        .unwrap()
    };
    let row = |name: &str, grade: &str| format!("{name} (A14) | {grade}");
    let five: Vec<String> = ROWS.iter().map(|name| row(name, "PASS")).collect();
    let passing = |lines: &[String]| -> Vec<bool> {
        a14_rows(&receipt(lines))
            .unwrap()
            .into_iter()
            .map(|row| row.passed)
            .collect()
    };
    assert_eq!(passing(&five), [true; 5]);
    // A note after the grade is not part of the grade.
    let mut noted = five.clone();
    noted[2] = row(ROWS[2], "PASS | lab CID of each staged bundle");
    assert_eq!(passing(&noted), [true; 5]);

    let home = ThrowawayHome::new().unwrap();
    let exit = |name: &str, lines: &[String]| {
        let path = home.root().join(name);
        fs::write(&path, receipt(lines)).unwrap();
        std::process::Command::new(env!("CARGO_BIN_EXE_report"))
            .arg("--a14")
            .arg(path)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(exit("five.json", &five), Some(0));
    for (index, name) in ROWS.into_iter().enumerate() {
        let only_this_fails: Vec<bool> = (0..5).map(|other| other != index).collect();
        // The same row twice, wherever the second copy sits and whatever
        // either copy says.
        for (first, second) in [("PASS", "PASS"), ("PASS", "FAIL"), ("FAIL", "PASS")] {
            let mut twice = five.clone();
            twice[index] = row(name, first);
            for at in [0, index + 1, 5] {
                let mut lines = twice.clone();
                lines.insert(at, row(name, second));
                assert_eq!(passing(&lines), only_this_fails, "{lines:?}");
                let rows = a14_rows(&receipt(&lines)).unwrap();
                assert_eq!(
                    rows[index].reasons,
                    ["row appears more than once in the receipt"]
                );
            }
        }
        let mut twice = five.clone();
        twice.push(row(name, "PASS"));
        assert_eq!(exit(&format!("twice-{index}.json"), &twice), Some(1));
        // Any grade that is not exactly PASS.
        for grade in [
            "",
            "pass",
            "PASSED",
            "PASS ",
            " PASS",
            "PASS|",
            "OK",
            "BLOCKED (RT3)",
            "SKIPPED (no reason)",
            "FAIL",
        ] {
            let mut lines = five.clone();
            lines[index] = row(name, grade);
            assert_eq!(passing(&lines), only_this_fails, "{lines:?}");
            let rows = a14_rows(&receipt(&lines)).unwrap();
            assert_eq!(rows[index].reasons, ["receipt gives no reason"]);
        }
        let mut unknown = five.clone();
        unknown[index] = row(name, "PASSED");
        assert_eq!(exit(&format!("unknown-{index}.json"), &unknown), Some(1));
    }
    home.finish().unwrap();
}

#[test]
fn demo_gates_hold_with_a_stub_suite() {
    // The cases and what each must say are in the script. It builds a stand-in
    // checkout and a stand-in installed Runtime under a fresh folder, and names
    // every path it uses, so no real installation is read or written.
    let root = tempfile::tempdir().unwrap();
    let lane = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = std::process::Command::new("bash")
        .arg(lane.join("tests/demo-gates.sh"))
        .arg(root.path().join("gates"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{:?} {:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "demo-gates: every case holds\n"
    );
}
