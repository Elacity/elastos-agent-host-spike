#![cfg(unix)]

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::process::Command;

#[test]
fn arm_owner_on_owned_home_refuses_before_terminal_check() {
    let home = tempfile::tempdir().unwrap();
    #[cfg(target_os = "macos")]
    let data = home.path().join("Library/Application Support/elastos");
    #[cfg(not(target_os = "macos"))]
    let data = home.path().join(".local/share/elastos");
    let path = elastos_server::auth::auth_state_path(&data).unwrap();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    let mut state = serde_json::to_value(elastos_server::auth::AuthState::default()).unwrap();
    state["owner_setup_completed_at"] = 1.into();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    serde_json::to_writer(file, &state).unwrap();
    let before = std::fs::read(&path).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_elastos"))
        .env_clear()
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join(".local/share"))
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .args([
            "identity",
            "arm-owner",
            "--origin",
            "https://home.example",
            "--rp-id",
            "home.example",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(
        error.contains("This Home already has an owner. Sign in with your passkey."),
        "{error}"
    );
    assert_eq!(std::fs::read(path).unwrap(), before);
}
