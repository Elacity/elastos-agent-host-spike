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

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
async fn direct_worker() -> Result<(
    tempfile::TempDir,
    u32,
    elastos_provider_fence::ForkChild,
    impl AsyncRead + AsyncWrite + Unpin + Send,
)> {
    use crate::runtime::worker_load_installed_tests::worker_binary;
    use std::{
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };
    use tokio::process::{ChildStdin, ChildStdout};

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
    let mut io = tokio::io::join(
        ChildStdout::from_std(child.stdout.take().unwrap())?,
        ChildStdin::from_std(child.stdin.take().unwrap())?,
    );
    io.write_all(b"{\"op\":\"launch_verified\"}\n").await?;
    let mut ready = [0; 15];
    tokio::time::timeout(FRAME, io.read_exact(&mut ready)).await??;
    assert_eq!(&ready, b"{\"ready\":true}\n");
    Ok((temp, child.id(), fork, io))
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
impl crate::runtime::tests::ResidentFixture<'_> {
    pub(in crate::runtime) async fn load_admitted(
        &self,
        bytes: Vec<u8>,
        manifest: elastos_common::CapsuleManifest,
    ) -> elastos_common::Result<elastos_compute::CapsuleHandle> {
        use elastos_common::ElastosError;
        let child = self.pid.clone();
        self.provider
            .register_worker(manifest.clone(), move |ready, stop, order| async move {
                let (_temp, pid, fork, io) = direct_worker()
                    .await
                    .map_err(|e| ElastosError::Compute(e.to_string()))?;
                child.set(pid).expect("only one child per handle");
                // request() is the constructor slice 3e already has. The bus
                // field stays inside that constructor.
                let encoded = serde_json::to_vec(&manifest)
                    .map_err(|err| ElastosError::Compute(err.to_string()))?;
                let (mut run, _, _) = request(&encoded, TestStop::LoseWorker)
                    .map_err(|err| ElastosError::Compute(err.to_string()))?;
                run.manifest = manifest;
                run.ready = ready;
                run.stop = stop;
                run.order = order;
                let (done, result) = oneshot::channel();
                super::exchange_load(io, fork.exit_watch(), bytes, Some(run), done, move |_| {
                    fork.signal_kill()
                })
                .await;
                match result.await.unwrap() {
                    Ok(Either::Right(outcome)) => Ok(outcome),
                    other => Err(ElastosError::Compute(format!("{other:?}"))),
                }
            })
            .await
    }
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
    let name = "runtime::worker_load_home::tests::resident_escalation_waits_for_the_worker_signal";
    if !crate::binaries::run_isolated(name) {
        return Ok(());
    }
    let (_temp, pid, fork, io) = direct_worker().await?;
    let exit = fork.exit_watch();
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
    assert!(targets.contains(&(pid as i32)));
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_keeps_stdin_open_for_run() -> Result<()> {
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    for case in "fast exit_first limited_exit_first duplicate nonzero silent lost withheld drop \
                 stop force wrong_exit partial partial_force partial_tie"
        .split_whitespace()
    {
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, mut result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let (run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
        let order = run.order.clone();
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
        if case == "fast" {
            sender.send_replace(Some(0));
            // Paused time advances after the driver consumes the wait word.
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert!(!order.precedes_exit(order.stop_intent()));
        }
        let at = Instant::now();
        let stopping = matches!(
            case,
            "stop" | "force" | "wrong_exit" | "partial_force" | "partial_tie"
        );
        use Outcome::{Returned, Stopped};
        let outcome = match case {
            "limited_exit_first" => Outcome::Limited,
            _ if stopping => Stopped,
            _ => Returned,
        };
        let mut bytes = Vec::new();
        receipt.write_event(&mut bytes, 2, GuestReady)?;
        if matches!(case, "exit_first" | "limited_exit_first") {
            sender.send_replace(Some(0));
            // Paused time advances only after the driver has polled the watch.
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!task.is_finished());
            assert!(!order.precedes_exit(order.stop_intent()));
        }
        if case != "silent" {
            peer.write_all(&bytes).await?;
        }
        bytes.clear();
        receipt.write_event(&mut bytes, 3, Ended(outcome))?;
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
                // A reaped child closes stdout, including after a partial write.
                peer.shutdown().await?;
            }
            _ => {
                let repeats = if case == "duplicate" { 2 } else { 1 };
                peer.write_all(&bytes.repeat(repeats)).await?;
                if case == "limited_exit_first" {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    assert!(order.ended_by_runtime_limit(), "Limited before EOF");
                    assert!(!task.is_finished());
                }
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
                if !matches!(case, "withheld" | "exit_first" | "limited_exit_first") {
                    sender.send_replace(Some(if case == "nonzero" { 256 } else { 0 }));
                }
            }
        }
        if case == "drop" {
            drop(result);
            assert_eq!(peer.read(&mut [0]).await?, 0);
        } else if matches!(
            case,
            "fast" | "exit_first" | "limited_exit_first" | "stop" | "force"
        ) {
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

#[tokio::test(start_paused = true)]
async fn nonzero_exit_drains_buffered_limit() -> Result<()> {
    buffered_limit(false, 1 << 8).await
}

#[tokio::test(start_paused = true)]
async fn forced_stop_drains_buffered_limit() -> Result<()> {
    buffered_limit(true, libc::SIGKILL).await
}

#[tokio::test(start_paused = true)]
async fn unconfirmed_stop_drains_buffered_limit() -> Result<()> {
    buffered_limit(true, 1 << 8).await
}

async fn buffered_limit(force: bool, word: i32) -> Result<()> {
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let order = run.order.clone();
    let before = order.stop_intent();
    let (io, mut peer) = duplex(4096);
    let (sender, exit) = watch::channel(None);
    let (done, result) = oneshot::channel();
    let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
    let owner = tokio::spawn(super::exchange_load(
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
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 2, GuestReady)?;
    peer.write_all(&bytes).await?;
    started.await?;
    if force {
        stop.send(Instant::now()).unwrap();
        receipt.check_stop(&control_frame(&mut peer).await, 1)?;
        assert_eq!(killed.recv().await, Some(()));
        assert!(!order.precedes_exit(order.stop_intent()));
    }
    bytes.clear();
    receipt.write_event(&mut bytes, 3, Ended(Outcome::Limited))?;
    // Queue the whole frame and the wait word in one turn. The biased
    // select sees the wait first, with Ended still in the duplex buffer.
    assert_eq!(peer.write(&bytes).await?, bytes.len());
    sender.send_replace(Some(word));
    peer.shutdown().await?;
    let result = result.await?;
    assert!(
        order.ended_by_runtime_limit(),
        "buffered Limited at completion"
    );
    assert!(order.precedes_exit(before) && !order.precedes_exit(order.stop_intent()));
    if word == libc::SIGKILL {
        assert!(matches!(result?, Either::Right(Outcome::Stopped)));
    } else {
        let reason = if force {
            "unconfirmed worker stop"
        } else {
            "abnormal worker exit"
        };
        assert_eq!(result.unwrap_err().to_string(), reason);
    }
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn cancelled_worker_writes_one_stop_and_freezes_limit_before_reap() -> Result<()> {
    use elastos_common::{worker_load::Event, CapsuleStatus, ElastosError};
    use elastos_compute::{providers::ComponentProvider, ComputeProvider, ResidentLifecycle};
    let provider = ComponentProvider::new();
    let json = crate::runtime::tests::component_manifest_json("app");
    let (mut run, _, _) = request(json.as_bytes(), TestStop::Cooperate)?;
    let order = run.order.clone();
    let (io, mut peer) = duplex(4096);
    let (reap, exit) = watch::channel(None);
    let handle = provider
        .register_worker(run.manifest.clone(), move |ready, stop, order| async move {
            run.ready = ready;
            run.stop = stop;
            run.order = order;
            let (done, result) = oneshot::channel();
            super::exchange_load(io, exit, vec![42], Some(run), done, |_| {
                panic!("forced stop")
            })
            .await;
            match result.await.unwrap() {
                Ok(Either::Right(outcome)) => Ok(outcome),
                other => Err(ElastosError::Compute(format!("{other:?}"))),
            }
        })
        .await?;
    provider
        .set_activation_order(&handle.id, order.clone())
        .await;
    let before = order.stop_intent();
    let mut start = provider.start_resident(&handle);
    let receipt = tokio::select! {
        _ = &mut start => panic!("early Ready"),
        receipt = async {
            let ack = ack(receive(&mut peer).await);
            let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
            peer.write_all(&frame(ack)).await?;
            assert_eq!(receipt.run_bus(&control_frame(&mut peer).await, 1)?, 1);
            Ok::<_, anyhow::Error>(receipt)
        } => receipt?,
    };
    drop(start);
    let mut a = provider.stop(&handle);
    let mut b = provider.stop_resident(&handle);
    tokio::select! { biased;
        _ = &mut a => panic!("early stop"),
        _ = &mut b => panic!("early stop"),
        frame = control_frame(&mut peer) => receipt.check_stop(&frame, 1)?,
    }
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 2, Event::GuestReady)?;
    receipt.write_event(&mut bytes, 3, Event::Ended(Outcome::Limited))?;
    peer.write_all(&bytes).await?;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let late = order.stop_intent();
    assert!(order.precedes_exit(before) && !order.precedes_exit(late));
    assert!(order.ended_by_runtime_limit(), "Limited at first Ended");
    assert_eq!(provider.status(&handle).await?, CapsuleStatus::Stopping);
    peer.shutdown().await?;
    reap.send_replace(Some(0));
    a.await?;
    b.await?;
    assert_eq!(peer.read(&mut [0]).await?, 0, "second Stop frame");
    assert!(order.ended_by_runtime_limit());
    Ok(())
}

// The calls-enabled fixture supplies the live counter. The same tests compile on 3e.
pub(super) static BUS_PERMITS: std::sync::OnceLock<fn() -> usize> = std::sync::OnceLock::new();

pub(super) struct BusArm {
    pub(super) hold: bool,
    pub(super) calls: tokio::sync::mpsc::Sender<elastos_common::worker_load::bus::Call>,
}

std::thread_local! {
    static BUS_ARM: std::cell::RefCell<Option<BusArm>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn take_bus_arm() -> Option<BusArm> {
    BUS_ARM.with(|slot| slot.borrow_mut().take())
}

#[derive(Clone, Copy)]
struct BusBudget {
    before: usize,
    held: usize,
    reap: usize,
    seen: u8,
}

std::thread_local! {
    static BUS_BUDGET: std::cell::Cell<BusBudget> = const {
        std::cell::Cell::new(BusBudget {
            before: 0,
            held: 0,
            reap: 0,
            seen: 0,
        })
    };
}

pub(super) fn note_bus_budget(kind: u8, before: usize, now: usize) {
    BUS_BUDGET.with(|slot| {
        let mut note = slot.get();
        match kind {
            0 => {
                note = BusBudget {
                    before,
                    held: now,
                    reap: 0,
                    seen: 1,
                }
            }
            1 => {
                note.reap = now;
                note.seen |= 2;
            }
            _ => {
                note = BusBudget {
                    before: 0,
                    held: 0,
                    reap: 0,
                    seen: 0,
                }
            }
        }
        slot.set(note);
    });
}

fn assert_bus_reservation_held() {
    let note = BUS_BUDGET.with(|slot| slot.get());
    let reserved = 8 * elastos_common::worker_load::bus::MAX_PAYLOAD;
    assert_eq!(note.seen, 3, "reservation was not observed through reap");
    assert!(note.before >= note.held, "budget grew during acquire");
    assert_eq!(note.before - note.held, reserved, "bus reservation");
    assert_eq!(note.reap, note.held, "reservation dropped before reap");
}

fn arm_bus(hold: bool) -> tokio::sync::mpsc::Receiver<elastos_common::worker_load::bus::Call> {
    let (calls, rx) = tokio::sync::mpsc::channel(8);
    BUS_ARM.with(|slot| *slot.borrow_mut() = Some(BusArm { hold, calls }));
    rx
}

#[tokio::test(start_paused = true)]
async fn bus_stop_overtakes_held_reply() -> Result<()> {
    if !crate::binaries::run_isolated(
        "runtime::worker_load_home::tests::bus_stop_overtakes_held_reply",
    ) {
        return Ok(());
    }
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    let cases = "answer held before unwritten partial drained timeout exit stream split";
    for case in cases.split_whitespace() {
        note_bus_budget(2, 0, 0);
        let before = matches!(case, "before" | "unwritten");
        let small = before || matches!(case, "partial" | "drained" | "timeout");
        let (io, mut peer) = duplex(if small { 1 } else { 4096 });
        let (sender, exit) = watch::channel(None);
        let (done, mut result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let mut calls = arm_bus(case == "held");
        let (mut run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
        // Slice 3e never takes the arm. Reading it here keeps this file
        // warning-clean there, and Home then answers no call.
        if let Some(BusArm { hold, calls: armed }) = take_bus_arm() {
            let _kept = (hold, armed.is_closed());
        }
        if case == "stream" {
            run.manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
        }
        let order = run.order.clone();
        let expect_kill = matches!(case, "partial" | "drained" | "timeout");
        let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
        let driver = super::exchange_load(io, exit, vec![42], Some(run), done, move |_| {
            assert!(expect_kill, "kill is only for a partial write");
            let _ = signal.send(());
        });
        let task = tokio::spawn(driver);
        let mut ask = ack(receive(&mut peer).await);
        let receipt = Loaded::decode(&serde_json::to_vec(&ask)?)?;
        peer.write_all(&frame(ask.clone())).await?;
        // Leave one committed Run byte in the pipe to block the first reply byte.
        let mut body = vec![0; peer.read_u32().await? as usize];
        let prefix = body.len() - usize::from(before);
        peer.read_exact(&mut body[..prefix]).await?;
        let mut bytes = Vec::new();
        receipt.write_event(&mut bytes, 2, GuestReady)?;
        peer.write_all(&bytes).await?;
        start.await?;
        let payload = br#"{"kind":"request","resource":"local","action":"read","reason":"test"}"#;
        use base64::{engine::general_purpose::STANDARD, Engine};
        ask["op"] = json!("call");
        ask["index"] = json!(0);
        ask["size"] = json!(payload.len());
        ask["chunk"] = json!(STANDARD.encode(payload));
        let count = if case == "stream" { 32 } else { 1 };
        if case == "split" {
            ask["seq"] = json!(3);
            ask["id"] = json!(1);
            let framed = frame(ask);
            peer.write_all(&framed[..2]).await?;
            tokio::task::yield_now().await;
            control.send(Instant::now()).unwrap();
            tokio::task::yield_now().await;
            peer.write_all(&framed[2..]).await?;
            tokio::task::yield_now().await;
            let dispatched = tokio::time::timeout(Duration::from_secs(1), calls.recv()).await;
            assert!(
                dispatched
                    .expect("dispatch stayed open after Stop")
                    .is_none(),
                "dispatch after Stop"
            );
            receipt.check_stop(&control_frame(&mut peer).await, 1)?;
            bytes.clear();
            receipt.write_event(&mut bytes, 4, Ended(Outcome::Stopped))?;
            peer.write_all(&bytes).await?;
            peer.shutdown().await?;
            sender.send_replace(Some(0));
            assert!(matches!(result.await??, Either::Right(Outcome::Stopped)));
            task.await?;
            continue;
        }
        let stopping = before || case == "held";
        let outcome = if stopping {
            Outcome::Stopped
        } else {
            Outcome::Returned
        };
        bytes.clear();
        receipt.write_event(&mut bytes, count + 3, Ended(outcome))?;
        let at = Instant::now();
        for id in 1..=count {
            ask["seq"] = json!(id + 2);
            ask["id"] = json!(id);
            peer.write_all(&frame(ask.clone())).await?;
            if case == "stream" && id >= 4 {
                let reply: Value = serde_json::from_slice(&control_frame(&mut peer).await)?;
                assert_eq!(reply["id"], id - 3);
                calls.recv().await.unwrap();
            }
        }
        if case == "exit" {
            peer.write_all(&bytes).await?;
            sender.send_replace(Some(0));
            assert!(calls.recv().await.is_none(), "dispatch after exit");
        } else {
            if stopping || small {
                calls.recv().await.unwrap();
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
            if matches!(case, "partial" | "drained" | "timeout") {
                if case == "timeout" {
                    assert_eq!(peer.read_u8().await?, 0);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                } else {
                    control.send(Instant::now()).unwrap();
                }
                tokio::task::yield_now().await;
                assert!(killed.try_recv().is_ok());
                assert!(result.try_recv().is_err());
                assert!(!task.is_finished());
                assert_bus_reservation_held();
                if case == "drained" {
                    bytes.clear();
                    receipt.write_event(&mut bytes, 4, Ended(Outcome::Limited))?;
                    sender.send_replace(Some(libc::SIGKILL));
                    peer.write_all(&bytes).await?;
                    peer.shutdown().await?;
                    assert!(matches!(result.await??, Either::Right(Outcome::Stopped)));
                    assert!(
                        order.ended_by_runtime_limit(),
                        "Limited drained after partial Stop"
                    );
                    task.await?;
                    let mut tail = Vec::new();
                    peer.read_to_end(&mut tail).await?;
                    assert_eq!(tail, [0], "spliced Stop");
                    continue;
                }
                let (message, seconds) = if case == "timeout" {
                    sender.send_replace(Some(0));
                    ("expired worker write", 5)
                } else {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    ("unconfirmed worker stop", 6)
                };
                tokio::time::sleep(Duration::from_millis(1)).await;
                let error = result.try_recv().expect("reap skipped the deadline");
                assert_eq!(error.unwrap_err().to_string(), message);
                assert_eq!(at.elapsed().as_secs(), seconds);
                tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap();
                let mut tail = Vec::new();
                peer.read_to_end(&mut tail).await?;
                assert_eq!(tail, [0], "spliced Stop");
                continue;
            }
            if stopping {
                peer.write_all(&bytes[..2]).await?;
                tokio::task::yield_now().await;
                control.send(Instant::now()).unwrap();
                if case == "unwritten" {
                    peer.write_all(&bytes[2..]).await?;
                    sender.send_replace(Some(0));
                    peer.shutdown().await?;
                    let error = result.await?.unwrap_err();
                    assert_eq!(error.to_string(), "worker acknowledged an unwritten Stop");
                    task.await?;
                    continue;
                }
                peer.read_exact(&mut body[prefix..]).await?;
                receipt.check_stop(&control_frame(&mut peer).await, 1)?;
                bytes.drain(..2);
            } else {
                for id in count.saturating_sub(2).max(1)..=count {
                    let length =
                        tokio::time::timeout(Duration::from_secs(1), peer.read_u32()).await;
                    assert!(
                        matches!(length, Ok(Ok(_))),
                        "Home closed the pipe instead of answering the call"
                    );
                    let mut data = vec![0; length.unwrap().unwrap() as usize];
                    peer.read_exact(&mut data).await?;
                    let reply: Value = serde_json::from_slice(&data)?;
                    assert_eq!(reply["op"], "reply");
                    assert_eq!(reply["id"], id);
                    assert_eq!(reply["seq"], id + 2);
                    let value: Value = serde_json::from_slice(
                        &STANDARD.decode(reply["chunk"].as_str().unwrap())?,
                    )?;
                    assert_eq!(value["handle"], "answer");
                }
            }
            assert_eq!(serde_json::from_slice::<Value>(&body)?["calls"], true);
            peer.write_all(&bytes).await?;
        }
        peer.shutdown().await?;
        sender.send_replace(Some(0));
        assert!(matches!(result.await??, Either::Right(end) if end == outcome));
        task.await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn bus_reservation_lasts_until_reap_on_return_and_error() -> Result<()> {
    if !crate::binaries::run_isolated(
        "runtime::worker_load_home::tests::bus_reservation_lasts_until_reap_on_return_and_error",
    ) {
        return Ok(());
    }
    use elastos_common::worker_load::bus::MAX_PAYLOAD;
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    for case in ["returned", "fault"] {
        note_bus_budget(2, 0, 0);
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let _calls = arm_bus(false);
        let (run, start, _control) = request(json.as_bytes(), TestStop::Cooperate)?;
        let bus_permits_available = BUS_PERMITS.get().expect("missing bus fixture");
        let task = tokio::spawn(super::exchange_load(
            io,
            exit,
            vec![42],
            Some(run),
            done,
            |_| {},
        ));
        let ask = ack(receive(&mut peer).await);
        let receipt = Loaded::decode(&serde_json::to_vec(&ask)?)?;
        peer.write_all(&frame(ask)).await?;
        let _run = control_frame(&mut peer).await;
        let check_pending = || {
            assert_eq!(bus_permits_available(), 24 * MAX_PAYLOAD, "{case}");
            assert!(!task.is_finished(), "finished before reap: {case}");
        };
        if case == "fault" {
            peer.write_all(&[0xff, 0, 0, 0]).await?;
            let error = result.await?.unwrap_err();
            assert_eq!(error.to_string(), "invalid worker length");
            assert_eq!(peer.read(&mut [0]).await?, 0);
            tokio::task::yield_now().await;
            check_pending();
            sender.send_replace(Some(0));
        } else {
            let mut bytes = Vec::new();
            receipt.write_event(&mut bytes, 2, GuestReady)?;
            receipt.write_event(&mut bytes, 3, Ended(Outcome::Returned))?;
            peer.write_all(&bytes).await?;
            start.await?;
            peer.shutdown().await?;
            tokio::task::yield_now().await;
            check_pending();
            sender.send_replace(Some(0));
            assert!(matches!(result.await??, Either::Right(Outcome::Returned)));
        }
        task.await?;
        assert_bus_reservation_held();
        assert_eq!(
            bus_permits_available(),
            32 * MAX_PAYLOAD,
            "reservation released after reap"
        );
    }
    Ok(())
}
