use super::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{duplex, DuplexStream};

/// As build.rs puts a worker into the program.
fn packed(bytes: &[u8]) -> Vec<u8> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gzip, bytes).unwrap();
    gzip.finish().unwrap()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn install_only_preview_uses_the_embedded_worker_until_setup() {
    use std::fs;

    let (_fixture, data) = crate::update::tests::installer::install_only();
    let store = tempfile::tempdir().unwrap();
    let bytes = b"embedded preview worker";
    assert!(crate::setup::installed_release_source(&data)
        .unwrap()
        .is_some());
    let preview = || Workers::pinned_preview_worker(&data, Some(store.path()), &packed(bytes));
    let (checked, _) = preview().unwrap();
    let copy = checked.verify_at_spawn().unwrap();
    assert_eq!(fs::read(copy.exec_path()).unwrap(), bytes);

    // Either part of a Home installation requires the signed worker.
    let manifest = data.join("components.json");
    fs::write(&manifest, b"{}").unwrap();
    assert!(preview().is_err());
    fs::remove_file(manifest).unwrap();
    fs::create_dir_all(data.join("bin")).unwrap();
    fs::write(data.join("bin").join(WORKER), b"unverified").unwrap();
    assert!(preview().is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn concurrent_previews_share_one_complete_embedded_worker() {
    use std::{fs, sync::Barrier, thread};

    let home = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let path = store.path().join(WORKER);
    let bytes = vec![42; 1024 * 1024];
    let worker = packed(&bytes);
    let start = Barrier::new(2);
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                start.wait();
                let (checked, pin) =
                    Workers::pinned_preview_worker(home.path(), Some(store.path()), &worker)
                        .unwrap();
                assert_eq!(pin, format!("sha256:{:x}", Sha256::digest(&bytes)));
                let copy = checked.verify_at_spawn().unwrap();
                assert_eq!(fs::read(copy.exec_path()).unwrap(), bytes);
            });
        }
    });
    assert_eq!(fs::read_dir(store.path()).unwrap().count(), 1);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&path).unwrap(), bytes);

    fs::write(&path, b"changed").unwrap();
    let (checked, _) =
        Workers::pinned_preview_worker(home.path(), Some(store.path()), &worker).unwrap();
    assert!(checked.verify_at_spawn().is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn install_only_home_uses_embedded_preview_worker_until_components_exist() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let store = tempfile::tempdir().unwrap();
    fs::create_dir(data.join("installation")).unwrap();
    fs::set_permissions(data.join("installation"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        data.join("sources.json"),
        serde_json::to_vec(&json!({
            "schema": "elastos.trusted-sources/v1",
            "default_source": "fixture",
            "sources": [{
                "name": "fixture",
                "publisher_dids": ["did:key:z6Mkfixture"],
                "channel": "stable",
                "installed_version": "3.0.0",
                "install_path": data.join("elastos"),
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::set_permissions(data.join("sources.json"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(crate::setup::installed_release_source(&data)
        .unwrap()
        .is_some());

    let bytes = b"embedded preview worker";
    let worker = packed(bytes);
    let (checked, pin) =
        Workers::pinned_preview_worker(&data, Some(store.path()), &worker).unwrap();
    assert_eq!(pin, format!("sha256:{:x}", Sha256::digest(bytes)));
    let copy = checked.verify_at_spawn().unwrap();
    assert_eq!(fs::read(copy.exec_path()).unwrap(), bytes);

    // Without embedded bytes or a preview store, an install-only Home fails closed.
    for (store_arg, embedded) in [(None, worker.as_slice()), (Some(store.path()), &[][..])] {
        let err = Workers::pinned_preview_worker(&data, store_arg, embedded)
            .err()
            .unwrap();
        assert!(err.to_string().contains("is not installed"), "{err:#}");
    }

    // Once components.json exists, a missing installed worker refuses instead of falling back.
    fs::write(data.join("components.json"), b"{}").unwrap();
    let err = Workers::pinned_preview_worker(&data, Some(store.path()), &worker)
        .err()
        .unwrap();
    assert!(err.to_string().contains("is not installed"), "{err:#}");
    fs::remove_file(data.join("components.json")).unwrap();

    // A dangling symlink at components.json is not treated as absent.
    std::os::unix::fs::symlink(data.join("missing"), data.join("components.json")).unwrap();
    let err = Workers::pinned_preview_worker(&data, Some(store.path()), &worker)
        .err()
        .unwrap();
    assert!(err.to_string().contains("is not installed"), "{err:#}");
    fs::remove_file(data.join("components.json")).unwrap();

    // Once bin/elastos-component-worker exists, pinned_worker must still check the release.
    fs::create_dir(data.join("bin")).unwrap();
    fs::write(data.join("bin").join(WORKER), b"unsigned").unwrap();
    assert!(Workers::pinned_preview_worker(&data, Some(store.path()), &worker).is_err());
}

async fn exchange_work<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: T,
    exit: Exit,
    bytes: Vec<u8>,
    resident: Option<Resident>,
    done: oneshot::Sender<Completion>,
    kill: impl Fn(&mut T) + Send,
) {
    exchange(io, exit, bytes, resident.into(), done, kill).await
}

async fn exchange_load(
    io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    exit: Exit,
    bytes: Vec<u8>,
) -> Result<Loaded> {
    let (done, rx) = oneshot::channel();
    tokio::spawn(exchange_work(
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

async fn control_frame(peer: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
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
    use elastos_common::test_process::TestCommand as _;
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
            .test_status()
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
    use crate::worker_load_installed_tests::worker_binary;
    use std::{os::unix::process::ExitStatusExt, process::Stdio};
    let temp = elastos_common::ProgramDir::new().unwrap();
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
async fn direct_worker(
    stop_target_fuel: bool,
) -> Result<(
    elastos_common::ProgramDir,
    u32,
    elastos_provider_fence::ForkChild,
    impl AsyncRead + AsyncWrite + Unpin + Send,
)> {
    use crate::worker_load_installed_tests::{stop_target_worker_binary, worker_binary};
    use std::{
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };
    use tokio::process::{ChildStdin, ChildStdout};
    let bytes = if stop_target_fuel {
        stop_target_worker_binary()
    } else {
        worker_binary()
    };

    let temp = elastos_common::ProgramDir::new()?;
    let binary = temp.path().join("stop-fixture");
    crate::test_support::write_from_child(&binary, bytes, 0o700);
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

// Use the actual worker control reader and ForkChild reaper independently of
// the installed launcher. An EOF during escalation makes this worker exit 1.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resident_escalation_waits_for_the_worker_signal() -> Result<()> {
    let name = "worker_load_home::tests::resident_escalation_waits_for_the_worker_signal";
    if !crate::binaries::run_isolated_with(name, &[crate::binaries::Needs::Worker]) {
        return Ok(());
    }
    let (_temp, pid, fork, io) = direct_worker(false).await?;
    let exit = fork.exit_watch();
    let bytes = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let json = crate::runtime::tests::component_manifest_json("app");
    let (mut run, started, stop) = request(json.as_bytes(), TestStop::Stall)?;
    elastos_common::name_app_interfaces(&mut run.manifest);
    let (done, result) = oneshot::channel();
    let owner = tokio::spawn(exchange_work(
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
async fn resident_stop_during_load_is_a_start_error() -> Result<()> {
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let (io, mut peer) = duplex(4096);
    let (sender, exit) = watch::channel(None);
    let (done, result) = oneshot::channel();
    let owner = tokio::spawn(exchange_work(
        io,
        exit,
        vec![42],
        Some(run),
        done,
        |_| unreachable!(),
    ));
    let _load = receive(&mut peer).await;
    stop.send(Instant::now()).unwrap();
    let error = result.await?.unwrap_err();
    assert_eq!(
        error.to_string(),
        elastos_compute::providers::STOPPED_BEFORE_RUN
    );
    assert_eq!(
        error.downcast_ref::<StartFailure>().unwrap().0,
        Outcome::Stopped
    );
    assert!(started.await.is_err());
    assert_eq!(peer.read(&mut [0]).await?, 0);
    assert!(!owner.is_finished());
    sender.send_replace(Some(0));
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_stop_before_run_is_a_start_error() -> Result<()> {
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let (mut io, mut peer) = duplex(4096);
    let (_sender, mut exit) = watch::channel(None);
    let loaded = Loaded {
        activation: "00".repeat(16),
        generation: 1,
        total: 1,
        digest: Sha256::digest([42]).into(),
    };
    stop.send(Instant::now()).unwrap();
    let error = drive(&mut io, |_| unreachable!(), &mut exit, loaded, run)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        elastos_compute::providers::STOPPED_BEFORE_RUN
    );
    assert_eq!(
        error.downcast_ref::<StartFailure>().unwrap().0,
        Outcome::Stopped
    );
    assert!(started.await.is_err());
    drop(io);
    assert_eq!(peer.read(&mut [0]).await?, 0, "Run was written");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn malformed_worker_frame_freezes_the_order_before_the_caller_drains() -> Result<()> {
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, _started, _stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let order = run.order.clone();
    let (mut io, mut peer) = duplex(4096);
    let (_sender, mut exit) = watch::channel(None);
    let loaded = Loaded {
        activation: "00".repeat(16),
        generation: 1,
        total: 1,
        digest: Sha256::digest([42]).into(),
    };
    let task =
        tokio::spawn(
            async move { drive(&mut io, |_| unreachable!(), &mut exit, loaded, run).await },
        );
    let _run = control_frame(&mut peer).await;
    peer.write_all(&[0xff, 0, 0, 0]).await?;
    let error = task.await?.unwrap_err();
    assert!(
        error.to_string().contains("invalid worker length"),
        "{error}"
    );
    assert!(!order.ended_by_runtime_limit());
    assert!(
        !order.precedes_exit(order.stop_intent()),
        "the failure freezes the sequence before the caller drains"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_escalation_before_guest_ready_is_a_start_error() -> Result<()> {
    use elastos_compute::providers::{STOPPED_BEFORE_RUN, STOPPED_DURING_START};

    for (bus, expected, message) in [
        (1, Outcome::Stopped, STOPPED_BEFORE_RUN),
        (2, Outcome::StopDeadline, STOPPED_DURING_START),
    ] {
        let json = crate::runtime::tests::component_manifest_json("app");
        let (mut run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
        if bus == 2 {
            elastos_common::name_app_interfaces(&mut run.manifest);
        }
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, result) = oneshot::channel();
        let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
        let owner = tokio::spawn(exchange_work(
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
        assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, bus);
        let at = Instant::now();
        stop.send(at).unwrap();
        receipt.check_stop(&control_frame(&mut peer).await, 1)?;
        assert_eq!(killed.recv().await, Some(()));
        assert_eq!(at.elapsed(), Duration::from_secs(1));
        sender.send_replace(Some(libc::SIGKILL));
        peer.shutdown().await?;
        let error = result.await?.unwrap_err();
        assert!(started.await.is_err());
        assert_eq!(error.to_string(), message);
        assert_eq!(error.downcast_ref::<StartFailure>().unwrap().0, expected);
        assert_eq!(super::resident_result(Err(error)), Ok(expected));
        owner.await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn resident_ended_before_guest_ready_is_a_start_error() -> Result<()> {
    use crate::worker_resident::StartFailure;
    use elastos_common::worker_load::Event::Ended;
    use elastos_compute::providers::{STOPPED_BEFORE_RUN, STOPPED_DURING_START};
    use Outcome::{Limited, Stopped, Trapped};

    for (bus, cancelled) in [(1, STOPPED_BEFORE_RUN), (2, STOPPED_DURING_START)] {
        for (outcome, send_stop) in [
            (Trapped, false),
            (Limited, false),
            (Stopped, true),
            (Trapped, true),
            (Limited, true),
        ] {
            let (io, mut peer) = duplex(4096);
            let (sender, exit) = watch::channel(None);
            let (done, result) = oneshot::channel();
            let json = crate::runtime::tests::component_manifest_json("app");
            let (mut run, start, control) = request(json.as_bytes(), TestStop::Cooperate)?;
            if bus == 2 {
                elastos_common::name_app_interfaces(&mut run.manifest);
            }
            let task = tokio::spawn(exchange_work(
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
            assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, bus);
            if send_stop {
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
            }
            assert_eq!(error.downcast_ref::<StartFailure>().unwrap().0, outcome);
            assert_eq!(super::resident_result(Err(error)), Ok(outcome));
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
                elastos_common::name_app_interfaces(&mut run.manifest);
            }
            let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
            let task = tokio::spawn(exchange_work(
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
            assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, bus);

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
    let task = tokio::spawn(exchange_work(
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
    assert_eq!(receipt.run_mode(&control_frame(&mut stdin).await, 1)?.0, 1);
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
    use Outcome::{Limited, Returned, Stopped, Trapped};
    for case in
        "fast run_trap exit_first limited_exit_first duplicate duplicate_ready nonzero silent lost withheld drop \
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
        let task = tokio::spawn(exchange_work(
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
        assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, 1);
        if case == "fast" {
            sender.send_replace(Some(0));
            // Paused time advances after the driver consumes the wait word.
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert!(!order.precedes_exit(order.stop_intent()));
        }
        let at = Instant::now();
        let mut bytes = Vec::new();
        let stopping = matches!(
            case,
            "stop" | "force" | "wrong_exit" | "partial_force" | "partial_tie"
        );
        let outcome = if case == "limited_exit_first" {
            Limited
        } else if stopping {
            Stopped
        } else if case == "run_trap" {
            Trapped
        } else {
            Returned
        };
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
                // A reaped child closes stdout, including after a partial write.
                peer.shutdown().await?;
            }
            _ => {
                let repeats = if case == "duplicate" { 2 } else { 1 };
                peer.write_all(&bytes.repeat(repeats)).await?;
                if case == "limited_exit_first" {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    assert!(
                        !order.ended_by_runtime_limit(),
                        "Limited waits for EOF and a zero exit"
                    );
                    assert!(
                        !order.precedes_exit(order.stop_intent()),
                        "Ended freezes the sequence before EOF"
                    );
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
            assert_eq!(
                result.try_recv().unwrap_err(),
                oneshot::error::TryRecvError::Empty
            );
            drop(result);
            assert_eq!(peer.read(&mut [0]).await?, 0);
        } else if matches!(
            case,
            "fast" | "exit_first" | "limited_exit_first" | "stop" | "force" | "run_trap"
        ) {
            assert!(matches!(result.await??, Either::Right(end) if end==outcome));
            if case == "limited_exit_first" {
                assert!(
                    order.ended_by_runtime_limit(),
                    "a zero exit after EOF keeps Limited"
                );
            }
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
    let owner = tokio::spawn(exchange_work(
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
    assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, 1);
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
        !order.ended_by_runtime_limit(),
        "an unvalidated Limited frame is not a limit stop"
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
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), reason);
        if !force {
            assert_eq!(
                super::resident_result(Err(error)),
                Err(elastos_compute::providers::DriverCause::AbnormalExit)
            );
        }
    }
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn unvalidated_limited_end_is_a_failure_not_a_stop() -> Result<()> {
    use elastos_common::worker_load::Event::Ended;
    use elastos_compute::providers::{DriverCause, STOPPED_BEFORE_RUN, STOPPED_DURING_START};
    for trailing in [false, true] {
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let (run, started, _control) = request(json.as_bytes(), TestStop::Cooperate)?;
        let order = run.order.clone();
        let task = tokio::spawn(exchange_work(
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
        assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, 1);
        let mut bytes = Vec::new();
        receipt.write_event(&mut bytes, 2, Ended(Outcome::Limited))?;
        if trailing {
            bytes.push(1);
        }
        peer.write_all(&bytes).await?;
        peer.shutdown().await?;
        sender.send_replace(Some(1 << 8));
        let error = result.await?.unwrap_err();
        assert!(started.await.is_err(), "no GuestReady");
        let message = error.to_string();
        let cause = super::resident_result(Err(error));
        if trailing {
            assert_eq!(message, "output after Ended");
            assert_eq!(cause, Err(DriverCause::Failed("output after Ended".into())));
        } else {
            assert_eq!(message, "abnormal worker exit");
            assert_eq!(cause, Err(DriverCause::AbnormalExit));
        }
        let reports_stop = order.ended_by_runtime_limit()
            || message == STOPPED_BEFORE_RUN
            || message == STOPPED_DURING_START;
        assert!(
            !reports_stop,
            "Ended(Limited) then {} is a failure, not a stop",
            if trailing {
                "trailing bytes"
            } else {
                "a non-zero exit"
            }
        );
        task.await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn cancelled_worker_writes_one_stop_and_freezes_limit_before_reap() -> Result<()> {
    use elastos_common::{worker_load::Event, CapsuleStatus};
    use elastos_compute::{providers::ComponentProvider, ComputeProvider, ResidentLifecycle};
    let provider = ComponentProvider::new();
    let json = crate::runtime::tests::component_manifest_json("app");
    let (mut run, _, _) = request(json.as_bytes(), TestStop::Cooperate)?;
    let order = run.order.clone();
    let (io, mut peer) = duplex(4096);
    let (reap, exit) = watch::channel(None);
    let handle = provider
        .register_worker(
            run.manifest.clone(),
            false,
            [0; 32],
            move |ready, stop, order, _| async move {
                run.ready = ready;
                run.stop = stop;
                run.order = order;
                let (done, result) = oneshot::channel();
                exchange_work(io, exit, vec![42], Some(run), done, |_| {
                    panic!("forced stop")
                })
                .await;
                super::resident_result(result.await.unwrap())
            },
        )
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
            assert_eq!(receipt.run_mode(&control_frame(&mut peer).await, 1)?.0, 1);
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
    assert!(
        !order.ended_by_runtime_limit(),
        "Limited waits for EOF and a zero exit"
    );
    assert_eq!(provider.status(&handle).await?, CapsuleStatus::Stopping);
    peer.shutdown().await?;
    reap.send_replace(Some(0));
    a.await?;
    b.await?;
    assert_eq!(peer.read(&mut [0]).await?, 0, "second Stop frame");
    assert!(order.ended_by_runtime_limit());
    Ok(())
}

const STDIN_BROKEN: u8 = 1;
const STDIN_STALL: u8 = 2;

struct ScriptedStdin {
    inner: DuplexStream,
    mode: std::sync::Arc<std::sync::atomic::AtomicU8>,
    failed: std::sync::Arc<tokio::sync::Notify>,
}

impl AsyncWrite for ScriptedStdin {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        match this.mode.load(std::sync::atomic::Ordering::SeqCst) {
            STDIN_BROKEN => {
                this.failed.notify_one();
                std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "stdin closed",
                )))
            }
            STDIN_STALL => {
                let _ = cx.waker();
                std::task::Poll::Pending
            }
            _ => std::pin::Pin::new(&mut this.inner).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        match this.mode.load(std::sync::atomic::Ordering::SeqCst) {
            STDIN_BROKEN => std::task::Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "stdin closed",
            ))),
            STDIN_STALL => std::task::Poll::Pending,
            _ => std::pin::Pin::new(&mut this.inner).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if this.mode.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            std::pin::Pin::new(&mut this.inner).poll_shutdown(cx)
        } else {
            std::task::Poll::Ready(Ok(()))
        }
    }
}

async fn ready_guest(peer: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<Loaded> {
    use elastos_common::worker_load::Event::GuestReady;
    let ack = ack(Load::decode(&control_frame(peer).await).unwrap());
    let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
    peer.write_all(&frame(ack)).await?;
    receipt.run_mode(&control_frame(peer).await, 1)?;
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 2, GuestReady)?;
    peer.write_all(&bytes).await?;
    Ok(receipt)
}

#[tokio::test(start_paused = true)]
async fn late_stop_flush_accepts_a_cooperative_end_at_grace() -> Result<()> {
    use elastos_common::worker_load::Event::Ended;
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let (io, mut guest) = duplex(4096);
    let (sender, exit) = watch::channel(None);
    let (done, result) = oneshot::channel();
    let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
    let owner = tokio::spawn(exchange_work(
        io,
        exit,
        vec![42],
        Some(run),
        done,
        move |_| signal.send(()).unwrap(),
    ));
    let receipt = ready_guest(&mut guest).await?;
    started.await?;
    // The writable pipe flushes immediately, exactly at the grace deadline.
    let now = Instant::now();
    stop.send(now - Duration::from_secs(1)).unwrap();
    receipt.check_stop(&control_frame(&mut guest).await, 1)?;
    assert_eq!(killed.recv().await, Some(()));
    assert_eq!(Instant::now(), now);
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 3, Ended(Outcome::Stopped))?;
    guest.write_all(&bytes).await?;
    guest.shutdown().await?;
    sender.send_replace(Some(0));
    assert!(matches!(result.await??, Either::Right(Outcome::Stopped)));
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn broken_stop_write_keeps_limited_provenance() -> Result<()> {
    use elastos_common::worker_load::Event::Ended;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Arc;
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let order = run.order.clone();
    let before = order.stop_intent();
    let mode = Arc::new(AtomicU8::new(0));
    let failed = Arc::new(tokio::sync::Notify::new());
    let (child_out, home_out) = duplex(4096);
    let (home_in, child_in) = duplex(4096);
    let mut guest = tokio::io::join(child_in, child_out);
    let io = tokio::io::join(
        home_out,
        ScriptedStdin {
            inner: home_in,
            mode: mode.clone(),
            failed: failed.clone(),
        },
    );
    let (sender, exit) = watch::channel(None);
    let (done, mut result) = oneshot::channel();
    let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
    let owner = tokio::spawn(exchange_work(
        io,
        exit,
        vec![42],
        Some(run),
        done,
        move |_| signal.send(()).unwrap(),
    ));
    let receipt = ready_guest(&mut guest).await?;
    started.await?;
    let waiting = failed.notified();
    tokio::pin!(waiting);
    mode.store(STDIN_BROKEN, Ordering::SeqCst);
    stop.send(Instant::now()).unwrap();
    waiting.await;
    assert!(
        result.try_recv().is_err(),
        "closed stdin must not finish the exchange before stdout is read"
    );
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 3, Ended(Outcome::Limited))?;
    guest.write_all(&bytes).await?;
    guest.shutdown().await?;
    sender.send_replace(Some(0));
    assert!(matches!(result.await??, Either::Right(Outcome::Limited)));
    assert!(
        order.ended_by_runtime_limit(),
        "Limited survives a closed Stop"
    );
    assert!(order.precedes_exit(before) && !order.precedes_exit(order.stop_intent()));
    assert!(killed.try_recv().is_err(), "grace stays quiet");
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn stalled_stop_write_keeps_limited_at_grace() -> Result<()> {
    use elastos_common::worker_load::Event::Ended;
    use std::sync::atomic::AtomicU8;
    use std::sync::Arc;
    let json = crate::runtime::tests::component_manifest_json("app");
    let (mut run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    elastos_common::name_app_interfaces(&mut run.manifest);
    let order = run.order.clone();
    let mode = Arc::new(AtomicU8::new(0));
    let (child_out, home_out) = duplex(4096);
    let (home_in, child_in) = duplex(4096);
    let mut guest = tokio::io::join(child_in, child_out);
    let io = tokio::io::join(
        home_out,
        ScriptedStdin {
            inner: home_in,
            mode: mode.clone(),
            failed: Arc::new(tokio::sync::Notify::new()),
        },
    );
    let (sender, exit) = watch::channel(None);
    let (done, mut result) = oneshot::channel();
    let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
    let owner = tokio::spawn(exchange_work(
        io,
        exit,
        vec![42],
        Some(run),
        done,
        move |_| signal.send(()).unwrap(),
    ));
    let receipt = ready_guest(&mut guest).await?;
    started.await?;
    mode.store(STDIN_STALL, std::sync::atomic::Ordering::SeqCst);
    stop.send(Instant::now()).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(50), killed.recv())
            .await
            .expect("grace"),
        Some(())
    );
    assert!(
        result.try_recv().is_err(),
        "the timeout must not abort the drain"
    );
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 3, Ended(Outcome::Limited))?;
    guest.write_all(&bytes).await?;
    guest.shutdown().await?;
    sender.send_replace(Some(0));
    assert!(matches!(result.await??, Either::Right(Outcome::Limited)));
    assert!(order.ended_by_runtime_limit());
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn clean_status_at_grace_keeps_the_guest_end() -> Result<()> {
    use elastos_common::worker_load::Event::Ended;
    let json = crate::runtime::tests::component_manifest_json("app");
    let (mut run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    elastos_common::name_app_interfaces(&mut run.manifest);
    let (io, mut peer) = duplex(4096);
    let (sender, exit) = watch::channel(None);
    let (done, result) = oneshot::channel();
    let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
    let owner = tokio::spawn(exchange_work(
        io,
        exit,
        vec![42],
        Some(run),
        done,
        move |_| signal.send(()).unwrap(),
    ));
    let receipt = ready_guest(&mut peer).await?;
    started.await?;
    stop.send(Instant::now()).unwrap();
    receipt.check_stop(&control_frame(&mut peer).await, 1)?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(50), killed.recv())
            .await
            .expect("grace"),
        Some(())
    );
    let mut bytes = Vec::new();
    receipt.write_event(&mut bytes, 3, Ended(Outcome::Stopped))?;
    peer.write_all(&bytes).await?;
    peer.shutdown().await?;
    sender.send_replace(Some(0));
    assert!(matches!(result.await??, Either::Right(Outcome::Stopped)));
    owner.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn clean_status_at_grace_without_ended_stays_unconfirmed() -> Result<()> {
    let json = crate::runtime::tests::component_manifest_json("app");
    let (run, started, stop) = request(json.as_bytes(), TestStop::Cooperate)?;
    let (io, mut peer) = duplex(4096);
    let (sender, exit) = watch::channel(None);
    let (done, result) = oneshot::channel();
    let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
    let owner = tokio::spawn(exchange_work(
        io,
        exit,
        vec![42],
        Some(run),
        done,
        move |_| signal.send(()).unwrap(),
    ));
    let receipt = ready_guest(&mut peer).await?;
    started.await?;
    stop.send(Instant::now()).unwrap();
    receipt.check_stop(&control_frame(&mut peer).await, 1)?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(50), killed.recv())
            .await
            .expect("grace"),
        Some(())
    );
    peer.shutdown().await?;
    sender.send_replace(Some(0));
    assert_eq!(
        result.await?.unwrap_err().to_string(),
        "unconfirmed worker stop"
    );
    owner.await?;
    Ok(())
}

/// The two test owners behave as named on every system: one kills at once and
/// sends no Stop, the other leaves Stop unfinished until grace ends.
#[tokio::test(start_paused = true)]
async fn test_owners_lose_or_stall_the_worker() -> Result<()> {
    use elastos_common::worker_load::Event::GuestReady;
    for mode in [TestStop::LoseWorker, TestStop::Stall] {
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let (run, start, control) = request(json.as_bytes(), mode)?;
        let (signal, mut killed) = tokio::sync::mpsc::unbounded_channel();
        let bytes = vec![42];
        let task = tokio::spawn(exchange_work(io, exit, bytes, Some(run), done, move |_| {
            signal.send(()).unwrap()
        }));
        let ack = ack(receive(&mut peer).await);
        let receipt = Loaded::decode(&serde_json::to_vec(&ack)?)?;
        peer.write_all(&frame(ack)).await?;
        control_frame(&mut peer).await;
        let mut ready = Vec::new();
        receipt.write_event(&mut ready, 2, GuestReady)?;
        peer.write_all(&ready).await?;
        start.await?;
        let at = Instant::now();
        control.send(at).unwrap();
        assert_eq!(killed.recv().await, Some(()));
        let waited = if mode == TestStop::Stall { 1 } else { 0 };
        assert_eq!(at.elapsed().as_secs(), waited);
        sender.send_replace(Some(libc::SIGKILL));
        peer.shutdown().await?;
        let result = result.await?;
        if mode == TestStop::Stall {
            assert!(matches!(result?, Either::Right(Outcome::Stopped)));
        } else {
            assert!(result.is_err());
        }
        task.await?;
        let mut sent = Vec::new();
        peer.read_to_end(&mut sent).await?;
        assert_eq!(sent.is_empty(), mode == TestStop::LoseWorker);
    }
    Ok(())
}

/// Two spellings of one Home's folder are one Home. Another Home has its own.
#[cfg(target_os = "macos")]
#[test]
fn a_home_has_one_worker_copy_however_its_folder_is_named() {
    let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let link = other.path().join("link");
    std::os::unix::fs::symlink(home.path(), &link).unwrap();
    let real = Workers::new(home.path());
    assert!(Arc::ptr_eq(&real.copy, &Workers::new(&link).copy));
    assert!(!Arc::ptr_eq(&real.copy, &Workers::new(other.path()).copy));
}
