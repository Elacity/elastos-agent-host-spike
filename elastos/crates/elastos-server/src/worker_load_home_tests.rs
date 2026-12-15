use super::*;
use serde_json::{json, Value};
use tokio::io::{duplex, DuplexStream};

async fn exchange_load(
    io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    exit: Exit,
    bytes: Vec<u8>,
) -> Result<Loaded> {
    let (done, rx) = oneshot::channel();
    tokio::spawn(super::exchange_load(
        io,
        exit,
        bytes,
        None,
        done,
        |_| unreachable!(),
    ));
    load_only(rx.await??)
}

async fn receive(peer: &mut DuplexStream) -> Load {
    Load::decode(&control_frame(peer).await).unwrap()
}

async fn control_frame(peer: &mut DuplexStream) -> Vec<u8> {
    let size = peer.read_u32().await.unwrap();
    let mut body = vec![0; size as usize];
    peer.read_exact(&mut body).await.unwrap();
    body
}

fn ack(request: Load) -> Value {
    json!({
        "v":1, "op":"loaded", "activation":request.activation,
        "generation":request.generation, "seq":1, "total":request.total,
        "digest":hex::encode(request.admitted.unwrap().digest)
    })
}

fn frame(value: Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(&value).unwrap();
    let mut result = (bytes.len() as u32).to_be_bytes().to_vec();
    result.extend(bytes);
    result
}

async fn reply(change: impl FnOnce(Value) -> Vec<u8>, status: Option<i32>) -> Result<Loaded> {
    let (channel, mut peer) = duplex(2048);
    let (sender, exit) = watch::channel(None);
    let worker = async move {
        let request = receive(&mut peer).await;
        let reply = change(ack(request));
        peer.write_all(&reply).await.unwrap();
        peer.shutdown().await.unwrap();
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
        sender.send_replace(status);
    };
    tokio::join!(exchange_load(channel, exit, vec![42]), worker).0
}

#[tokio::test]
async fn only_one_complete_matching_ack_and_normal_exit_succeed() {
    let receipt = reply(frame, Some(0)).await.unwrap();
    assert_eq!(receipt.digest, <[u8; 32]>::from(Sha256::digest([42])));
    for (field, value) in [
        ("activation", json!("other")),
        ("generation", json!(2)),
        ("total", json!(2)),
        ("digest", json!("00".repeat(32))),
        ("seq", json!(2)),
        ("op", json!("load")),
        ("v", json!(2)),
        ("unknown", json!(1)),
        ("total", json!("1")),
    ] {
        let result = reply(
            |mut v| {
                v[field] = value;
                frame(v)
            },
            Some(0),
        )
        .await;
        assert!(result.is_err(), "{field}");
    }
    for status in [None, Some(1 << 8), Some(libc::SIGKILL)] {
        assert!(reply(frame, status).await.is_err());
    }
    assert!(reply(|v| frame(v).repeat(2), Some(0)).await.is_err());
    assert!(reply(|_| vec![0, 0], Some(0)).await.is_err());
    assert!(reply(
        |v| {
            let mut f = frame(v);
            f.pop();
            f
        },
        Some(0)
    )
    .await
    .is_err());
}

#[tokio::test(start_paused = true)]
async fn oversize_ack_is_refused_before_body_and_partial_ack_never_renews_time() {
    for size in [65537u32, 0, 64] {
        let (channel, mut peer) = duplex(2048);
        let (_sender, exit) = watch::channel(None);
        let start = Instant::now();
        let worker = async {
            receive(&mut peer).await;
            peer.write_u32(size).await.unwrap();
            if size == 64 {
                tokio::time::sleep(Duration::from_secs(3)).await;
                peer.write_u8(b'{').await.unwrap();
            }
        };
        let (result, _) = tokio::join!(exchange_load(channel, exit, vec![1]), worker);
        assert!(result.is_err());
        assert_eq!(start.elapsed().as_secs(), if size == 64 { 5 } else { 0 });
    }
}

#[tokio::test(start_paused = true)]
async fn stalled_write_silent_ack_and_missing_reap_are_bounded() {
    for phase in ["write", "ack", "exit"] {
        let (channel, mut peer) = duplex(1024);
        let (_sender, exit) = watch::channel(None);
        let start = Instant::now();
        let worker = async {
            if phase != "write" {
                let load = receive(&mut peer).await;
                if phase == "exit" {
                    peer.write_all(&frame(ack(load))).await.unwrap();
                    assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
                    peer.shutdown().await.unwrap();
                }
            }
        };
        let (result, _) = tokio::join!(
            exchange_load(channel, exit, vec![1; MAX_CHUNK_BYTES]),
            worker
        );
        assert!(
            result.unwrap_err().is::<tokio::time::error::Elapsed>(),
            "{phase}"
        );
        assert_eq!(start.elapsed().as_secs(), 5, "{phase}");
    }
}

