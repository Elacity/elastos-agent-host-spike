#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderBridge};
use sha2::{Digest, Sha256};

#[tokio::test]
async fn checked_worker_reaches_ready_without_provider_init() {
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_elastos-component-worker"));
    let digest = format!(
        "sha256:{}",
        hex::encode(Sha256::digest(std::fs::read(binary).unwrap()))
    );
    let data = tempfile::tempdir().unwrap();
    let checked = CheckedExecutable::pinned(binary, &digest)
        .unwrap()
        .with_home_data_dir(data.path());
    let authority = serde_json::from_value(serde_json::json!({
        "reason":"isolated worker bootstrap", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    // A provider Init carrying this value would make the worker refuse Ready.
    let config = BridgeProviderConfig {
        base_path: "planted-private-config".into(),
        ..Default::default()
    };
    let worker = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        config,
    )
    .await
    .unwrap();
    // S1 settles cleanly on EOF, without sending a provider Shutdown.
    worker.bridge().shutdown().await.unwrap();
    worker.bridge().shutdown().await.unwrap();
}

#[tokio::test]
async fn checked_worker_replacement_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let binary = data.path().join("replacement");
    std::fs::write(&binary, b"different executable").unwrap();
    let checked =
        CheckedExecutable::pinned(&binary, &format!("sha256:{}", "00".repeat(32))).unwrap();
    let authority = serde_json::from_value(serde_json::json!({
        "reason":"replacement plant", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    assert!(ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        BridgeProviderConfig::default()
    )
    .await
    .is_err());
}

async fn ready_worker() -> (
    tokio::process::Child,
    tokio::process::ChildStdin,
    tokio::process::ChildStdout,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    input
        .write_all(b"{\"op\":\"launch_verified\"}\n")
        .await
        .unwrap();
    let mut ready = [0; 15];
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        output.read_exact(&mut ready),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(&ready, b"{\"ready\":true}\n");
    (child, input, output)
}

async fn assert_post_ready_refusal(bytes: &[u8], seconds: u64) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut child, mut input, mut output) = ready_worker().await;
    input.write_all(bytes).await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(seconds), child.wait())
        .await
        .expect("worker must refuse before the deadline")
        .unwrap();
    assert!(!status.success());
    // Keep stdin open through the refusal. EOF on stdout proves silence.
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
    drop(input);
}

#[tokio::test]
async fn worker_refuses_zero_length_after_ready() {
    assert_post_ready_refusal(&[0; 4], 2).await;
}

#[tokio::test]
async fn worker_refuses_partial_header_with_stdin_open() {
    assert_post_ready_refusal(b"L", 7).await;
}
