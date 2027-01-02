//! The owner of an admitted channel orders Stop, guest events and reap.
use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::{
    app::{is_app_frame, next_frame, unpack, Assembly, FromWorker, MAX_CALLS},
    body_length, Event, Loaded, MadeFor, Outcome, MAX_CHUNK_BYTES,
};
use elastos_common::CapsuleManifest;
use elastos_compute::providers::{
    ActivationOrder, DriverCause, HomeJob, HomeReply, WorkerBus, STOPPED_BEFORE_RUN,
    STOPPED_DURING_START,
};
use futures_util::{stream::FuturesUnordered, FutureExt, StreamExt};
use std::{collections::VecDeque, panic::AssertUnwindSafe, pin::Pin, task::Poll, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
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
    /// Home's end of the app's bus. Only a driver test runs without one.
    pub bus: Option<WorkerBus>,
    /// The app the loaded program was compiled from, and that program's digest.
    /// An app with a bus always has one.
    pub made: Option<(MadeFor, [u8; 32])>,
    /// The end of the time to start, if some of it is used already.
    pub start_by: Option<Instant>,
    #[cfg(test)]
    pub run_sent: Option<oneshot::Sender<()>>,
}

impl Resident {
    fn is_v2(&self) -> bool {
        self.manifest.uses_bounded_bus()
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

/// A worker that reads, but slower than this, holds Home's memory: it ends.
const UNREAD: Duration = Duration::from_secs(30);

enum Outgoing {
    Reply(HomeReply),
    Message(Vec<u8>),
}

impl Outgoing {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Reply(reply) => &reply.message,
            Self::Message(message) => message,
        }
    }
}

type Job = futures_util::future::BoxFuture<'static, std::thread::Result<HomeReply>>;

/// The app's calls and events, as whole messages in each direction. One frame
/// is written at a time, and reads continue while it is.
struct Pump {
    bus: WorkerBus,
    jobs: FuturesUnordered<Job>,
    inbox: Assembly,
    /// Each with the time by which the worker must have read it.
    out: VecDeque<(Outgoing, Instant)>,
    /// What came for an app at rest, in its order. It goes out once the app has
    /// a place again, and its time to be read begins only then.
    kept: VecDeque<Outgoing>,
    /// How much of the first message in `out` is framed, and how much of it
    /// the worker has once `frame` is dropped unwritten.
    framed: usize,
    sent: usize,
    frame: Vec<u8>,
    written: usize,
    until: Option<Instant>,
}

impl Pump {
    fn new(bus: WorkerBus) -> Self {
        Self {
            bus,
            jobs: FuturesUnordered::new(),
            inbox: Assembly::default(),
            out: VecDeque::new(),
            kept: VecDeque::new(),
            framed: 0,
            sent: 0,
            frame: Vec::new(),
            written: 0,
            until: None,
        }
    }

    /// One frame from the worker. An error ends that process. Once the app is
    /// ending, what it had already sent is read and starts nothing, except the
    /// app's own reason for its end. An Ask is never answered then.
    fn receive(&mut self, body: &[u8], ending: bool) -> Result<()> {
        let Some(message) = self.inbox.push(body)? else {
            return Ok(());
        };
        if ending {
            if matches!(
                unpack::<FromWorker<serde_json::Value>>(message.clone()),
                Ok((FromWorker::EndedSaying { .. }, _))
            ) {
                self.bus.receive(message)?;
            }
            return Ok(());
        }
        let job = self.bus.receive(message)?;
        // It did not rest after all, so it gets what came meanwhile.
        self.go_on();
        if let Some(job) = job {
            // Answers the worker has not read count as open calls, so it can
            // never pile them up here. Beside its own calls there may be one
            // event, and one answer it has read before this side marked it sent.
            let open = self.jobs.len() + self.out.len() + self.kept.len();
            ensure!(open < MAX_CALLS + 2, "too many app calls");
            let job: HomeJob = job;
            self.jobs.push(AssertUnwindSafe(job).catch_unwind().boxed());
        }
        Ok(())
    }

