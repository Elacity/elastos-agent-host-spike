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

    /// A Runtime that Home starts for its apps has a data folder and a key of its own.
    fn with_app_runtime(&self) -> PathBuf {
        let nested = self.data.strip_prefix(self.dir.path()).unwrap();
        let nested = if cfg!(target_os = "macos") {
            nested.to_path_buf()
        } else {
            Path::new(".local/share").join(nested)
        };
        let app = self.data.join("managed-runtimes/home/home").join(nested);
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("signing_key"), [7; 32]).unwrap();
        fs::write(self.data.join("signing_key"), [8; 32]).unwrap();
        app
    }

    /// `emergency rotate`: (ended well, output, errors).
    fn rotate(&self) -> (bool, String, String) {
        let output = self.run(&["emergency", "rotate"]);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.success(),
            text(output.stdout),
            text(output.stderr),
        )
    }

    fn state(&self) -> PathBuf {
        self.data.join("ElastOS/System/Auth/auth-state.json")
    }

    fn mark(&self) -> PathBuf {
        self.state().with_file_name("audit-chain-required.json")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("XDG_DATA_HOME", self.dir.path())
            .current_dir(self.dir.path());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        use elastos_common::test_process::TestCommand as _;
        self.command(args).test_output().unwrap()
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
    home.refused("The audit record is gone, but its signed end mark is still there.");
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

/// The owner's list of earlier records: gone is told, and Home goes on.
#[test]
fn a_missing_list_of_the_owner_is_told_and_a_new_one_begins() {
    let home = Home::with_events(513);
    let earlier = "Owner's own:  1 from before, 1 to 1";
    assert!(home.accepted().contains(earlier));
    let mut state: Value = serde_json::from_slice(&fs::read(home.state()).unwrap()).unwrap();
    state.as_object_mut().unwrap().remove("owner_audit");
    fs::write(home.state(), serde_json::to_vec(&state).unwrap()).unwrap();
    home.refused("The owner's list is missing or older than it was. Either an older version of Home was used here, or it was changed.");
    home.write_event();
    assert!(home
        .accepted()
        .contains("Home noted that the list was missing, or older than it was"));
}

#[test]
fn a_record_from_another_home_is_refused() {
    let (home, other) = (Home::with_events(2), Home::with_events(2));
    let (state, mark) = (fs::read(home.state()), fs::read(home.mark()));
    fs::copy(other.mark(), home.mark()).unwrap();
    home.refused(
        "The signed end mark of the audit record was changed or damaged, or another key signed it.",
    );
    fs::copy(other.state(), home.state()).unwrap();
    home.refused("It was changed, or another key signed it.");
    fs::write(home.mark(), mark.unwrap()).unwrap();
    home.refused("It was changed, or another key signed it.");
    fs::write(home.state(), state.unwrap()).unwrap();
    home.accepted();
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
    fs::write(home.data.join("signing_key"), [8; 32]).unwrap();
    let output = home.run(&["emergency", "rotate", "--reason", &long]);
    assert!(!output.status.success());
    assert_eq!(fs::read(home.data.join("signing_key")).unwrap(), [8; 32]);
    let app = home.with_app_runtime();
    let output = home.run(&["emergency", "rotate", "--reason", "lost laptop: 📄"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("also rotated: 1"), "{text}");
    assert_ne!(fs::read(app.join("signing_key")).unwrap(), [7; 32]);
    assert_eq!(fs::read(app.join("capability_store/epoch")).unwrap(), b"1");
    assert!(text.contains("Added to this Home's audit record."));
    let text = home.accepted();
    assert!(text.contains("Records:      1 to 3"), "{text}");
    assert!(text.contains("runtime.signing_key.rotated"), "{text}");
    let state: Value = serde_json::from_slice(&fs::read(home.state()).unwrap()).unwrap();
    // One line before the first key changes, and one with the outcome.
    assert_eq!(state["audit"][1]["result"], "started");
    assert_eq!(state["audit"][2]["result"], "ok");
    let detail = state["audit"][2]["reason"].as_str().unwrap();
    let detail: Value = serde_json::from_str(detail).unwrap();
    assert_eq!(detail["reason"], "lost laptop: 📄");
}

/// A new key ends permissions, and sign-ins have a record of their own. So the
/// command and its help say that nobody is signed out.
#[test]
fn a_key_rotation_signs_nobody_out_and_says_so() {
    use elastos_server::auth::{load_active_session_grant, now_ts, store_session_grant};
    let home = Home::with_events(1);
    fs::write(home.data.join("signing_key"), [8; 32]).unwrap();
    let grant = serde_json::from_value(json!({
        "schema": elastos_runtime::auth::AuthSessionGrantV1::SCHEMA, "grant_id": "grant:test",
        "session_id": "auth:test", "principal_id": "person:local:test",
        "proof_binding_id": "proof:test", "issued_at": now_ts(),
        "expires_at": now_ts() + 3600, "apps": ["home"],
    }))
    .unwrap();
    store_session_grant(&home.data, grant).unwrap();

    let (done, said, error) = home.rotate();
    assert!(done, "{error}");
    assert_ne!(fs::read(home.data.join("signing_key")).unwrap(), [8; 32]);
    load_active_session_grant(&home.data, "auth:test", now_ts()).unwrap();
    assert!(
        said.contains("Everybody who is signed in stays signed in."),
        "{said}"
    );
    let help = home.run(&["emergency", "--help"]);
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("It signs nobody out"), "{help}");
    for text in [&said, &help] {
        for word in ["session", "token", "invalidate"] {
            assert!(!text.to_lowercase().contains(word), "{word}: {text}");
        }
    }
}

#[test]
fn a_rotation_that_cannot_reach_every_key_changes_none() {
    let home = Home::with_events(1);
    let app = home.with_app_runtime();
    let (done, _, _) = home.rotate();
    assert!(done);
    let keys = || {
        [&home.data, &app].map(|dir| {
            (
                fs::read(dir.join("signing_key")).unwrap(),
                fs::read(dir.join("capability_store/epoch")).unwrap(),
            )
        })
    };
    // A damaged epoch of the second Runtime is found before the first key changes.
    fs::write(app.join("capability_store/epoch"), "damaged").unwrap();
    let before = keys();
    let (done, out, error) = home.rotate();
    assert!(!done && out.is_empty());
    assert!(error.contains("Key rotation failed."), "{error}");
    assert!(error.contains("Invalid capability epoch"), "{error}");
    assert!(keys() == before);
    assert!(home.accepted().contains("Records:      1 to 3"));
    // So is a revocation list that the next start could not read, of either Runtime.
    fs::write(app.join("capability_store/epoch"), "1").unwrap();
    let before = keys();
    for dir in [&app, &home.data] {
        let list = dir.join("capability_store/revoked_tokens");
        fs::write(&list, "damaged\n").unwrap();
        let (done, out, error) = home.rotate();
        assert!(!done && out.is_empty());
        assert!(error.contains("malformed token id"), "{error}");
        assert!(keys() == before);
        fs::remove_file(&list).unwrap();
    }
    // Without a key there is nothing to rotate, and the check makes none.
    let key = home.data.join("signing_key");
    fs::rename(&key, home.data.join("kept")).unwrap();
    let before = files(home.dir.path());
    let (done, out, error) = home.rotate();
    assert!(!done && out.is_empty() && error.contains("Key rotation failed."));
    assert!(files(home.dir.path()) == before);
    fs::rename(home.data.join("kept"), &key).unwrap();
    // A key that cannot be looked at is not taken for a missing one.
    let runtimes = home.data.join("managed-runtimes");
    fs::rename(&runtimes, home.data.join("moved")).unwrap();
    fs::write(&runtimes, "a file").unwrap();
    let key = fs::read(home.data.join("signing_key")).unwrap();
    let (done, out, error) = home.rotate();
    assert!(!done && out.is_empty() && error.contains("Key rotation failed."));
    assert_eq!(fs::read(home.data.join("signing_key")).unwrap(), key);
}

#[test]
fn an_incomplete_rotation_names_each_key_and_is_recorded() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::with_events(1);
    let app = home.with_app_runtime();
    let store = app.join("capability_store");
    fs::create_dir(&store).unwrap();
    let mode = |mode| fs::set_permissions(&store, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    if fs::write(store.join("probe"), "").is_ok() {
        return; // An administrator can write everywhere, so no write fails here.
    }
    let key = fs::read(home.data.join("signing_key")).ok();
    let (done, out, error) = home.rotate();
    assert!(!done && out.is_empty(), "{out}");
    assert!(
        error.contains("Rotated: Home. Not rotated: apps. This is in Home's audit record."),
        "{error}"
    );
    assert_ne!(fs::read(home.data.join("signing_key")).ok(), key);
    assert_eq!(fs::read(app.join("signing_key")).unwrap(), [7; 32]);
    let state: Value = serde_json::from_slice(&fs::read(home.state()).unwrap()).unwrap();
    assert_eq!(state["audit"][2]["result"], "incomplete");
    let detail: Value =
        serde_json::from_str(state["audit"][2]["reason"].as_str().unwrap()).unwrap();
    assert_eq!(detail["rotated"], json!(["Home"]));
    assert_eq!(detail["not_rotated"], json!(["apps"]));
    // The same command finishes the work.
    mode(0o700);
    let (done, _, error) = home.rotate();
    assert!(done, "{error}");
    assert_ne!(fs::read(app.join("signing_key")).unwrap(), [7; 32]);
    assert!(home.accepted().contains("Records:      1 to 5"));
}

#[test]
fn an_interrupted_rotation_is_in_the_record() {
    let home = Home::with_events(1);
    home.with_app_runtime();
    // A revocation that still has to be saved needs the folder that this test holds.
    let store = home.data.join("capability_store");
    fs::create_dir(&store).unwrap();
    fs::write(store.join("pending_revocations"), "aa".repeat(16)).unwrap();
    let held = fs::File::open(&store).unwrap();
    held.lock().unwrap();
    let mut child = home.command(&["emergency", "rotate"]).spawn().unwrap();
    let last = || -> Value {
        let state: Value = serde_json::from_slice(&fs::read(home.state()).unwrap()).unwrap();
        state["audit"].as_array().unwrap().last().unwrap()["result"].clone()
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while last() != "started" && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(last(), "started");
    assert_eq!(fs::read(home.data.join("signing_key")).unwrap(), [8; 32]);
    assert!(home.accepted().contains("Records:      1 to 2"));
}

#[test]
fn a_rotation_needs_the_record_unless_the_owner_decides_otherwise() {
    let home = Home::with_events(1);
    let app = home.with_app_runtime();
    let good = fs::read(home.state()).unwrap();
    let folder = home.data.join("ElastOS/System/Auth");
    let kept = home.dir.path().join("kept");
    let keys = || [&home.data, &app].map(|dir| fs::read(dir.join("signing_key")).unwrap());
    let refused = |why: &str| {
        let before = keys();
        let (done, out, error) = home.rotate();
        assert!(!done && out.is_empty(), "{why}");
        for part in ["rotation did not start", "verify-audit", "--without-record"] {
            assert!(error.contains(part), "{why}: {error}");
        }
        assert!(keys() == before, "{why}");
    };
    fs::write(home.state(), b"{").unwrap();
    refused("a damaged record");
    fs::remove_file(home.state()).unwrap();
    refused("a record that is gone");
    fs::write(home.state(), &good).unwrap();
    // A rotation makes neither a new end mark nor a new device key.
    for part in [home.mark(), home.data.join("identity/device.key")] {
        let away = home.dir.path().join("away");
        fs::rename(&part, &away).unwrap();
        refused("a missing part");
        assert!(!part.exists());
        fs::rename(&away, &part).unwrap();
    }
    home.accepted();
    fs::remove_file(home.state()).unwrap();
    // A link to an empty folder does not make this a Home without a record.
    fs::create_dir(home.dir.path().join("empty")).unwrap();
    fs::rename(&folder, &kept).unwrap();
    std::os::unix::fs::symlink(home.dir.path().join("empty"), &folder).unwrap();
    refused("a linked sign-in folder");
    fs::remove_file(&folder).unwrap();
    fs::rename(&kept, &folder).unwrap();

    // The owner needs new keys now.
    let before = keys();
    let output = home.run(&["emergency", "rotate", "--without-record"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("audit record does not show this rotation"));
    assert!(!text.contains("Added to"), "{text}");
    let after = keys();
    assert!(before[0] != after[0] && before[1] != after[1]);

    // With a record that works, the option hides nothing.
    fs::write(home.state(), good).unwrap();
    let output = home.run(&["emergency", "rotate", "--without-record"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Added to this Home's audit record."),
        "{text}"
    );
    assert!(home.accepted().contains("Records:      1 to 3"));
}

#[test]
fn a_first_end_mark_that_home_is_writing_is_waited_for() {
    let home = Home::with_events(1);
    let mark = fs::read(home.mark()).unwrap();
    fs::remove_file(home.mark()).unwrap();
    // Home holds this lock from the record to its end mark.
    let lock = fs::File::open(home.mark().with_file_name("audit-chain-required.json.lock"));
    let lock = lock.unwrap();
    lock.lock().unwrap();
    let path = home.mark();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        fs::write(path, mark).unwrap();
        lock.unlock().unwrap();
    });
    let text = home.accepted();
    writer.join().unwrap();
    assert!(text.contains("Records:      1 to 1"), "{text}");
}

#[test]
fn a_link_or_pipe_in_place_of_the_lock_is_refused_at_once() {
    let home = Home::with_events(1);
    fs::remove_file(home.mark()).unwrap();
    let lock = home.mark().with_file_name("audit-chain-required.json.lock");
    fs::remove_file(&lock).unwrap();
    home.refused("The signed end mark of the audit record is missing.");
    std::os::unix::fs::symlink(home.state(), &lock).unwrap();
    home.refused("The audit record cannot be read.");
    fs::remove_file(&lock).unwrap();
    nix::unistd::mkfifo(&lock, nix::sys::stat::Mode::S_IRWXU).unwrap();
    home.refused("The audit record cannot be read.");
}

#[test]
fn a_link_or_pipe_in_place_of_a_part_is_refused_at_once() {
    let home = Home::with_events(2);
    let unreadable = "The audit record cannot be read.";
    for part in [home.state(), home.mark()] {
        let kept = home.dir.path().join("kept");
        fs::rename(&part, &kept).unwrap();
        // The link leads to the true file, and is refused all the same.
        std::os::unix::fs::symlink(&kept, &part).unwrap();
        home.refused(unreadable);
        fs::remove_file(&part).unwrap();
        nix::unistd::mkfifo(&part, nix::sys::stat::Mode::S_IRWXU).unwrap();
        home.refused(unreadable);
        fs::remove_file(&part).unwrap();
        fs::rename(&kept, &part).unwrap();
        home.accepted();
    }
    for folder in ["ElastOS", "ElastOS/System", "ElastOS/System/Auth"] {
        let (folder, kept) = (home.data.join(folder), home.dir.path().join("kept"));
        fs::rename(&folder, &kept).unwrap();
        std::os::unix::fs::symlink(&kept, &folder).unwrap();
        home.refused(unreadable);
        fs::remove_file(&folder).unwrap();
        fs::rename(&kept, &folder).unwrap();
    }
    home.accepted();
}

#[test]
fn a_link_or_pipe_in_a_store_stops_a_rotation_before_it_starts() {
    let home = Home::with_events(1);
    let app = home.with_app_runtime();
    let elsewhere = home.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let store = app.join("capability_store");
    let unchanged = || {
        let (done, out, error) = home.rotate();
        assert!(!done && out.is_empty());
        assert!(error.contains("Key rotation failed."), "{error}");
        assert_eq!(fs::read(home.data.join("signing_key")).unwrap(), [8; 32]);
        assert_eq!(fs::read(app.join("signing_key")).unwrap(), [7; 32]);
    };
    std::os::unix::fs::symlink(&elsewhere, &store).unwrap();
    unchanged();
    fs::remove_file(&store).unwrap();
    fs::create_dir(&store).unwrap();
    let pending = store.join("pending_revocations");
    fs::write(elsewhere.join("list"), "").unwrap();
    std::os::unix::fs::symlink(elsewhere.join("list"), &pending).unwrap();
    unchanged();
    fs::remove_file(&pending).unwrap();
    nix::unistd::mkfifo(&pending, nix::sys::stat::Mode::S_IRWXU).unwrap();
    unchanged();
    fs::remove_file(&pending).unwrap();
    assert!(home.rotate().0);
}
