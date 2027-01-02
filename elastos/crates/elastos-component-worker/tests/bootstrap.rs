#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderBridge};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;

const WORKER: &str = env!("CARGO_BIN_EXE_elastos-component-worker");

fn epoch_worker() -> std::path::PathBuf {
    let path = Path::new(WORKER).with_file_name("examples/epoch_worker");
    assert!(
        path.is_file(),
        "build the epoch_worker example before running bootstrap alone"
    );
    path
}

#[tokio::test]
async fn checked_worker_reaches_ready_without_provider_init() {
    let binary = Path::new(WORKER);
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
    let start = STARTS.read().await;
    let worker = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        config,
    )
    .await
    .unwrap();
    drop(start);
    // S1 settles cleanly on EOF, without sending a provider Shutdown.
    let no_start = STARTS.write().await;
    worker.bridge().shutdown().await.unwrap();
    drop(no_start);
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
    let _start = STARTS.read().await;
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

/// Closes a pipe whose loss the worker has to see within a time limit.
async fn close_pipe(input: tokio::process::ChildStdin) {
    let _no_start = STARTS.write().await;
    drop(input);
}

/// Read while a child starts: until it runs its own program it holds a copy of
/// every pipe of this process. Written while a test closes the end of a pipe
/// whose loss it is about. The other side sees that with the last copy.
static STARTS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

async fn spawn_fixture(command: &mut tokio::process::Command) -> tokio::process::Child {
    let _start = STARTS.read().await;
    // Test-only: macOS sets FD_CLOEXEC after pipe(), so a child spawned
    // concurrently in that gap can inherit another test's pipe ends; that
    // sibling then never sees end-of-file on its stdin. Serializing only the
    // spawn keeps workers and disposable Homes concurrent. The race is
    // macOS-specific here: on Linux the spawned child is given close-on-exec
    // descriptors atomically, so non-macOS behaviour is unchanged.
    #[cfg(target_os = "macos")]
    static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(target_os = "macos")]
    let _guard = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    command.kill_on_drop(true).spawn().unwrap()
}

/// The worker stands still while `send` runs. It finds all of that at once.
async fn at_once<T>(
    worker: &tokio::process::Child,
    send: impl std::future::Future<Output = T>,
) -> T {
    let pid = worker.id().unwrap() as libc::pid_t;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    loop {
        let mut child: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let stopped = libc::WSTOPPED | libc::WNOHANG;
        let found = unsafe { libc::waitid(libc::P_PID, pid as _, &mut child, stopped) };
        assert_eq!(found, 0, "{}", std::io::Error::last_os_error());
        if unsafe { child.si_pid() } == pid {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let sent = send.await;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
    sent
}

async fn ready_worker() -> (
    tokio::process::Child,
    tokio::process::ChildStdin,
    tokio::process::ChildStdout,
) {
    ready_binary(Path::new(WORKER)).await
}

async fn ready_binary(
    binary: &Path,
) -> (
    tokio::process::Child,
    tokio::process::ChildStdin,
    tokio::process::ChildStdout,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut child = spawn_fixture(
        tokio::process::Command::new(binary)
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null()),
    )
    .await;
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
    close_pipe(input).await;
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

async fn confined_worker(
    binary: &Path,
) -> (tempfile::TempDir, elastos_runtime::provider::Confined) {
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
    let _start = STARTS.read().await;
    let worker = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        BridgeProviderConfig::default(),
    )
    .await
    .unwrap();
    (data, worker)
}

#[tokio::test]
async fn checked_worker_exchanges_load_through_the_confined_pipe() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_data, worker) = confined_worker(Path::new(WORKER)).await;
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
    let no_start = STARTS.write().await;
    channel.shutdown().await.unwrap();
    drop(no_start);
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
    close_pipe(input).await;
    let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success());
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
}

