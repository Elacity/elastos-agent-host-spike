//! One component build path. Callers serialize builds: the script writes one entrypoint.

use agent_conformance::build::{lane, offline_build, repository};
use std::fs;

#[derive(Clone, Copy, Debug)]
pub enum Effect {
    Default,
    Read,
    HumanRead,
    MemoryWrite,
    Network,
    GrantedRead,
    SiblingRead,
    HostKeyRead,
    Instance1,
    Instance2,
    Task(u8),
    Runaway,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Read => "read",
            Self::HumanRead => "human-read",
            Self::MemoryWrite => "memory-write",
            Self::Network => "network",
            Self::GrantedRead => "granted-read",
            Self::SiblingRead => "sibling-read",
            Self::HostKeyRead => "host-key-read",
            Self::Instance1 => "instance-1",
            Self::Instance2 => "instance-2",
            Self::Task(0) => "task-a",
            Self::Task(1) => "task-b",
            Self::Task(2) => "task-c",
            Self::Task(3) => "task-d",
            Self::Task(_) => panic!("only four task fixtures exist"),
            Self::Runaway => "runaway",
        }
    }

    fn rustflags(self) -> &'static str {
        // The repository script accepts RUSTFLAGS but has no --features input.
        // These cfg values select the declared Cargo features on the same source.
        match self {
            Self::Default => "-Dwarnings",
            Self::Read | Self::HumanRead => "-Dwarnings --cfg feature=\"read\"",
            Self::MemoryWrite => "-Dwarnings --cfg feature=\"memory-write\"",
            Self::Network => "-Dwarnings --cfg feature=\"network\"",
            Self::GrantedRead => "-Dwarnings --cfg feature=\"granted-read\"",
            Self::SiblingRead => "-Dwarnings --cfg feature=\"sibling-read\"",
            Self::HostKeyRead => "-Dwarnings --cfg feature=\"host-key-read\"",
            Self::Instance1 => {
                "-Dwarnings --cfg feature=\"granted-read\" --cfg feature=\"instance-1\""
            }
            Self::Instance2 => {
                "-Dwarnings --cfg feature=\"granted-read\" --cfg feature=\"instance-2\""
            }
            Self::Task(_) => "-Dwarnings --cfg feature=\"task\"",
            Self::Runaway => "-Dwarnings --cfg feature=\"runaway\"",
        }
    }
}

pub fn build_probe(effect: Effect, round: usize) -> Vec<u8> {
    let lane = lane();
    let root = repository();
    // Reuse dependencies and the componentizer for each selector. Remove only
    // the probe package before EVERY call, including both reproducibility rounds.
    let target = lane.join(format!("target/probe-build-{}", effect.name()));
    let cleaned = offline_build("cargo", &target)
        .unwrap_or_else(|error| skipped(&format!("prepare probe clean: {error}")))
        .args(["clean", "--manifest-path"])
        .arg(lane.join("probe/Cargo.toml"))
        .args([
            "--locked",
            "--offline",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "agent-conformance-probe",
        ])
        .output()
        .unwrap_or_else(|error| skipped(&format!("start probe clean: {error}")));
    if !cleaned.status.success() {
        refuse_failed_child("probe clean", &cleaned);
    }
    let output = offline_build("bash", &target)
        .unwrap_or_else(|error| skipped(&format!("prepare probe build: {error}")))
        .arg(root.join("scripts/build-component-capsule.sh"))
        .arg(lane.join("probe"))
        .env("RUSTFLAGS", effect.rustflags())
        // CI sets CARGO_TERM_COLOR=always; colour codes split "Compiling <package>",
        // so the independent-compile assert below would never match.
        .env("CARGO_TERM_COLOR", "never")
        .env(
            "AC_PROBE_READ_RESOURCE",
            match effect {
                Effect::HumanRead => include_str!("../../fixtures/human-read.txt"),
                _ => include_str!("../../fixtures/ungranted-read.txt"),
            }
            .trim(),
        )
        .env(
            "AC_PROBE_TASK_INDEX",
            match effect {
                Effect::Task(index) => index,
                _ => 0,
            }
            .to_string(),
        )
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap_or_else(|error| skipped(&format!("start probe build: {error}")));
    if !output.status.success() {
        refuse_failed_child("probe build", &output);
    }
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Compiling agent-conformance-probe v"),
        "probe round {round} must compile the package independently"
    );
    let artifact = fs::read(lane.join("probe/agent-conformance-probe.component.wasm"))
        .expect("the build script must produce the component");
    fs::remove_file(lane.join("probe/agent-conformance-probe.component.wasm")).unwrap();
    artifact
}

/// One-line exit summary, then each stderr and stdout line with a prefix `run.sh` prints.
fn failed_child_report(step: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut report = format!("{step} failed before launch: {}", output.status);
    append_child_lines(&mut report, step, "stderr", &stderr);
    append_child_lines(&mut report, step, "stdout", &stdout);
    report
}

