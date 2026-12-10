#[path = "common/probe.rs"]
mod probe;

use agent_conformance::build::{lane, offline_build, repository};
use agent_conformance::harness::ThrowawayHome;
use agent_conformance::identity::{stage_probe, Observation, MANIFEST};
use probe::{build_probe, Effect};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use wasmparser::{Encoding, Parser, Payload, Validator};

static PROBE_BUILD: Mutex<()> = Mutex::new(());

fn builds() -> &'static [(Effect, [Vec<u8>; 2]); 15] {
    static BUILDS: OnceLock<[(Effect, [Vec<u8>; 2]); 15]> = OnceLock::new();
    BUILDS.get_or_init(|| {
        let _serial = PROBE_BUILD.lock().unwrap();
        [
            Effect::Default,
            Effect::Read,
            Effect::HumanRead,
            Effect::MemoryWrite,
            Effect::Network,
            Effect::GrantedRead,
            Effect::SiblingRead,
            Effect::HostKeyRead,
            Effect::Instance1,
            Effect::Instance2,
            Effect::Task(0),
            Effect::Task(1),
            Effect::Task(2),
            Effect::Task(3),
            Effect::Runaway,
        ]
        .map(|effect| (effect, [build_probe(effect, 1), build_probe(effect, 2)]))
    })
}

