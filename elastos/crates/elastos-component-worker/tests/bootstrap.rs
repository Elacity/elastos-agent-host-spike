#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_common::worker_load::Loaded;
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderBridge};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, Instant};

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
    let mut child = tokio::process::Command::new(binary)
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
    let (init, run) = match case {
        "static_data" => (
            r#"(data (i32.const 64) "x")"#,
            "(if (i32.ne (i32.load8_u (i32.const 64)) (i32.const 120)) (then unreachable))",
        ),
        "run_trap" => ("", "unreachable"),
        "start_trap" => ("(func $fail unreachable) (start $fail)", ""),
        "replay" | "stop" | "limited" | "epoch" => ("", "(loop $again (br $again))"),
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

fn proxy_guest(case: &str) -> String {
    let mut guest = include_str!("../../../tests/fixtures/components/v2-journey.wat").to_owned();
    let mut edit = |from: &str, to: &str| {
        assert_eq!(guest.matches(from).count(), 1, "{case}: {from}");
        guest = guest.replacen(from, to, 1);
    };
    match case {
        "proxy" => {}
        "reuse" => {
            // Delay the first request until one read completes. Once the
            // guest has a grant, use its usual event handler.
            edit("call $begin-request)", "call $begin-event)");
            let handler = "(func $on-event (param $code i32) (result i32)";
            edit(
                handler,
                &format!(
                    "{handler}\n      global.get $glen i32.eqz if call $begin-request return end"
                ),
            );
        }
        "drop_events" => {
            // Use the drop shim for the event stream. This guest ends
            // after the capability reply, before opening a body stream.
            edit("stream.drop-readable $body", "stream.drop-readable $events");
            edit(
                "local.get $events global.set $events",
                "local.get $events call $drop",
            );
            // The grant's optional u64 aligns either result payload to 8.
            // Require result.err (1) and bus-error.denied (0) after revoke.
            edit(
                "i32.const 1536 i32.load8_u i32.const 0 i32.ne if i32.const 1 call $fail return end",
                "i32.const 1536 i32.load8_u i32.const 1 i32.ne if unreachable end
                 i32.const 1544 i32.load8_u if unreachable end
                 call $finish return",
            );
        }
        _ => panic!("unknown proxy case {case}"),
    }
    guest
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
        "start_trap" | "start_limit" => {
            let body = if case == "start_trap" {
                "unreachable"
            } else {
                "(loop $spin br $spin)"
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
        // Keep both ends of a private stream. Closing the host stream cannot
        // wake this guest, even if Stop beats the first poll.
        "stop_deadline" => source.replacen(
            "local.get $stream global.set $events",
            "call $new-stream global.set $other global.get $other i32.wrap_i64 global.set $events",
            1,
        ),
        "proxy" | "reuse" | "drop_events" => proxy_guest(case),
        "parked" | "broken_pipe" => return wat::parse_str(source).unwrap(),
        _ => panic!("unknown v2 case {case}"),
    };
    assert_ne!(source, guest);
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
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
        drop(output);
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
    );
    if ready {
        assert_eq!(read_loaded(&mut output).await, record("guest_ready", 2));
    }
    let started = Instant::now();
    if case == "grace" {
        let slept = std::time::Instant::now();
        let mut end = record("ended", 3);
        end["outcome"] = json!("returned");
        assert_eq!(read_loaded(&mut output).await, end, "{case}");
        let waited = slept.elapsed();
        assert!(
            waited >= std::time::Duration::from_millis(200),
            "stop grace waited {waited:?}"
        );
        assert!(
            waited < std::time::Duration::from_secs(2),
            "stop grace waited {waited:?}"
        );
    }
    match case {
        "grace" | "digest" | "v2" | "cross" => (),
        "replay" => write_load(&mut input, run).await,
        "parked" => {
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(500), output.read_u8())
                    .await
                    .is_err()
            );
            // Stop is still a protocol refusal in this slice.
            write_load(&mut input, record("stop", 3)).await;
        }
        "stop" => write_load(&mut input, record("stop", 3)).await,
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
    let refusals = ["digest", "replay", "stop", "v2", "trailing"];
    for case in success.into_iter().chain(refusals) {
        let (mut child, mut input, output) = ready_worker().await;
        tokio::time::timeout(std::time::Duration::from_secs(7), async {
            exchange(&mut input, output, 1, case).await;
            let status = child.wait().await.unwrap();
            assert_eq!(status.success(), success.contains(&case), "{case}");
        })
        .await
        .unwrap();
    }
}

