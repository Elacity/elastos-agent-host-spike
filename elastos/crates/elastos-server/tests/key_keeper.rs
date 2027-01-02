//! The key keeper as the built program runs it, beside a process that has no key.
//!
//! One test, because from its first line on this process opens no key of any Home.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use elastos_identity::Signable;
use elastos_server::key_keeper::{helper_of, start, stop, Helper, Program, KEEPER};
use sha2::Digest as _;

const DOMAIN: &str = "elastos.audit.chain-state.v1";
const RECORD: &[u8] = br#"{"schema":"elastos.audit.chain-state/v1"}"#;

const GENERATION: &str = "11111111111111111111111111111111";
const OTHER_START: &str = "Home start differs from the controller's claimed generation.";

/// The record of an update that has started the new release as process `home_is`.
fn an_update_restarts(home: &Path, home_is: u32) {
    let folder = home.join("installed");
    std::fs::create_dir_all(&folder).unwrap();
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    let write = |name: &Path, mode, bytes: &[u8]| {
        let mut file = open.clone().mode(mode).open(name).unwrap();
        file.write_all(bytes).unwrap();
    };
    write(&folder.join("elastos"), 0o700, b"the new release");
    let source = serde_json::json!({ "name": "fixture", "install_path": folder.join("elastos") });
    let sources =
        serde_json::json!({ "schema": "elastos.trusted-sources/v1", "sources": [source] });
    write(
        &home.join("sources.json"),
        0o600,
        sources.to_string().as_bytes(),
    );
    let new = hex::encode(sha2::Sha256::digest(b"the new release"));
    let (hash, number) = ("0".repeat(64), "0".repeat(32));
    let files = [
        "runtime_binary",
        "components",
        "sources",
        "release_head",
        "release_manifest",
    ];
    let entries = files.map(|id| {
        serde_json::json!({ "id": id, "original_sha256": hash, "original_mode": 0o700,
            "staged_sha256": new, "staged_mode": 0o700 })
    });
    let journal = serde_json::json!({
        "schema": "elastos.install-transaction/v4", "transaction_id": number, "data_dir": home,
        "binary_basename": "elastos", "phase": "committed", "entries": entries,
        "restart": {
            "plan": { "request_id": number, "controller_sha256": hash, "launch_plan_sha256": hash,
                "support_sha256": hash, "previous_version": "2.0.2", "candidate_version": "3.0.0",
                "previous_binary_sha256": hash },
            "phase": "candidate_running", "generation": GENERATION, "pid": home_is,
            "process_start": "now",
        },
    });
    let place = folder.join(".elastos.update-journal.json");
    write(&place, 0o600, journal.to_string().as_bytes());
}

/// The keepers that this process has: (process, its whole command line).
fn keepers() -> Vec<(u32, String)> {
    use elastos_common::test_process::TestCommand as _;
    let listed = Command::new("ps")
        .args(["-axww", "-o", "pid=,ppid=,command="])
        .test_output()
        .unwrap();
    let own = std::process::id().to_string();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (pid, parent) = (words.next()?, words.next()?);
            let command = words.collect::<Vec<_>>().join(" ");
            (parent == own && command.contains(KEEPER)).then(|| (pid.parse().unwrap(), command))
        })
        .collect()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A record that Home signs for nobody in particular.
fn sign(home: &Path) -> anyhow::Result<[u8; 64]> {
    elastos_identity::runtime_signer(home)?.sign(Signable::Domain {
        domain: DOMAIN,
        payload: RECORD,
    })
}

#[test]
fn the_built_program_keeps_the_keys_of_a_home() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    // Where the program looks for installed helpers.
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_DATA_HOME", &home);
    std::env::set_var("ELASTOS_UPDATE_GENERATION", GENERATION);
    let (_, name) = elastos_identity::load_or_create_did(&home).unwrap();
    start(
        Program::elastos(env!("CARGO_BIN_EXE_elastos").into()),
        &home,
    )
    .unwrap();

    // This process opens no key any more, of this Home or another one.
    let other = tempfile::tempdir().unwrap();
    for folder in [home.as_path(), other.path()] {
        assert!(elastos_identity::load_or_create_did(folder).is_err());
        assert!(elastos_identity::load_or_create_device_key(folder).is_err());
    }
    assert_eq!(elastos_identity::runtime_did(&home).unwrap(), name);
    elastos_server::crypto::verify_domain_separated_signature(
        &name,
        DOMAIN,
        RECORD,
        &hex::encode(sign(&home).unwrap()),
    )
    .unwrap();

    // It is a child of this process, and its command names no Home.
    let [(first, command)] = <[_; 1]>::try_from(keepers()).unwrap();
    assert!(!command.contains(home.to_str().unwrap()), "{command}");

    // It starts the helpers. This Home has none, and says so.
    for helper in [Helper::Did, Helper::Files, Helper::Wallet] {
        let missing = helper_of(&home, helper).unwrap().err().unwrap();
        assert!(!missing.to_string().is_empty());
        sign(&home).unwrap();
    }

    // The first Home after an update is claimed by its process number, and the keeper
    // is another process. What it starts belongs to the Home that started it, and to
    // no other one.
    let refused = |claimed| {
        an_update_restarts(&home, claimed);
        let error = helper_of(&home, Helper::Did).unwrap().err().unwrap();
        error.to_string()
    };
    let another = refused(first);
    assert!(another.contains(OTHER_START), "{another}");
    let own = refused(std::process::id());
    assert!(!own.contains(OTHER_START), "{own}");
    // It came as far as the release itself, which this Home does not have.
    assert!(own.contains("release"), "{own}");
    std::fs::remove_dir_all(home.join("installed")).unwrap();
    std::fs::remove_file(home.join("sources.json")).unwrap();

    // Another one takes its place when it ends, and has the same name.
    // SAFETY: the keeper is a child of this process.
    assert_eq!(unsafe { libc::kill(first as i32, libc::SIGKILL) }, 0);
    until("nobody took the place of the keeper", || {
        keepers().iter().any(|(pid, _)| *pid != first)
    });
    sign(&home).unwrap();

    stop(&home);
    assert!(keepers().is_empty());
    assert!(sign(&home).is_err());
}
