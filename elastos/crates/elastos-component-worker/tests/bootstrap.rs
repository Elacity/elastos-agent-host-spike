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
        .env_clear()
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
    read_for(output, std::time::Duration::from_secs(7)).await
}

async fn read_for(
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    limit: std::time::Duration,
) -> serde_json::Value {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(limit, async {
        let header = output.read_u32().await;
        assert!(header.is_ok(), "expected a worker frame, got {header:?}");
        let len = header.unwrap();
        assert!((1..=65_536).contains(&len));
        let mut body = vec![0; len as usize];
        output.read_exact(&mut body).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    })
    .await
    .unwrap()
}

async fn confined_worker() -> (tempfile::TempDir, elastos_runtime::provider::Confined) {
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
    (data, worker)
}

#[tokio::test]
async fn checked_worker_exchanges_load_through_the_confined_pipe() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_data, worker) = confined_worker().await;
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

fn v1_bytes(case: &str) -> Vec<u8> {
    if case == "import" {
        return include_bytes!(
            "../../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"
        )
        .to_vec();
    }
    let (start, run) = match case {
        "run_trap" => ("", "unreachable"),
        "start_stop" => ("(func $hold (loop br 0)) (start $hold)", "unreachable"),
        "start_trap" => ("(func $fail unreachable) (start $fail)", ""),
        "replay" | "stop" | "limited" | "message_v1" => ("", "(loop $again (br $again))"),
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
        (func (export "run") (result i32) {run} (i32.const 0)) {start})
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
        "message" | "message_bad" | "message_duplicate" | "message_legacy" => {
            // Require exactly Message("S3c!"), Closed, then end of stream.
            let check = r#"(global $seen (mut i32) (i32.const 0))
              (func $check
                global.get $seen i32.eqz
                if
                  i32.const 128 i32.load8_u i32.const 2 i32.ne if unreachable end
                  i32.const 136 i32.load i32.const 4 i32.ne if unreachable end
                  i32.const 132 i32.load i32.load i32.const 0x21633353 i32.ne if unreachable end
                else
                  global.get $seen i32.const 1 i32.ne if unreachable end
                  i32.const 128 i32.load8_u i32.const 5 i32.ne if unreachable end
                end
                global.get $seen i32.const 1 i32.add global.set $seen)"#;
            source
                .replace("(func $next", &format!("{check}\n    (func $next"))
                .replace("br_if $again", "if call $check br $again end")
                .replace("call $next return", "call $check call $next return")
                .replace(
                    "call $done",
                    "global.get $seen i32.const 2 i32.ne if unreachable end call $done",
                )
        }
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
                // Keep the start busy beyond the observer's two-second bound.
                "home_start" => "(loop $spin i32.const 0 memory.grow drop br $spin)",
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
        "parked" | "broken_pipe" | "home_park" | "eof" | "partial" | "wrong" => {
            return wat::parse_str(source).unwrap()
        }
        _ => panic!("unknown v2 case {case}"),
    };
    assert_ne!(source, guest);
    wat::parse_str(guest).unwrap()
}

async fn load_guest(
    input: &mut (impl tokio::io::AsyncWrite + Unpin),
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    chunk: Vec<u8>,
) -> impl Fn(&str, u64) -> serde_json::Value {
    use elastos_common::worker_load::{Admitted, Load};
    use serde_json::json;
    use tokio::io::AsyncWriteExt;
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
    let record = move |op: &str, seq: u64| {
        json!({
            "v": 1, "op": op, "activation": "bootstrap", "generation": 1,
            "seq": seq, "total": total, "digest": hex::encode(digest),
        })
    };
    assert_eq!(read_loaded(output).await, record("loaded", 1));
    record
}