    /// Queue the next answer or event. Only one event waits here, so the rest
    /// stay in the app's own queue. An app that is to rest or to go on hears of
    /// that first: an app that never pauses must not keep its place by that.
    async fn next(&mut self) -> Result<()> {
        let free = self.out.is_empty();
        let (turns, events) = self.bus.starts();
        let next = tokio::select! {
            biased;
            turn = turns.next(), if free => {
                self.put(Outgoing::Message(turn?));
                self.go_on();
                return Ok(());
            }
            Some(done) = self.jobs.next(), if !self.jobs.is_empty() => {
                Outgoing::Reply(done.map_err(|_| anyhow::anyhow!("app call panicked"))?)
            }
            event = events.next(), if free && self.kept.is_empty() => {
                Outgoing::Message(event)
            }
            else => std::future::pending().await,
        };
        if self.bus.at_rest() {
            self.kept.push_back(next);
            self.bus.wants_a_turn();
        } else {
            self.put(next);
        }
        Ok(())
    }

    /// What was kept for an app at rest goes out once it runs.
    fn go_on(&mut self) {
        if !self.bus.at_rest() {
            for kept in std::mem::take(&mut self.kept) {
                self.put(kept);
            }
        }
    }

    fn put(&mut self, next: Outgoing) {
        self.out.push_back((next, Instant::now() + UNREAD));
    }

    /// The bytes to write now. An empty slice asks for a flush.
    fn writing(&mut self) -> Option<&[u8]> {
        if self.frame.is_empty() {
            let (message, by) = self.out.front()?;
            self.frame = next_frame(message.bytes(), &mut self.framed);
            self.until = Some((Instant::now() + 5 * SECOND).min(*by));
        }
        Some(&self.frame[self.written..])
    }

    fn flushed(&mut self) {
        self.frame.clear();
        self.written = 0;
        self.until = None;
        self.sent = self.framed;
        if self.sent == self.out.front().map_or(0, |(m, _)| m.bytes().len()) {
            self.out.pop_front();
            self.framed = 0;
            self.sent = 0;
        }
    }

    /// End every call. Returns what goes out ahead of Stop, in one line: the
    /// rest of a message the worker has begun to read, then every input Home
    /// has accepted. An answer the worker has seen nothing of is dropped.
    fn close(&mut self) -> Vec<u8> {
        let mut last = Vec::new();
        let begun = self.written > 0 || self.sent > 0;
        let input = |next: &Outgoing| matches!(next, Outgoing::Message(_));
        if let Some((first, _)) = self.out.front().filter(|(first, _)| begun || input(first)) {
            last.extend_from_slice(&self.frame[self.written..]);
            while self.framed < first.bytes().len() {
                last.extend(next_frame(first.bytes(), &mut self.framed));
            }
        }
        // Behind the first there is more after a rest: what came during it.
        let behind = self.out.drain(..).skip(1).map(|(next, _)| next);
        for next in behind.chain(self.kept.drain(..)).filter(input) {
            append_frames(&mut last, next.bytes());
        }
        for event in self.bus.queued_events() {
            append_frames(&mut last, &event);
        }
        self.jobs = FuturesUnordered::new();
        self.frame.clear();
        self.written = 0;
        self.until = None;
        last
    }
}

fn append_frames(out: &mut Vec<u8>, message: &[u8]) {
    let mut sent = 0;
    while sent < message.len() {
        out.extend(next_frame(message, &mut sent));
    }
}

/// What the driver does next, after the futures it polled are gone.
enum Next {
    Wake,
    Exit(Option<i32>),
    Pipe(std::io::Result<Step>),
    Stop(Instant),
    Queued(Result<()>),
}

enum Step {
    Read(usize),
    Wrote(usize),
    Flushed,
}