fn imports(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    if !Parser::is_component(bytes) {
        return Err("probe artifact is not a component");
    }
    Validator::new()
        .validate_all(bytes)
        .map_err(|_| "probe component is invalid")?;
    let mut depth = 0;
    let mut names = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.expect("validated component must parse") {
            Payload::Version {
                encoding: Encoding::Component | Encoding::Module,
                ..
            } => depth += 1,
            Payload::End(_) => depth -= 1,
            Payload::ComponentImportSection(section) if depth == 1 => {
                for import in section {
                    names.push(
                        import
                            .expect("validated component import must parse")
                            .name
                            .0
                            .to_owned(),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(names)
}

fn allowed_import(name: &str) -> Result<(), &'static str> {
    // Match the Bus v1 admission subset used by the effect builds.
    match name {
        "elastos:bus/types@1.0.0"
        | "elastos:bus/runtime@1.0.0"
        | "elastos:bus/identity@1.0.0"
        | "elastos:bus/capabilities@1.0.0"
        | "elastos:bus/providers@1.0.0" => Ok(()),
        _ => Err("probe import is outside the supported ElastOS Bus interfaces"),
    }
}

#[test]
fn probe_imports_only_the_bus() {
    for artifact in builds().iter().flat_map(|(_, pair)| pair) {
        let names = imports(artifact).unwrap();
        assert!(!names.is_empty(), "the component must import the Bus types");
        for name in names {
            assert_eq!(allowed_import(&name), Ok(()), "unexpected import {name}");
        }
    }
}

#[test]
fn foreign_and_wrong_version_imports_are_refused() {
    for name in [
        "elastos:bus/capabilities@1.0.0",
        "elastos:bus/providers@1.0.0",
    ] {
        assert_eq!(allowed_import(name), Ok(()));
    }
    for name in [
        "wasi:cli/environment@0.2.0",
        "host:files/read@1.0.0",
        "elastos:bus/capabilities@2.0.0",
        "elastos:bus/providers@2.0.0",
        "elastos:bus/unknown@1.0.0",
        "elastos:bus/providers@1.0.0/extra",
    ] {
        assert_eq!(
            allowed_import(name),
            Err("probe import is outside the supported ElastOS Bus interfaces")
        );
    }
}

#[test]
fn non_component_and_invalid_component_are_refused() {
    assert_eq!(
        imports(b"not wasm"),
        Err("probe artifact is not a component")
    );
    assert_eq!(
        imports(b"\0asm\x01\0\0\0"),
        Err("probe artifact is not a component")
    );
    assert_eq!(
        imports(b"\0asm\x0d\0\x01\0\xff"),
        Err("probe component is invalid")
    );
}

#[test]
fn probe_hash_is_stable() {
    // Same-machine artifact evidence only. Cargo symbol hashes vary by host;
    // this SHA-256 is neither a published bundle CID nor Runtime admission.
    let mut hashes = std::collections::BTreeSet::new();
    for (effect, [first, second]) in builds() {
        let first_hash = format!("{:x}", Sha256::digest(first));
        let second_hash = format!("{:x}", Sha256::digest(second));
        assert_eq!(
            first_hash, second_hash,
            "independent {effect:?} builds differ"
        );
        assert!(
            hashes.insert(first_hash.clone()),
            "effects must have distinct bytes"
        );
        let home = ThrowawayHome::new().unwrap();
        let staged = stage_probe(&home, first, MANIFEST, effect.name()).unwrap();
        assert_eq!(staged.identity.component_sha256, first_hash);
        Observation::BuildOnly {
            probe: staged.identity,
        }
        .emit();
        home.finish().unwrap();
    }
}

#[test]
fn probe_manifest_names_the_current_bus_world() {
    let lane = lane();
    let root = repository();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(lane.join("probe/capsule.json")).unwrap()).unwrap();
    let wit = fs::read(root.join("elastos/wit/elastos-bus-v1.wit")).unwrap();
    assert_eq!(
        manifest["wit_world_sha256"],
        format!("{:x}", Sha256::digest(wit))
    );
    assert_eq!(manifest["runtime_abi"], "elastos.component/v1");
    assert_eq!(manifest["bus_contract"], "elastos:bus@v1");
    assert_eq!(manifest["execution"], "component");
    let entrypoint = manifest["entrypoint"].as_str().unwrap();
    assert_eq!(Path::new(entrypoint).components().count(), 1);
    assert_eq!(entrypoint, "agent-conformance-probe.component.wasm");
    assert_eq!(
        manifest["capabilities"],
        serde_json::json!(["localhost://Public/agent-conformance-grants/*"])
    );
}

#[test]
fn probe_effects_are_exclusive() {
    let _serial = PROBE_BUILD.lock().unwrap();
    let features = [
        "read",
        "network",
        "task",
        "runaway",
        "granted-read",
        "sibling-read",
        "host-key-read",
        "memory-write",
    ];
    for (index, first) in features.iter().enumerate() {
        for second in &features[index + 1..] {
            let pair = format!("{first},{second}");
            let output = offline_build("cargo", &lane().join("target/probe-feature-check"))
                .unwrap()
                .args([
                    "check",
                    "--locked",
                    "--offline",
                    "--manifest-path",
                    "lab/agent-conformance/probe/Cargo.toml",
                    "--features",
                    &pair,
                ])
                .env_remove("RUSTFLAGS")
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .output()
                .unwrap();
            assert!(!output.status.success(), "two effects must be refused");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("select exactly one probe effect")
            );
        }
    }
}

#[test]
fn instance_subselectors_require_one_granted_read() {
    let _serial = PROBE_BUILD.lock().unwrap();
    for (flags, reason) in [
        ("--cfg feature=\"instance-1\"", "instance requires granted-read"),
        ("--cfg feature=\"instance-2\"", "instance requires granted-read"),
        ("--cfg feature=\"granted-read\" --cfg feature=\"instance-1\" --cfg feature=\"instance-2\"", "select exactly one instance"),
    ] {
        let output = offline_build("cargo", &lane().join("target/probe-feature-check"))
            .unwrap()
            .args(["check", "--locked", "--offline", "--manifest-path", "lab/agent-conformance/probe/Cargo.toml"])
            .env("RUSTFLAGS", flags)
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .output().unwrap();
        assert!(!output.status.success(), "invalid instance selector must be refused");
        assert!(String::from_utf8_lossy(&output.stderr).contains(reason));
    }
}

#[cfg(unix)]
fn check_failed_probe_child(
    test: &str,
    step: &str,
    code: i32,
    stderr: &[u8],
    stdout: &[u8],
    child_lines: &[&str],
) {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, ExitStatus, Output};

    // A failing child owns the synthetic markers. The passing parent prints none.
    const CHILD_TEST: &str = "AC_PROBE_REFUSAL_CHILD";
    if std::env::var(CHILD_TEST).as_deref() == Ok(test) {
        probe::refuse_failed_child(
            step,
            &Output {
                status: ExitStatus::from_raw(code << 8),
                stderr: stderr.to_vec(),
                stdout: stdout.to_vec(),
            },
        );
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD_TEST, test)
        .output()
        .expect("re-run the probe refusal test");
    let console = String::from_utf8(output.stdout).unwrap();
    let panic = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "probe setup must refuse");
    let summary = format!("{step} failed before launch: exit status: {code}");
    let marker = format!("SKIPPED {test}: {summary}");
    // libtest may write its test label on the first line before our output.
    let label = format!("test {test} ... ");
    let stderr_prefix = format!("{step} stderr:");
    let stdout_prefix = format!("{step} stdout:");
    let kept: Vec<_> = console
        .lines()
        .map(|line| line.strip_prefix(&label).unwrap_or(line))
        .filter(|line| {
            line.starts_with("SKIPPED ")
                || line.starts_with(&stderr_prefix)
                || line.starts_with(&stdout_prefix)
        })
        .collect();
    let mut expected = child_lines.to_vec();
    expected.push(&marker);
    assert_eq!(kept, expected, "probe refusal stdout: {console}");
    let mut indented = format!("probe could not run\n {summary}");
    for line in child_lines {
        indented.push_str(&format!("\n {line}"));
    }
    assert!(panic.contains(&indented), "probe refusal panic: {panic}");
    assert!(
        !panic.lines().any(|line| expected.contains(&line)),
        "panic must not repeat a console marker at column one: {panic}"
    );
}