#[tokio::test]
async fn worker_bounds_blocked_ended_flush() {
    use std::io::Write;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (reader, mut fill) = std::io::pipe().unwrap();
    let mut output = tokio::fs::File::from_std(std::fs::File::from(OwnedFd::from(reader)));
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(fill.try_clone().unwrap())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(b"{\"op\":\"launch_verified\"}\n")
        .await
        .unwrap();
    let mut ready = [0; 15];
    tokio::time::timeout(Duration::from_secs(2), output.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"{\"ready\":true}\n");
    let record = load_guest(&mut input, &mut output, v2_bytes("parked")).await;
    let mut run = record("run", 2);
    run["bus"] = 2.into();
    run["calls"] = true.into();
    write_load(&mut input, run).await;
    assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
    // Fill the idle stdout pipe, then restore blocking writes before Stop.
    let fd = fill.as_raw_fd();
    let flags = |mode: libc::c_int| unsafe { libc::fcntl(fd, libc::F_SETFL, mode) };
    assert_eq!(flags(libc::O_NONBLOCK), 0);
    for block in [&[0; 4096][..], &[0][..]] {
        loop {
            if let Err(err) = fill.write_all(block) {
                assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
                break;
            }
        }
    }
    assert_eq!(flags(0), 0);
    let before = Instant::now();
    write_load(&mut input, record("stop", 3)).await;
    let status = tokio::time::timeout(Duration::from_secs(7), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(before.elapsed() >= Duration::from_secs(4));
}

async fn exchange(
    mut input: impl tokio::io::AsyncWrite + Unpin,
    mut output: impl tokio::io::AsyncRead + Unpin,
    bus: u64,
    case: &str,
) {
    use serde_json::json;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::timeout;
    if matches!(
        case,
        "approval" | "wrong_handle" | "stop_approval" | "stop_return"
    ) {
        return approval(input, output, case).await;
    }
    if case == "offers" {
        return offers(input, output, case).await;
    }
    let calls =
        case.starts_with("bus_") || (case.starts_with("message") && case != "message_legacy");
    let case = case.strip_prefix("bus_").unwrap_or(case);
    let chunk = if bus == 2 {
        v2_bytes(case)
    } else {
        v1_bytes(case)
    };
    let record = load_guest(&mut input, &mut output, chunk).await;
    let mut run = record("run", 2);
    run["bus"] = json!(if case == "v2" { 2 } else { bus });
    if calls {
        run["calls"] = json!(true);
    }
    if case == "digest" {
        run["digest"] = json!("00".repeat(32));
    }
    if case == "broken_pipe" {
        // The unmodified guest would park forever if run followed a failed Ready write.
        drop(output);
        write_load(&mut input, run).await;
        return;
    }
    write_load(&mut input, run.clone()).await;
    let ready = !matches!(
        case,
        "start_trap" | "start_limit" | "missing_events" | "import" | "digest" | "v2"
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
    if case.starts_with("message") {
        let event = |id: u64| {
            let mut frame = record("event", 2 + id);
            frame["id"] = json!(id);
            frame["index"] = json!(0);
            frame["size"] = json!(4);
            frame["chunk"] = json!(if case == "message_bad" {
                "UzNjPw=="
            } else {
                "UzNjIQ=="
            });
            frame
        };
        write_load(&mut input, event(1)).await;
        if case == "message_duplicate" {
            write_load(&mut input, event(2)).await;
        }
    }
    let stop = record("stop", if case == "message" { 4 } else { 3 });
    match case {
        "message_duplicate" | "message_v1" | "message_legacy" => (),
        "digest" | "v2" => (),
        "replay" => write_load(&mut input, run).await,
        "home_start" | "home_park" | "eof" => return,
        "stop_eof" => {
            write_load(&mut input, stop).await;
            return;
        }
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
            write_load(&mut input, stop.clone()).await;
            write_load(&mut input, stop).await;
        }
        "parked" | "stop" | "start_stop" | "ignore" | "wait" | "message" => {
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
                "start_limit" => "limited",
                _ => "trapped",
            });
            assert_eq!(read_loaded(&mut output).await, end, "{case}");
        }
    }
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0, "{case}");
}

#[tokio::test]
async fn confined_message_then_stop() {
    confined_exchange(2, "message").await;
}