#[tokio::test(start_paused = true)]
async fn aggregate_deadline_includes_close() {
    for finish in [false, true] {
        let (channel, mut peer) = duplex(1024);
        let (_sender, exit) = watch::channel(None);
        let chunks = if finish { 7 } else { 8 };
        let start = Instant::now();
        let worker = async {
            let mut reply = Vec::new();
            for i in 0..7 {
                tokio::time::sleep(Duration::from_secs(4)).await;
                let load = receive(&mut peer).await;
                assert_eq!((load.index, load.seq), (i, i + 1));
                assert_eq!(load.admitted.is_some(), i == 0);
                if i == 0 {
                    reply = frame(ack(load));
                }
            }
            if finish {
                peer.write_all(&reply).await.unwrap();
                assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
                peer.shutdown().await.unwrap();
            }
        };
        let (result, _) = tokio::join!(
            exchange_load(channel, exit, vec![1; MAX_CHUNK_BYTES * chunks]),
            worker
        );
        assert!(result.unwrap_err().is::<tokio::time::error::Elapsed>());
        assert_eq!(start.elapsed().as_secs(), 30);
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn confined_worker_eof_exits_or_is_killed_and_reaped() {
    use elastos_runtime::provider::ProviderBridge;
    use std::{fs, process::Command};

    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("eof.c");
    let binary = root.path().join("eof");
    let authority = serde_json::from_value(json!({
        "reason":"EOF test", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    fs::write(
        &source,
        r#"#include <unistd.h>
int main(void) {
    char c;
    for (int i = 0; i < 25; ++i) if (read(0, &c, 1) != 1) return 1;
    if (write(1, "{\"ready\":true}\n", 15) != 15) return 2;
    if (read(0, &c, 1) != 0) return 3;
    if (STALL) for (;;) {}
    return 0;
}"#,
    )
    .unwrap();
    for stall in [false, true] {
        assert!(Command::new("cc")
            .arg(format!("-DSTALL={}", u8::from(stall)))
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap()
            .success());
        let checked = crate::test_support::fixture_executable(&binary);
        let worker = ProviderBridge::spawn_path_allow(
            "elastos-component-worker",
            &authority,
            &checked,
            root.path(),
            Default::default(),
        )
        .await
        .unwrap();
        let mut exit = worker.bridge().clone_exit_watch().await.unwrap();
        let channel = worker.into_worker_channel().unwrap();
        let start = Instant::now();
        let result = close_worker(channel, &mut exit, start + EXCHANGE).await;
        let word = *tokio::time::timeout(Duration::from_secs(2), exit.wait_for(Option::is_some))
            .await
            .unwrap()
            .unwrap();
        if stall {
            assert!(result.unwrap_err().is::<tokio::time::error::Elapsed>());
            assert!((5..8).contains(&start.elapsed().as_secs()));
            let status = word.unwrap();
            assert!(libc::WIFSIGNALED(status));
            assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
        } else {
            result.unwrap();
            assert_eq!(word, Some(0));
        }
    }
}

// Direct protocol interoperability with the 1a binary. The signed installation
// tests separately require the real launcher, fence and owner watch.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn maximum_load_round_trips_through_the_worker_protocol() {
    use crate::runtime::worker_load_installed_tests::worker_binary;
    use std::{os::unix::process::ExitStatusExt, process::Stdio};
    let temp = tempfile::tempdir().unwrap();
    let binary = temp.path().join("load-fixture");
    crate::test_support::write_from_child(&binary, worker_binary(), 0o700);
    let mut child = tokio::process::Command::new(binary)
        .env_clear()
        .current_dir(temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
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
    tokio::time::timeout(FRAME, output.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"{\"ready\":true}\n");
    let (channel, mut peer) = duplex(65536);
    let (sender, exit) = watch::channel(None);
    let forward = async move {
        tokio::io::copy(&mut peer, &mut input).await.unwrap();
        drop(input);
        sender.send_replace(Some(child.wait().await.unwrap().into_raw()));
    };
    let bytes = vec![0xa5; MAX_TOTAL_BYTES as usize];
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    let exchange = exchange_load(tokio::io::join(output, channel), exit, bytes);
    let (result, _) =
        tokio::time::timeout(EXCHANGE + FRAME, async { tokio::join!(exchange, forward) })
            .await
            .unwrap();
    let receipt = result.unwrap();
    assert_eq!(receipt.digest, digest);
    assert_eq!(receipt.total, MAX_TOTAL_BYTES);
    assert_eq!(receipt.generation, 1);
}

// Use the actual worker control reader and ForkChild reaper independently of
// the installed launcher. An EOF during escalation makes this worker exit 1.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resident_escalation_waits_for_the_worker_signal() -> Result<()> {
    use crate::runtime::worker_load_installed_tests::worker_binary;
    use std::{
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };
    use tokio::process::{ChildStdin, ChildStdout};

    let name = "runtime::worker_load_home::tests::resident_escalation_waits_for_the_worker_signal";
    if !crate::binaries::run_isolated(name) {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let binary = temp.path().join("stop-fixture");
    crate::test_support::write_from_child(&binary, worker_binary(), 0o700);
    let mut child = Command::new(binary)
        .env_clear()
        .current_dir(temp.path())
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let fork = elastos_provider_fence::ForkChild::start(child.id().try_into()?)?;
    let exit = fork.exit_watch();
    let mut io = tokio::io::join(
        ChildStdout::from_std(child.stdout.take().unwrap())?,
        ChildStdin::from_std(child.stdin.take().unwrap())?,
    );
    io.write_all(b"{\"op\":\"launch_verified\"}\n").await?;
    let mut ready = [0; 15];
    tokio::time::timeout(FRAME, io.read_exact(&mut ready)).await??;
    assert_eq!(&ready, b"{\"ready\":true}\n");
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let json = crate::runtime::tests::component_manifest_json("app");
    let (mut run, started, stop) = request(json.as_bytes(), TestStop::Stall)?;
    run.manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    run.manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let (done, result) = oneshot::channel();
    let owner = tokio::spawn(super::exchange_load(
        io,
        exit.clone(),
        bytes,
        Some(run),
        done,
        move |_| fork.signal_kill(),
    ));
    started.await?;
    stop.send(Instant::now()).unwrap();
    assert!(matches!(
        result.await??,
        Either::Right(Outcome::StopDeadline)
    ));
    assert_eq!(*exit.borrow(), Some(libc::SIGKILL));
    let (reaped, targets) = take_evidence();
    assert_eq!(reaped, [libc::SIGKILL]);
    assert!(targets.contains(&(child.id() as i32)));
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_ended_before_guest_ready_is_a_start_error() -> Result<()> {
    use crate::worker_resident::StartFailure;
    use elastos_common::worker_load::Event::Ended;
    use elastos_compute::providers::{STOPPED_BEFORE_RUN, STOPPED_DURING_START};
    use Outcome::{Limited, Stopped, Trapped};

    for (bus, cancelled) in [(1, STOPPED_BEFORE_RUN), (2, STOPPED_DURING_START)] {
        for outcome in [Trapped, Limited, Stopped] {
            let (io, mut peer) = duplex(4096);
            let (sender, exit) = watch::channel(None);
            let (done, result) = oneshot::channel();
            let json = crate::runtime::tests::component_manifest_json("app");
            let (mut run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
            if bus == 2 {
                run.manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
                run.manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
            }
            let task = tokio::spawn(super::exchange_load(
                io,
                exit,
                vec![42],
                Some(run),
                done,
                |_| unreachable!(),
            ));
            let ack = ack(receive(&mut peer).await);
            let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
            peer.write_all(&frame(ack)).await?;
            assert_eq!(receipt.run_bus(&control_frame(&mut peer).await, 1)?, bus);
            if outcome == Stopped {
                control.send(Instant::now()).unwrap();
                receipt.check_stop(&control_frame(&mut peer).await, 1)?;
            }
            let mut bytes = Vec::new();
            receipt.write_event(&mut bytes, 2, Ended(outcome))?;
            peer.write_all(&bytes).await?;
            peer.shutdown().await?;
            sender.send_replace(Some(0));
            let error = result.await?.unwrap_err();
            assert!(start.await.is_err(), "bus {bus} {outcome:?}");
            if outcome == Stopped {
                assert_eq!(error.to_string(), cancelled);
            } else {
                assert_eq!(error.downcast_ref::<StartFailure>().unwrap().0, outcome);
            }
            task.await?;
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_guest_ready_after_home_stop_counts_as_running() -> Result<()> {
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    use Outcome::{StopDeadline, Stopped};

    for (bus, forced_outcome) in [(1, Stopped), (2, StopDeadline)] {
        for force in [false, true] {
            let (io, mut peer) = duplex(4096);
            let (sender, exit) = watch::channel(None);
            let (done, result) = oneshot::channel();
            let json = crate::runtime::tests::component_manifest_json("app");
            let (mut run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
            if bus == 2 {
                run.manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
                run.manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
            }
            let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
            let task = tokio::spawn(super::exchange_load(
                io,
                exit,
                vec![42],
                Some(run),
                done,
                move |_| signal.send(()).unwrap(),
            ));
            let ack = ack(receive(&mut peer).await);
            let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
            peer.write_all(&frame(ack)).await?;
            assert_eq!(receipt.run_bus(&control_frame(&mut peer).await, 1)?, bus);

            // The worker decided Ready first, but Home sent Stop before seeing it.
            let at = Instant::now();
            control.send(at).unwrap();
            receipt.check_stop(&control_frame(&mut peer).await, 1)?;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut bytes = Vec::new();
            receipt.write_event(&mut bytes, 2, GuestReady)?;
            peer.write_all(&bytes).await?;
            let expected = if force {
                assert_eq!(killed.recv().await, Some(()));
                assert_eq!(at.elapsed(), Duration::from_secs(1));
                sender.send_replace(Some(libc::SIGKILL));
                forced_outcome
            } else {
                bytes.clear();
                receipt.write_event(&mut bytes, 3, Ended(Stopped))?;
                peer.write_all(&bytes).await?;
                peer.shutdown().await?;
                sender.send_replace(Some(0));
                Stopped
            };
            assert!(matches!(result.await??, Either::Right(end) if end == expected));
            start.await?;
            task.await?;
        }
    }
    Ok(())
}

async fn finish_during_stop(outcome: Option<Outcome>, status: i32) -> Completion {
    use elastos_common::worker_load::Event::{Ended, GuestReady};

    // Block Stop after its first byte so the worker can finish mid-write.
    let (input, mut stdin) = duplex(1);
    let (output, mut stdout) = duplex(4096);
    let (sender, exit) = watch::channel(None);
    let (done, result) = oneshot::channel();
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
    let task = tokio::spawn(super::exchange_load(
        tokio::io::join(output, input),
        exit,
        vec![42],
        Some(run),
        done,
        |_| unreachable!(),
    ));
    let ack = ack(receive(&mut stdin).await);
    let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
    stdout.write_all(&frame(ack)).await?;
    assert_eq!(receipt.run_bus(&control_frame(&mut stdin).await, 1)?, 1);
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 2, GuestReady)?;
    stdout.write_all(&bytes).await?;
    start.await?;
    let at = Instant::now();
    control.send(at).unwrap();
    assert_eq!(stdin.read_u8().await?, 0);
    if let Some(outcome) = outcome {
        bytes.clear();
        receipt.write_event(&mut bytes, 3, Ended(outcome))?;
        stdout.write_all(&bytes).await?;
        drop(stdout);
        sender.send_replace(Some(status));
    }
    drop(stdin);
    let reply = result.await?;
    if outcome.is_none() {
        assert_eq!(at.elapsed(), Duration::from_secs(1));
        sender.send_replace(Some(status));
    }
    task.await?;
    reply
}

#[tokio::test(start_paused = true)]
async fn resident_drains_clean_return_when_stop_pipe_breaks() -> Result<()> {
    assert!(matches!(
        finish_during_stop(Some(Outcome::Returned), 0).await?,
        Either::Right(Outcome::Returned)
    ));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_requires_valid_end_and_clean_exit_when_stop_pipe_breaks() {
    for outcome in [Outcome::Stopped, Outcome::StopDeadline] {
        let error = finish_during_stop(Some(outcome), 0).await.unwrap_err();
        assert!(error.to_string().contains("unsolicited stop"));
    }
    assert!(finish_during_stop(Some(Outcome::Returned), 256)
        .await
        .is_err());
    let error = finish_during_stop(None, 0).await.unwrap_err();
    assert_eq!(error.to_string(), "worker timeout");
}

#[tokio::test(start_paused = true)]
async fn resident_keeps_stdin_open_for_run() -> Result<()> {
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    use Outcome::{Returned, Stopped, Trapped};
    for case in
        "fast run_trap exit_first duplicate duplicate_ready nonzero silent lost withheld drop \
                 stop force wrong_exit partial partial_force partial_tie"
            .split_whitespace()
    {
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, mut result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let (run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
        let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(super::exchange_load(
            io,
            exit,
            vec![42],
            Some(run),
            done,
            move |_| signal.send(()).unwrap(),
        ));
        let ack = ack(receive(&mut peer).await);
        let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
        peer.write_all(&frame(ack)).await?;
        assert_eq!(receipt.run_bus(&control_frame(&mut peer).await, 1)?, 1);
        let at = Instant::now();
        let mut bytes = Vec::new();
        let stopping = matches!(
            case,
            "stop" | "force" | "wrong_exit" | "partial_force" | "partial_tie"
        );
        let outcome = if stopping {
            Stopped
        } else if case == "run_trap" {
            Trapped
        } else {
            Returned
        };
        receipt.write_event(&mut bytes, 2, GuestReady)?;
        if case == "exit_first" {
            sender.send_replace(Some(0));
            // Paused time advances only after the driver has polled the watch.
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!task.is_finished());
        }
        if case != "silent" {
            peer.write_all(&bytes).await?;
        }
        if case == "duplicate_ready" {
            // The normal writer only allows GuestReady at sequence 2.
            let mut replay: Value = serde_json::from_slice(&bytes[4..])?;
            replay["seq"] = json!(3);
            bytes = frame(replay);
        } else {
            bytes.clear();
            receipt.write_event(&mut bytes, 3, Ended(outcome))?;
        }
        if case == "drop" || stopping {
            start.await?;
        }
        if stopping {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if matches!(case, "stop" | "partial_force" | "partial_tie") {
                peer.write_all(&bytes[..2]).await?;
                bytes.drain(..2);
                tokio::task::yield_now().await;
                if case == "partial_tie" {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
            }
            control.send(Instant::now()).unwrap();
            receipt.check_stop(&control_frame(&mut peer).await, 1)?;
        }
        match case {
            "silent" | "drop" => (),
            "partial" => peer.write_u8(0).await?,
            "partial_tie" => {
                assert_eq!(killed.recv().await, Some(()), "{case}");
                assert_eq!(at.elapsed().as_secs(), 65);
                sender.send_replace(Some(libc::SIGKILL));
            }
            "force" | "wrong_exit" | "partial_force" => {
                assert_eq!(killed.recv().await, Some(()), "{case}");
                assert_eq!(at.elapsed().as_secs(), 61);
                assert!(!task.is_finished());
                assert!(
                    tokio::time::timeout(Duration::from_millis(10), peer.read(&mut [0]))
                        .await
                        .is_err()
                );
                assert_eq!(
                    result.try_recv().unwrap_err(),
                    oneshot::error::TryRecvError::Empty
                );
                sender.send_replace(Some(if case == "wrong_exit" {
                    256
                } else {
                    libc::SIGKILL
                }));
            }
            _ => {
                let repeats = if case == "duplicate" { 2 } else { 1 };
                peer.write_all(&bytes.repeat(repeats)).await?;
                peer.shutdown().await?;
                if case == "lost" {
                    drop(sender);
                    assert!(result.await?.is_err());
                    task.await?;
                    continue;
                }
                if case == "nonzero" {
                    tokio::task::yield_now().await;
                }
                if !matches!(case, "withheld" | "exit_first") {
                    sender.send_replace(Some(if case == "nonzero" { 256 } else { 0 }));
                }
            }
        }
        if case == "drop" {
            assert_eq!(
                result.try_recv().unwrap_err(),
                oneshot::error::TryRecvError::Empty
            );
            drop(result);
            assert_eq!(peer.read(&mut [0]).await?, 0);
        } else if matches!(case, "fast" | "exit_first" | "stop" | "force" | "run_trap") {
            assert!(matches!(result.await??, Either::Right(end) if end==outcome));
        } else if case == "partial_force" {
            assert_eq!(
                result.await?.unwrap_err().to_string(),
                "incomplete worker event"
            );
        } else {
            assert!(result.await?.is_err(), "{case}");
        }
        if sender.borrow().is_none() {
            tokio::task::yield_now().await;
            assert!(!task.is_finished(), "{case}");
            let seconds = match case {
                "silent" => 30,
                "partial" => 5,
                "withheld" => 2,
                _ => 0,
            };
            assert_eq!(at.elapsed().as_secs(), seconds);
            sender.send_replace(Some(0));
        }
        task.await?;
    }
    Ok(())
}
