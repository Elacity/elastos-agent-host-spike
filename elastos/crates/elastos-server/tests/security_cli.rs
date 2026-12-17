#[cfg(unix)]
#[test]
fn security_status_requires_the_running_gateway() {
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_elastos"))
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path())
        .args(["security", "status"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("running Home"));
}
