//! The owner of an admitted channel orders Stop, guest events and reap.
use anyhow::{bail, ensure, Context, Result};
use elastos_common::worker_load::{body_length, Event, Loaded, Outcome, MAX_CHUNK_BYTES};
use elastos_common::{CapsuleManifest, ELASTOS_BUS_V2_CONTRACT};
use elastos_compute::providers::ActivationOrder;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{oneshot, watch},
    time::{sleep_until, timeout_at, Instant},
};

pub(crate) struct Resident {
    pub manifest: CapsuleManifest,
    pub ready: oneshot::Sender<()>,
    pub stop: oneshot::Receiver<Instant>,
    #[cfg(test)]
    pub kill: bool,
    /// Set by the test before a stop. The owner then signals with the pipes open.
    #[cfg(test)]
    pub loss: Arc<AtomicBool>,
    /// The test notifies this to signal loss before any stop request.
    #[cfg(test)]
    pub interrupt: Arc<tokio::sync::Notify>,
    pub order: Arc<ActivationOrder>,
    #[cfg(test)]
    pub run_sent: Option<oneshot::Sender<()>>,
}

const SECOND: Duration = Duration::from_secs(1);
async fn send(io: &mut (impl AsyncWrite + Unpin), frame: &[u8], end: Instant) -> Result<()> {
    let until = end.min(Instant::now() + 5 * SECOND);
    timeout_at(until, async {
        io.write_all(frame).await?;
        io.flush().await
    })
    .await??;
    ensure!(Instant::now() < until, "late worker write");
    Ok(())
}

pub(crate) async fn drive<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    owner: &mut Option<T>,
    exit: &mut watch::Receiver<Option<i32>>,
    loaded: Loaded,
    mut request: Resident,
) -> Result<Outcome> {
    let v2 = request.manifest.bus_contract.as_deref() == Some(ELASTOS_BUS_V2_CONTRACT);
    let io = owner.as_mut().unwrap();
    let start = Instant::now() + 30 * SECOND;
    let mut frame = Vec::new();
    let chunks = loaded.total.div_ceil(MAX_CHUNK_BYTES as u64);
    let mut run = loaded.write_run(&mut frame, chunks, &request.manifest)?;
    tokio::select! {
        biased;
        _ = &mut request.stop => return Ok(Outcome::Stopped),
        result = send(io, &frame, start) => result?,
    }
    #[cfg(test)]
    if let Some(sent) = request.run_sent {
        let _ = sent.send(());
    }
    let mut ready = Some(request.ready);
    let (mut deadline, mut force) = (Some(start), None);
    let (mut status, mut eof, mut ended) = (None, false, None);
    let mut controlled = false;
    #[cfg(test)]
    let interrupt = Arc::clone(&request.interrupt);
    #[cfg(test)]
    let mut interrupt_wait = std::pin::pin!(interrupt.notified());
    #[cfg(not(test))]
    let mut interrupt_wait = std::pin::pin!(std::future::pending::<()>());
    // Production has no test interrupt. The arm stays in the select so the
    // macro does not depend on a cfg attribute.
    let mut saw_interrupt = !cfg!(test);

    // read() is cancellation safe. Keep the cursor and the first-byte timer
    // outside select so neither a Stop nor a wait word restarts a record.
    let mut buf = vec![0; 4];
    let (mut header, mut pos, mut partial) = (true, 0, None);
    while !eof || status.is_none() {
        let exited = status.is_some();
        let terminal = ended.is_some() || exited || eof;
        let limit = deadline.into_iter().chain(partial).min();
        ensure!(limit.is_none_or(|t| Instant::now() < t), "worker timeout");
        tokio::select! {
            biased;
            _ = sleep_until(limit.unwrap_or(start)), if limit.is_some() => bail!("worker timeout"),
            word = async { exit.wait_for(Option::is_some).await.map(|s| *s) }, if !exited => {
                status = word?;
            }
            n = io.read(&mut buf[pos..]), if !eof => {
                let n = n?;
                if n == 0 {
                    request.order.observe_exit();
                    eof = true;
                    let drain = Instant::now() + 2 * SECOND;
                    deadline = Some(limit.unwrap_or(drain).min(drain));
                    continue;
                }
                ensure!(ended.is_none(), "output after Ended");
                partial.get_or_insert_with(|| Instant::now() + 5 * SECOND);
                pos += n;
                ensure!(!header || buf[0] == 0, "invalid worker length");
                if pos < buf.len() { continue; }
                pos = 0;
                header = !header;
                if !header {
                    buf = vec![0; body_length(buf.try_into().unwrap())?];
                    continue;
                }
                partial = None;
                let event = run.receive(&buf)?;
                buf.resize(4, 0);
                match event {
                    Event::GuestReady if force.is_none() => {
                        if !terminal { deadline = None; }
                        ensure!(ready.take().unwrap().send(()).is_ok(), "start caller left");
                    }
                    Event::GuestReady => {}
                    Event::Ended(result) => ended = Some(result),
                }
            }
            _ = &mut interrupt_wait, if !terminal && !saw_interrupt => {
                saw_interrupt = true;
                #[cfg(test)]
                {
                    use elastos_runtime::provider::bridge::WorkerChannel;
                    (io as &mut dyn std::any::Any)
                        .downcast_mut::<WorkerChannel>()
                        .unwrap()
                        .signal_worker_loss();
                    deadline = Some(Instant::now() + 2 * SECOND);
                    continue;
                }
            }
            stop = &mut request.stop, if !terminal && !controlled => {
                controlled = true;
                #[cfg(test)]
                if request.kill || request.loss.load(Ordering::Acquire) {
                    use elastos_runtime::provider::bridge::WorkerChannel;
                    (io as &mut dyn std::any::Any)
                        .downcast_mut::<WorkerChannel>()
                        .unwrap()
                        .signal_worker_loss();
                    deadline = Some(Instant::now() + 2 * SECOND);
                    continue;
                }
                let at = stop.unwrap_or_else(|_| Instant::now());
                let end = (at + 2 * SECOND).min(limit.unwrap_or(at + 2 * SECOND));
                deadline = Some(end);
                let grace = at + SECOND;
                force = Some(grace);
                frame.clear();
                run.write_stop(&mut frame)?;
                send(io, &frame, grace.min(end)).await?;
            }
            _ = sleep_until(force.unwrap_or(start)), if !terminal && force.is_some() => {
                ensure!(partial.is_none(), "incomplete worker event");
                request.order.observe_exit();
                let child = owner.take();
                tokio::task::spawn_blocking(move || drop(child));
                let end = deadline.unwrap();
                let word = *timeout_at(end, exit.wait_for(Option::is_some)).await??;
                ensure!(Instant::now() < end && word == Some(libc::SIGKILL), "unconfirmed worker stop");
                return Ok(if v2 { Outcome::StopDeadline } else { Outcome::Stopped });
            }
        }
        if !terminal && (status.is_some() || ended.is_some()) {
            request.order.observe_exit();
            let drain = Instant::now() + 2 * SECOND;
            deadline = Some(deadline.unwrap_or(drain).min(drain));
        }
    }
    ensure!(status == Some(0), "abnormal worker exit");
    ended.context("unexpected worker EOF")
}
