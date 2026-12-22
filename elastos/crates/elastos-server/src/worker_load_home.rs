//! Home owns a single admitted worker from Ready through reaped exit.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use crate::worker_resident::StartFailure;
#[cfg(test)]
use crate::worker_resident::TestStop;
use crate::worker_resident::{drive, Resident};
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::Outcome;
use elastos_common::worker_load::{
    body_length, Admitted, Load, Loaded, MAX_CHUNK_BYTES, MAX_TOTAL_BYTES,
};
use elastos_common::ProviderAuthority;
use elastos_compute::providers::{
    ComponentProvider, DriverCause, WorkerJob, WorkerLauncher, WorkerStart, LINKED_INTERFACES,
};
use elastos_runtime::provider::{bridge::WorkerChannel, CheckedExecutable, ProviderBridge};
use futures_util::future::Either;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{timeout_at, Instant},
};

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) async fn load(home: PathBuf, bytes: Vec<u8>) -> Result<Loaded> {
    load_only(spawn(&home, &admit(&home)?, bytes, None).await?)
}

#[cfg(test)]
fn load_only(reply: Either<Loaded, Outcome>) -> Result<Loaded> {
    match reply {
        Either::Left(receipt) => Ok(receipt),
        Either::Right(_) => anyhow::bail!("unexpected resident"),
    }
}

type Completion = Result<Either<Loaded, Outcome>>;
type Exit = watch::Receiver<Option<i32>>;

pub(super) fn resident_result(result: Completion) -> std::result::Result<Outcome, DriverCause> {
    match result {
        Ok(Either::Right(outcome)) => Ok(outcome),
        Ok(Either::Left(_)) => Err(DriverCause::LostChild),
        Err(err) => {
            if let Some(StartFailure(outcome)) = err.downcast_ref() {
                return Ok(*outcome);
            }
            Err(err
                .chain()
                .find_map(|cause| cause.downcast_ref::<DriverCause>().cloned())
                .unwrap_or_else(|| DriverCause::Failed(err.to_string())))
        }
    }
}

const WORKER: &str = "elastos-component-worker";

/// The provider each of this Home's Runtimes uses for its apps.
pub fn app_provider(home: &Path) -> ComponentProvider {
    ComponentProvider::in_workers(launcher(home.to_path_buf()))
}

/// Every app of this Home runs in a process this returns. The worker is
/// checked before the app is accepted, so a missing or changed one refuses the
/// launch. There is no other way to run an app.
pub fn launcher(home: PathBuf) -> WorkerLauncher {
    Arc::new(move |app: &[u8]| {
        let home = home.clone();
        let missing = crate::component::interface_outside(app, LINKED_INTERFACES);
        Box::pin(async move {
            if let Some(name) = missing {
                return Err(format!(
                    "it needs {name}, which that process does not provide"
                ));
            }
            let checked = home.clone();
            let executable = tokio::task::spawn_blocking(move || admit(&checked))
                .await
                .map_err(|err| err.to_string())?
                .map_err(|err| format!("{err:#}"))?;
            let start: WorkerStart = Box::new(move |job: WorkerJob| {
                Box::pin(async move {
                    let resident = Resident {
                        manifest: job.manifest,
                        ready: job.ready,
                        stop: job.stop,
                        order: job.order,
                        bus: Some(job.bus),
                        #[cfg(test)]
                        mode: TestStop::Cooperate,
                        #[cfg(test)]
                        run_sent: None,
                    };
                    resident_result(spawn(&home, &executable, job.bytes, Some(resident)).await)
                })
            });
            Ok(start)
        })
    })
}