fn v1_bytes(case: &str) -> Vec<u8> {
    if case == "import" {
        return include_bytes!(
            "../../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"
        )
        .to_vec();
    }
    // A plain loop has spent its fuel after some 30 ms and ends by itself. The
    // guests that a test ends grow by nothing instead: that costs little fuel
    // and takes the engine far longer, so they last for more than a second.
    let (init, run) = match case {
        "static_data" => (
            r#"(data (i32.const 64) "x")"#,
            "(if (i32.ne (i32.load8_u (i32.const 64)) (i32.const 120)) (then unreachable))",
        ),
        "run_trap" => ("", "unreachable"),
        "start_stop" => (
            "(func $hold (loop $again (drop (memory.grow (i32.const 0))) (br $again)))
             (start $hold)",
            "unreachable",
        ),
        "start_trap" => ("(func $fail unreachable) (start $fail)", ""),
        "replay" | "stop" => (
            "",
            "(loop $again (drop (memory.grow (i32.const 0))) (br $again))",
        ),
        "limited" | "epoch" => ("", "(loop $again (br $again))"),
        _ => ("", ""),
    };
    wat::parse_str(format!(
        r#"(component
      (import "elastos:bus/types@1.0.0" (instance $types
        (type $error (variant
          (case "denied" string) (case "not-found" string) (case "invalid" string)
          (case "unavailable" string) (case "timeout" string) (case "internal" string)))
        (export "bus-error" (type (eq $error)))))
      (alias export $types "bus-error" (type $bus-error))
      (core module $m
        (memory (export "memory") 1)
        (func (export "run") (result i32) {run} (i32.const 0)) {init})
      (core instance $i (instantiate $m))
      (func $run (result (result (error $bus-error)))
        (canon lift (core func $i "run") (memory $i "memory")))
      (instance $lifecycle (export "run" (func $run)))
      (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#
    ))
    .unwrap()
}

fn v2_bytes(case: &str) -> Vec<u8> {
    let source = include_str!("../../../tests/fixtures/components/v2-resident.wat");
    let run =
        "local.get $stream global.set $events\n      call $new global.set $set\n      call $next";
    let guest = match case {
        "returned" => source.replacen(
            run,
            "i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done i32.const 0",
            1,
        ),
        "run_trap" => source.replacen(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      unreachable)",
            1,
        ),
        "limited" => source.replacen(run, "(loop $spin br $spin) i32.const 0", 1),
        "finite" => source.replacen(
            run,
            "(local $i i32)\n      (loop $spin\n        local.get $i\n        i32.const 1\n        i32.add\n        local.tee $i\n        i32.const 2000\n        i32.ne\n        br_if $spin)\n      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done\n      i32.const 0",
            1,
        ),
        "grace" => {
            let guest = source.replacen(
                run,
                "i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done i32.const 0",
                1,
            );
            let marker = std::str::from_utf8(elastos_compute::providers::STOP_GRACE_MARKER)
                .expect("stop grace marker is utf-8");
            guest.replacen(
                "(memory (export \"memory\") 1)",
                &format!(
                    "(memory (export \"memory\") 1)\n    (data (i32.const 64) \"{marker}\")"
                ),
                1,
            )
        }
        "ignore" | "wait" | "double" | "stop_eof" => {
            let body = if case == "wait" {
                "call $new-stream global.set $other global.get $other i32.wrap_i64 global.set $events
                 global.get $events i32.const 128 i32.const 1 call $read
                 i32.const -1 i32.ne if unreachable end
                 global.get $events global.get $set call $join
                 global.get $set i32.const 4 i32.shl i32.const 2 i32.or return"
            } else {
                "(loop br 0)"
            };
            // Require Closed (tag 5) on either an immediate read or a callback.
            let closed =
                format!("i32.const 128 i32.load8_u i32.const 5 i32.ne if unreachable end {body}");
            source
                .replace("br_if $again", &format!("if {closed} end"))
                .replace("call $next return", &closed)
        }
        "start_trap" | "start_limit" | "home_start" | "start_stop" => {
            let body = match case {
                "start_trap" => "unreachable",
                _ => "(loop $spin br $spin)",
            };
            source.replacen(
                "(global $heap",
                &format!("(func $start {body}) (start $start)\n    (global $heap"),
                1,
            )
        }
        // A valid async export with the wrong signature must fail before Ready.
        "missing_events" => source
            .replace(r#"(param "events" $events)"#, "")
            .replace("(param $stream i32)", "")
            .replace("local.get $stream", "i32.const 0"),
        // The same callable clock import runs in v2_sleep_past_the_run_deadline_returns.
        "import" => include_str!("../../../tests/fixtures/components/v2-sleep.wat").to_owned(),
        "app" => include_str!("../../../tests/fixtures/components/v2-journey.wat").to_owned(),
        "parked" | "broken_pipe" | "home_park" | "eof" | "partial" | "wrong" => {
            return wat::parse_str(source).unwrap()
        }
        _ => panic!("unknown v2 case {case}"),
    };
    assert_ne!(source, guest);
    // Let the spinning guests yield before they spend the test fuel budget.
    let pace = match case {
        "home_start" | "start_stop" => "home_start",
        "ignore" => "ignore",
        _ => "",
    };
    let guest = match pace {
        "" => guest,
        _ => guest.replacen(
            "(component",
            &format!(r#"(component (@custom "worker-spin-{pace}" "")"#),
            1,
        ),
    };
    wat::parse_str(guest).unwrap()
}

async fn exchange(
    mut input: impl tokio::io::AsyncWrite + Unpin,
    mut output: impl tokio::io::AsyncRead + Unpin,
    bus: u64,
    case: &str,
) {
    use elastos_common::worker_load::{Admitted, Load};
    use serde_json::json;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::timeout;
    let chunk = if case == "cross" {
        v2_bytes("returned")
    } else if bus == 2 {
        v2_bytes(case)
    } else {
        v1_bytes(case)
    };
    if case == "grace" {
        let marker = elastos_compute::providers::STOP_GRACE_MARKER;
        assert!(
            chunk.windows(marker.len()).any(|window| window == marker),
            "stop grace marker missing from the guest"
        );
    }
    let total = chunk.len() as u64;
    let digest = Sha256::digest(&chunk).into();
    let mut frame = Vec::new();
    Load {
        activation: "bootstrap".into(),
        generation: 1,
        seq: 1,
        index: 0,
        total,
        chunk,
        admitted: Some(Admitted { digest }),
    }
    .write(&mut frame)
    .unwrap();
    input.write_all(&frame).await.unwrap();
    let record = |op: &str, seq: u64| {
        json!({
            "v": 1, "op": op, "activation": "bootstrap", "generation": 1,
            "seq": seq, "total": total, "digest": hex::encode(digest),
        })
    };
    assert_eq!(read_loaded(&mut output).await, record("loaded", 1));
    let mut run = record("run", 2);
    run["bus"] = json!(if case == "v2" {
        2
    } else if case == "cross" {
        1
    } else {
        bus
    });
    if case == "digest" {
        run["digest"] = json!("00".repeat(32));
    }
    if case == "broken_pipe" {
        // The unmodified guest would park forever if run followed a failed Ready write.
        let no_start = STARTS.write().await;
        drop(output);
        drop(no_start);
        write_load(&mut input, run).await;
        return;
    }
    if case == "trailing" {
        let body = serde_json::to_vec(&run).unwrap();
        let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
        bytes.extend(body);
        bytes.push(b'x');
        input.write_all(&bytes).await.unwrap();
        assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
        return;
    }
    let sent = Instant::now();
    write_load(&mut input, run.clone()).await;
    let ready = !matches!(
        case,
        "start_trap" | "start_limit" | "missing_events" | "import" | "digest" | "v2" | "cross"
    ) && !matches!(case, "start_stop" | "home_start");
    if ready {
        assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
    }
    let quiet_ms = match case {
        "home_start" => 2100,
        "home_park" => 5100,
        "parked" => 500,
        _ => 0,
    };
    if quiet_ms > 0 {
        let quiet = timeout(Duration::from_millis(quiet_ms), output.read_u8());
        assert!(quiet.await.is_err());
    }
    let stop = record("stop", 3);
    let started = Instant::now();
    if case == "grace" {
        // The worker measured the wait itself: on a full machine this test may
        // read GuestReady when the wait is over. Without a Stop only a whole
        // wait ends so; the guest would have returned.
        let mut end = record("ended", 3);
        end["outcome"] = json!("stop_deadline");
        assert_eq!(read_loaded(&mut output).await, end, "{case}");
        assert!(sent.elapsed() >= Duration::from_millis(200));
        let waited = started.elapsed();
        assert!(
            waited < Duration::from_secs(2),
            "stop grace waited {waited:?}"
        );
    }
    match case {
        "grace" | "digest" | "v2" | "cross" => (),
        "replay" => write_load(&mut input, run).await,
        "home_start" | "home_park" | "eof" | "stop_eof" => return,
        "partial" => {
            let first = Instant::now();
            input.write_u8(0).await.unwrap();
            tokio::time::sleep(Duration::from_secs(3)).await;
            input.write_u8(0).await.unwrap();
            assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
            assert!((4..7).contains(&first.elapsed().as_secs()));
            return;
        }
        "wrong" => write_load(&mut input, record("stop", 4)).await,
        "double" => {
            // In one write, since this guest ends soon after the first.
            let mut both = Vec::new();
            write_load(&mut both, stop.clone()).await;
            write_load(&mut both, stop).await;
            input.write_all(&both).await.unwrap();
        }
        "parked" | "stop" | "start_stop" | "ignore" | "wait" => {
            let before = Instant::now();
            write_load(&mut input, stop).await;
            let deadline = matches!(case, "ignore" | "wait");
            let mut end = record("ended", if ready { 3 } else { 2 });
            end["outcome"] = json!(if deadline { "stop_deadline" } else { "stopped" });
            assert_eq!(read_loaded(&mut output).await, end, "{case}");
            if deadline {
                assert!(before.elapsed() >= Duration::from_millis(200));
            }
            assert!(before.elapsed() < Duration::from_secs(2));
        }
        _ => {
            let mut end = record("ended", if ready { 3 } else { 2 });
            end["outcome"] = json!(match case {
                "returned" | "limited" => case,
                "epoch" => "limited",
                "static_data" | "finite" => "returned",
                "start_limit" => "limited",
                _ => "trapped",
            });
            assert_eq!(read_loaded(&mut output).await, end, "{case}");
            if case == "epoch" {
                let elapsed = started.elapsed();
                assert!(
                    sent.elapsed() >= Duration::from_millis(180)
                        && elapsed < Duration::from_secs(2),
                    "200 ms epoch deadline ended after {elapsed:?}"
                );
            }
        }
    }
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0, "{case}");
}

#[tokio::test]
async fn confined_v1() {
    confined_run(Path::new(WORKER), "returned").await;
}

#[tokio::test]
async fn confined_v1_with_static_data() {
    confined_run(Path::new(WORKER), "static_data").await;
}

#[tokio::test]
async fn confined_v1_epoch_deadline_limits_a_spin() {
    confined_run(&epoch_worker(), "epoch").await;
}

async fn confined_run(binary: &Path, case: &str) {
    let (_data, worker) = confined_worker(binary).await;
    let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
    let mut channel = worker.into_worker_channel().unwrap();
    let (output, input) = tokio::io::split(&mut channel);
    tokio::time::timeout(std::time::Duration::from_secs(7), async {
        exchange(input, output, 1, case).await;
        assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn worker_refuses_the_other_bus_lifecycle_without_ended() {
    // v1 bytes on bus 2 are the existing "v2" refusal. This is the other
    // direction: a v2 lifecycle on bus 1 exits without Ended, the same way.
    let (mut child, mut input, output) = ready_worker().await;
    tokio::time::timeout(std::time::Duration::from_secs(7), async {
        exchange(&mut input, output, 1, "cross").await;
        assert!(!child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn v1_epoch_deadline_limits_a_spin() {
    let (mut child, input, output) = ready_binary(&epoch_worker()).await;
    tokio::time::timeout(Duration::from_secs(7), async {
        exchange(input, output, 1, "epoch").await;
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn worker_v1_lifecycle() {
    let success = [
        "returned",
        "static_data",
        "run_trap",
        "start_trap",
        "import",
        "limited",
    ];
    let stops = ["stop", "start_stop"];
    let refusals = ["digest", "replay", "v2", "trailing"];
    for case in success.into_iter().chain(stops).chain(refusals) {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            exchange(&mut input, output, 1, case).await;
            let status = child.wait().await.unwrap();
            assert_eq!(status.success(), !refusals.contains(&case), "{case}");
        })
        .await
        .unwrap();
    }
}

/// Loaded is read, then `close` runs, then Run is written. The confined
/// broken-pipe case closes stdout in `close` so Ready's write fails.
async fn loaded_then<C, F>(channel: &mut C, bus: u64, case: &str, close: F)
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnOnce(&mut C),
{
    use elastos_common::worker_load::{Admitted, Load};
    use serde_json::json;
    use tokio::io::AsyncWriteExt;
    let chunk = if bus == 2 {
        v2_bytes(case)
    } else {
        v1_bytes(case)
    };
    let total = chunk.len() as u64;
    let digest = Sha256::digest(&chunk).into();
    let mut frame = Vec::new();
    Load {
        activation: "bootstrap".into(),
        generation: 1,
        seq: 1,
        index: 0,
        total,
        chunk,
        admitted: Some(Admitted { digest }),
    }
    .write(&mut frame)
    .unwrap();
    channel.write_all(&frame).await.unwrap();
    channel.flush().await.unwrap();
    let record = |op: &str, seq: u64| {
        json!({
            "v": 1, "op": op, "activation": "bootstrap", "generation": 1,
            "seq": seq, "total": total, "digest": hex::encode(digest),
        })
    };
    assert_eq!(read_loaded(channel).await, record("loaded", 1));
    close(channel);
    let mut run = record("run", 2);
    run["bus"] = json!(bus);
    write_load(channel, run).await;
}

/// Loads all of `bytes` and returns the acknowledgement and the next number.
async fn load_all<C>(channel: &mut C, bytes: &[u8]) -> (serde_json::Value, u64)
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use elastos_common::worker_load::{Admitted, Load, MAX_CHUNK_BYTES};
    use tokio::io::AsyncWriteExt;
    let digest = Sha256::digest(bytes).into();
    let mut seq = 0;
    for chunk in bytes.chunks(MAX_CHUNK_BYTES) {
        let mut frame = Vec::new();
        Load {
            activation: "bootstrap".into(),
            generation: 1,
            seq: seq + 1,
            index: seq,
            total: bytes.len() as u64,
            chunk: chunk.to_vec(),
            admitted: (seq == 0).then_some(Admitted { digest }),
        }
        .write(&mut frame)
        .unwrap();
        channel.write_all(&frame).await.unwrap();
        seq += 1;
    }
    channel.flush().await.unwrap();
    (read_loaded(channel).await, seq + 1)
}

/// An app's program, compiled by a confined worker of its own, and what that
/// worker says it was made from.
async fn compiled_app(bus: u64, app: &[u8]) -> (Vec<u8>, serde_json::Value) {
    use elastos_common::worker_load::app::{pack, unpack};
    use serde_json::json;
    use tokio::io::AsyncWriteExt;
    let (_data, worker) = confined_worker(Path::new(WORKER)).await;
    let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
    let mut channel = worker.into_worker_channel().unwrap();
    let source = pack(&json!({"parts": []}), app).unwrap();
    let (mut order, seq) = load_all(&mut channel, &source).await;
    order["op"] = json!("compile");
    order["seq"] = json!(seq);
    order["bus"] = json!(bus);
    write_load(&mut channel, order).await;
    let program = read_message(&mut channel).await;
    channel.shutdown().await.unwrap();
    assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));
    let (answer, _): (serde_json::Value, _) = unpack(program.clone()).unwrap();
    let made = answer["made"].clone();
    assert_eq!(made["app"], hex::encode(Sha256::digest(app)));
    (program, made)
}

fn start_message() -> serde_json::Value {
    serde_json::json!({"start": {"principal": "person", "capsule": "app", "session": "live",
        "device": null, "cid": null, "sealed": false, "creators": [],
        "pins": ["elastos:core@0.1", "elastos:ui@0.2"], "handles": false}})
}

/// Runs an app from its compiled program, as Home does. Returns that Run.
async fn run_app<C>(
    channel: &mut C,
    bus: u64,
    program: &[u8],
    made: &serde_json::Value,
) -> serde_json::Value
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use serde_json::json;
    let (mut run, seq) = load_all(channel, program).await;
    run["op"] = json!("run");
    run["seq"] = json!(seq);
    run["bus"] = json!(bus);
    run["calls"] = json!(true);
    run["app"] = made["app"].clone();
    run["engine"] = made["engine"].clone();
    write_load(channel, run.clone()).await;
    run
}

/// The worker of an app does not compile, and it loads no program but the one
/// made from the app and by the engine that Home names.
#[tokio::test]
async fn an_apps_worker_refuses_anything_but_its_own_program() {
    use serde_json::json;
    use tokio::io::AsyncReadExt;
    let (program, made) = compiled_app(2, &v2_bytes("app")).await;
    let other = json!({"app": "0".repeat(64), "engine": made["engine"]});
    let engine = json!({"app": made["app"], "engine": "0".repeat(16)});
    for (bytes, made, runs) in [
        (&program, &made, true),
        (&program, &other, false),
        (&program, &engine, false),
        (&v2_bytes("app"), &made, false),
    ] {
        let (_data, worker) = confined_worker(Path::new(WORKER)).await;
        let mut channel = worker.into_worker_channel().unwrap();
        run_app(&mut channel, 2, bytes, made).await;
        send_app(&mut channel, &start_message()).await;
        if runs {
            assert_eq!(read_loaded(&mut channel).await["op"], "guest_ready");
            continue;
        }
        let mut left = Vec::new();
        let read = channel.read_to_end(&mut left);
        let bound = std::time::Duration::from_secs(7);
        tokio::time::timeout(bound, read).await.unwrap().unwrap();
        assert!(left.is_empty(), "the worker went on with {made}");
    }
}

async fn send_app(channel: &mut (impl tokio::io::AsyncWrite + Unpin), json: &serde_json::Value) {
    send_app_with(channel, json, &[]).await
}

async fn send_app_with(
    channel: &mut (impl tokio::io::AsyncWrite + Unpin),
    json: &serde_json::Value,
    bytes: &[u8],
) {
    use elastos_common::worker_load::app::{next_frame, pack};
    use tokio::io::AsyncWriteExt;
    let (message, mut sent) = (pack(json, bytes).unwrap(), 0);
    while sent < message.len() {
        channel
            .write_all(&next_frame(&message, &mut sent))
            .await
            .unwrap();
    }
    channel.flush().await.unwrap();
}

async fn read_app(channel: &mut (impl tokio::io::AsyncRead + Unpin)) -> serde_json::Value {
    elastos_common::worker_load::app::unpack(read_message(channel).await)
        .unwrap()
        .0
}

async fn read_message(channel: &mut (impl tokio::io::AsyncRead + Unpin)) -> Vec<u8> {
    use elastos_common::worker_load::app::Assembly;
    use tokio::io::AsyncReadExt;
    let mut inbox = Assembly::default();
    loop {
        let size = channel.read_u32().await.unwrap() as usize;
        let mut body = vec![0; size];
        channel.read_exact(&mut body).await.unwrap();
        if let Some(message) = inbox.push(&body).unwrap() {
            return message;
        }
    }
}

/// The whole bus under the real fence. The guest asks, reads, shows a picture
/// and hears events. This process answers, as Home does.
#[tokio::test]
async fn confined_v2_app_calls_home() {
    use serde_json::json;
    // Compiled first: a worker waits five seconds for its load and then ends.
    let (program, made) = compiled_app(2, &v2_bytes("app")).await;
    let (_data, worker) = confined_worker(Path::new(WORKER)).await;
    let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
    let mut channel = worker.into_worker_channel().unwrap();
    let run = async {
        let run = run_app(&mut channel, 2, &program, &made).await;
        send_app(&mut channel, &start_message()).await;
        let mut ready = read_loaded(&mut channel).await;
        assert_eq!(ready["op"], "guest_ready");

        let asked = read_app(&mut channel).await;
        assert_eq!(asked["ask"]["ask"]["request"]["actions"], json!(["read"]));
        let grant = json!({"granted": {"id": "g", "expires_at_ms": null}});
        send_app(&mut channel, &json!({"answer": {"id": 1, "answer": grant}})).await;

        let asked = read_app(&mut channel).await;
        assert_eq!(asked["ask"]["ask"]["invoke"]["grant"], "g");
        let read = json!({"invoked": {"status": "ok", "audit": "read"}});
        let answer = json!({"answer": {"id": 2, "answer": read}});
        send_app_with(&mut channel, &answer, b"\x89PNG\r\n\x1a\n").await;

        let asked = read_app(&mut channel).await;
        let blocks = &asked["ask"]["ask"]["present"]["blocks"];
        assert_eq!(blocks[0]["Image"]["grant"], "g");
        let shown = json!({"answer": {"id": 3, "answer": {"presented": {"revision": 1}}}});
        send_app(&mut channel, &shown).await;
        let revoked = json!({"event": {"revision": 1, "input": {"grant_revoked": "g"}}});
        send_app(&mut channel, &revoked).await;

        // The guest shows its picture again. Home refuses, as it should.
        let asked = read_app(&mut channel).await;
        assert_eq!(asked["ask"]["id"], 4);
        let denied = json!({"refused": {"why": "denied", "message": "the grant is closed"}});
        send_app(
            &mut channel,
            &json!({"answer": {"id": 4, "answer": denied}}),
        )
        .await;
        ready["op"] = json!("stop");
        ready["seq"] = json!(run["seq"].as_u64().unwrap() + 1);
        write_load(&mut channel, ready).await;
        let end = read_loaded(&mut channel).await;
        assert_eq!(end["op"], "ended");
        assert!(
            matches!(end["outcome"].as_str(), Some("stopped" | "returned")),
            "{end}"
        );
        assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));
    };
    let bound = std::time::Duration::from_secs(20);
    tokio::time::timeout(bound, run).await.unwrap();
}

/// A first message that does not say who the app runs for starts no guest.
#[tokio::test]
async fn an_app_without_its_start_message_never_runs() {
    use serde_json::json;
    let (program, made) = compiled_app(2, &v2_bytes("app")).await;
    for first in [
        json!({"event": {"revision": 1, "input": "opened"}}),
        json!({"revoked_all": {}}),
        json!({"start": {"capsule": "app"}}),
    ] {
        let (mut child, input, output) = ready_worker().await;
        let mut channel = tokio::io::join(output, input);
        run_app(&mut channel, 2, &program, &made).await;
        send_app(&mut channel, &first).await;
        let mut left = Vec::new();
        let read = tokio::io::AsyncReadExt::read_to_end(&mut channel, &mut left);
        let bound = std::time::Duration::from_secs(7);
        tokio::time::timeout(bound, read).await.unwrap().unwrap();
        assert!(left.is_empty(), "the worker went on after {first}");
        let status = tokio::time::timeout(bound, child.wait())
            .await
            .unwrap_or_else(|_| panic!("worker stayed alive after {first}"))
            .unwrap();
        assert!(!status.success());
    }
}

/// The app ends while its worker has not yet read everything that Home sent
/// before. A record in there, or the loss of the pipe, ends the worker.
#[tokio::test]
async fn an_apps_end_does_not_pass_what_home_sent_before_it() {
    use serde_json::json;
    use tokio::io::AsyncReadExt;
    // It asks Home for one right, waits for the answer and ends.
    let app = include_str!("../../../tests/fixtures/components/v1-asks-a-right.wat");
    let (program, made) = compiled_app(1, &wat::parse_str(app).unwrap()).await;
    for last in ["second Run", "lost pipe"] {
        let (mut child, mut input, mut output) = ready_worker().await;
        let ends = async {
            let mut channel = tokio::io::join(&mut output, &mut input);
            let run = run_app(&mut channel, 1, &program, &made).await;
            send_app(&mut channel, &start_message()).await;
            assert_eq!(read_loaded(&mut channel).await["op"], "guest_ready");
            assert_eq!(read_app(&mut channel).await["ask"]["id"], 1);
            let kept = at_once(&child, async {
                let refused = json!({"refused": {"why": "denied", "message": "no"}});
                let answer = json!({"answer": {"id": 1, "answer": refused}});
                send_app(&mut input, &answer).await;
                // Harmless, and slower to read than the app is to end. An empty
                // pipe holds them all.
                for _ in 0..450 {
                    send_app(&mut input, &json!({"revoked_all": {}})).await;
                }
                if last == "lost pipe" {
                    close_pipe(input).await;
                    return None;
                }
                write_load(&mut input, run).await;
                Some(input)
            })
            .await;
            assert!(!child.wait().await.unwrap().success(), "{last}");
            assert_eq!(output.read(&mut [0]).await.unwrap(), 0, "{last}");
            drop(kept);
        };
        let bound = Duration::from_secs(7);
        tokio::time::timeout(bound, ends).await.expect(last);
    }
}

#[tokio::test]
async fn confined_v2_lifecycle() {
    for case in [
        "returned",
        "run_trap",
        "finite",
        "parked",
        "ignore",
        "wait",
        "limited",
        "start_limit",
        "broken_pipe",
        "grace",
    ] {
        let (_data, worker) = confined_worker(Path::new(WORKER)).await;
        let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
        let mut channel = worker.into_worker_channel().unwrap();
        // Splitting the duplex keeps stdout open after the read half is
        // dropped. Close the real pipe once Loaded is in, then send Run.
        if case == "broken_pipe" {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                let no_start = STARTS.write().await;
                loaded_then(&mut channel, 2, case, |channel| channel.close_stdout()).await;
                drop(no_start);
                let status = *exit.wait_for(Option::is_some).await.unwrap();
                assert_ne!(status, Some(0), "{case} exit {status:?}");
            })
            .await
            .unwrap_or_else(|_| panic!("{case} timed out"));
            continue;
        }
        let (output, input) = tokio::io::split(&mut channel);
        let seconds = if matches!(case, "parked" | "returned" | "run_trap") {
            7
        } else {
            20
        };
        tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
            exchange(input, output, 2, case).await;
            let status = *exit.wait_for(Option::is_some).await.unwrap();
            assert_eq!(status, Some(0), "{case} exit {status:?}");
        })
        .await
        .unwrap_or_else(|_| panic!("{case} timed out"));
    }
}

