#![cfg(unix)]

use std::process::Command;
use std::{fs, os::unix::fs::DirBuilderExt};

#[test]
fn arm_owner_on_owned_home_refuses_before_terminal_check() {
    use elastos_common::test_process::TestCommand as _;
    let home = tempfile::tempdir().unwrap();
    #[cfg(target_os = "macos")]
    let data = home.path().join("Library/Application Support/elastos");
    #[cfg(not(target_os = "macos"))]
    let data = home.path().join(".local/share/elastos");
    let path = elastos_server::auth::auth_state_path(&data).unwrap();
    let parent = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .unwrap();
    let mut state = serde_json::to_value(elastos_server::auth::AuthState::default()).unwrap();
    state["owner_setup_completed_at"] = 1.into();
    let before = serde_json::to_vec(&state).unwrap();
    let temp = tempfile::NamedTempFile::new_in(parent).unwrap();
    std::fs::write(temp.path(), &before).unwrap();
    temp.persist(&path).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_elastos"))
        .env_clear()
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join(".local/share"))
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .args(["identity", "arm-owner"])
        .args(["--origin=https://home.example", "--rp-id=home.example"])
        .test_output()
        .unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(error.contains("Sign in with your passkey."), "{error}");
    assert_eq!(std::fs::read(path).unwrap(), before);
}
