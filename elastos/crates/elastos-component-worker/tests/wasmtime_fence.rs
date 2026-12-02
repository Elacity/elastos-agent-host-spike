#![cfg(all(
    not(elastos_unsupported_os_check),
    any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    )
))]
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderBridge};
use sha2::{Digest, Sha256};

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_worker_allows_wasmtime_signal_stack_and_trap_recovery() {
    wasmtime_under_worker_fence().await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn real_wasmtime_48_jit_component_and_trap_under_worker_fence() {
    wasmtime_under_worker_fence().await;
}

async fn wasmtime_under_worker_fence() {
    let binary = std::env::var_os("ELASTOS_TEST_WASMTIME_PROBE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
                .parent()
                .unwrap()
                .join("examples/wasmtime_probe")
        });
    let bytes = std::fs::read(&binary).expect("build the test-only wasmtime_probe example first");
    let data = tempfile::tempdir().unwrap();
    let checked = CheckedExecutable::pinned(
        &binary,
        &format!("sha256:{}", hex::encode(Sha256::digest(bytes))),
    )
    .unwrap()
    .with_home_data_dir(data.path());
    let authority = serde_json::from_value(serde_json::json!({
        "reason":"real Wasmtime 48 worker fence measurement", "capabilities":[], "audit_events":[], "rights":[]
    })).unwrap();
    // This production bridge enters start_path_allow with the Worker identity.
    // Ready is sent only after the probe's guest and trap assertions pass.
    let worker = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        BridgeProviderConfig::default(),
    )
    .await
    .unwrap_or_else(|error| panic!("fenced Wasmtime probe failed: {error}"));
    worker.bridge().shutdown().await.unwrap();
}
