//! Home owns a single admitted worker from Ready through reaped exit.
use std::sync::atomic::{AtomicBool, Ordering};
use std::{path::PathBuf, time::Duration};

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
    time::{timeout_at, Instant},
};

pub(super) async fn load(home: PathBuf, bytes: Vec<u8>) -> Result<Loaded> {
    load_only(spawn(home, bytes, None).await?)
}

fn load_only(reply: Either<Loaded, Outcome>) -> Result<Loaded> {
    match reply {
        Either::Left(receipt) => Ok(receipt),
        Either::Right(_) => anyhow::bail!("unexpected resident"),
    }
}

type Completion = Result<Either<Loaded, Outcome>>;
type Exit = watch::Receiver<Option<i32>>;

pub(super) async fn spawn(home: PathBuf, bytes: Vec<u8>, resident: Option<Resident>) -> Completion {
    use crate::{binaries::AdmittedProvider, setup};
    use elastos_runtime::provider::{bridge::WorkerChannel, ProviderBridge};

    const WORKER: &str = "elastos-component-worker";
    ensure!(
        (1..=MAX_TOTAL_BYTES).contains(&(bytes.len() as u64)),
        "invalid worker load size"
    );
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
    cfg_host_test! {
    let signal_kill = move |channel: &mut T| {
        use elastos_provider_fence::test_hooks::take_sigkills;
        // Drain the fence's thread-local log on the thread that sends the signal.
        take_sigkills();
        signal_kill(channel);
        SIGKILLS.lock().unwrap().extend(take_sigkills());
    };
    }
    let order = resident.as_ref().map(|r| r.order.clone());
    let reap_bound = AtomicBool::new(false);
    // Outlives drive, including a dropped caller. Drops after the exit word
    // and the channel drop, so a returned or failed worker keeps its 8 MiB.
    let mut reservation = None;
    let exchange = async {
        let end = Instant::now() + EXCHANGE;
        if let Some(mut request) = resident {
            let receipt = tokio::select! {
                biased;
                _ = &mut request.stop => return Ok(Either::Right(Outcome::Stopped)),
                receipt = transfer(&mut channel, bytes, end) => receipt?,
            };
            let outcome = drive(
                &mut channel,
                signal_kill,
                &mut exit,
                receipt,
                request,
                &reap_bound,
                &mut reservation,
            )
            .await?;
            Ok(Either::Right(outcome))
        } else {
            let receipt = transfer(&mut channel, bytes, end).await?;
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
        match &result {
            Ok(Either::Right(outcome)) => order.observe_worker_end(*outcome),
            _ => order.observe_exit(),
        }
    }
    let cleanup = tokio::task::spawn_blocking(move || drop(channel));
    cfg_host_test! {
    if let Some(word) = *exit.borrow() {
        REAPED.lock().unwrap().push(word);
    }
    }
    let _ = done.send(result);
    if !reap_bound.load(Ordering::Relaxed) && exit.borrow().is_none() {
        let _ = exit.wait_for(Option::is_some).await;
    }
    let _ = cleanup.await;
    #[cfg(test)]
    if reservation.is_some() {
        note_bus_budget(1, 0, crate::worker_resident::bus_permits_available());
    }
    drop(reservation);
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
#[path = "worker_load_home_reservation_tests.rs"]
mod reservation_tests;

#[cfg(test)]
#[path = "worker_load_home_tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) fn note_bus_budget(kind: u8, before: usize, now: usize) {
    tests::note_bus_budget(kind, before, now);
}

// The isolated test collects both logs after completion, on another thread.
cfg_host_test! {
    static REAPED: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());
}
cfg_host_test! {
    static SIGKILLS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());
}

cfg_host_test! {
pub(super) fn take_evidence() -> (Vec<i32>, Vec<i32>) {
    (
        std::mem::take(&mut *REAPED.lock().unwrap()),
        std::mem::take(&mut *SIGKILLS.lock().unwrap()),
    )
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
    let mut run = Resident {
        bus: None,
        manifest,
        ready,
        stop,
        mode,
        order: Default::default(),
        run_sent: None,
    };
    install_armed_bus(&mut run);
    Ok((run, start, control))
}

#[cfg(test)]
fn install_armed_bus(run: &mut Resident) {
    use elastos_common::worker_load::bus::Reply;
    use futures_util::FutureExt;
    let Some(tests::BusArm { hold, calls }) = tests::take_bus_arm() else {
        return;
    };
    run.bus = Some(std::sync::Arc::new(move |call| {
        let calls = calls.clone();
        async move {
            let _ = calls.try_send(call);
            if hold {
                std::future::pending::<()>().await;
            }
            Ok(Reply::Grant {
                handle: "answer".into(),
                expires_at_ms: None,
            })
        }
        .boxed()
    }));
}
