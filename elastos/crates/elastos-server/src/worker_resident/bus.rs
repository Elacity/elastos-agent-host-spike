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
type Answer = (u64, Reply);
static BYTES: Semaphore = Semaphore::const_new(32 * MAX_PAYLOAD);

pub(super) struct Pump {
    wire: Either<HomeRun, BusSession>,
    endpoint: Option<Endpoint>,
    jobs: FuturesUnordered<BoxFuture<'static, Result<Answer>>>,
    answers: VecDeque<Answer>,
    _space: Option<SemaphorePermit<'static>>,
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
        let mut space = None;
        let wire = if endpoint.is_some() {
            space = Some(BYTES.try_acquire_many((8 * MAX_PAYLOAD) as u32)?);
            Either::Right(loaded.write_bus_run(&mut frame, chunks, &request.manifest)?)
        } else {
            Either::Left(loaded.write_run(&mut frame, chunks, &request.manifest)?)
        };
        Ok(Self {
            wire,
            endpoint,
            frame,
            _space: space,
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

    pub fn close(&mut self) {
        self.endpoint = None;
        self.jobs.clear();
        self.answers.clear();
        self.frame.clear();
        self.pos = 0;
        self.until = None;
    }

    pub fn stop(&mut self) -> Result<()> {
        ensure!(self.pos == 0, "interrupted worker write");
        self.close();
        match &mut self.wire {
            Either::Left(run) => run.write_stop(&mut self.frame)?,
            Either::Right(run) => {
                run.send(&mut self.frame, Outbound::Stop)?;
            }
        }
        self.until = Some(Instant::now() + 5 * SECOND);
        Ok(())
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

    pub async fn poll_output(&mut self, io: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        tokio::select! {
            biased;
            answer = AssertUnwindSafe(self.jobs.next()).catch_unwind(), if !self.jobs.is_empty() => {
                self.answers.push_back(answer.map_err(|_| anyhow::anyhow!("bridge panic"))?.unwrap()?);
            }
            result = async {
                if self.pos < self.frame.len() {
                    ensure!(Instant::now() < self.until.unwrap(), "expired worker write");
                    let n = io.write(&self.frame[self.pos..]).await?;
                    ensure!(n > 0, "worker pipe closed");
                    self.pos += n;
                    if self.pos < self.frame.len() {
                        tokio::task::yield_now().await;
                        return Ok(());
                    }
                }
                io.flush().await?;
                ensure!(Instant::now() < self.until.unwrap(), "late worker write");
                if let Either::Right(run) = &mut self.wire {
                    run.reply_sent();
                }
                self.frame.clear();
                self.pos = 0;
                self.until = None;
                Ok::<_, anyhow::Error>(())
            }, if self.until.is_some() => result?,
            else => std::future::pending().await,
        }
        Ok(())
    }
}