/// Loaded is read, then `close` runs, then Run is written. The confined
/// broken-pipe case closes stdout in `close` so Ready's write fails.
async fn loaded_then<C, F>(channel: &mut C, bus: u64, case: &str, close: F) -> Loaded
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
    let ack = read_loaded(channel).await;
    assert_eq!(ack, record("loaded", 1));
    close(channel);
    let mut run = record("run", 2);
    run["bus"] = json!(bus);
    if matches!(case, "proxy" | "stop_deadline" | "reuse" | "drop_events") {
        run["op"] = json!("run_proxied");
    }
    write_load(channel, run).await;
    Loaded::decode(&serde_json::to_vec(&ack).unwrap()).unwrap()
}

#[tokio::test]
async fn confined_v2_lifecycle() {
    for case in [
        "returned",
        "run_trap",
        "finite",
        "parked",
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
                loaded_then(&mut channel, 2, case, |channel| channel.close_stdout()).await;
                let status = *exit.wait_for(Option::is_some).await.unwrap();
                assert_ne!(status, Some(0), "{case} exit {status:?}");
            })
            .await
            .unwrap_or_else(|_| panic!("{case} timed out"));
            continue;
        }
        let (output, input) = tokio::io::split(&mut channel);
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            exchange(input, output, 2, case).await;
            let status = *exit.wait_for(Option::is_some).await.unwrap();
            let succeeded = !matches!(case, "parked" | "broken_pipe");
            assert_eq!(status == Some(0), succeeded, "{case} exit {status:?}");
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
                !matches!(case, "parked" | "broken_pipe"),
                "{case}"
            );
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn worker_v2_proxy() {
    let wire = ["binding", "direction", "version", "extra", "replay"];
    let limits = ["overflow", "oversize"];
    let calls = ["returned", "stopped", "wrong_id", "envelope", "eof"];
    for case in calls.into_iter().chain(wire).chain(limits) {
        let bound = Duration::from_secs(20);
        tokio::time::timeout(bound, proxy_case(case)).await.unwrap();
    }
}

#[tokio::test]
async fn proxied_guest_reuses_event_slots() {
    // The 20 s case includes 7 s frame reads and the 2 s startup check.
    tokio::time::timeout(Duration::from_secs(20), proxy_case("reuse"))
        .await
        .unwrap();
}

#[tokio::test]
async fn proxied_guest_drops_events_before_revocation() {
    // The 20 s case includes 7 s frame reads and the 2 s startup check.
    tokio::time::timeout(Duration::from_secs(20), proxy_case("drop_events"))
        .await
        .unwrap();
}

async fn proxy_case(case: &str) {
    let (mut child, input, output) = ready_worker().await;
    let channel = tokio::io::join(output, input);
    proxy_exchange(channel, case).await;
    let exit = child.wait().await.unwrap().code();
    let success = matches!(case, "returned" | "stopped" | "reuse" | "drop_events");
    assert_eq!(exit, Some(i32::from(!success)), "{case}");
}

#[tokio::test]
async fn confined_v2_proxy() {
    for case in ["returned", "stopped", "stop_deadline"] {
        // The 20 s case encloses 7 s reads and the worker's 200 ms grace.
        tokio::time::timeout(Duration::from_secs(20), async {
            let (_data, worker) = confined_worker(Path::new(WORKER)).await;
            let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
            let mut channel = worker.into_worker_channel().unwrap();
            proxy_exchange(&mut channel, case).await;
            let status = *exit.wait_for(Option::is_some).await.unwrap();
            assert_eq!(status, Some(0), "{case}");
        })
        .await
        .unwrap();
    }
}