#[tokio::test]
async fn worker_message_then_stop() {
    for case in [
        "message_legacy",
        "message",
        "bus_double",
        "bus_partial",
        "message_bad",
        "message_duplicate",
        "message_v1",
    ] {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            let bus = if case == "message_v1" { 1 } else { 2 };
            exchange(&mut input, output, bus, case).await;
            let valid = matches!(case, "message" | "message_bad");
            assert_eq!(child.wait().await.unwrap().success(), valid, "{case}");
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn confined_v1() {
    confined_exchange(1, "returned").await;
}

async fn confined_exchange(bus: u64, case: &str) {
    let (_data, worker) = confined_worker().await;
    let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
    let mut channel = worker.into_worker_channel().unwrap();
    let (output, input) = tokio::io::split(&mut channel);
    tokio::time::timeout(std::time::Duration::from_secs(7), async {
        exchange(input, output, bus, case).await;
        assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn worker_v1_lifecycle() {
    let success = ["returned", "run_trap", "start_trap", "import", "limited"];
    let stops = ["stop", "start_stop"];
    let refusals = ["digest", "replay", "v2"];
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

#[tokio::test]
async fn confined_v2_lifecycle() {
    for case in ["parked", "returned", "run_trap"] {
        let (_data, worker) = confined_worker().await;
        let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
        let mut channel = worker.into_worker_channel().unwrap();
        let (output, input) = tokio::io::split(&mut channel);
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            exchange(input, output, 2, case).await;
            assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn worker_v2_lifecycle() {
    for case in [
        "returned",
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
        .unwrap();
    }
}

#[tokio::test]
async fn worker_loses_pipe_while_home_lives() {
    use tokio::io::AsyncReadExt;
    for case in ["eof", "stop_eof", "bus_eof", "bus_stop_eof"] {
        let (mut child, input, mut output) = ready_worker().await;
        exchange(input, &mut output, 2, case).await;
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

async fn kill_home(test: &str) {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::timeout;
    const CASE: &str = "CORE3_DISPOSABLE_HOME";
    if let Ok(case) = std::env::var(CASE) {
        if test == "confined_worker_loses_home" {
            let (_data, worker) = confined_worker().await;
            let mut channel = worker.into_worker_channel().unwrap();
            let (output, input) = tokio::io::split(&mut channel);
            exchange(input, output, 2, &case).await;
            // This isolated Home has just one child besides the ps probe.
            let ps = std::process::Command::new("ps")
                .args(["-axo", "pid=,ppid="])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let probe = ps.id();
            let rows = ps.wait_with_output().unwrap();
            assert!(rows.status.success());
            let children: Vec<_> = std::str::from_utf8(&rows.stdout)
                .unwrap()
                .lines()
                .filter_map(|line| {
                    let mut ids = line.split_whitespace().map(|id| id.parse::<u32>().unwrap());
                    let pid = ids.next()?;
                    (ids.next()? == std::process::id() && pid != probe).then_some(pid)
                })
                .collect();
            assert_eq!(children.len(), 1);
            println!("worker={}", children[0]);
            std::future::pending::<()>().await;
        }
        let (mut worker, mut input, mut output) = ready_worker().await;
        exchange(&mut input, &mut output, 2, &case).await;
        println!("worker={}", worker.id().unwrap());
        panic!("worker exited before Home: {:?}", worker.wait().await);
    }
    for case in ["home_start", "home_park"] {
        let data = tempfile::tempdir().unwrap();
        let mut home = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("TMPDIR", data.path())
            .env(CASE, case)
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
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
    }
}

#[tokio::test]
async fn confined_v1_ask_then_invoke() {
    confined_exchange(1, "offers").await;
}

#[tokio::test]
async fn worker_v1_ask_then_invoke() {
    let valid = ["offers", "stop_ask", "stop_invoke", "stop_context", "early"];
    for case in valid
        .into_iter()
        .chain(["unmatched", "duplicate", "wrong_method"])
    {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            offers(&mut input, output, case).await;
            let status = child.wait().await.unwrap();
            assert_eq!(status.success(), valid.contains(&case), "{case}");
        })
        .await
        .unwrap();
    }
}

async fn offers(
    mut input: impl tokio::io::AsyncWrite + Unpin,
    mut output: impl tokio::io::AsyncRead + Unpin,
    case: &str,
) {
    use elastos_common::worker_load::{
        bus::{Assembly, Payload},
        Loaded,
    };
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut wat = include_str!("../../../tests/fixtures/components/non-agent-model.wat").replace(
        "i32.const 0))\n  (core instance $guest-i",
        // The body must be exactly {"s":37}.
        r#"i32.const 784 i32.load i32.const 8 i32.ne if unreachable end
           i32.const 780 i32.load i64.load i64.const 0x7d37333a2273227b i64.ne if unreachable end
           i32.const 0))
  (core instance $guest-i"#,
    );
    assert!(wat.contains("i64.ne"));
    if case == "early" {
        wat = wat.replace(
            "(elem (i32.const 0) func $request $invoke))",
            r#"
            (elem (i32.const 0) func $request $invoke)
            (func $early i32.const 256 i32.const 22 i32.const 352 i32.const 1
              i32.const 328 i32.const 2 i32.const 512 call $request unreachable)
            (start $early))"#,
        );
    }
    let context = case == "stop_context";
    let bytes = if context {
        v1_bytes("import")
    } else {
        wat::parse_str(wat).unwrap()
    };
    let record = load_guest(&mut input, &mut output, bytes).await;
    let loaded = Loaded::decode(record("loaded", 1).to_string().as_bytes()).unwrap();
    let mut run = record("run", 2);
    run["bus"] = json!(1);
    run["calls"] = json!(true);
    write_load(&mut input, run).await;
    let ended = |seq, outcome: &str| {
        let mut end = record("ended", seq);
        end["outcome"] = json!(outcome);
        end
    };
    if case == "early" {
        assert_eq!(read_loaded(&mut output).await, ended(2, "trapped"));
        return;
    }
    assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
    let resource = "elastos://model/offers";
    let handle = "opaque-3d";
    let ask = if context {
        json!({"kind":"context"})
    } else {
        json!({"kind":"request","resource":resource,"action":"read","reason":"n9"})
    };
    let invoke = json!({"kind":"invoke","resource":resource,"operation":"offers_list","grant":handle,"body":{}});
    for (id, expected) in [(1, ask), (2, invoke)] {
        let seq = id + 2;
        let frame = read_loaded(&mut output).await;
        let raw = serde_json::to_vec(&frame).unwrap();
        let (got, Payload::Call(call)) = Assembly::new(&loaded).push(seq, &raw).unwrap().unwrap()
        else {
            panic!("expected call")
        };
        assert_eq!((got, serde_json::to_value(call).unwrap()), (id, expected));
        if context || matches!((case, id), ("stop_ask", 1) | ("stop_invoke", 2)) {
            write_load(&mut input, record("stop", seq)).await;
            assert_eq!(read_loaded(&mut output).await, ended(seq + 1, "stopped"));
            break;
        }
        let reply = if (id == 1 && case != "wrong_method") || case == "duplicate" {
            json!({"kind":"grant","handle":handle,"expires_at_ms":123})
        } else {
            // Split the reply across frames while keeping the guest's body check exact.
            json!({"kind":"result","status":"ok","body":{"s":37},"audit":"x".repeat(32768)})
        };
        let reply = Payload::Reply(serde_json::from_value(reply).unwrap());
        let reply_id = match case {
            "duplicate" => 1,
            "unmatched" => 9,
            _ => id,
        };
        let mut wire = vec![];
        for (index, part) in reply.parts(reply_id).unwrap().enumerate() {
            part.write(&loaded, seq + index as u64, &mut wire).unwrap();
        }
        input.write_all(&wire).await.unwrap();
        if case == "wrong_method" || reply_id != id {
            break;
        }
        if id == 2 {
            assert_eq!(read_loaded(&mut output).await, ended(5, "returned"));
        }
    }
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0, "{case}");
}

#[tokio::test]
async fn confined_v2_approval_with_event_pending() {
    confined_exchange(2, "approval").await;
}

#[tokio::test]
async fn worker_v2_approval_with_event_pending() {
    for case in [
        "approval",
        "wrong_handle",
        "stop_approval",
        "stop_return",
        "bus_ignore",
        "bus_wait",
    ] {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            exchange(&mut input, output, 2, case).await;
            assert!(child.wait().await.unwrap().success(), "{case}");
        })
        .await
        .unwrap();
    }
}

async fn approval(
    mut input: impl tokio::io::AsyncWrite + Unpin,
    mut output: impl tokio::io::AsyncRead + Unpin,
    case: &str,
) {
    use elastos_common::worker_load::{
        bus::{Assembly, Payload, Reply},
        Loaded,
    };
    use serde_json::json;
    use tokio::io::AsyncWriteExt;
    let raw = include_str!("../../../tests/fixtures/components/v2-grant-event.wat");
    let stop = matches!(case, "stop_approval" | "stop_return");
    // A guest that task.returns the approval error must still end as a stop.
    // The parking guest never takes that return, so it cannot catch the trap.
    let returned = if case == "stop_return" {
        let needle = concat!(
            "local.get $result i32.const 2 i32.ne\n",
            "        if unreachable end\n",
            "        call $stay\n",
            "        return",
        );
        let replacement = concat!(
            "local.get $result i32.const 2 i32.ne\n",
            "        if unreachable end\n",
            "        i32.const 1536 i32.load8_u\n",
            "        i32.eqz\n",
            "        if\n",
            "          call $stay\n",
            "          return\n",
            "        end\n",
            "        i32.const 1 i32.const 2 i32.const 208 i32.const 7 call $done\n",
            "        i32.const 0\n",
            "        return",
        );
        let rewritten = raw.replace(needle, replacement);
        assert_ne!(rewritten, raw, "approval error must task.return");
        rewritten
    } else {
        raw.to_string()
    };
    let source = returned.as_str();
    // Only the Message callback can issue the second ask. Both immediate
    // and deferred completions enter $stay. Inspect both result records.
    let guest = source
        .replace(
            "1536 call $request",
            "1536 global.get $saw-stream i32.const 64 i32.mul i32.add call $request",
        )
        .replace(
            "i32.const 1 global.set $saw-stream",
            "i32.const 8 i32.load8_u i32.const 2 i32.ne if unreachable end
             i32.const 1 global.set $saw-stream call $ask return",
        )
        .replace(
            "(func $stay (result i32)",
            r#"
          (global $count (mut i32) (i32.const 0))
          (func $check (param $base i32) (param $id i32)
            local.get $base i32.load8_u if unreachable end
            local.get $base i32.load offset=12 i32.const 1 i32.ne if unreachable end
            local.get $base i32.load offset=8 i32.load8_u local.get $id i32.ne if unreachable end
            local.get $base i32.load8_u offset=32 i32.const 1 i32.ne if unreachable end
            local.get $base i64.load offset=40 i64.const 123 i64.ne if unreachable end)
          (func $stay (result i32)
            global.get $count i32.const 1 i32.add global.set $count
            global.get $count i32.const 2 i32.eq if
              i32.const 1536 i32.const 65 call $check
              i32.const 1600 i32.const 66 call $check
              call $finish return
            end
            global.get $set i32.const 4 i32.shl i32.const 2 i32.or)
          (func $unused (result i32)"#,
        );
    let bytes = wat::parse_str(if stop { source } else { &guest }).unwrap();
    let record = load_guest(&mut input, &mut output, bytes).await;
    let loaded = Loaded::decode(record("loaded", 1).to_string().as_bytes()).unwrap();
    let mut run = record("run", 2);
    run["bus"] = json!(2);
    run["calls"] = json!(true);
    write_load(&mut input, run).await;
    assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
    let mut end = record("ended", if stop { 4 } else { 5 });
    for id in 1..=2 {
        let raw = serde_json::to_vec(&read_loaded(&mut output).await).unwrap();
        let (got, Payload::Call(call)) =
            Assembly::new(&loaded).push(id + 2, &raw).unwrap().unwrap()
        else {
            panic!("expected ask")
        };
        assert_eq!(got, id);
        assert_eq!(
            serde_json::to_value(call).unwrap(),
            json!({"kind":"request",
            "resource":"localhost://Local/note.txt","action":"read","reason":"because"})
        );
        if stop {
            let before = std::time::Instant::now();
            write_load(&mut input, record("stop", 3)).await;
            end["outcome"] = json!("stop_deadline");
            assert_eq!(read_loaded(&mut output).await, end);
            assert!(before.elapsed() >= std::time::Duration::from_millis(200));
            return;
        }
        if id == 1 {
            let mut wire = vec![];
            for part in Payload::Event(vec![7]).parts(1).unwrap() {
                part.write(&loaded, 3, &mut wire).unwrap();
            }
            input.write_all(&wire).await.unwrap();
        }
    }
    let wrong = case == "wrong_handle";
    let mut wire = vec![];
    for (id, handle) in [(2, "B"), (1, if wrong { "X" } else { "A" })] {
        let reply = Payload::Reply(Reply::Grant {
            handle: handle.into(),
            expires_at_ms: Some(123),
        });
        for part in reply.parts(id).unwrap() {
            part.write(&loaded, 6 - id, &mut wire).unwrap();
        }
    }
    input.write_all(&wire).await.unwrap();
    end["outcome"] = json!(if wrong { "trapped" } else { "returned" });
    assert_eq!(read_loaded(&mut output).await, end);
}

#[tokio::test]
async fn worker_v2_empty_request_loop_is_limited() {
    use std::time::{Duration, Instant};
    use tokio::io::AsyncReadExt;
    let (mut child, mut input, mut output) = ready_worker().await;
    let bound = tokio::time::timeout(Duration::from_secs(40), async {
        let bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-refused-request-loop.wat"
        ))
        .unwrap();
        let record = load_guest(&mut input, &mut output, bytes).await;
        let mut run = record("run", 2);
        run["bus"] = serde_json::json!(2);
        run["calls"] = serde_json::json!(true);
        write_load(&mut input, run).await;
        assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
        let started = Instant::now();
        let ended = read_for(&mut output, Duration::from_secs(30)).await;
        let elapsed = started.elapsed();
        let mut expect = record("ended", 3);
        expect["outcome"] = serde_json::json!("limited");
        assert_eq!(ended, expect);
        // One thousand 10 ms ticks. A fuel spin ends in about two seconds,
        // and a deadline reset on every refusal never ends.
        assert!(
            elapsed >= Duration::from_secs(9),
            "execution bound arrived early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(25),
            "execution bound arrived late: {elapsed:?}"
        );
        assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
        assert!(child.wait().await.unwrap().success());
    })
    .await;
    assert!(
        bound.is_ok(),
        "empty request loop was not limited: {bound:?}"
    );
}

#[tokio::test]
async fn worker_v2_context_round_trip_and_stop() {
    for case in ["round_trip", "stop"] {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            context_case(&mut input, output, case).await;
            assert!(child.wait().await.unwrap().success(), "{case}");
        })
        .await
        .unwrap();
    }
}

