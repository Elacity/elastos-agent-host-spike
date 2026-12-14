//! Home owns a single admitted worker from Ready through reaped exit.
use std::sync::atomic::{AtomicBool, Ordering};
use std::{path::PathBuf, time::Duration};

use elastos_compute::providers::ReapConfirm;

#[cfg(test)]
use crate::worker_resident::TestStop;
use crate::worker_resident::{drive, Resident};
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::Outcome;
use elastos_common::worker_load::{
    body_length, Admitted, Load, Loaded, MAX_CHUNK_BYTES, MAX_TOTAL_BYTES,
};
use futures_util::future::Either;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{timeout, timeout_at, Instant},
};

pub(super) async fn load(home: PathBuf, bytes: Vec<u8>) -> Result<Loaded> {
    load_only(spawn(home, bytes, None, None).await?)
}

fn load_only(reply: Either<Loaded, Outcome>) -> Result<Loaded> {
    match reply {
        Either::Left(receipt) => Ok(receipt),
        Either::Right(_) => anyhow::bail!("unexpected resident"),
    }
}

type Completion = Result<Either<Loaded, Outcome>>;
type Exit = watch::Receiver<Option<i32>>;

pub(super) async fn spawn(
    home: PathBuf,
    bytes: Vec<u8>,
    resident: Option<Resident>,
    confirm: Option<ReapConfirm>,
) -> Completion {
    use crate::{binaries::AdmittedProvider, setup};
    use elastos_runtime::provider::{bridge::WorkerChannel, ProviderBridge};

    const WORKER: &str = "elastos-component-worker";
    ensure!(
        (1..=MAX_TOTAL_BYTES).contains(&(bytes.len() as u64)),
        "invalid worker load size"
    );
    // Declared first so a cancel drops an in-flight spawn before this value.
    // After the child exists, both live here. Drop reaps the child, then
    // confirms, so the compile permit stays until that reap.
    let mut phase = UntilTransfer {
        child: None,
        confirm,
    };
    let (home, worker, executable) = tokio::task::spawn_blocking(move || {
        let pins = setup::installed_launch_release_pins(&home)?
            .context("worker requires a signed release")?;
        let row = pins.resolve(WORKER, true)?;
        let record = pins.record(&row)?;
        ensure!(
            row.info().install_path.as_deref() == Some("bin/elastos-component-worker"),
            "worker requires its installed path"
        );
        let path = home.join("bin").join(WORKER);
        let worker = AdmittedProvider::admit_path(&home, WORKER, &path)?
            .context("installed worker missing")?;
        ensure!(
            worker.signer_did() == Some(record.signer_did.as_str())
                && worker.checksum() == format!("sha256:{}", record.sha256),
            "worker differs from signed record"
        );
        let authority = worker.authority();
        ensure!(
            authority.rights.is_empty() && authority.engine_rights.is_empty(),
            "worker requires zero rights"
        );
        let executable = worker
            .checked_executable(&home)
            .map_err(anyhow::Error::msg)?;
        Ok::<_, anyhow::Error>((home, worker, executable))
    })
    .await??;
    if resident.as_ref().is_some_and(|r| !r.stop.is_empty()) {
        return Ok(Either::Right(Outcome::Stopped));
    }
    let confined = ProviderBridge::spawn_path_allow(
        WORKER,
        worker.authority(),
        &executable,
        &home,
        Default::default(),
    )
    .await?;
    phase.child = Some(confined);
    // `spawn_path_allow` returns after the worker's launcher Ready line.
    // The child is already in `phase`, so a cancel here reaps before confirm.
    #[cfg(test)]
    pause_load_phase("launcher-ready").await;
    let exit = phase
        .child
        .as_ref()
        .expect("worker child")
        .bridge()
        .clone_exit_watch()
        .await;
    if exit.is_none() {
        if let Some(request) = &resident {
            request.order.observe_exit();
        }
    }
    let child = phase.child.take().expect("worker child");
    let confirm = phase.confirm.take();
    // One value, so a drop before the pool runs still reaps and then confirms.
    let held = UntilTransfer {
        child: Some(child),
        confirm,
    };
    let (done, result) = oneshot::channel();
    // A refused transfer can wait for reap in Drop. Complete it on the blocking
    // pool and hand a successful transfer directly to its independent owner.
    // Aborting this driver does not cancel the pool: the owner still reaps.
    let cleanup = tokio::task::spawn_blocking(move || {
        let mut held = held;
        let exit = exit.context("missing worker reaper")?;
        let confined = held.child.take().expect("worker child");
        let channel = confined.into_worker_channel()?;
        let confirm = held.confirm.take();
        let owner = tokio::spawn(exchange_load(
            channel,
            exit,
            bytes,
            resident,
            done,
            WorkerChannel::signal_kill,
            confirm,
        ));
        Ok::<_, anyhow::Error>(owner)
    })
    .await??;
    cleanup.await?;
    result.await?
}

