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
#[tokio::test]
async fn worker_loads_multiple_chunks_after_ready() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut child, mut input, mut output) = ready_worker().await;
    let digest = hex::encode(Sha256::digest(b"ab"));
    for (index, chunk) in ["YQ==", "Yg=="].into_iter().enumerate() {
        let mut load = serde_json::json!({
            "v": 1, "op": "load", "activation": "bootstrap", "generation": 1,
            "seq": index + 1, "index": index, "total": 2, "chunk": chunk,
        });
        if index == 0 {
            load["admitted"] = serde_json::json!({"digest": digest});
        }
        let body = serde_json::to_vec(&load).unwrap();
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(&body);
        let sent = input.write_all(&frame).await;
        if sent.is_err() {
            break;
        }
    }
    let loaded = tokio::time::timeout(std::time::Duration::from_secs(7), async {
        let len = output.read_u32().await?;
        assert!((1..=65_536).contains(&len));
        let mut body = vec![0; len as usize];
        output.read_exact(&mut body).await?;
        Ok::<_, std::io::Error>(body)
    })
    .await
    .expect("worker must reply before the deadline")
    .expect("worker must reply with Loaded after both chunks");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&loaded).unwrap(),
        serde_json::json!({
            "v": 1, "op": "loaded", "activation": "bootstrap", "generation": 1,
            "seq": 1, "total": 2, "digest": digest,
        })
    );
    drop(input);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

fn load_frame(index: u64, total: u64, digest: &str) -> serde_json::Value {
    let mut record = serde_json::json!({
        "v": 1, "op": "load", "activation": "bootstrap", "generation": 1,
        "seq": index + 1, "index": index, "total": total, "chunk": "YQ==",
    });
    if index == 0 {
        record["admitted"] = serde_json::json!({"digest": digest});
    }
    record
}

async fn write_load(input: &mut (impl tokio::io::AsyncWrite + Unpin), record: serde_json::Value) {
    use tokio::io::AsyncWriteExt;
    let body = serde_json::to_vec(&record).unwrap();
    input.write_u32(body.len() as u32).await.unwrap();
    input.write_all(&body).await.unwrap();
    input.flush().await.unwrap();
}

async fn read_loaded(output: &mut (impl tokio::io::AsyncRead + Unpin)) -> serde_json::Value {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(std::time::Duration::from_secs(7), async {
        let len = output.read_u32().await.unwrap();
        assert!((1..=65_536).contains(&len));
        let mut body = vec![0; len as usize];
        output.read_exact(&mut body).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    })
    .await
    .unwrap()
}

#[test]
fn linux_stdin_passes_only_nonblock_to_the_kernel() {
    // F_GETFL cannot tell us which flags libc added before the kernel saw
    // F_SETFL. Pin the raw call even on hosts where libc leaves flags alone.
    let setup = include_str!("../src/load.rs")
        .split_once("fn set_stdin_nonblocking()")
        .expect("worker stdin setup")
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let (_, call) = setup.split_once("libc::syscall(").expect("raw Linux fcntl");
    let (args, _) = call.split_once(')').unwrap();
    assert_eq!(
        args.trim()
            .trim_end_matches(',')
            .split(',')
            .map(str::trim)
            .collect::<Vec<_>>(),
        [
            "libc::SYS_fcntl",
            "libc::STDIN_FILENO as libc::c_long",
            "libc::F_SETFL as libc::c_long",
            "libc::O_NONBLOCK as libc::c_long",
        ]
    );
    #[cfg(target_os = "linux")]
    assert_eq!(libc::O_NONBLOCK as libc::c_long, 0x800);
}

#[tokio::test]
async fn checked_worker_exchanges_load_through_the_confined_pipe() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
        "reason":"isolated worker load", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    let worker = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        BridgeProviderConfig::default(),
    )
    .await
    .unwrap();
    let mut channel = worker.into_worker_channel().unwrap();

    let digest = hex::encode(Sha256::digest(b"a"));
    write_load(&mut channel, load_frame(0, 1, &digest)).await;
    assert_eq!(
        read_loaded(&mut channel).await,
        serde_json::json!({
            "v": 1, "op": "loaded", "activation": "bootstrap", "generation": 1,
            "seq": 1, "total": 1, "digest": digest,
        })
    );
    channel.shutdown().await.unwrap();
    let n = tokio::time::timeout(std::time::Duration::from_secs(2), channel.read(&mut [0]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn worker_refuses_invalid_streams_without_acknowledging() {
    use tokio::io::AsyncReadExt;
    let good_digest = hex::encode(Sha256::digest(b"aa"));
    for (field, value) in [
        ("activation", serde_json::json!("other")),
        ("generation", serde_json::json!(2)),
        ("seq", serde_json::json!(3)),
        ("index", serde_json::json!(2)),
        ("total", serde_json::json!(3)),
        ("chunk", serde_json::json!("YWE=")),
        ("chunk", serde_json::json!("YQ")),
        ("op", serde_json::json!("loaded")),
    ] {
        let (mut child, mut input, mut output) = ready_worker().await;
        write_load(&mut input, load_frame(0, 2, &good_digest)).await;
        let mut next = load_frame(1, 2, &good_digest);
        next[field] = value;
        write_load(&mut input, next).await;
        let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(!status.success(), "{field}");
        assert_eq!(output.read(&mut [0]).await.unwrap(), 0, "{field}");
    }
    let bad_digest = serde_json::to_vec(&load_frame(0, 1, &good_digest)).unwrap();
    let mut bytes = (bad_digest.len() as u32).to_be_bytes().to_vec();
    bytes.extend(bad_digest);
    assert_post_ready_refusal(&bytes, 2).await;
}

#[tokio::test]
async fn worker_keeps_custody_until_eof_and_refuses_post_loaded_input() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut child, mut input, mut output) = ready_worker().await;
    write_load(
        &mut input,
        load_frame(0, 1, &hex::encode(Sha256::digest(b"a"))),
    )
    .await;
    assert_eq!(read_loaded(&mut output).await["op"], "loaded");
    assert!(child.try_wait().unwrap().is_none());
    input.write_all(b"x").await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success());
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn worker_refuses_silence_after_ready() {
    let start = std::time::Instant::now();
    assert_post_ready_refusal(&[], 7).await;
    assert!(start.elapsed() >= std::time::Duration::from_secs(4));
}

#[tokio::test]
async fn worker_partial_body_does_not_extend_the_frame_deadline() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut child, mut input, mut output) = ready_worker().await;
    input.write_u32(10).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    input.write_all(b"{").await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(4), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success());
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn worker_refuses_eof_after_an_incomplete_load() {
    use tokio::io::AsyncReadExt;
    let (mut child, mut input, mut output) = ready_worker().await;
    write_load(
        &mut input,
        load_frame(0, 2, &hex::encode(Sha256::digest(b"aa"))),
    )
    .await;
    drop(input);
    let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success());
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
}