async fn proxy_exchange(
    mut channel: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    case: &str,
) {
    use serde_json::json;
    use tokio::io::AsyncReadExt;
    let reuse = case == "reuse";
    let success = matches!(case, "returned" | "stopped") || reuse;
    let deadline = case == "stop_deadline";
    let guest = if deadline || reuse || case == "drop_events" {
        case
    } else {
        "proxy"
    };
    let loaded = loaded_then(&mut channel, 2, guest, |_| {}).await;
    let size = channel.read_u32().await.ok();
    assert!(size.is_some(), "expected GuestReady, got {size:?}");
    assert!((1..=1024).contains(&size.unwrap()));
    let mut body = vec![0; size.unwrap() as usize];
    channel.read_exact(&mut body).await.unwrap();
    let mut ready: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(ready["op"], "guest_ready");
    let mut send = |op: &str, data: serde_json::Value| {
        ready["seq"] = json!(ready["seq"].as_u64().unwrap() + 1);
        ready["op"] = json!(op);
        let mut msg = ready.clone();
        let fields = msg.as_object_mut().unwrap();
        fields.extend(data.as_object().unwrap().clone());
        msg
    };
    if deadline {
        let start = Instant::now();
        write_load(&mut channel, send("stop", json!({}))).await;
        let end = read_loaded(&mut channel).await;
        assert_eq!(end["op"], "ended");
        assert_eq!(end["outcome"], "stop_deadline");
        assert_eq!(end["seq"], 3);
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert_eq!(channel.read(&mut [0]).await.unwrap(), 0);
        return;
    }
    if reuse {
        write_load(
            &mut channel,
            send("deliver_event", json!({"event":"opened"})),
        )
        .await;
    }
    for id in 1..=4 {
        let call = read_loaded(&mut channel).await;
        assert_eq!(call["op"], "bridge_call", "{case} {id} {call}");
        assert_eq!(call["call_id"], id);
        assert_eq!(call["seq"], id + 2);
        let line: serde_json::Value = serde_json::from_str(call["line"].as_str().unwrap()).unwrap();
        let mut response = if id == 1 {
            json!({"type":"capability_token","token":"g"})
        } else {
            assert_eq!(line["request"]["token"], "g");
            json!({"type":"resource_result","audit":"read","use_spent":true,
                        "result":{"status":"ok","data":{"content":{"b64":"iVBORw0KGgo="}}}})
        };
        if case == "eof" {
            break;
        }
        if case == "drop_events" {
            // The request proves the guest already dropped its stream.
            write_load(
                &mut channel,
                send("deliver_event", json!({"event":"opened"})),
            )
            .await;
            write_load(&mut channel, send("revoke_grant", json!({"grant":"g"}))).await;
        }
        if reuse && id == 1 {
            // The call proves the guest read event 1. Queue 30 while it
            // waits for the reply. Revocation and the press make 32 more.
            for _ in 0..30 {
                write_load(
                    &mut channel,
                    send("deliver_event", json!({"event":"opened"})),
                )
                .await;
            }
        }
        if case == "overflow" {
            for _ in 0..33 {
                let event = send("deliver_event", json!({"event":"opened"}));
                write_load(&mut channel, event).await;
            }
            break;
        }
        if case == "oversize" {
            use tokio::io::AsyncWriteExt;
            channel.write_u32(65537).await.unwrap();
            break;
        }
        let call_id = if case == "wrong_id" { 9 } else { id };
        if case == "returned" && id == 2 {
            // The guest reads the same small image. Extra result data exercises
            // the real multi-frame reply path without changing its read cap.
            response["result"]["detail"] = json!("🦀".repeat(16384));
            let seq = send("bridge_reply", json!({}))["seq"].as_u64().unwrap();
            let msg = elastos_common::worker_load::Proxy::BridgeReply {
                call_id: id,
                response: json!({"id":1,"response":response}).to_string(),
            };
            let mut wire = Vec::new();
            loaded.write_proxy(&mut wire, seq, msg).unwrap();
            use tokio::io::AsyncWriteExt;
            channel.write_all(&wire).await.unwrap();
            channel.flush().await.unwrap();
            continue;
        }
        let raw = json!({"id":if case == "envelope" {2} else {1}, "response":response});
        let payload = json!({"call_id":call_id,"response":raw.to_string()});
        let mut reply = send("bridge_reply", payload);
        match case {
            "direction" => reply = call,
            "replay" => reply["seq"] = json!(2),
            "binding" => reply["generation"] = json!(2),
            "version" => reply["v"] = json!(1),
            "extra" => reply["other"] = json!(true),
            _ => {}
        }
        write_load(&mut channel, reply).await;
        if case == "drop_events" {
            let end = read_loaded(&mut channel).await;
            assert_eq!(end["op"], "ended");
            assert_eq!(end["outcome"], "returned");
            assert_eq!(end["seq"], 4);
            // Home closes stdin immediately. proxy_case checks exit 0.
            return;
        }
        if !success {
            break;
        }
    }
    if success {
        let frame = read_loaded(&mut channel).await;
        assert_eq!(frame["op"], "present_frame", "{frame}");
        assert_eq!(frame["frame"]["revision"], frame["revision"]);
        assert_eq!(frame["frame"]["nodes"][0]["empty"], false);
        assert_eq!(frame["frame"]["nodes"][0]["grant"], "g");
        write_load(&mut channel, send("revoke_grant", json!({"grant":"g"}))).await;
        let last = if case == "stopped" {
            send("stop", json!({}))
        } else {
            send("deliver_event", json!({"event":{"pressed":"A: 🦀"}}))
        };
        write_load(&mut channel, last).await;
        let end = read_loaded(&mut channel).await;
        assert_eq!(end["op"], "ended");
        let expected = if reuse { "returned" } else { case };
        assert_eq!(end["outcome"], expected, "{end}");
        assert_eq!(end["seq"], 8);
    }
    if case != "eof" {
        assert_eq!(channel.read(&mut [0]).await.unwrap(), 0);
    }
}
