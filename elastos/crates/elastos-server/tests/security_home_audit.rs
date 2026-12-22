//! `elastos security verify-audit` on the audit record a Home keeps: the built
//! program accepts what Home wrote and refuses every way of tampering with it.
#![cfg(unix)]

use elastos_runtime::auth::RuntimeAuditEventV1;
use elastos_server::auth::append_audit_event;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Home {
    dir: tempfile::TempDir,
    data: PathBuf,
}

impl Home {
    /// A Home whose record holds `count` events that Home itself signed.
    fn with_events(count: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = if cfg!(target_os = "macos") {
            dir.path().join("Library/Application Support/elastos")
        } else {
            dir.path().join("elastos")
        };
        fs::create_dir_all(&data).unwrap();
        let home = Self { dir, data };
        for _ in 0..count {
            home.write_event();
        }
        home
    }

    fn write_event(&self) {
        let event: RuntimeAuditEventV1 = serde_json::from_value(json!({
            "schema": RuntimeAuditEventV1::SCHEMA, "event_id": format!("audit:{}", rand_id()),
            "event_type": "auth.session.granted", "principal_id": null, "proof_binding_id": null,
            "session_id": null, "challenge_id": null, "capsule_id": null,
            "result": "ok", "reason": "test: 📄", "occurred_at": 1_700_000_000,
        }))
        .unwrap();
        append_audit_event(&self.data, event).unwrap();
    }

    fn state(&self) -> PathBuf {
        self.data.join("ElastOS/System/Auth/auth-state.json")
    }

    fn mark(&self) -> PathBuf {
        self.state().with_file_name("audit-chain-required.json")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_elastos"))
            .args(args)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("XDG_DATA_HOME", self.dir.path())
            .current_dir(self.dir.path())
            .output()
            .unwrap()
    }

    fn accepted(&self) -> String {
        let output = self.run(&["security", "verify-audit"]);
        let text = String::from_utf8(output.stdout).unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{error}");
        assert!(text.starts_with("This Home's audit record is intact"));
        text
    }

    fn refused(&self, why: &str) {
        let output = self.run(&["security", "verify-audit"]);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "want {why:?}");
        assert!(output.stdout.is_empty(), "{why}");
        assert!(error.contains("This Home's audit record is not intact."));
        assert!(error.contains(why), "want {why:?}, got {error}");
    }

    /// Change the saved record, require the refusal, and put the record back.
    fn tampered(&self, why: &str, change: impl FnOnce(&mut Value)) {
        let before = fs::read(self.state()).unwrap();
        let mut state: Value = serde_json::from_slice(&before).unwrap();
        change(&mut state);
        fs::write(self.state(), serde_json::to_vec(&state).unwrap()).unwrap();
        self.refused(why);
        fs::write(self.state(), before).unwrap();
        self.accepted();
    }
}

fn rand_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("test-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.push((path.clone(), Vec::new()));
            found.extend(files(&path));
        } else {
            found.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

fn rows<'a>(state: &'a mut Value, name: &str) -> &'a mut Vec<Value> {
    state[name].as_array_mut().unwrap()
}

#[test]
fn an_untouched_record_is_accepted_and_the_check_writes_nothing() {
    let home = Home::with_events(3);
    let before = files(home.dir.path());
    let text = home.accepted();
    for needle in [
        "Records:      1 to 3",
        "auth.session.granted, 2023-11-14T22:13:20Z",
        "Check value:  sha256:",
        "Signing key:  z6Mk",
    ] {
        assert!(text.contains(needle), "missing {needle:?}: {text}");
    }
    let (sentences, _) = text.split_once("Signing key:").unwrap();
    for word in ["Internet", "network", "Carrier", "DID"] {
        assert!(!sentences.contains(word), "{word}: {text}");
    }
    assert!(files(home.dir.path()) == before);
    home.write_event();
    assert!(home.accepted().contains("Records:      1 to 4"));
}

#[test]
fn changed_removed_and_reordered_records_are_refused() {
    let home = Home::with_events(4);
    home.tampered("Record 2 was changed.", |s| {
        s["audit"][1]["reason"] = json!("nothing happened");
    });
    home.tampered("Record 2 is missing or out of order.", |s| {
        rows(s, "audit").remove(1);
        rows(s, "audit_chain").remove(1);
    });
    home.tampered("Record 1 is missing or out of order.", |s| {
        rows(s, "audit").remove(0);
        rows(s, "audit_chain").remove(0);
    });
    home.tampered("Record 2 is missing or out of order.", |s| {
        rows(s, "audit").swap(1, 2);
        rows(s, "audit_chain").swap(1, 2);
    });
    home.tampered("Record 2 is missing or out of order.", |s| {
        rows(s, "audit").swap(1, 2);
    });
    home.tampered(
        "The newest records are missing. The record ends at 3",
        |s| {
            rows(s, "audit").pop();
            rows(s, "audit_chain").pop();
        },
    );
    home.tampered("Record 4 is missing.", |s| {
        rows(s, "audit").pop();
    });
    home.tampered("It holds a record that Home did not sign.", |s| {
        let extra = s["audit"][3].clone();
        rows(s, "audit").push(extra);
    });
    home.tampered("It was changed, or another key signed it.", |s| {
        let signature = s["audit_chain"][0]["signature"].clone();
        s["audit_chain"][1]["signature"] = signature;
    });
    home.tampered("The audit record was removed", |s| {
        for name in ["audit", "audit_chain"] {
            rows(s, name).clear();
        }
        s.as_object_mut().unwrap().remove("audit_chain_state");
    });
}