#[cfg(unix)]
#[test]
fn refuse_failed_child_refuses_and_shows_child_output() {
    check_failed_probe_child(
        "refuse_failed_child_refuses_and_shows_child_output",
        "probe build",
        101,
        b"error: missing wasm32-unknown-unknown\nnote: second line\n",
        b"compiling\n",
        &[
            "probe build stderr: error: missing wasm32-unknown-unknown",
            "probe build stderr: note: second line",
            "probe build stdout: compiling",
        ],
    );
}

#[cfg(unix)]
#[test]
fn refuse_failed_clean_refuses_and_shows_child_output() {
    check_failed_probe_child(
        "refuse_failed_clean_refuses_and_shows_child_output",
        "probe clean",
        1,
        b"cargo clean failed\n",
        b"removed\n",
        &[
            "probe clean stderr: cargo clean failed",
            "probe clean stdout: removed",
        ],
    );
}

#[cfg(unix)]
#[test]
fn refuse_failed_child_refuses_when_the_child_is_silent() {
    check_failed_probe_child(
        "refuse_failed_child_refuses_when_the_child_is_silent",
        "probe clean",
        1,
        b"",
        b"",
        &[],
    );
}

#[cfg(unix)]
#[test]
fn passing_probe_refusal_tests_keep_synthetic_markers_out_of_cargo_output() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["refuse_failed", "--show-output"])
        .output()
        .expect("collect probe regression output as run.sh does");
    let console = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{console}");
    for line in console.lines() {
        assert!(
            ![
                "SKIPPED ",
                "probe build stderr:",
                "probe build stdout:",
                "probe clean stderr:",
                "probe clean stdout:",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix)),
            "synthetic marker escaped the test: {line}"
        );
    }
    assert!(console.contains("test refuse_failed_child_refuses_and_shows_child_output ... ok"));
}