/// Child plus reap confirmation. Drop reaps the child on another thread, then
/// confirms. An empty value is the disarmed state after a successful transfer.
struct UntilTransfer<C: Send + 'static> {
    child: Option<C>,
    confirm: Option<ReapConfirm>,
}

impl<C: Send + 'static> Drop for UntilTransfer<C> {
    fn drop(&mut self) {
        let child = self.child.take();
        let confirm = self.confirm.take();
        if child.is_none() && confirm.is_none() {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("worker-reap".into())
            .spawn(move || {
                drop(child);
                drop(confirm);
            });
    }
}

const FRAME: Duration = Duration::from_secs(5);
const EXCHANGE: Duration = Duration::from_secs(30);
const REAP_STATUS: Duration = Duration::from_secs(15);

// Dropping the channel reaps the child. The slot is confirmed after that
// return, including when the task is aborted and this Drop runs instead of
// the tail. A failed thread start still drops the value, so the same order
// runs.
struct ReapThenConfirm<T> {
    channel: Option<T>,
    confirm: Option<ReapConfirm>,
}

impl<T> Drop for ReapThenConfirm<T> {
    fn drop(&mut self) {
        drop(self.channel.take());
        drop(self.confirm.take());
    }
}

struct HeldChild<T: Send + 'static> {
    channel: Option<T>,
    confirm: Option<ReapConfirm>,
}

impl<T: Send + 'static> Drop for HeldChild<T> {
    fn drop(&mut self) {
        let reap = ReapThenConfirm {
            channel: self.channel.take(),
            confirm: self.confirm.take(),
        };
        if reap.channel.is_none() && reap.confirm.is_none() {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("worker-reap".into())
            .spawn(move || drop(reap));
    }
}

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
    channel: T,
    mut exit: Exit,
    bytes: Vec<u8>,
    resident: Option<Resident>,
    mut done: oneshot::Sender<Completion>,
    signal_kill: impl Fn(&mut T) + Send,
    confirm: Option<ReapConfirm>,
) {
    #[cfg(test)]
    let signal_kill = move |channel: &mut T| {
        use elastos_provider_fence::test_hooks::take_sigkills;
        // Drain the fence's thread-local log on the thread that sends the signal.
        take_sigkills();
        signal_kill(channel);
        SIGKILLS.lock().unwrap().extend(take_sigkills());
    };
    let signaled = AtomicBool::new(false);
    let order = resident.as_ref().map(|r| r.order.clone());
    let mut held = HeldChild {
        channel: Some(channel),
        confirm,
    };
    let exchange = async {
        let signal_kill = |channel: &mut T| {
            signaled.store(true, Ordering::Release);
            signal_kill(channel);
        };
        let channel = held
            .channel
            .as_mut()
            .expect("the worker channel is still held");
        let end = Instant::now() + EXCHANGE;
        if let Some(mut request) = resident {
            let receipt = tokio::select! {
                biased;
                _ = &mut request.stop => return Ok(Either::Right(Outcome::Stopped)),
                receipt = transfer(channel, bytes, end) => receipt?,
            };
            // Loaded is acknowledged. Run, and guest Ready, have not been sent.
            #[cfg(test)]
            if pause_load_phase("loaded").await {
                signal_kill(channel);
            }
            let outcome = drive(channel, signal_kill, &mut exit, receipt, request).await?;
            Ok(Either::Right(outcome))
        } else {
            let receipt = transfer(channel, bytes, end).await?;
            close_worker(channel, &mut exit, end).await?;
            Ok(Either::Left(receipt))
        }
    };
    let result = tokio::select! {
        biased;
        _ = done.closed() => Err(anyhow::anyhow!("worker caller left")),
        result = exchange => result,
    };
    if let Some(order) = order.as_ref() {
        match &result {
            Ok(Either::Right(outcome)) => order.observe_worker_end(*outcome),
            _ => order.observe_exit(),
        }
    }
    // The caller's result keeps the load's own deadline. Drop starts first so
    // a child that exits only on close can publish during the wait. A signal
    // can lose the race with the Run write, so that wait is bounded and the
    // word is recorded after it. A load that has not signaled stays on the
    // reaper with no second timer. Confirm runs after the channel drop.
    let reap = ReapThenConfirm {
        channel: held.channel.take(),
        confirm: held.confirm.take(),
    };
    let cleanup = tokio::task::spawn_blocking(move || drop(reap));
    // A word that is already published is recorded before the caller can
    // observe the result. The wait below still runs for a word that is not
    // here yet, and that path records once.
    #[cfg(test)]
    let mut recorded = false;
    #[cfg(test)]
    if let Some(word) = *exit.borrow() {
        REAPED.lock().unwrap().push(word);
        recorded = true;
    }
    let _ = done.send(result);
    let published = exit.borrow().is_some();
    if !published {
        if signaled.load(Ordering::Acquire) {
            let _ = timeout(REAP_STATUS, exit.wait_for(Option::is_some)).await;
        } else {
            let _ = exit.wait_for(Option::is_some).await;
        }
    }
    #[cfg(test)]
    if !recorded {
        if let Some(word) = *exit.borrow() {
            REAPED.lock().unwrap().push(word);
        }
    }
    let _ = cleanup.await;
}

