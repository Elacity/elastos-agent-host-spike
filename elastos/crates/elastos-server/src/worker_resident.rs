//! The owner of an admitted channel orders Stop, guest events and reap.
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::{body_length, Event, Loaded, Outcome, MAX_CHUNK_BYTES};
use elastos_common::{CapsuleManifest, ELASTOS_BUS_V2_CONTRACT};
use elastos_compute::providers::{
    ActivationOrder, DriverCause, STOPPED_BEFORE_RUN, STOPPED_DURING_START,
};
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
    pub order: std::sync::Arc<ActivationOrder>,
    #[cfg(test)]
    pub run_sent: Option<oneshot::Sender<()>>,
}

impl Resident {
    fn is_v2(&self) -> bool {
        self.manifest.bus_contract.as_deref() == Some(ELASTOS_BUS_V2_CONTRACT)
    }

    pub(crate) fn stopped_before_run(&self) -> anyhow::Error {
        start_failure(Outcome::Stopped, self.is_v2())
    }
}

/// Keep the outcome for the provider when startup ends before GuestReady.
#[derive(Debug)]
pub(crate) struct StartFailure(pub Outcome);

impl std::fmt::Display for StartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "worker ended before GuestReady: {:?}", self.0)
    }
}

impl std::error::Error for StartFailure {}

fn start_failure(outcome: Outcome, v2: bool) -> anyhow::Error {
    let failure = anyhow::Error::new(StartFailure(outcome));
    match outcome {
        Outcome::Stopped | Outcome::StopDeadline if v2 => failure.context(STOPPED_DURING_START),
        Outcome::Stopped => failure.context(STOPPED_BEFORE_RUN),
        _ => failure,
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestStop {
    Cooperate,
    LoseWorker,
    Stall,
}

const SECOND: Duration = Duration::from_secs(1);

/// A Stop write that missed grace or found a closed pipe. Stdout may still hold Ended.
#[derive(Debug)]
enum StopWriteLost {
    Late,
    TimedOut,
    Closed,
}

impl std::fmt::Display for StopWriteLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Late => "late worker write",
            Self::TimedOut => "deadline has elapsed",
            Self::Closed => "broken pipe",
        })
    }
}

impl std::error::Error for StopWriteLost {}

