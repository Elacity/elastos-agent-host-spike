//! Driver-local calls. Only the owner polls the pipe or assigns sequences.
use super::*;
use elastos_common::worker_load::{
    bus::{BusSession, Call, Code, Message, Outbound, Payload, Reply, MAX_PAYLOAD},
    HomeRun,
};
use futures_util::{
    future::{BoxFuture, Either},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use std::{collections::VecDeque, panic::AssertUnwindSafe, sync::Arc};
use tokio::sync::{Semaphore, SemaphorePermit};

pub(crate) type Endpoint = Arc<dyn Fn(Call) -> BoxFuture<'static, Result<Reply>> + Send + Sync>;

#[cfg(test)]
pub(super) fn permits_available() -> usize {
    BYTES.available_permits()
}

type Answer = (u64, Reply);
static BYTES: Semaphore = Semaphore::const_new(32 * MAX_PAYLOAD);

pub(super) struct Pump {
    wire: Either<HomeRun, BusSession>,
    endpoint: Option<Endpoint>,
    jobs: FuturesUnordered<BoxFuture<'static, Result<Answer>>>,
    answers: VecDeque<Answer>,
    _space: Option<SemaphorePermit<'static>>,
    pipe_closed: bool,
    pub frame: Vec<u8>,
    pos: usize,
    pub until: Option<Instant>,
}

impl Pump {
    pub fn new(loaded: Loaded, request: &mut Resident) -> Result<Self> {
        let chunks = loaded.total.div_ceil(MAX_CHUNK_BYTES as u64);
        let endpoint = request.bus.take();
        let mut frame = Vec::new();
        // Reserve four call/completion slots, assembly, serialization and
        // two MiB for the framed output. Lifecycle controls need no permits.
        #[cfg(test)]
        let budget_before = BYTES.available_permits();
        let mut space = None;
        let wire = if endpoint.is_some() {
            space = Some(BYTES.try_acquire_many((8 * MAX_PAYLOAD) as u32)?);
            Either::Right(loaded.write_bus_run(&mut frame, chunks, &request.manifest)?)
        } else {
            Either::Left(loaded.write_run(&mut frame, chunks, &request.manifest)?)
        };
        #[cfg(test)]
        if space.is_some() {
            crate::runtime::note_bus_budget(0, budget_before, BYTES.available_permits());
        }
        Ok(Self {
            wire,
            endpoint,
            frame,
            _space: space,
            pipe_closed: false,
            jobs: Default::default(),
            answers: Default::default(),
            pos: 0,
            until: Some(Instant::now() + 5 * SECOND),
        })
    }

    pub fn admit(&mut self, body: &[u8], partial: &mut Option<Instant>) -> Result<Option<Event>> {
        let message = match &mut self.wire {
            Either::Left(run) => Some(Message::Control(run.receive(body)?)),
            Either::Right(run) => run.receive(body)?,
        };
        if !matches!(&self.wire, Either::Right(run) if run.assembling()) {
            *partial = None;
        }
        match message {
            Some(Message::Control(event)) => return Ok(Some(event)),
            Some(Message::Data(id, Payload::Call(call))) => {
                if let Some(dispatch) = self.endpoint.clone() {
                    let timed = matches!(call, Call::Request { .. })
                        && matches!(&self.wire, Either::Right(run) if run.version()? == 2);
                    let end = Instant::now() + 30 * SECOND;
                    self.jobs.push(
                        async move {
                            let reply = dispatch(call);
                            let value = if timed {
                                match timeout_at(end, reply).await {
                                    Ok(value) if Instant::now() < end => value?,
                                    _ => Reply::Error {
                                        code: Code::Timeout,
                                        message: "approval timed out".into(),
                                    },
                                }
                            } else {
                                reply.await?
                            };
                            Ok((id, value))
                        }
                        .boxed(),
                    );
                }
            }
            None => (),
            _ => anyhow::bail!("unexpected worker message"),
        }
        Ok(None)
    }

    pub fn holds_budget(&self) -> bool {
        matches!(self.wire, Either::Right(_))
    }

    pub(super) fn take_budget(&mut self) -> Option<SemaphorePermit<'static>> {
        self._space.take()
    }

    pub fn take_pipe_closed(&mut self) -> bool {
        std::mem::take(&mut self.pipe_closed)
    }

    pub fn cancel_calls(&mut self) {
        self.endpoint = None;
        self.jobs.clear();
        self.answers.clear();
    }

    pub fn close(&mut self) {
        self.cancel_calls();
        self.frame.clear();
        self.pos = 0;
        self.until = None;
    }

    pub fn stop(&mut self) -> Result<bool> {
        if self.pos != 0 {
            self.cancel_calls();
            return Ok(false);
        }
        self.close();
        match &mut self.wire {
            Either::Left(run) => run.write_stop(&mut self.frame)?,
            Either::Right(run) => {
                run.send(&mut self.frame, Outbound::Stop)?;
            }
        }
        self.until = Some(Instant::now() + 5 * SECOND);
        Ok(true)
    }

    pub fn complete(&mut self) -> Result<()> {
        if self.until.is_none() {
            if let (Either::Right(run), Some((id, reply))) =
                (&mut self.wire, self.answers.pop_front())
            {
                self.until = Some(Instant::now() + 5 * SECOND);
                run.stage_reply(&mut self.frame, id, reply)?;
            }
        }
        Ok(())
    }

    pub fn awaiting_flush(&self) -> bool {
        self.pos != 0 && self.pos == self.frame.len()
    }

    pub fn reply_sent(&mut self) {
        if let Either::Right(run) = &mut self.wire {
            run.reply_sent();
        }
    }

    // A worker can see the whole Stop before the pipe reports flush completion.
    pub async fn settle_stop(
        &mut self,
        io: &mut (impl AsyncWrite + Unpin),
        end: Instant,
    ) -> Result<bool> {
        if !self.awaiting_flush() {
            return Ok(false);
        }
        timeout_at(end, self.poll_output(io)).await??;
        ensure!(Instant::now() < end, "late worker write");
        Ok(self.until.is_none())
    }

    pub async fn poll_output(&mut self, io: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        tokio::select! {
            biased;
            answer = AssertUnwindSafe(self.jobs.next()).catch_unwind(), if !self.jobs.is_empty() => {
                self.answers.push_back(answer.map_err(|_| anyhow::anyhow!("bridge panic"))?.unwrap()?);
            }
            result = async {
                if self.pos < self.frame.len() {
                    ensure!(Instant::now() < self.until.unwrap(), "expired worker write");
                    let n = match io.write(&self.frame[self.pos..]).await {
                        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {
                            self.pipe_closed = true;
                            return Ok(());
                        }
                        other => other?,
                    };
                    ensure!(n > 0, "worker pipe closed");
                    self.pos += n;
                    if self.pos < self.frame.len() {
                        tokio::task::yield_now().await;
                    }
                    // Recheck the driver's read guard after the last byte,
                    // before a pending flush can yield to input in this select.
                    return Ok(());
                }
                if let Err(err) = io.flush().await {
                    if err.kind() == std::io::ErrorKind::BrokenPipe {
                        self.pipe_closed = true;
                        return Ok(());
                    }
                    return Err(err.into());
                }
                ensure!(Instant::now() < self.until.unwrap(), "late worker write");
                self.frame.clear();
                self.pos = 0;
                self.until = None;
                Ok::<_, anyhow::Error>(())
            }, if self.until.is_some() => {
                result?;
                if self.until.is_none() {
                    self.reply_sent();
                }
            }
            else => std::future::pending().await,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use elastos_common::worker_load::bus::{BusSession, Call, Outbound, Reply};
    use elastos_common::worker_load::{read_frame, Event, Outcome, MAX_CHUNK_BYTES};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn loaded() -> Loaded {
        Loaded {
            activation: "act".into(),
            generation: 1,
            total: 1,
            digest: [9; 32],
        }
    }

    fn manifest(v2: bool) -> CapsuleManifest {
        let raw = crate::runtime::tests::component_manifest_json("app");
        let mut value: CapsuleManifest = serde_json::from_slice(raw.as_bytes()).unwrap();
        if v2 {
            value.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        }
        value
    }

    fn pair(v2: bool) -> (BusSession, BusSession) {
        let mut wire = Vec::new();
        let home = loaded().write_bus_run(&mut wire, 1, &manifest(v2)).unwrap();
        let run = read_frame(&mut wire.as_slice()).unwrap().unwrap();
        (home, loaded().read_bus_run(&run, 1).unwrap())
    }

    fn body(session: &mut BusSession, msg: Outbound) -> Vec<u8> {
        let mut wire = Vec::new();
        session.send(&mut wire, msg).unwrap();
        read_frame(&mut wire.as_slice()).unwrap().unwrap()
    }

    fn ask(n: usize) -> Outbound {
        Outbound::Call(Call::Request {
            resource: "r".into(),
            action: "read".into(),
            reason: "x".repeat(n),
        })
    }

    fn hold() -> Endpoint {
        Arc::new(|_: Call| std::future::pending::<Result<Reply>>().boxed())
    }

    fn resident(
        v2: bool,
        bus: Option<Endpoint>,
    ) -> (
        super::super::Resident,
        oneshot::Receiver<()>,
        oneshot::Sender<Instant>,
    ) {
        let (ready, start) = oneshot::channel();
        let (control, stop) = oneshot::channel();
        let run = super::super::Resident {
            bus,
            manifest: manifest(v2),
            ready,
            stop,
            mode: super::super::TestStop::Cooperate,
            order: Default::default(),
            run_sent: None,
        };
        (run, start, control)
    }

    async fn put(io: &mut tokio::io::DuplexStream, bytes: &[u8]) {
        io.write_u32(bytes.len() as u32).await.unwrap();
        io.write_all(bytes).await.unwrap();
    }

    fn delayed_pipe(
        run: Resident,
        mut exit: watch::Receiver<Option<i32>>,
        kill: impl Fn() + Send + Sync + 'static,
    ) -> (
        tokio::io::DuplexStream,
        tokio::sync::mpsc::UnboundedSender<()>,
        tokio::task::JoinHandle<Result<Outcome>>,
    ) {
        use std::{
            io,
            pin::Pin,
            task::{Context, Poll},
        };
        use tokio::io::{duplex, DuplexStream, WriteHalf};
        use tokio::sync::mpsc;

        // Like a file-backed pipe, expose the bytes before reporting completion.
        struct Writer(WriteHalf<DuplexStream>, mpsc::UnboundedReceiver<()>);
        impl AsyncWrite for Writer {
            fn poll_write(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Pin::new(&mut self.0).poll_write(cx, buf)
            }
            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                self.1
                    .poll_recv(cx)
                    .map(|ticket| ticket.ok_or(io::ErrorKind::BrokenPipe.into()))
            }
            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_shutdown(cx)
            }
        }

        let (home, worker) = duplex(4096);
        let (read, write) = tokio::io::split(home);
        let (flush, tickets) = mpsc::unbounded_channel();
        let mut io = tokio::io::join(read, Writer(write, tickets));
        let task = tokio::spawn(async move {
            let mut budget = None;
            drive(
                &mut io,
                |_| kill(),
                &mut exit,
                loaded(),
                run,
                &AtomicBool::new(false),
                &mut budget,
            )
            .await
        });
        (worker, flush, task)
    }

    async fn read_body(worker: &mut tokio::io::DuplexStream) -> Result<Vec<u8>> {
        let mut frame = vec![0; worker.read_u32().await? as usize];
        worker.read_exact(&mut frame).await?;
        Ok(frame)
    }

    #[tokio::test(start_paused = true)]
    async fn immediate_call_waits_for_reply_flush() -> Result<()> {
        reply_flush(DuringFlush::Continue).await?;
        reply_flush(DuringFlush::Exit).await
    }

    #[tokio::test(start_paused = true)]
    async fn cooperative_stop_during_reply_flush() -> Result<()> {
        if crate::binaries::run_isolated(
            "worker_resident::bus::tests::cooperative_stop_during_reply_flush",
        ) {
            reply_flush(DuringFlush::Stop).await?;
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn forced_stop_during_reply_flush_drains_buffered_limit() -> Result<()> {
        if crate::binaries::run_isolated(
            "worker_resident::bus::tests::forced_stop_during_reply_flush_drains_buffered_limit",
        ) {
            reply_flush(DuringFlush::Force).await?;
        }
        Ok(())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum DuringFlush {
        Continue,
        Exit,
        Stop,
        Force,
    }

    async fn reply_flush(case: DuringFlush) -> Result<()> {
        for v2 in [false, true] {
            let (status, exit) = watch::channel(None);
            let endpoint: Endpoint = Arc::new(|call| {
                async move {
                    Ok(match call {
                        Call::Context {} => std::future::pending().await,
                        Call::Request { .. } => Reply::Grant {
                            handle: "h".into(),
                            expires_at_ms: None,
                        },
                        Call::Invoke { .. } => Reply::Result {
                            status: "ok".into(),
                            body: Default::default(),
                            audit: None,
                        },
                    })
                }
                .boxed()
            });
            let (run, ready, stop) = resident(v2, Some(endpoint));
            let order = run.order.clone();
            let killed = status.clone();
            let (mut worker, flush, task) = delayed_pipe(run, exit, move || {
                assert_eq!(case, DuringFlush::Force, "unexpected kill");
                killed.send_replace(Some(libc::SIGKILL));
            });
            let mut wire = loaded().read_bus_run(&read_body(&mut worker).await?, 1)?;
            flush.send(())?;
            let event = Outbound::Control(Event::GuestReady);
            put(&mut worker, &body(&mut wire, event)).await;
            ready.await?;
            // Keep three requests open so v2 also needs the newly freed slot.
            let slots = if v2 { 4 } else { 1 };
            for _ in 1..slots {
                let held = Outbound::Call(Call::Context {});
                put(&mut worker, &body(&mut wire, held)).await;
            }
            put(&mut worker, &body(&mut wire, ask(1))).await;
            let Some(Message::Data(id, Payload::Reply(Reply::Grant { handle, .. }))) =
                wire.receive(&read_body(&mut worker).await?)?
            else {
                panic!("missing grant")
            };
            assert_eq!(id, slots);
            let next = if v2 {
                ask(1)
            } else {
                Outbound::Call(Call::Invoke {
                    resource: "r".into(),
                    operation: "read".into(),
                    grant: handle,
                    body: Default::default(),
                })
            };
            put(&mut worker, &body(&mut wire, next)).await;
            let at = Instant::now();
            if matches!(case, DuringFlush::Stop | DuringFlush::Force) {
                stop.send(at).unwrap();
            }
            if matches!(case, DuringFlush::Exit | DuringFlush::Force) {
                let end = Outbound::Control(Event::Ended(Outcome::Limited));
                put(&mut worker, &body(&mut wire, end)).await;
                worker.shutdown().await?;
                if case == DuringFlush::Force {
                    let expected = if v2 {
                        Outcome::StopDeadline
                    } else {
                        Outcome::Stopped
                    };
                    assert_eq!(task.await??, expected);
                    assert!(order.ended_by_runtime_limit());
                    assert!(Instant::now() >= at + SECOND);
                    continue;
                }
                status.send_replace(Some(0));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert!(
                !task.is_finished(),
                "next Call rejected during Reply flush (v2={v2}, case={case:?})"
            );
            flush.send(())?;
            if case == DuringFlush::Exit {
                assert_eq!(task.await??, Outcome::Limited);
                assert_eq!(worker.read(&mut [0]).await?, 0, "reply after exit");
                continue;
            }
            let frame = wire.receive(&read_body(&mut worker).await?)?;
            let outcome = if case == DuringFlush::Stop {
                assert_eq!(frame, Some(Message::Stop));
                Outcome::Stopped
            } else {
                assert!(
                    matches!(frame, Some(Message::Data(id, Payload::Reply(_))) if id == slots + 1)
                );
                Outcome::Returned
            };
            flush.send(())?;
            let end = Outbound::Control(Event::Ended(outcome));
            put(&mut worker, &body(&mut wire, end)).await;
            worker.shutdown().await?;
            status.send_replace(Some(0));
            assert_eq!(task.await??, outcome);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn forced_stop_during_run_flush_drains_buffered_limit() -> Result<()> {
        let (status, exit) = watch::channel(None);
        let (run, ready, stop) = resident(false, Some(hold()));
        let order = run.order.clone();
        let (mut worker, _flush, task) = delayed_pipe(run, exit, move || {
            status.send_replace(Some(libc::SIGKILL));
        });
        let mut wire = loaded().read_bus_run(&read_body(&mut worker).await?, 1)?;
        for event in [Event::GuestReady, Event::Ended(Outcome::Limited)] {
            put(&mut worker, &body(&mut wire, Outbound::Control(event))).await;
        }
        worker.shutdown().await?;
        stop.send(Instant::now()).unwrap();
        assert_eq!(task.await??, Outcome::Stopped);
        assert!(ready.await.is_err());
        assert!(order.ended_by_runtime_limit());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn forced_end_during_stop_flush_drains_ack() -> Result<()> {
        if !crate::binaries::run_isolated(
            "worker_resident::bus::tests::forced_end_during_stop_flush_drains_ack",
        ) {
            return Ok(());
        }
        for (v2, expected) in [(false, Outcome::Stopped), (true, Outcome::StopDeadline)] {
            let (status, exit) = watch::channel(None);
            let mut killed = exit.clone();
            let (run, ready, stop) = resident(v2, Some(hold()));
            let (mut worker, flush, task) = delayed_pipe(run, exit, move || {
                status.send_replace(Some(libc::SIGKILL));
            });
            let mut wire = loaded().read_bus_run(&read_body(&mut worker).await?, 1)?;
            flush.send(())?;
            let event = Outbound::Control(Event::GuestReady);
            put(&mut worker, &body(&mut wire, event)).await;
            ready.await?;
            stop.send(Instant::now()).unwrap();
            let frame = read_body(&mut worker).await?;
            assert_eq!(wire.receive(&frame)?, Some(Message::Stop));

            // Buffer the acknowledgement and expire grace before Home can read it.
            let end = Outbound::Control(Event::Ended(Outcome::Stopped));
            put(&mut worker, &body(&mut wire, end)).await;
            worker.shutdown().await?;
            tokio::time::advance(SECOND).await;
            killed.changed().await?;
            let flushed = flush.send(());
            assert_eq!(task.await??, expected);
            flushed?;
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn cooperative_stop_waits_for_flush() -> Result<()> {
        for case in [
            "run_ready",
            "run_exit",
            "run_stop",
            "exit",
            "ended",
            "broken_exit",
            "broken_ended",
        ] {
            let (status, exit) = watch::channel(None);
            let (run, mut ready, stop) = resident(false, Some(hold()));
            let order = run.order.clone();
            let (mut worker, flush, task) = delayed_pipe(run, exit, || panic!("kill"));
            let mut wire = loaded().read_bus_run(&read_body(&mut worker).await?, 1)?;
            let event = Outbound::Control(Event::GuestReady);
            if matches!(case, "run_ready" | "run_exit") {
                put(&mut worker, &body(&mut wire, event)).await;
                let end = Outbound::Control(Event::Ended(Outcome::Limited));
                put(&mut worker, &body(&mut wire, end)).await;
                worker.shutdown().await?;
                if case == "run_exit" {
                    status.send_replace(Some(0));
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
                assert!(!task.is_finished(), "Run flush still pending: {case}");
                assert_eq!(ready.try_recv(), Err(oneshot::error::TryRecvError::Empty));
                flush.send(())?;
                ready.await?;
                status.send_replace(Some(0));
                assert_eq!(task.await??, Outcome::Limited);
                assert!(order.ended_by_runtime_limit());
                continue;
            }
            if case == "run_stop" {
                stop.send(Instant::now()).unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
                assert!(!task.is_finished(), "Stop skipped the Run flush");
                flush.send(())?;
                put(&mut worker, &body(&mut wire, event)).await;
            } else {
                flush.send(())?;
                put(&mut worker, &body(&mut wire, event)).await;
                ready.await?;
                stop.send(Instant::now()).unwrap();
            }
            let frame = read_body(&mut worker).await?;
            assert!(matches!(wire.receive(&frame)?, Some(Message::Stop)));
            let end = Outbound::Control(Event::Ended(Outcome::Stopped));
            put(&mut worker, &body(&mut wire, end)).await;
            worker.shutdown().await?;
            if matches!(case, "exit" | "broken_exit") {
                status.send_replace(Some(0));
            }
            // Let the driver consume the first terminal observation before
            // releasing the flush. The test clock advances when it parks.
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert!(!task.is_finished(), "Stop flush still pending");
            let flush_ok = !case.starts_with("broken");
            if flush_ok {
                flush.send(())?;
            } else {
                drop(flush); // The pending flush reports BrokenPipe.
            }
            status.send_replace(Some(0));
            let result = task.await?;
            if flush_ok {
                assert_eq!(result?, Outcome::Stopped);
            } else {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "worker acknowledged an unwritten Stop"
                );
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn broken_pipe_drains_buffered_ended() {
        let (home_read, mut worker_out) = tokio::io::duplex(8192);
        let (mut worker_in, home_write) = tokio::io::duplex(8192);
        let mut io = tokio::io::join(home_read, home_write);
        let (exit_tx, mut exit) = watch::channel(None);
        let (resident, start, _hold) = resident(
            false,
            Some(Arc::new(|_: Call| {
                async {
                    Ok(Reply::Grant {
                        handle: "h".into(),
                        expires_at_ms: None,
                    })
                }
                .boxed()
            })),
        );
        let reap = AtomicBool::new(false);
        let mut budget = None;
        let task = tokio::spawn(async move {
            super::super::drive(
                &mut io,
                |_| {},
                &mut exit,
                loaded(),
                resident,
                &reap,
                &mut budget,
            )
            .await
        });
        let size = worker_in.read_u32().await.unwrap();
        let mut run = vec![0; size as usize];
        worker_in.read_exact(&mut run).await.unwrap();
        drop(worker_in);
        let mut speaker = loaded().read_bus_run(&run, 1).unwrap();
        put(
            &mut worker_out,
            &body(&mut speaker, Outbound::Control(Event::GuestReady)),
        )
        .await;
        put(&mut worker_out, &body(&mut speaker, ask(1))).await;
        let ended = Outbound::Control(Event::Ended(Outcome::Limited));
        put(&mut worker_out, &body(&mut speaker, ended)).await;
        worker_out.shutdown().await.unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(!task.is_finished());
        exit_tx.send_replace(Some(0));
        let outcome = task.await.unwrap().unwrap();
        assert_eq!(outcome, Outcome::Limited);
        drop(start);
    }

    #[tokio::test(start_paused = true)]
    async fn bus_guards_keep_budget_and_refusal() {
        if !crate::binaries::run_isolated(
            "worker_resident::bus::tests::bus_guards_keep_budget_and_refusal",
        ) {
            return;
        }
        let full = BYTES.available_permits();
        assert_eq!(full, 32 * MAX_PAYLOAD);
        let mut held = Vec::new();
        for _ in 0..4 {
            let (mut run, start, _hold) = resident(true, Some(hold()));
            held.push((Pump::new(loaded(), &mut run).unwrap(), start));
        }
        assert_eq!(BYTES.available_permits(), 0);
        let (mut extra, extra_start, _hold) = resident(true, Some(hold()));
        assert!(Pump::new(loaded(), &mut extra).is_err());
        assert_eq!(BYTES.available_permits(), 0);
        drop((held, extra_start));
        assert_eq!(BYTES.available_permits(), full);
        let (mut life, life_start, _hold) = resident(false, None);
        let life = Pump::new(loaded(), &mut life).unwrap();
        assert!(!life.holds_budget());
        assert_eq!(BYTES.available_permits(), full);
        drop((life, life_start));

        let (mut panicked, panic_start, _hold) = resident(
            true,
            Some(Arc::new(|_: Call| async { panic!("bridge") }.boxed())),
        );
        let mut panicked = Pump::new(loaded(), &mut panicked).unwrap();
        let mut sink = tokio::io::sink();
        panicked.poll_output(&mut sink).await.unwrap();
        assert!(panicked.awaiting_flush());
        panicked.poll_output(&mut sink).await.unwrap();
        let (_, mut worker) = pair(true);
        let mut partial = None;
        panicked
            .admit(
                &body(&mut worker, Outbound::Control(Event::GuestReady)),
                &mut partial,
            )
            .unwrap();
        panicked
            .admit(&body(&mut worker, ask(1)), &mut partial)
            .unwrap();
        let err = panicked.poll_output(&mut sink).await.unwrap_err();
        assert!(err.to_string().contains("bridge panic"));
        drop((panicked, panic_start));
        assert_eq!(BYTES.available_permits(), full);

        let (mut slow, slow_start, _hold) = resident(true, Some(hold()));
        let mut slow = Pump::new(loaded(), &mut slow).unwrap();
        slow.poll_output(&mut sink).await.unwrap();
        assert!(slow.awaiting_flush());
        slow.poll_output(&mut sink).await.unwrap();
        let (_, mut worker) = pair(true);
        let mut partial = None;
        slow.admit(
            &body(&mut worker, Outbound::Control(Event::GuestReady)),
            &mut partial,
        )
        .unwrap();
        slow.admit(&body(&mut worker, ask(1)), &mut partial)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(31), slow.poll_output(&mut sink))
            .await
            .expect("approval timeout missing")
            .unwrap();
        slow.complete().unwrap();
        let reply = read_frame(&mut slow.frame.as_slice()).unwrap().unwrap();
        let record: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        let plain = base64::engine::general_purpose::STANDARD
            .decode(record["chunk"].as_str().unwrap())
            .unwrap();
        assert!(std::str::from_utf8(&plain)
            .unwrap()
            .contains("approval timed out"));
        drop((slow, slow_start));
        assert_eq!(BYTES.available_permits(), full);

        let (mut multi, multi_start, _hold) = resident(true, Some(hold()));
        let mut multi = Pump::new(loaded(), &mut multi).unwrap();
        let (_, mut worker) = pair(true);
        let mark = Instant::now();
        let mut partial = Some(mark);
        multi
            .admit(
                &body(&mut worker, Outbound::Control(Event::GuestReady)),
                &mut partial,
            )
            .unwrap();
        assert!(partial.is_none());
        partial = Some(mark);
        multi
            .admit(&body(&mut worker, ask(MAX_CHUNK_BYTES + 1)), &mut partial)
            .unwrap();
        assert_eq!(partial, Some(mark));
        drop((multi, multi_start));
        assert_eq!(BYTES.available_permits(), full);

        let (mut home, mut worker) = pair(false);
        home.receive(&body(&mut worker, Outbound::Control(Event::GuestReady)))
            .unwrap();
        home.receive(&body(&mut worker, ask(1))).unwrap();
        let mut staged = Vec::new();
        let grant = Reply::Grant {
            handle: "h".into(),
            expires_at_ms: None,
        };
        home.stage_reply(&mut staged, 1, grant).unwrap();
        let reply = read_frame(&mut staged.as_slice()).unwrap().unwrap();
        worker.receive(&reply).unwrap();
        assert!(home.receive(&body(&mut worker, ask(1))).is_err());
        let (mut home, mut worker) = pair(true);
        home.receive(&body(&mut worker, Outbound::Control(Event::GuestReady)))
            .unwrap();
        let mut last = Vec::new();
        for _ in 0..4 {
            last = body(&mut worker, ask(1));
            assert!(home.receive(&last).unwrap().is_some());
        }
        let mut extra: serde_json::Value = serde_json::from_slice(&last).unwrap();
        extra["id"] = serde_json::json!(5);
        extra["seq"] = serde_json::json!(7);
        assert!(home.receive(&serde_json::to_vec(&extra).unwrap()).is_err());
        let (mut home, mut worker) = pair(true);
        home.receive(&body(&mut worker, Outbound::Control(Event::GuestReady)))
            .unwrap();
        let _ = body(&mut home, Outbound::Stop);
        assert!(home.receive(&body(&mut worker, ask(1))).unwrap().is_none());
        assert!(pair(true).0.receive(b"{").is_err());
        assert_eq!(BYTES.available_permits(), full);
    }
}