async fn transfer(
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
        let acknowledged = Loaded::decode(&body)?;
        #[cfg(test)]
        ACKNOWLEDGED
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(acknowledged.digest);
        ensure!(acknowledged == expected, "worker acknowledgement mismatch");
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

#[cfg(test)]
pub(super) fn take_evidence() -> (Vec<i32>, Vec<i32>) {
    (
        std::mem::take(&mut *REAPED.lock().unwrap()),
        std::mem::take(&mut *SIGKILLS.lock().unwrap()),
    )
}

#[cfg(test)]
static ACKNOWLEDGED: std::sync::Mutex<Vec<[u8; 32]>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(super) fn take_acknowledged_digests() -> Vec<[u8; 32]> {
    std::mem::take(&mut ACKNOWLEDGED.lock().unwrap_or_else(|err| err.into_inner()))
}

#[cfg(test)]
pub(super) struct LoadPhaseHold {
    pub entered: std::sync::Arc<tokio::sync::Notify>,
    pub release: std::sync::Arc<tokio::sync::Notify>,
    /// The owner signals its own child when the test notifies this.
    pub loss: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
struct LoadPhase {
    name: &'static str,
    entered: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<tokio::sync::Notify>,
    loss: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
static LOAD_PHASES: std::sync::Mutex<Vec<LoadPhase>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(super) fn arm_load_phase(name: &'static str) -> LoadPhaseHold {
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let loss = std::sync::Arc::new(tokio::sync::Notify::new());
    LOAD_PHASES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(LoadPhase {
            name,
            entered: std::sync::Arc::clone(&entered),
            release: std::sync::Arc::clone(&release),
            loss: std::sync::Arc::clone(&loss),
        });
    LoadPhaseHold {
        entered,
        release,
        loss,
    }
}

#[cfg(test)]
async fn pause_load_phase(name: &'static str) -> bool {
    let phase = {
        let mut phases = LOAD_PHASES.lock().unwrap_or_else(|err| err.into_inner());
        let pos = phases.iter().rposition(|phase| phase.name == name);
        pos.map(|pos| phases.swap_remove(pos))
    };
    let Some(phase) = phase else {
        return false;
    };
    phase.entered.notify_one();
    let mut release = std::pin::pin!(phase.release.notified());
    let mut loss = std::pin::pin!(phase.loss.notified());
    tokio::select! {
        biased;
        _ = &mut loss => true,
        _ = &mut release => false,
    }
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
        loss: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        interrupt: std::sync::Arc::new(tokio::sync::Notify::new()),
        order: Default::default(),
        run_sent: None,
    };
    Ok((run, start, control))
}