/// The installed worker, pinned to the digest this Home's signed release
/// names. It is not a provider: it has no manifest and no rights to read.
pub(super) fn admit(home: &Path) -> Result<CheckedExecutable> {
    let path = home.join("bin").join(WORKER);
    ensure!(
        path.is_file(),
        "{WORKER} is not installed. Run `elastos setup` again"
    );
    // The bytes are checked once, when they are held for the start.
    let checked = match crate::setup::installed_component_digest(home, WORKER, &path)? {
        Some(signed) => CheckedExecutable::pinned(&path, &signed),
        // A source Home with dev_mode = true has no signed release. The bytes
        // found now are pinned, and the process is confined all the same.
        None => {
            let digest = Sha256::digest(std::fs::read(&path)?);
            CheckedExecutable::pinned(&path, &format!("sha256:{digest:x}"))
        }
    };
    Ok(checked
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(home))
}

pub(super) async fn spawn(
    home: &Path,
    executable: &CheckedExecutable,
    bytes: Vec<u8>,
    resident: Option<Resident>,
) -> Completion {
    ensure!(
        (1..=MAX_TOTAL_BYTES).contains(&(bytes.len() as u64)),
        "invalid worker load size"
    );
    if let Some(request) = resident.as_ref().filter(|r| !r.stop.is_empty()) {
        return Err(request.stopped_before_run());
    }
    // No storage, no engine, no capability: nothing for a guest to reach.
    let authority = ProviderAuthority {
        reason: "Runs one app in a separate process".into(),
        capabilities: Vec::new(),
        audit_events: Vec::new(),
        rights: Vec::new(),
        engine_rights: Vec::new(),
    };
    let confined =
        ProviderBridge::spawn_path_allow(WORKER, &authority, executable, home, Default::default())
            .await
            .map_err(|why| anyhow::anyhow!("app_worker_unavailable: {why}"))?;
    let exit = confined.bridge().clone_exit_watch().await;
    let supervised = resident.is_some();
    if exit.is_none() {
        if let Some(request) = &resident {
            request.order.observe_exit();
        }
    }
    let (done, result) = oneshot::channel();
    // A refused transfer can wait for reap in Drop. Complete it on the blocking
    // pool and hand a successful transfer directly to its independent owner.
    let cleanup = tokio::task::spawn_blocking(move || {
        let exit = exit.context("missing worker reaper")?;
        let channel = confined.into_worker_channel()?;
        let owner = tokio::spawn(exchange_load(
            channel,
            exit,
            bytes,
            resident,
            done,
            WorkerChannel::signal_kill,
        ));
        Ok::<_, anyhow::Error>(owner)
    })
    .await??;
    if supervised {
        cleanup.await?;
    }
    result.await?
}

const FRAME: Duration = Duration::from_secs(5);
const EXCHANGE: Duration = Duration::from_secs(30);

// A ready future can win a Tokio timeout even after its deadline.
async fn bounded<T>(end: Instant, op: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let deadline = end.min(Instant::now() + FRAME);
    let value = timeout_at(deadline, op).await??;
    ensure!(Instant::now() < deadline, "worker deadline elapsed");
    Ok(value)
}

// The task owns the slot until reap even when the caller leaves or the
// result deadline expires. Only the blocking pool drops a live child.
async fn exchange_load<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut channel: T,
    mut exit: Exit,
    bytes: Vec<u8>,
    resident: Option<Resident>,
    mut done: oneshot::Sender<Completion>,
    signal_kill: impl Fn(&mut T) + Send,
) {
    #[cfg(test)]
    let signal_kill = move |channel: &mut T| {
        use elastos_provider_fence::test_hooks::take_sigkills;
        // Drain the fence's thread-local log on the thread that sends the signal.
        take_sigkills();
        signal_kill(channel);
        SIGKILLS.lock().unwrap().extend(take_sigkills());
    };
    let order = resident.as_ref().map(|r| r.order.clone());
    let exchange = async {
        let end = Instant::now() + EXCHANGE;
        if let Some(mut request) = resident {
            let receipt = tokio::select! {
                biased;
                _ = &mut request.stop => return Err(request.stopped_before_run()),
                receipt = send_app(&mut channel, bytes, end) => receipt?,
            };
            let outcome = drive(&mut channel, signal_kill, &mut exit, receipt, request).await?;
            Ok(Either::Right(outcome))
        } else {
            let receipt = send_app(&mut channel, bytes, end).await?;
            close_worker(&mut channel, &mut exit, end).await?;
            Ok(Either::Left(receipt))
        }
    };
    let result = tokio::select! {
        biased;
        _ = done.closed() => Err(anyhow::anyhow!("worker caller left")),
        result = exchange => result,
    };
    if let Some(order) = order {
        // `drive` already froze a validated limit bit. This records an exit
        // the driver left open, and it cannot turn that bit on.
        order.observe_exit();
    }
    let cleanup = tokio::task::spawn_blocking(move || drop(channel));
    // A load-only caller can inspect the wait word as soon as it receives the result.
    let reaped = *exit.borrow();
    #[cfg(test)]
    REAPED.lock().unwrap().extend(reaped);
    let _ = done.send(result);
    if reaped.is_none() {
        let _ = exit.wait_for(Option::is_some).await;
        #[cfg(test)]
        REAPED.lock().unwrap().extend(*exit.borrow());
    }
    let _ = cleanup.await;
}