#[test]
fn an_older_copy_or_a_missing_part_is_refused() {
    let home = Home::with_events(2);
    let (older, older_mark) = (
        fs::read(home.state()).unwrap(),
        fs::read(home.mark()).unwrap(),
    );
    home.write_event();
    let (newest, mark) = (
        fs::read(home.state()).unwrap(),
        fs::read(home.mark()).unwrap(),
    );

    fs::write(home.state(), &older).unwrap();
    home.refused("The record ends at 2, and its signed end mark says 3.");
    fs::remove_file(home.state()).unwrap();
    home.refused("The audit record is gone. Its signed end mark says that it reached record 3.");
    fs::write(home.state(), &newest).unwrap();

    // Home saves the record first and its end mark second.
    fs::write(home.mark(), &older_mark).unwrap();
    assert!(home.accepted().contains("Records:      1 to 3"));

    fs::remove_file(home.mark()).unwrap();
    home.refused("The signed end mark of the audit record is missing.");
    let mut changed: Value = serde_json::from_slice(&mark).unwrap();
    changed["checkpoint"]["head_sequence"] = json!(1);
    fs::write(home.mark(), changed.to_string()).unwrap();
    home.refused("The signed end mark of the audit record was changed");
    fs::write(home.mark(), &mark).unwrap();

    fs::write(home.state(), &newest[..newest.len() / 2]).unwrap();
    home.refused("The audit record cannot be read.");
    fs::write(home.state(), &newest).unwrap();
    home.accepted();

    let key = home.data.join("identity/device.key");
    fs::rename(&key, home.data.join("away")).unwrap();
    home.refused("This Home's device key cannot be read");
}

#[test]
fn a_record_from_another_home_is_refused() {
    let (home, other) = (Home::with_events(2), Home::with_events(2));
    fs::copy(other.state(), home.state()).unwrap();
    home.refused("It was changed, or another key signed it.");
    fs::copy(other.mark(), home.mark()).unwrap();
    home.refused("The signed end mark of the audit record was changed, or another key signed it.");
}

#[test]
fn a_home_without_a_record_says_so() {
    let home = Home::with_events(0);
    home.refused("This Home has no audit record yet.");
    assert!(files(home.dir.path()).iter().all(|(path, _)| path.is_dir()));
}

#[test]
fn a_key_rotation_adds_one_signed_record() {
    let home = Home::with_events(1);
    let long = "x".repeat(513);
    let output = home.run(&["emergency", "rotate", "--reason", &long]);
    assert!(!output.status.success() && !home.data.join("signing_key").exists());
    // A Runtime that Home starts for its apps has a key of its own.
    let nested = home.data.strip_prefix(home.dir.path()).unwrap();
    let nested = if cfg!(target_os = "macos") {
        nested.to_path_buf()
    } else {
        Path::new(".local/share").join(nested)
    };
    let app = home.data.join("managed-runtimes/home/home").join(nested);
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("signing_key"), [7; 32]).unwrap();
    let output = home.run(&["emergency", "rotate", "--reason", "lost laptop: 📄"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("also rotated: 1"), "{text}");
    assert_ne!(fs::read(app.join("signing_key")).unwrap(), [7; 32]);
    assert_eq!(fs::read(app.join("capability_store/epoch")).unwrap(), b"1");
    assert!(text.contains("Added to this Home's audit record."));
    let text = home.accepted();
    assert!(text.contains("Records:      1 to 2"), "{text}");
    assert!(text.contains("runtime.signing_key.rotated"), "{text}");
    let state: Value = serde_json::from_slice(&fs::read(home.state()).unwrap()).unwrap();
    let detail = state["audit"][1]["reason"].as_str().unwrap();
    let detail: Value = serde_json::from_str(detail).unwrap();
    assert_eq!(detail["reason"], "lost laptop: 📄");
    // A record that cannot take the new line makes the command fail.
    fs::write(home.state(), b"{").unwrap();
    let output = home.run(&["emergency", "rotate"]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        error.contains("could not add this to its audit record"),
        "{error}"
    );
}