async fn send(io: &mut (impl AsyncWrite + Unpin), frame: &[u8], end: Instant) -> Result<()> {
    let until = end.min(Instant::now() + 5 * SECOND);
    let written = timeout_at(until, async {
        io.write_all(frame).await?;
        io.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await;
    match written {
        Err(_) => return Err(StopWriteLost::TimedOut.into()),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::BrokenPipe => {
            return Err(StopWriteLost::Closed.into());
        }
        Ok(Err(err)) => return Err(err.into()),
        Ok(Ok(())) => {}
    }
    if Instant::now() >= until {
        return Err(StopWriteLost::Late.into());
    }
    Ok(())
}

pub(crate) async fn drive<T: AsyncRead + AsyncWrite + Unpin>(
    io: &mut T,
    signal_kill: impl Fn(&mut T),
    exit: &mut watch::Receiver<Option<i32>>,
    loaded: Loaded,
    request: Resident,
) -> Result<Outcome> {
    let order = request.order.clone();
    let result = drive_until_reap(io, signal_kill, exit, loaded, request).await;
    if result.is_err() {
        // A Run-write error, a bad frame, or output after Ended freezes the
        // sequence here, before the caller drains the channel.
        order.observe_process_exit();
    }
    result
}

async fn drive_until_reap<T: AsyncRead + AsyncWrite + Unpin>(
    io: &mut T,
    signal_kill: impl Fn(&mut T),
    exit: &mut watch::Receiver<Option<i32>>,
    loaded: Loaded,
    mut request: Resident,
) -> Result<Outcome> {
    let v2 = request.is_v2();
    let start = Instant::now() + 30 * SECOND;
    let mut frame = Vec::new();
    let chunks = loaded.total.div_ceil(MAX_CHUNK_BYTES as u64);
    let mut run = loaded.write_run(&mut frame, chunks, &request.manifest)?;
    tokio::select! {
        biased;
        _ = &mut request.stop => return Err(request.stopped_before_run()),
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
            if escalated {
                // The kill landed and the exit word confirmed the death. A
                // killed worker closes its stdout, so stop draining at the
                // Stop deadline instead of timing out on a missing EOF.
                break;
            }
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
            n = io.read(&mut buf[pos..]), if !eof => {
                let n = n?;
                if n == 0 {
                    request.order.observe_process_exit();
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
                    Event::GuestReady => {
                        // The worker decides whether Ready won. Keep any Stop or drain deadline.
                        if !terminal && !controlled { deadline = None; }
                        let notify = ready.take().context("duplicate GuestReady")?;
                        ensure!(notify.send(()).is_ok(), "start caller left");
                    }
                    Event::Ended(result) => {
                        // Reserve the sequence now. The limit bit waits for
                        // EOF and a zero exit in `finish`.
                        request.order.observe_process_exit();
                        ended = Some(result);
                    }
                }
            }
            stop = &mut request.stop, if !terminal && !controlled => {
                controlled = true;
                #[cfg(test)]
                if request.mode == TestStop::LoseWorker {
                    signal_kill(io);
                    deadline = Some(Instant::now() + 2 * SECOND);
                    continue;
                }
                let at = stop.unwrap_or_else(|_| Instant::now());
                let end = (at + 2 * SECOND).min(limit.unwrap_or(at + 2 * SECOND));
                deadline = Some(end);
                let grace = at + SECOND;
                let until = grace.min(end);
                frame.clear();
                let pending = run.prepare_stop(&mut frame)?;
                #[cfg(test)]
                if request.mode == TestStop::Stall {
                    // The installed worker waits for the last byte past the grace period.
                    frame.pop();
                }
                // Keep draining stdout when the guest has already closed stdin
                // or the Stop write does not finish before grace.
                match send(io, &frame, until).await {
                    Ok(()) => {
                        pending.sent();
                        force = Some(grace);
                    }
                    Err(err) => match err.downcast_ref::<StopWriteLost>() {
                        Some(StopWriteLost::Late) => {
                            // The flush completed. The worker can reply even at grace.
                            pending.sent();
                            force = Some(grace);
                        }
                        Some(StopWriteLost::TimedOut) => force = Some(grace),
                        Some(StopWriteLost::Closed) => {
                            // The worker may have finished first. Drain its own
                            // outcome within grace without a grace kill.
                            deadline = Some(until);
                        }
                        None => return Err(err),
                    },
                }
            }
        }
        if !terminal && (status.is_some() || ended.is_some()) {
            let drain = Instant::now() + 2 * SECOND;
            deadline = Some(deadline.unwrap_or(drain).min(drain));
        }
    }
    let finish = |outcome| {
        // Only a complete zero exit may publish the guest's limit bit.
        if eof && status == Some(0) {
            request.order.observe_worker_end(outcome);
        }
        if ready.is_some() {
            return Err(start_failure(outcome, v2));
        }
        Ok(outcome)
    };
    if escalated {
        let word = status.context("missing worker status")?;
        // A clean exit keeps status 0. SIGKILL does not replace that word,
        // so the Ended frame is the result and grace is not a failed stop.
        if let (true, 0, None, Some(outcome)) = (eof, word, partial, ended) {
            return finish(outcome);
        }
        ensure!(
            libc::WIFSIGNALED(word) && libc::WTERMSIG(word) == libc::SIGKILL,
            "unconfirmed worker stop"
        );
        ensure!(partial.is_none(), "incomplete worker event");
        return finish(if v2 {
            Outcome::StopDeadline
        } else {
            Outcome::Stopped
        });
    }
    ensure!(status == Some(0), DriverCause::AbnormalExit);
    finish(ended.context("unexpected worker EOF")?)
}
