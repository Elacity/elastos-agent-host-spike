//! The owner of an admitted channel orders Stop, guest events and reap.
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::{body_length, Event, Loaded, Outcome, MAX_CHUNK_BYTES};
use elastos_common::{CapsuleManifest, ELASTOS_BUS_V2_CONTRACT};
use elastos_compute::providers::ActivationOrder;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

macro_rules! cfg_host_test {
    ($($tt:tt)*) => {
        #[cfg(all(
            test,
            not(elastos_unsupported_os_check),
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        $($tt)*
    };
}
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{oneshot, watch, SemaphorePermit},
    time::{sleep_until, timeout_at, Instant},
};

mod bus;

#[cfg(test)]
pub(crate) fn bus_permits_available() -> usize {
    bus::permits_available()
}

pub(crate) struct Resident {
    pub bus: Option<bus::Endpoint>,
    pub manifest: CapsuleManifest,
    pub ready: oneshot::Sender<()>,
    pub stop: oneshot::Receiver<Instant>,
    #[cfg(test)]
    pub mode: TestStop,
    pub order: std::sync::Arc<ActivationOrder>,
    #[cfg(test)]
    pub run_sent: Option<oneshot::Sender<()>>,
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestStop {
    Cooperate,
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    LoseWorker,
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    Stall,
}

const SECOND: Duration = Duration::from_secs(1);

#[derive(PartialEq, Eq)]
enum StopWrite {
    Idle,
    Deferred,
    Writing,
    Sent,
}

async fn reap_for<T: AsyncRead + AsyncWrite + Unpin>(
    io: &mut T,
    signal_kill: &impl Fn(&mut T),
    exit: &mut watch::Receiver<Option<i32>>,
    order: &std::sync::Arc<ActivationOrder>,
    end: Instant,
) -> Result<()> {
    order.observe_process_exit();
    signal_kill(io);
    let word = timeout_at(end, exit.wait_for(Option::is_some)).await;
    ensure!(
        word.is_ok() && Instant::now() < end,
        "unconfirmed worker stop"
    );
    let _ = word??;
    Ok(())
}

pub(crate) async fn drive<T: AsyncRead + AsyncWrite + Unpin>(
    io: &mut T,
    signal_kill: impl Fn(&mut T),
    exit: &mut watch::Receiver<Option<i32>>,
    loaded: Loaded,
    mut request: Resident,
    reap_bound: &AtomicBool,
    reservation: &mut Option<SemaphorePermit<'static>>,
) -> Result<Outcome> {
    let v2 = request.manifest.bus_contract.as_deref() == Some(ELASTOS_BUS_V2_CONTRACT);
    let start = Instant::now() + 30 * SECOND;
    let mut pump = bus::Pump::new(loaded, &mut request)?;
    *reservation = pump.take_budget();
    // Cooperate is the ordinary Stop. LoseWorker and Stall are read below on a supported host.
    #[cfg(test)]
    let _mode = request.mode;
    let (mut input, mut output) = tokio::io::split(&mut *io);
    let mut starting = true;
    let mut ready = Some(request.ready);
    let (mut deadline, mut force) = (Some(start), None);
    let (mut status, mut eof, mut ended) = (None, false, None);
    let mut stop_write = StopWrite::Idle;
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
        let wake = limit.into_iter().chain(pump.until).chain(grace).min();
        if wake.is_some_and(|t| Instant::now() >= t) {
            if pump.holds_budget() && wake != grace {
                reap_bound.store(true, Ordering::Relaxed);
                #[cfg(test)]
                crate::runtime::note_bus_budget(1, 0, bus::permits_available());
                let expired = pump.until.is_some_and(|until| Some(until) == wake);
                pump.close();
                let bound = Instant::now() + 2 * SECOND;
                let joined = input.unsplit(output);
                reap_for(joined, &signal_kill, exit, &request.order, bound).await?;
                ensure!(!expired, "expired worker write");
                anyhow::bail!("worker timeout");
            }
            ensure!(wake == grace, "worker timeout");
            // Closing stdin here would race SIGKILL with the worker's EOF exit.
            request.order.observe_process_exit();
            // The worker may have read the complete Run or Reply before
            // grace expired. Drain its events with that call slot free.
            starting = false;
            if stop_write == StopWrite::Deferred && pump.awaiting_flush() {
                pump.reply_sent();
            }
            // Keep the Stop cursor until reap so a buffered acknowledgement
            // can be checked against the completed flush.
            pump.cancel_calls();
            signal_kill(input.unsplit(output));
            (input, output) = tokio::io::split(&mut *io);
            let end = deadline.unwrap();
            status = *timeout_at(end, exit.wait_for(Option::is_some)).await??;
            ensure!(Instant::now() < end, "unconfirmed worker stop");
            if stop_write == StopWrite::Writing && pump.settle_stop(&mut output, end).await? {
                stop_write = StopWrite::Sent;
            }
            pump.close();
            // Reuse the frame cursor and the original Stop deadline. Even a
            // killed worker may have flushed Ended before the signal arrived.
            escalated = true;
            continue;
        }
        // The worker can see Run or Reply before the file reports completion.
        // Confirm Run and free the Reply slot before reading, even across exit.
        // Stop keeps reading so its acknowledgement can settle the flush.
        let hold_input = pump.awaiting_flush() && stop_write != StopWrite::Writing;
        let mut send_stop = false;
        tokio::select! {
            biased;
            _ = sleep_until(wake.unwrap_or(start)), if wake.is_some() => continue,
            word = async { exit.wait_for(Option::is_some).await.map(|s| *s) }, if !exited => {
                status = word?;
                request.order.observe_process_exit();
                if stop_write == StopWrite::Writing && pump.settle_stop(&mut output, deadline.unwrap()).await? {
                    stop_write = StopWrite::Sent;
                }
            }
            stop = &mut request.stop, if !terminal && stop_write == StopWrite::Idle => {
                let at = stop.context("worker owner left")?;
                if starting && !hold_input { return Ok(Outcome::Stopped); }
                stop_write = StopWrite::Deferred;
                cfg_host_test! {
                if request.mode == TestStop::LoseWorker {
                    pump.close();
                    signal_kill(input.unsplit(output));
                    (input, output) = tokio::io::split(&mut *io);
                    deadline = Some(Instant::now() + 2 * SECOND);
                    continue;
                }
                }
                let end = (at + 2 * SECOND).min(limit.unwrap_or(at + 2 * SECOND));
                deadline = Some(end);
                let grace = at + SECOND;
                force = Some(grace);
                // Cancel dispatch now. Only the current Run or Reply may
                // finish flushing before Stop takes the pipe.
                if hold_input {
                    pump.cancel_calls();
                } else {
                    send_stop = true;
                }
            }
            progress = pump.poll_output(&mut output), if !terminal || hold_input => {
                progress?;
                if pump.take_pipe_closed() {
                    pump.close();
                    let drain = Instant::now() + 2 * SECOND;
                    deadline = Some(deadline.unwrap_or(drain).min(drain));
                    continue;
                }
                if pump.until.is_none() {
                    if starting {
                        starting = false;
                        #[cfg(test)]
                        if let Some(sent) = request.run_sent.take() { let _ = sent.send(()); }
                    }
                    if exited {
                        pump.close();
                    } else if stop_write == StopWrite::Deferred {
                        send_stop = true;
                    } else if stop_write == StopWrite::Writing {
                        stop_write = StopWrite::Sent;
                    }
                }
                pump.complete()?;
            }
            n = input.read(&mut buf[pos..]), if !eof && !hold_input => {
                let n = n?;
                if n == 0 {
                    request.order.observe_exit();
                    pump.close();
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
                ensure!(!starting, "worker output before Run");
                let event = pump.admit(&buf, &mut partial)?;
                buf.resize(4, 0);
                let Some(event) = event else { continue };
                match event {
                    Event::GuestReady if force.is_none() => {
                        if !terminal { deadline = None; }
                        ensure!(ready.take().unwrap().send(()).is_ok(), "start caller left");
                    }
                    Event::GuestReady => {}
                    Event::Ended(result) => {
                        if matches!(result, Outcome::Stopped | Outcome::StopDeadline) {
                            if stop_write == StopWrite::Writing && pump.settle_stop(&mut output, deadline.unwrap()).await? {
                                stop_write = StopWrite::Sent;
                            }
                            ensure!(stop_write == StopWrite::Sent, "worker acknowledged an unwritten Stop");
                        }
                        request.order.observe_worker_end(result);
                        ended = Some(result);
                    }
                }
            }
        }
        if send_stop {
            let end = deadline.unwrap();
            if !pump.stop()? {
                // A partial reply occupies the pipe. Kill, then drain
                // status and any Ended flushed before the signal.
                reap_bound.store(true, Ordering::Relaxed);
                #[cfg(test)]
                crate::runtime::note_bus_budget(1, 0, bus::permits_available());
                pump.close();
                request.order.observe_process_exit();
                signal_kill(input.unsplit(output));
                (input, output) = tokio::io::split(&mut *io);
                let word = timeout_at(end, exit.wait_for(Option::is_some)).await;
                ensure!(
                    word.is_ok() && Instant::now() < end,
                    "unconfirmed worker stop"
                );
                status = *(word??);
                escalated = true;
                continue;
            }
            stop_write = StopWrite::Writing;
            cfg_host_test! {
            if request.mode == TestStop::Stall {
                // The installed worker waits for the last byte past the grace period.
                pump.frame.pop();
            }
            }
        }
        if !terminal && (status.is_some() || ended.is_some()) {
            if hold_input {
                // Only the pending flush can make progress after exit.
                pump.cancel_calls();
            } else {
                pump.close();
            }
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
