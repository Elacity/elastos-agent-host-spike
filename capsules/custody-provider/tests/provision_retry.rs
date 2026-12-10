//! A transient write failure inside the real Linux Custody fence (Landlock and
//! seccomp) leaves the state root empty, and a retry succeeds. Its own test
//! binary: the row lowers this process's file-size limit, which the fenced
//! child inherits, so no other test may run beside it.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::time::Duration;

use elastos_runtime::provider::ProviderBridge;

#[cfg(test)]
#[path = "support/provision.rs"]
mod custody_test_support;

fn issuer() -> String {
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x42; 32]);
    let hex: String = key
        .verifying_key()
        .to_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("0x{hex}")
}

fn fenced_provision(data_dir: &Path, state: &Path, issuer: &str) -> Result<Vec<u8>, String> {
    let (root_dir, root_path) = custody_test_support::product_root(state);
    assert_eq!(
        root_dir, data_dir,
        "provision the canonical custody data directory"
    );
    let executable =
        custody_test_support::checked(Path::new(env!("CARGO_BIN_EXE_custody-provider")), root_dir);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(ProviderBridge::spawn_custody_provision(
            &executable,
            root_dir,
            root_path,
            issuer,
            8 * 1024,
            Duration::from_secs(5),
        ))
}

/// RLIMIT_FSIZE 0 makes the provider's first key-file write fail with EFBIG,
/// as a full disk or quota would. SIGXFSZ is ignored, so the provider sees the
/// error and runs its cleanup inside the fence. Round 11's cleanup needed
/// `fcntl(F_GETFL)` and x86_64 `rmdir`, which the Custody profile denies; it
/// left a stage folder behind and every retry failed.
#[test]
fn a_fenced_write_failure_leaves_the_root_empty_and_a_retry_succeeds() {
    let temp = tempfile::tempdir().unwrap();
    let state = custody_test_support::state_root(temp.path());
    let data_dir = fs::canonicalize(temp.path()).unwrap();
    let issuer = issuer();

    let mut saved = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut saved) },
        0
    );
    let previous = unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN) };
    assert_ne!(previous, libc::SIG_ERR);
    let limited = libc::rlimit {
        rlim_cur: 0,
        rlim_max: saved.rlim_max,
    };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &limited) }, 0);
    let failed = fenced_provision(&data_dir, &state, &issuer);
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &saved) }, 0);
    unsafe { libc::signal(libc::SIGXFSZ, previous) };

    let error = failed.expect_err("a write past the file-size limit fails provisioning");
    // The provider's provisioning failure exits with status 1 (main.rs).
    assert_eq!(
        error,
        "custody provider state provisioning failed: the provider exited with status 1"
    );
    let left: Vec<_> = fs::read_dir(&state)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "the fenced cleanup left {left:?}");

    let output = custody_test_support::provision(
        Path::new(env!("CARGO_BIN_EXE_custody-provider")),
        &state,
        &issuer,
    );
    let response: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(response["status"], "ok", "{response}");
    let mut names: Vec<_> = fs::read_dir(&state)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "data",
            "node-custody-secret",
            "node-signing-key",
            "trusted-runtime-issuer"
        ]
    );
}