async fn send_app(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
    bytes: Vec<u8>,
    end: Instant,
) -> Result<Loaded> {
    let mut random = [0; 16];
    rand::rngs::OsRng.try_fill_bytes(&mut random)?;
    let expected = Loaded {
        activation: hex::encode(random),
        generation: 1,
        total: bytes.len() as u64,
        digest: Sha256::digest(&bytes).into(),
    };
    for (index, chunk) in bytes.chunks(MAX_CHUNK_BYTES).enumerate() {
        bounded(end, async {
            let mut frame = Vec::new();
            Load {
                activation: expected.activation.clone(),
                generation: expected.generation,
                seq: index as u64 + 1,
                index: index as u64,
                total: expected.total,
                chunk: chunk.to_vec(),
                admitted: (index == 0).then_some(Admitted {
                    digest: expected.digest,
                }),
            }
            .write(&mut frame)?;
            channel.write_all(&frame).await?;
            channel.flush().await?;
            Ok(())
        })
        .await?;
    }
    bounded(end, async {
        let mut header = [0; 4];
        channel.read_exact(&mut header).await?;
        let mut body = vec![0; body_length(header)?];
        channel.read_exact(&mut body).await?;
        ensure!(
            Loaded::decode(&body)? == expected,
            "worker acknowledgement mismatch"
        );
        Ok(())
    })
    .await?;
    Ok(expected)
}

async fn close_worker(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    exit: &mut Exit,
    end: Instant,
) -> Result<()> {
    bounded(end, async {
        channel.shutdown().await?;
        ensure!(channel.read(&mut [0]).await? == 0, "extra worker output");
        // The reaper publishes the raw wait word. Only zero is a clean exit.
        let status = *exit.wait_for(Option::is_some).await?;
        ensure!(status == Some(0), "worker failed to exit cleanly");
        Ok(())
    })
    .await
}

#[cfg(test)]
#[path = "worker_load_home_tests.rs"]
mod tests;

// The isolated test collects both logs after completion, on another thread.
#[cfg(test)]
static REAPED: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());
#[cfg(test)]
static SIGKILLS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn take_evidence() -> (Vec<i32>, Vec<i32>) {
    (
        std::mem::take(&mut *REAPED.lock().unwrap()),
        std::mem::take(&mut *SIGKILLS.lock().unwrap()),
    )
}

#[cfg(test)]
pub(super) fn request(
    json: &[u8],
    mode: TestStop,
) -> Result<(Resident, oneshot::Receiver<()>, oneshot::Sender<Instant>)> {
    let (ready, start) = oneshot::channel();
    let (control, stop) = oneshot::channel();
    let manifest = serde_json::from_slice(json)?;
    let run = Resident {
        manifest,
        ready,
        stop,
        mode,
        order: Default::default(),
        run_sent: None,
        bus: None,
    };
    Ok((run, start, control))
}