/// One read or one write, whichever the pipe takes first. Nothing is held in
/// the future, so dropping it loses no byte in either direction.
async fn step<T: AsyncRead + AsyncWrite + Unpin>(
    io: &mut T,
    into: Option<&mut [u8]>,
    from: Option<&[u8]>,
) -> std::io::Result<Step> {
    let mut into = into;
    std::future::poll_fn(move |cx| {
        if let Some(into) = into.as_deref_mut() {
            let mut buf = ReadBuf::new(into);
            if let Poll::Ready(read) = Pin::new(&mut *io).poll_read(cx, &mut buf) {
                return Poll::Ready(read.map(|()| Step::Read(buf.filled().len())));
            }
        }
        match from {
            Some([]) => Pin::new(&mut *io)
                .poll_flush(cx)
                .map(|done| done.map(|()| Step::Flushed)),
            Some(from) => Pin::new(&mut *io)
                .poll_write(cx, from)
                .map(|wrote| wrote.map(Step::Wrote)),
            None => Poll::Pending,
        }
    })
    .await
}

/// The time of a stop that waits already. A caller that is gone stops too.
fn asked_to_stop(stop: &mut oneshot::Receiver<Instant>) -> Option<Instant> {
    match stop.try_recv() {
        Ok(at) => Some(at),
        Err(oneshot::error::TryRecvError::Closed) => Some(Instant::now()),
        Err(oneshot::error::TryRecvError::Empty) => None,
    }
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
    let start = request.start_by.map_or(start, |by| by.min(start));
    let mut frame = Vec::new();
    let chunks = loaded.total.div_ceil(MAX_CHUNK_BYTES as u64);
    let app_calls = request.bus.is_some();
    let mut run = match (&request.bus, &request.made) {
        (Some(_), Some((app, _))) => {
            loaded.write_app_run(&mut frame, chunks, &request.manifest, app)?
        }
        (None, None) => loaded.write_run(&mut frame, chunks, &request.manifest)?,
        _ => anyhow::bail!("an app runs from its compiled program"),
    };
    if let Some(bus) = &request.bus {
        append_frames(&mut frame, &bus.start_message()?);
    }
    tokio::select! {
        biased;
        _ = &mut request.stop => return Err(request.stopped_before_run()),
        result = send(io, &frame, start) => result?,
    }
    #[cfg(test)]
    if let Some(sent) = request.run_sent {
        let _ = sent.send(());
    }
    let mut pump = request.bus.take().map(Pump::new);
    let mut ready = Some(request.ready);
    let (mut deadline, mut force) = (Some(start), None);
    let (mut status, mut eof, mut ended) = (None, false, None);
    let mut controlled = false;
    let mut escalated = false;
    let mut lost_input = false;

    // read() is cancellation safe. Keep the cursor and the first-byte timer
    // outside select so neither a Stop nor a wait word restarts a record.
    let mut buf = vec![0; 4];
    let (mut header, mut pos, mut partial) = (true, 0, None);
    // A guest that never stops calling must not hold Stop back.
    let (mut stop_at, mut reads) = (None, 0u32);
    while !eof || status.is_none() {
        let exited = status.is_some();
        let terminal = ended.is_some() || exited || eof;
        let live = !terminal && !controlled && !lost_input;
        if live && stop_at.is_none() && reads >= 64 {
            reads = 0;
            stop_at = asked_to_stop(&mut request.stop);
        }
        let mut calls = pump.as_mut().filter(|_| live);
        let bound = deadline.into_iter().chain(partial).min();
        let write_until = calls.as_mut().and_then(|pump| {
            pump.writing();
            pump.until
        });
        let limit = bound.into_iter().chain(write_until).min();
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
        // The frame leaves the pump while both are polled, and goes back.
        let (out, written) = match calls.as_mut() {
            Some(pump) => (std::mem::take(&mut pump.frame), pump.written),
            None => (Vec::new(), 0),
        };
        // A Stop that waits for its turn goes before more reading and before an
        // answer to the app. Once it is sent, or the app ends in the same turn,
        // the worker's end is read.
        let held = live && stop_at.is_some();
        let into = (!eof && !held).then(|| &mut buf[pos..]);
        let from = (!out.is_empty() && !held).then(|| &out[written..]);
        let next = tokio::select! {
            biased;
            _ = sleep_until(wake.unwrap_or(start)), if wake.is_some() => Next::Wake,
            word = async { exit.wait_for(Option::is_some).await.map(|s| *s) }, if !exited => {
                Next::Exit(word?)
            }
            moved = step(io, into, from), if !eof || from.is_some() => Next::Pipe(moved),
            at = async {
                match stop_at {
                    Some(at) => at,
                    None => (&mut request.stop).await.unwrap_or_else(|_| Instant::now()),
                }
            }, if live => Next::Stop(at),
            queued = async { calls.as_mut().unwrap().next().await }, if calls.is_some() => {
                Next::Queued(queued)
            }
        };
        if let Some(pump) = calls {
            pump.frame = out;
        }
        match next {
            Next::Wake => continue,
            Next::Queued(queued) => {
                queued?;
                // Home refuses an open call once a stop is asked for. That
                // answer must not reach the app ahead of the stop.
                stop_at = stop_at.or_else(|| asked_to_stop(&mut request.stop));
            }
            Next::Exit(word) => {
                status = word;
                request.order.observe_process_exit();
            }
            Next::Pipe(Ok(Step::Wrote(n))) => {
                ensure!(n > 0, "worker pipe closed");
                pump.as_mut().expect("app calls").written += n;
            }
            Next::Pipe(Ok(Step::Flushed)) => pump.as_mut().expect("app calls").flushed(),
            Next::Pipe(Err(err)) if err.kind() == std::io::ErrorKind::BrokenPipe => {
                // The worker may have finished first. Drain its own outcome.
                // The pump stays, so a later EndedSaying is kept and a cut-off
                // frame is still refused by Ended.
                let end = Instant::now() + 2 * SECOND;
                deadline = Some(bound.unwrap_or(end).min(end));
                if let Some(pump) = pump.as_mut() {
                    drop(pump.close());
                }
                ensure!(!lost_input, "worker pipe closed");
                lost_input = true;
            }
            Next::Pipe(Err(err)) => return Err(err.into()),
            Next::Pipe(Ok(Step::Read(0))) => {
                request.order.observe_process_exit();
                eof = true;
                let drain = Instant::now() + 2 * SECOND;
                deadline = Some(bound.unwrap_or(drain).min(drain));
                continue;
            }
            Next::Pipe(Ok(Step::Read(n))) => {
                reads += 1;
                ensure!(ended.is_none(), "output after Ended");
                partial.get_or_insert_with(|| Instant::now() + 5 * SECOND);
                pos += n;
                ensure!(!header || buf[0] == 0, "invalid worker length");
                if pos < buf.len() {
                    continue;
                }
                pos = 0;
                header = !header;
                if !header {
                    buf = vec![0; body_length(buf.try_into().unwrap())?];
                    continue;
                }
                partial = None;
                if app_calls && is_app_frame(&buf) {
                    if let Some(pump) = &mut pump {
                        pump.receive(&buf, !live)?;
                    }
                    buf.resize(4, 0);
                    continue;
                }
                let event = run.receive(&buf)?;
                buf.resize(4, 0);
                match event {
                    Event::GuestReady => {
                        // The worker decides whether Ready won. Keep any Stop or drain deadline.
                        if live {
                            deadline = None;
                        }
                        let notify = ready.take().context("duplicate GuestReady")?;
                        ensure!(notify.send(()).is_ok(), "start caller left");
                    }
                    Event::Ended(result) => {
                        let whole = pump.as_ref().is_none_or(|p| !p.inbox.is_partial());
                        ensure!(whole, "app message cut off by Ended");
                        // Reserve the sequence now. The limit bit waits for
                        // EOF and a zero exit in `finish`.
                        request.order.observe_process_exit();
                        ended = Some(result);
                    }
                }
            }
            Next::Stop(at) => {
                controlled = true;
                let before = pump.as_mut().map(Pump::close).unwrap_or_default();
                #[cfg(test)]
                if request.mode == TestStop::LoseWorker {
                    signal_kill(io);
                    deadline = Some(Instant::now() + 2 * SECOND);
                    continue;
                }
                let end = (at + 2 * SECOND).min(bound.unwrap_or(at + 2 * SECOND));
                deadline = Some(end);
                let grace = at + SECOND;
                let until = grace.min(end);
                frame = before;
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

#[cfg(test)]
#[path = "worker_resident_tests.rs"]
mod tests;
