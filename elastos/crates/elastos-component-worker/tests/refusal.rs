#![cfg(any(
    elastos_unsupported_os_check,
    not(all(
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]

#[test]
fn unsupported_worker_exits_one() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}
