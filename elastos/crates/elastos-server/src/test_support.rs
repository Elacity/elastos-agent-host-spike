//! Helpers shared by the library and binary test targets.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Pin the bytes of an isolated executable fixture for provider start tests.
pub(crate) fn fixture_executable(path: &Path) -> elastos_runtime::provider::CheckedExecutable {
    use sha2::Digest as _;
    let bytes = std::fs::read(path).unwrap_or_default();
    let pin = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
    elastos_runtime::provider::CheckedExecutable::pinned(path, &pin)
        .unwrap()
        .with_home_data_dir(path.parent().expect("fixture executable has a parent"))
}

/// Writes a fixture that a test later executes, from a child process, then
/// sets `mode`. A writer fd held by the test process is copied into any child
/// that another test thread forks meanwhile; until that child execs, exec of
/// the fixture fails with ETXTBSY. Here only the short-lived `cat` holds it.
pub(crate) fn write_from_child(path: &Path, contents: impl AsRef<[u8]>, mode: u32) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(contents.as_ref())
        .unwrap();
    assert!(writer.wait().unwrap().success());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Run the command site in a separate process with executable PATH traps.
/// The canary first proves that each trap writes the marker when executed.
pub(crate) fn fixed_tool_path_test(name: &str, tools: &[&str], check: impl FnOnce()) {
    // module_path includes the crate name; libtest lists paths within the crate.
    let name = name.split_once("::").expect("fully qualified test name").1;
    const MARKER: &str = "ELASTOS_FIXED_TOOL_MARKER";
    if let Some(marker) = std::env::var_os(MARKER) {
        check();
        assert!(!Path::new(&marker).exists(), "PATH substitute ran");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("marker");
    for tool in tools {
        let trap = temp.path().join(tool);
        write_from_child(
            &trap,
            b"#!/bin/sh\nprintf planted > \"$ELASTOS_FIXED_TOOL_MARKER\"\n",
            0o755,
        );
        assert!(Command::new(&trap)
            .env(MARKER, &marker)
            .status()
            .unwrap()
            .success());
        assert!(marker.is_file(), "trap canary failed");
        std::fs::remove_file(&marker).unwrap();
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("PATH", temp.path())
        .env(MARKER, &marker)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!marker.exists(), "PATH substitute ran");
}