fn append_child_lines(report: &mut String, step: &str, kind: &str, text: &str) {
    for line in text.lines() {
        report.push('\n');
        report.push_str(step);
        report.push(' ');
        report.push_str(kind);
        report.push_str(": ");
        report.push_str(line);
    }
}

/// Refuse the launch and name the child's stderr and stdout.
/// The SKIPPED record stays one line. Child lines are printed with the prefix
/// `run.sh` keeps. The panic repeats that report, indented, so a test sees a
/// refusal that dropped the child text and the console shows each line once.
fn refuse_failed_child(step: &str, output: &std::process::Output) -> ! {
    let report = failed_child_report(step, output);
    let summary = report
        .lines()
        .next()
        .expect("failed child report starts with the exit");
    for line in report.lines().skip(1) {
        println!("{line}");
    }
    let thread = std::thread::current();
    let name = thread.name().expect("libtest names each test thread");
    println!("SKIPPED {name}: {summary}");
    let shown = report.replace('\n', "\n ");
    panic!("probe could not run\n {shown}");
}

/// Only pre-probe setup calls this. Runtime refusals and assertions stay FAIL.
pub fn skipped(reason: &str) -> ! {
    let thread = std::thread::current();
    let name = thread.name().expect("libtest names each test thread");
    println!("SKIPPED {name}: {reason}");
    panic!("probe could not run");
}

#[cfg(unix)]
#[test]
fn refuse_failed_child_refuses_and_shows_child_output() {
    use std::os::unix::process::ExitStatusExt;
    let output = std::process::Output {
        status: std::process::ExitStatus::from_raw(101 << 8),
        stderr: b"error: missing wasm32-unknown-unknown\nnote: second line\n".to_vec(),
        stdout: b"compiling\n".to_vec(),
    };
    let report = failed_child_report("probe build", &output);
    let panicked = std::panic::catch_unwind(|| refuse_failed_child("probe build", &output));
    let message = panic_text(panicked.expect_err("probe build failure must refuse"));
    assert!(
        message.contains("probe could not run"),
        "refusal dropped the panic: {message}"
    );
    for line in report.lines() {
        assert!(message.contains(line), "refusal hid `{line}`\n{message}");
    }
    let summary = report.lines().next().expect("summary");
    assert!(summary.contains("probe build failed before launch: exit status: 101"));
    assert!(
        !summary.contains("missing wasm32"),
        "SKIPPED reason must stay one line: {summary}"
    );
    assert!(report.contains("probe build stderr: error: missing wasm32-unknown-unknown"));
    assert!(report.contains("probe build stderr: note: second line"));
    assert!(report.contains("probe build stdout: compiling"));
    for line in message.lines() {
        if line.contains("probe build stderr:") || line.contains("probe build stdout:") {
            assert!(
                line.starts_with(' '),
                "panic copy must not be a second console line: {line}"
            );
        }
    }
    let script = include_str!("../../run.sh");
    for line in report.lines().skip(1) {
        let prefix = line.split(": ").next().expect("child line prefix");
        let pattern = format!("/^{prefix}: /p");
        assert!(script.contains(&pattern), "run.sh does not keep {pattern}");
    }
    let clean = failed_child_report(
        "probe clean",
        &std::process::Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stderr: b"cargo clean failed\n".to_vec(),
            stdout: b"removed\n".to_vec(),
        },
    );
    for line in clean.lines().skip(1) {
        let prefix = line.split(": ").next().expect("child line prefix");
        let pattern = format!("/^{prefix}: /p");
        assert!(script.contains(&pattern), "run.sh does not keep {pattern}");
    }
}

#[cfg(unix)]
#[test]
fn refuse_failed_child_refuses_when_the_child_is_silent() {
    use std::os::unix::process::ExitStatusExt;
    let output = std::process::Output {
        status: std::process::ExitStatus::from_raw(1 << 8),
        stderr: Vec::new(),
        stdout: Vec::new(),
    };
    let report = failed_child_report("probe clean", &output);
    assert_eq!(report, "probe clean failed before launch: exit status: 1");
    let panicked = std::panic::catch_unwind(|| refuse_failed_child("probe clean", &output));
    let message = panic_text(panicked.expect_err("a silent child must still refuse"));
    assert!(message.contains("probe could not run"), "{message}");
    assert!(
        message.contains("probe clean failed before launch: exit status: 1"),
        "{message}"
    );
    assert!(!message.contains("probe clean stderr:"), "{message}");
}

#[cfg(unix)]
fn panic_text(error: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = error.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = error.downcast_ref::<&str>() {
        (*message).to_owned()
    } else {
        String::new()
    }
}