async fn context_case(
    mut input: impl tokio::io::AsyncWrite + Unpin,
    mut output: impl tokio::io::AsyncRead + Unpin,
    case: &str,
) {
    use elastos_common::worker_load::{
        bus::{Assembly, Payload, Reply},
        Loaded,
    };
    use serde_json::json;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-worker-context.wat"
    ))
    .unwrap();
    let record = load_guest(&mut input, &mut output, bytes).await;
    let mut run = record("run", 2);
    run["bus"] = json!(2);
    run["calls"] = json!(true);
    write_load(&mut input, run).await;
    assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
    let raw = serde_json::to_vec(&read_loaded(&mut output).await).unwrap();
    let loaded = Loaded::decode(record("loaded", 1).to_string().as_bytes()).unwrap();
    let (got, Payload::Call(call)) = Assembly::new(&loaded).push(3, &raw).unwrap().unwrap() else {
        panic!("expected context");
    };
    assert_eq!(got, 1);
    assert_eq!(
        serde_json::to_value(call).unwrap(),
        json!({"kind": "context"})
    );
    let mut end = record("ended", 4);
    if case == "stop" {
        let before = Instant::now();
        write_load(&mut input, record("stop", 3)).await;
        end["outcome"] = json!("stopped");
        assert_eq!(read_loaded(&mut output).await, end);
        assert!(
            before.elapsed() < Duration::from_millis(200),
            "stop during context waited for the grace"
        );
        assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
        return;
    }
    let reply = Payload::Reply(Reply::Context {
        principal: Some("person".into()),
        capsule: "guest-capsule".into(),
        session: "session-9".into(),
        device: Some("phone".into()),
        cid: Some("cid-9".into()),
    });
    let mut wire = vec![];
    for part in reply.parts(1).unwrap() {
        part.write(&loaded, 3, &mut wire).unwrap();
    }
    input.write_all(&wire).await.unwrap();
    end["outcome"] = json!("returned");
    assert_eq!(read_loaded(&mut output).await, end);
    assert_eq!(output.read(&mut [0]).await.unwrap(), 0);
}
