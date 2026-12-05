#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderBridge};
use sha2::{Digest, Sha256};

const WORKER_STEP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_DIAG_BYTES: usize = 4096;

async fn worker_diagnostics(
    child: &mut tokio::process::Child,
    stderr_task: &mut tokio::task::JoinHandle<String>,
) -> String {
    let status = match child.try_wait() {
        Ok(Some(status)) => format!("{status}"),
        state => {
            let kill = child.start_kill();
            let wait = tokio::time::timeout(std::time::Duration::from_secs(1), child.wait()).await;
            format!("initial status: {state:?}; kill: {kill:?}; wait: {wait:?}")
        }
    };
    let stderr =
        match tokio::time::timeout(std::time::Duration::from_secs(1), &mut *stderr_task).await {
            Ok(Ok(stderr)) => stderr,
            Ok(Err(error)) => format!("stderr task failed: {error}"),
            Err(_) => {
                stderr_task.abort();
                let _ = stderr_task.await;
                "stderr drain timed out".into()
            }
        };
    format!("exit status: {status}; stderr: {stderr}")
}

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

#[tokio::test]
async fn worker_refuses_post_ready_application_data() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut stderr_task = tokio::spawn(async move {
        let mut captured = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) => return String::from_utf8_lossy(&captured).into_owned(),
                Ok(n) => {
                    let keep = n.min(MAX_DIAG_BYTES - captured.len());
                    captured.extend_from_slice(&chunk[..keep]);
                }
                Err(error) => {
                    return format!(
                        "{}; read error: {error}",
                        String::from_utf8_lossy(&captured)
                    );
                }
            }
        }
    });
    if let Err(error) = input.write_all(b"{\"op\":\"launch_verified\"}\n").await {
        let diagnostics = worker_diagnostics(&mut child, &mut stderr_task).await;
        panic!(
            "worker never became ready: launch write failed: {error}; stdout: empty; {diagnostics}"
        );
    }
    let mut ready = Vec::new();
    let read = tokio::time::timeout(WORKER_STEP_TIMEOUT, async {
        let mut chunk = [0; 1024];
        while ready.len() < MAX_DIAG_BYTES && !ready.contains(&b'\n') {
            let remaining = (MAX_DIAG_BYTES - ready.len()).min(chunk.len());
            let n = output.read(&mut chunk[..remaining]).await?;
            if n == 0 {
                return Ok::<_, std::io::Error>("EOF");
            }
            ready.extend_from_slice(&chunk[..n]);
        }
        Ok("unexpected output or diagnostic byte limit reached")
    })
    .await;
    if !matches!(read, Ok(Ok(_))) || ready != b"{\"ready\":true}\n" {
        let cause: String = match read {
            Err(_) => "Ready deadline exceeded (30 s)".into(),
            Ok(Err(error)) => format!("stdout read failed: {error}"),
            Ok(Ok(cause)) => cause.into(),
        };
        let diagnostics = worker_diagnostics(&mut child, &mut stderr_task).await;
        panic!(
            "worker never became ready: {cause}; stdout: {:?}; {diagnostics}",
            String::from_utf8_lossy(&ready)
        );
    }
    assert_eq!(&ready, b"{\"ready\":true}\n");
    input.write_all(b"L").await.unwrap();
    let waited = tokio::time::timeout(WORKER_STEP_TIMEOUT, child.wait()).await;
    let diagnostics = worker_diagnostics(&mut child, &mut stderr_task).await;
    let status = match waited {
        Ok(Ok(status)) => status,
        result => panic!("worker did not exit after application data: {result:?}; {diagnostics}"),
    };
    assert!(
        !status.success(),
        "S1 must refuse application data after Ready; {diagnostics}"
    );
}
