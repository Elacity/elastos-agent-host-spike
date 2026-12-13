//! The owner of an admitted channel orders Stop, guest events and reap.
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::{body_length, Event, Loaded, Outcome, MAX_CHUNK_BYTES};
use elastos_common::{CapsuleManifest, ELASTOS_BUS_V2_CONTRACT};
use elastos_compute::providers::ActivationOrder;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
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
    pub mode: TestStop,
    /// Set before a stop. The owner then signals through `signal_kill`.
    #[cfg(test)]
    pub loss: Arc<AtomicBool>,
    /// The test notifies this to signal loss before any stop request.
    #[cfg(test)]
    pub interrupt: Arc<tokio::sync::Notify>,
    pub order: std::sync::Arc<ActivationOrder>,
    #[cfg(test)]
    pub run_sent: Option<oneshot::Sender<()>>,
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestStop {
    Cooperate,
    LoseWorker,
    Stall,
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

pub(crate) async fn drive<T: AsyncRead + AsyncWrite + Unpin>(
    io: &mut T,
    signal_kill: impl Fn(&mut T),
    exit: &mut watch::Receiver<Option<i32>>,
    loaded: Loaded,
    mut request: Resident,
) -> Result<Outcome> {
    let v2 = request.manifest.bus_contract.as_deref() == Some(ELASTOS_BUS_V2_CONTRACT);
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
    // Production has no test interrupt. The arm stays so the select does not
    // depend on a cfg attribute. It is disabled because `saw_interrupt` starts set.
    let mut saw_interrupt = !cfg!(test);
    // 2e: a grace kill continues the read so a buffered Ended can still arrive.
    // The limit bit is fixed only after that frame, and only a confirmed SIGKILL
    // may synthesize the stop outcome.
    let mut escalated = false;

    // read() is cancellation safe. Keep the cursor and the first-byte timer
    // outside select so neither a Stop nor a wait word restarts a record.
    let mut buf = vec![0; 4];
    let (mut header, mut pos, mut partial) = (true, 0, None);
    while !eof || status.is_none() {
        let exited = status.is_some();
        let terminal = ended.is_some() || exited || eof;
        let limit = deadline.into_iter().chain(partial).min();
        // A frame deadline can coincide with grace. Signal first on a tie,
        // without extending the deadline for confirmation.
        let grace = force.filter(|_| !terminal);
        let wake = limit.into_iter().chain(grace).min();
        if wake.is_some_and(|t| Instant::now() >= t) {
            ensure!(wake == grace, "worker timeout");
            // Closing stdin here would race SIGKILL with the worker's EOF exit.
            request.order.observe_process_exit();
            signal_kill(io);
            let end = deadline.unwrap();
            status = *timeout_at(end, exit.wait_for(Option::is_some)).await??;
            ensure!(Instant::now() < end, "unconfirmed worker stop");
            // Reuse the frame cursor and the original Stop deadline. Even a
            // killed worker may have flushed Ended before the signal arrived.
            escalated = true;
            continue;
        }
        tokio::select! {
            biased;
            _ = sleep_until(wake.unwrap_or(start)), if wake.is_some() => continue,
            word = async { exit.wait_for(Option::is_some).await.map(|s| *s) }, if !exited => {
                status = word?;
                request.order.observe_process_exit();
            }
            // A test loss is not left behind bytes the guest already wrote.
            // Production disables this arm (`saw_interrupt` starts set).
            _ = &mut interrupt_wait, if !terminal && !saw_interrupt => {
                saw_interrupt = true;
                signal_kill(io);
                deadline = Some(Instant::now() + 2 * SECOND);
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
                    Event::Ended(result) => {
                        request.order.observe_worker_end(result);
                        ended = Some(result);
                    }
                }
            }
            stop = &mut request.stop, if !terminal && !controlled => {
                controlled = true;
                #[cfg(test)]
                if request.mode == TestStop::LoseWorker
                    || request.loss.load(Ordering::Acquire)
                {
                    signal_kill(io);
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
                #[cfg(test)]
                if request.mode == TestStop::Stall {
                    // The installed worker waits for the last byte past the grace period.
                    frame.pop();
                }
                send(io, &frame, grace.min(end)).await?;
            }
        }
        if !terminal && (status.is_some() || ended.is_some()) {
            let drain = Instant::now() + 2 * SECOND;
            deadline = Some(deadline.unwrap_or(drain).min(drain));
        }
    }
    if escalated {
        let word = status.context("missing worker status")?;
        ensure!(
            libc::WIFSIGNALED(word) && libc::WTERMSIG(word) == libc::SIGKILL,
            "unconfirmed worker stop"
        );
        ensure!(partial.is_none(), "incomplete worker event");
        return Ok(if v2 {
            Outcome::StopDeadline
        } else {
            Outcome::Stopped
        });
    }
    ensure!(status == Some(0), "abnormal worker exit");
    ended.context("unexpected worker EOF")
}
