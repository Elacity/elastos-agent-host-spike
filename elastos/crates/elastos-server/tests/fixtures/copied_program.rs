//! A copy of a program that a test starts afterwards.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Copies `from` to `to` in a child process. A file that this process writes is
/// also open in every child that another test starts meanwhile, until that child
/// runs its own program, and Linux starts no program that is open for writing.
/// Here only the short-lived `cp` has it open.
pub fn copy_program(from: &Path, to: &Path, mode: u32) {
    use elastos_common::test_process::TestCommand as _;
    let copied = std::process::Command::new("/bin/cp")
        .args([from, to])
        .test_status();
    assert!(copied.unwrap().success());
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(mode)).unwrap();
    // A test may end this program and remove its folder right after the start.
    #[cfg(target_os = "macos")]
    elastos_common::first_check::let_macos_check([to.to_path_buf()]);
}