#[tokio::test]
async fn worker_v2_lifecycle() {
    for case in [
        "returned",
        "finite",
        "run_trap",
        "parked",
        "start_stop",
        "ignore",
        "wait",
        "double",
        "wrong",
        "partial",
        "broken_pipe",
        "limited",
        "start_trap",
        "start_limit",
        "missing_events",
        "import",
        "grace",
    ] {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            exchange(&mut input, output, 2, case).await;
            assert_eq!(
                child.wait().await.unwrap().success(),
                !matches!(case, "broken_pipe" | "double" | "wrong" | "partial"),
                "{case}"
            );
        })
        .await
        .unwrap_or_else(|_| panic!("{case} timed out"));
    }
}

#[tokio::test]
async fn worker_loses_pipe_while_home_lives() {
    use tokio::io::AsyncReadExt;
    // The first guest never ends by itself, and at once after a Stop.
    for (case, stops) in [("eof", false), ("eof", true), ("stop_eof", true)] {
        let (mut child, mut input, mut output) = ready_worker().await;
        exchange(&mut input, &mut output, 2, case).await;
        let guest = v2_bytes(case);
        let stop = serde_json::json!({
            "v": 1, "op": "stop", "activation": "bootstrap", "generation": 1, "seq": 3,
            "total": guest.len(), "digest": hex::encode(Sha256::digest(&guest)),
        });
        at_once(&child, async {
            if stops {
                write_load(&mut input, stop).await;
            }
            close_pipe(input).await;
        })
        .await;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            assert!(!child.wait().await.unwrap().success());
            assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn worker_loses_home() {
    kill_home("worker_loses_home").await;
}

#[tokio::test]
async fn confined_worker_loses_home() {
    kill_home("confined_worker_loses_home").await;
}

// The disposable Home has one worker. The only write-only pipe above stdio that
// Home opened itself feeds that worker. Open it through Home, since the worker
// is non-dumpable. One without close-on-exec came with Home's start: GitHub's
// runner can leave a pipe of its own open in every program that it starts.
#[cfg(target_os = "linux")]
fn hold_worker_input(home: u32) -> std::fs::File {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let root = std::path::PathBuf::from(format!("/proc/{home}"));
    let mut writers = Vec::new();
    for entry in std::fs::read_dir(root.join("fd")).unwrap() {
        let path = entry.unwrap().path();
        let fd = path.file_name().unwrap().to_str().unwrap();
        if fd.parse::<u32>().unwrap() <= 2 || !path.metadata().unwrap().file_type().is_fifo() {
            continue;
        }
        let info = std::fs::read_to_string(root.join("fdinfo").join(fd)).unwrap();
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .unwrap();
        let flags = i32::from_str_radix(flags.trim(), 8).unwrap();
        if flags & libc::O_ACCMODE == libc::O_WRONLY && flags & libc::O_CLOEXEC != 0 {
            writers.push(path);
        }
    }
    assert_eq!(writers.len(), 1, "expected only the worker stdin writer");
    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&writers[0])
        .unwrap()
}

async fn kill_home(test: &str) {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::timeout;
    const CASE: &str = "CORE3_DISPOSABLE_HOME";
    if let Ok(case) = std::env::var(CASE) {
        if test == "confined_worker_loses_home" {
            let (_data, worker) = confined_worker(Path::new(WORKER)).await;
            let mut channel = worker.into_worker_channel().unwrap();
            let (output, input) = tokio::io::split(&mut channel);
            exchange(input, output, 2, &case).await;
            // This isolated Home has just one child besides the ps probe. The
            // whole path: for each folder of PATH without a `ps`, macOS makes a
            // child that ends at once, and a busy Mac still lists it here.
            let mut ps = std::process::Command::new("/bin/ps")
                .args(["-axo", "pid=,ppid=,command="])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let probe = ps.id();
            let rows = elastos_common::test_process::finish(&mut ps, None).unwrap();
            assert!(rows.status.success());
            let rows = String::from_utf8_lossy(&rows.stdout);
            let children: Vec<_> = rows
                .lines()
                .filter_map(|line| {
                    let mut ids = line.split_whitespace().map(|id| id.parse::<u32>());
                    let pid = ids.next()?.unwrap();
                    let child = ids.next()?.unwrap() == std::process::id() && pid != probe;
                    child.then_some((pid, line))
                })
                .collect();
            assert_eq!(children.len(), 1, "{children:?}");
            println!("worker={}", children[0].0);
            std::future::pending::<()>().await;
        }
        let (mut worker, mut input, mut output) = ready_worker().await;
        exchange(&mut input, &mut output, 2, &case).await;
        println!("worker={}", worker.id().unwrap());
        panic!("worker exited before Home: {:?}", worker.wait().await);
    }
    for case in ["home_start", "home_park"] {
        let data = tempfile::tempdir().unwrap();
        let mut home = spawn_fixture(
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env("TMPDIR", data.path())
                .env(CASE, case)
                .stdout(std::process::Stdio::piped()),
        )
        .await;
        let mut lines = BufReader::new(home.stdout.take().unwrap()).lines();
        let pid: libc::pid_t = timeout(Duration::from_secs(10), async {
            loop {
                let line = lines.next_line().await.unwrap().expect("Home ready");
                if let Some((_, id)) = line.rsplit_once("worker=") {
                    break id.parse().unwrap();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
        // Only the confined Linux launch arms PDEATHSIG. Keep stdin open
        // across Home's death so that EOF cannot end the worker.
        #[cfg(target_os = "linux")]
        let held =
            (test == "confined_worker_loses_home").then(|| hold_worker_input(home.id().unwrap()));
        timeout(Duration::from_secs(2), async {
            home.kill().await.unwrap();
            while unsafe { libc::kill(pid, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
        })
        .await
        .expect(case);
        #[cfg(target_os = "linux")]
        if let Some(mut writer) = held {
            use std::io::Write;
            assert_eq!(
                writer.write(&[0]).unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }
    }
}

/// Order the loaded program to answer questions, as Home does.
async fn answering(
    program: &[u8],
    part: bool,
) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    let (_data, worker) = confined_worker(Path::new(WORKER)).await;
    let mut channel = worker.into_worker_channel().unwrap();
    let (mut order, seq) = load_all(&mut channel, program).await;
    order["op"] = serde_json::json!("answer");
    order["seq"] = serde_json::json!(seq);
    if part {
        order["part"] = serde_json::json!(true);
    }
    write_load(&mut channel, order).await;
    assert_eq!(read_loaded(&mut channel).await["op"], "guest_ready");
    channel
}

/// Send `head` with `bytes`, and hear what comes next.
async fn say(
    channel: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    head: serde_json::Value,
    bytes: &[u8],
) -> (serde_json::Value, Vec<u8>) {
    use elastos_common::worker_load::app::{next_frame, pack, unpack};
    use tokio::io::AsyncWriteExt;
    let message = pack(&head, bytes).unwrap();
    let mut sent = 0;
    while sent < message.len() {
        let frame = next_frame(&message, &mut sent);
        channel.write_all(&frame).await.unwrap();
    }
    channel.flush().await.unwrap();
    let heard = tokio::time::timeout(Duration::from_secs(20), read_message(channel));
    unpack(heard.await.expect("an answer in time")).unwrap()
}

/// The rules of a WebSpace under the real fence: it answers, it remembers
/// nothing, and one question that never ends breaks itself alone.
#[tokio::test]
async fn a_confined_worker_answers_with_the_program_of_a_webspace() {
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let program = wat::parse_str(
        r#"(module (memory (export "memory") 1) (global $n (mut i32) (i32.const 0))
            (data (i32.const 64) "xxxxxxxx")
            (func (export "alloc") (param i32) (result i32) i32.const 1024)
            (func (export "run") (param i32 i32) (result i64)
                (if (i32.eqz (local.get 1)) (then (loop $on (br $on))))
                (global.set $n (i32.add (global.get $n) (local.get 1)))
                (i64.or (i64.shl (i64.const 64) (i64.const 32))
                    (i64.extend_i32_u (global.get $n)))))"#,
    )
    .unwrap();
    let mut worker = answering(&program, false).await;
    for (number, question, head, answer) in [
        (1, &b"ab"[..], "said", &b"xx"[..]),
        (2, b"ab", "said", b"xx"),
        (3, b"", "broke", b""),
        (4, b"a", "said", b"x"),
    ] {
        let asked = json!({"asked": {"number": number}});
        let (heard, bytes) = say(&mut worker, asked, question).await;
        let why = String::from_utf8_lossy(&bytes);
        assert_eq!(heard, json!({head: {"number": number}}), "{why}");
        if head == "said" {
            assert_eq!(bytes, answer);
        }
    }
    // Home closes the pipe, and the worker ends without a word.
    let no_start = STARTS.write().await;
    worker.shutdown().await.unwrap();
    drop(no_start);
    let mut more = [0];
    let rest = tokio::time::timeout(Duration::from_secs(2), worker.read(&mut more));
    assert_eq!(rest.await.unwrap().unwrap(), 0);
}

/// The programs of the cameras, as `elastos-abilities` builds them for its tests.
fn camera(name: &str) -> Vec<u8> {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/cameras");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cameras");
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut cargo = std::process::Command::new(env!("CARGO"));
    cargo.args(["build", "--release", "--locked"]);
    cargo.args(["--target", "wasm32-unknown-unknown", "--manifest-path"]);
    cargo.arg(example.join("Cargo.toml"));
    cargo.env("CARGO_TARGET_DIR", &target);
    for flags in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"] {
        cargo.env_remove(flags);
    }
    for wrapper in ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
        cargo.env_remove(wrapper);
    }
    assert!(cargo.status().unwrap().success());
    let built = target.join("wasm32-unknown-unknown/release");
    let core = std::fs::read(built.join(format!("{name}.wasm"))).unwrap();
    let encoder = wit_component::ComponentEncoder::default();
    let encoder = encoder.module(&core).unwrap();
    encoder.validate(true).encode().unwrap()
}

/// A part under the real fence. It describes itself, and what it wants from
/// others it asks this process for, as it would ask Home.
#[tokio::test]
async fn a_confined_worker_runs_a_part_and_asks_home_for_the_rest() {
    use serde_json::json;
    let mut worker = answering(&camera("wall"), true).await;
    let work = serde_json::to_vec(&json!("describe")).unwrap();
    let (heard, done) = say(&mut worker, json!({"asked": {"number": 1}}), &work).await;
    let why = String::from_utf8_lossy(&done);
    assert_eq!(heard, json!({"said": {"number": 1}}), "{why}");
    let done: serde_json::Value = serde_json::from_slice(&done).unwrap();
    let described = &done["described"];
    assert_eq!(described["doors"], json!(["others"]), "{done}");
    let ability = &described["portrait"]["abilities"][0];

    let act = json!({"act": {
        "ability": ability["name"], "action": ability["actions"][0]["name"], "input": [],
    }});
    let act = serde_json::to_vec(&act).unwrap();
    let mut heard = say(&mut worker, json!({"asked": {"number": 2}}), &act).await;
    let mut wanted = 0;
    while heard.0 == json!({"wants": {"number": 2}}) {
        wanted += 1;
        let wish: serde_json::Value = serde_json::from_slice(&heard.1).unwrap();
        // There is no other part here.
        let given = match wish == "known" {
            true => json!({"known": []}),
            false => json!({"found": []}),
        };
        let given = serde_json::to_vec(&given).unwrap();
        heard = say(&mut worker, json!({"given": {"number": 2}}), &given).await;
    }
    assert!(wanted > 0, "it never asked for a camera");
    assert_eq!(heard.0, json!({"said": {"number": 2}}));
    let done: serde_json::Value = serde_json::from_slice(&heard.1).unwrap();
    assert!(done["acted"].is_object(), "{done}");

    // What is no part says so, and the worker goes on.
    let mut worker = answering(b"\0asm\x01\0\0\0", true).await;
    for number in 1..3 {
        let asked = json!({"asked": {"number": number}});
        let (heard, why) = say(&mut worker, asked, &work).await;
        assert_eq!(heard, json!({"broke": {"number": number}}));
        let why = String::from_utf8(why).unwrap();
        assert!(why.contains("no program that Home can run"), "{why}");
    }
}
