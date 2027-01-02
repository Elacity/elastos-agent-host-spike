#![cfg(any(
    elastos_unsupported_os_check,
    not(all(
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]

#[test]
fn unsupported_worker_exits_one() {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"));
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let output = {
        use elastos_common::test_process::TestCommand as _;
        command.test_output().unwrap()
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}
