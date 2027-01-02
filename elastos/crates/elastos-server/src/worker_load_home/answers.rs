//! A sealed program that answers questions, in a worker of its own.
//!
//! It is the program of a WebSpace, or a part that describes itself, and somebody
//! else made it. The worker is found, checked, started and confined like the one
//! of every app. It compiles the
//! program itself, so Home never brings these bytes to a compiler. It gets one
//! question at a time and has a time limit for each. A worker that ends, says
//! something else or takes too long is ended, and the next question gets a new
//! one. So a dishonest program can say no, and it can never hold Home up.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::{
    app::{is_app_frame, next_frame, pack, unpack, Assembly, FromAnswerer, ToAnswerer},
    body_length, Loaded, MAX_CHUNK_BYTES,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{timeout_at, Instant};

use super::{bounded, spawn, Exit, Work, Workers};

/// The two kinds of programs that answer questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The rules of a WebSpace. It imports nothing and answers in a few words.
    Space,
    /// A part. It may want something from Home before it answers.
    Part,
}

impl Kind {
    /// How long Home waits for the next word of the worker. The program ends by
    /// itself before that, a WebSpace's after 2 seconds and a part's after 10.
    fn waits(self) -> Duration {
        Duration::from_secs(match self {
            Self::Space => 5,
            Self::Part => 15,
        })
    }

    /// What Home reads of one message. A part gives up to 2 MiB in base64.
    fn most(self) -> usize {
        match self {
            Self::Space => 64 * 1024,
            Self::Part => 4 * 1024 * 1024,
        }
    }
}

/// What came of one question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answered {
    Said(Vec<u8>),
    /// The program broke, or did not end in time. The words are not its own.
    Broke(String),
}

/// What a part wants, and where Home's answer goes.
type Wish = (Vec<u8>, oneshot::Sender<Vec<u8>>);

/// A question on its way to the worker.
pub(crate) struct Question {
    bytes: Vec<u8>,
    // A refusal by Home ends the worker. A program's own answer need not.
    answer: oneshot::Sender<Result<Answered, &'static str>>,
    wishes: mpsc::Sender<Wish>,
}

/// A program, and the worker that has it now.
pub(crate) struct Answers {
    workers: Arc<Workers>,
    kind: Kind,
    program: Vec<u8>,
    now: tokio::sync::Mutex<Option<mpsc::Sender<Question>>>,
}

/// A question that the worker has. Nobody else asks it meanwhile.
struct Asking<'a> {
    now: tokio::sync::MutexGuard<'a, Option<mpsc::Sender<Question>>>,
    answered: oneshot::Receiver<Result<Answered, &'static str>>,
    wished: mpsc::Receiver<Wish>,
}

enum Next {
    Answered(Answered),
    Wants(Vec<u8>, oneshot::Sender<Vec<u8>>),
}

impl Asking<'_> {
    async fn next(&mut self) -> Next {
        let answered = tokio::select! {
            biased;
            answered = &mut self.answered => answered,
            Some((wish, given)) = self.wished.recv() => return Next::Wants(wish, given),
        };
        let result = answered.unwrap_or(Err("it did not come to an end"));
        Next::Answered(result.unwrap_or_else(|why| {
            // The question ended the worker, so it is not asked again.
            *self.now = None;
            Answered::Broke(why.into())
        }))
    }
}

impl Workers {
    /// Start `program` in a worker of its own. The caller has checked who
    /// signed it. It ends when the answer is dropped.
    pub(crate) async fn answers(self: Arc<Self>, kind: Kind, program: Vec<u8>) -> Result<Answers> {
        let answers = Answers {
            workers: self,
            kind,
            program,
            now: tokio::sync::Mutex::default(),
        };
        let first = answers.start().await?;
        *answers.now.lock().await = Some(first);
        Ok(answers)
    }
}

impl Answers {
    async fn start(&self) -> Result<mpsc::Sender<Question>> {
        let (worker, _) = self.workers.worker().await.map_err(anyhow::Error::msg)?;
        let (questions, asked) = mpsc::channel(1);
        let (ready, is_ready) = oneshot::channel();
        let (home, program) = (self.workers.home.clone(), self.program.clone());
        let work = Work::Answer(self.kind, asked, ready);
        let run = tokio::spawn(async move {
            let ended = spawn(&home, &worker, program, work).await;
            if let Err(error) = &ended {
                tracing::warn!("a worker that answers questions ended: {error:#}");
            }
            ended.map(drop)
        });
        match is_ready.await {
            Ok(()) => Ok(questions),
            Err(_) => {
                run.await??;
                anyhow::bail!("the program did not start")
            }
        }
    }

    /// Ask one question. An error says why there is no worker to ask.
    pub(crate) async fn ask(&self, question: &[u8]) -> Result<Answered> {
        let mut asking = self.begin(question.to_vec()).await?;
        loop {
            // Nothing is given to a wish, and that ends the worker.
            if let Next::Answered(answered) = asking.next().await {
                return Ok(answered);
            }
        }
    }

    /// The same for a part, from a thread that may wait. `give` does what Home
    /// has to do for it, on that thread and outside of the async runtime, since
    /// that can be the work of another part. `None` ends this one.
    pub(crate) fn ask_blocking(
        &self,
        runtime: &tokio::runtime::Handle,
        question: Vec<u8>,
        give: &mut dyn FnMut(Vec<u8>) -> Option<Vec<u8>>,
    ) -> Result<Answered> {
        let mut asking = runtime.block_on(self.begin(question))?;
        loop {
            match runtime.block_on(asking.next()) {
                Next::Answered(answered) => return Ok(answered),
                Next::Wants(wish, given) => {
                    let _ = give(wish).map(|bytes| given.send(bytes));
                }
            }
        }
    }

    async fn begin(&self, bytes: Vec<u8>) -> Result<Asking<'_>> {
        let mut now = self.now.lock().await;
        // A worker that ended while nobody asked has done nothing wrong.
        if now.as_ref().is_none_or(mpsc::Sender::is_closed) {
            *now = None;
            *now = Some(self.start().await?);
        }
        let (answer, answered) = oneshot::channel();
        let (wishes, wished) = mpsc::channel(1);
        let question = Question {
            bytes,
            answer,
            wishes,
        };
        // When this fails, nobody has the question, and the answer says so.
        let _ = now.as_ref().context("a worker")?.send(question).await;
        Ok(Asking {
            now,
            answered,
            wished,
        })
    }

    /// The process that answers now, for a test that ends it.
    #[cfg(all(test, not(elastos_unsupported_os_check)))]
    pub(crate) async fn is_running(&self) -> bool {
        (self.now.lock().await.as_ref()).is_some_and(|worker| !worker.is_closed())
    }
}

/// Order the loaded program to answer, and take it every question until nobody
/// can ask any more. An error ends the worker.
pub(super) async fn answering(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
    exit: &mut Exit,
    receipt: &Loaded,
    (kind, mut questions, ready): (Kind, mpsc::Receiver<Question>, oneshot::Sender<()>),
    end: Instant,
) -> Result<()> {
    let mut order = Vec::new();
    let chunks = receipt.total.div_ceil(MAX_CHUNK_BYTES as u64);
    receipt.write_answer(&mut order, chunks, kind == Kind::Part)?;
    bounded(end, async {
        channel.write_all(&order).await?;
        Ok(channel.flush().await?)
    })
    .await?;
    // Compiling may take until the end.
    let said = timeout_at(end, read_frame(channel)).await??;
    receipt
        .check_answers(&said)
        .context("no compiler takes this program")?;
    let _ = ready.send(());
    let mut number = 0;
    loop {
        let question = tokio::select! {
            biased;
            _ = exit.wait_for(Option::is_some) => anyhow::bail!("it ended by itself"),
            question = questions.recv() => question,
        };
        let Some(question) = question else {
            return Ok(());
        };
        number += 1;
        one(channel, kind, number, question).await?;
    }
}

/// One question, from its first byte to its answer.
async fn one(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
    kind: Kind,
    number: u64,
    question: Question,
) -> Result<()> {
    let mut say = pack(&ToAnswerer::Asked { number }, &question.bytes)?;
    let mut wanted = 0;
    let answered = loop {
        let end = Instant::now() + kind.waits();
        let heard = timeout_at(end, exchange_one(channel, kind, &say)).await;
        let (head, bytes) = heard.context("it did not answer in time")??;
        let (FromAnswerer::Said { number: about }
        | FromAnswerer::Broke { number: about }
        | FromAnswerer::Wants { number: about }) = head;
        ensure!(about == number, "it answered another question");
        match head {
            FromAnswerer::Said { .. } => break Answered::Said(bytes),
            FromAnswerer::Broke { .. } => {
                let why = String::from_utf8_lossy(&bytes);
                let why = why.chars().filter(|c| !c.is_control()).take(300);
                break Answered::Broke(why.collect());
            }
            FromAnswerer::Wants { .. } => {
                ensure!(kind == Kind::Part, "it wants something and is no part");
                wanted += 1;
                if wanted > elastos_abilities::sandbox::MOST_ASKED {
                    let why = "it asked Home too many things";
                    let _ = question.answer.send(Err(why));
                    anyhow::bail!(why);
                }
                let (give, given) = oneshot::channel();
                let wish = question.wishes.send((bytes, give)).await;
                wish.ok().context("nobody waits for its answer")?;
                // Home's own work takes the time that it takes.
                let given = given.await.context("nobody waits for its answer")?;
                say = pack(&ToAnswerer::Given { number }, &given)?;
            }
        }
    };
    let _ = question.answer.send(Ok(answered));
    Ok(())
}

/// Say one message and hear the next one.
async fn exchange_one(
    channel: &mut (impl AsyncRead + AsyncWrite + Unpin),
    kind: Kind,
    message: &[u8],
) -> Result<(FromAnswerer, Vec<u8>)> {
    let mut sent = 0;
    while sent < message.len() {
        channel.write_all(&next_frame(message, &mut sent)).await?;
    }
    channel.flush().await?;
    let (mut heard, mut read) = (Assembly::default(), 0);
    loop {
        let body = read_frame(channel).await?;
        ensure!(is_app_frame(&body), "it said something else than an answer");
        read += body.len();
        ensure!(read <= kind.most(), "its answer is too large");
        if let Some(whole) = heard.push(&body)? {
            return Ok(unpack(whole)?);
        }
    }
}

async fn read_frame(channel: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let mut header = [0; 4];
    channel.read_exact(&mut header).await?;
    let mut body = vec![0; body_length(header)?];
    channel.read_exact(&mut body).await?;
    Ok(body)
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod tests {
    use super::*;
    use crate::worker_load_home::answering_workers;
    use crate::worker_load_installed_tests::{install_worker, worker_binary};
    use elastos_common::worker_load::{Event, Outcome};
    use tokio::io::{duplex, DuplexStream};
    use tokio::sync::watch;

    /// Says how long the question is, keeps count in its memory, and stands
    /// still when it is asked nothing.
    fn counting() -> Vec<u8> {
        wat::parse_str(
            r#"(module (memory (export "memory") 1) (global $n (mut i32) (i32.const 0))
                (data (i32.const 64) "xxxxxxxxxxxxxxxx")
                (func (export "alloc") (param i32) (result i32) i32.const 1024)
                (func (export "run") (param i32 i32) (result i64)
                    (if (i32.eqz (local.get 1)) (then (loop $on (br $on))))
                    (global.set $n (i32.add (global.get $n) (local.get 1)))
                    (i64.or (i64.shl (i64.const 64) (i64.const 32))
                        (i64.extend_i32_u (global.get $n)))))"#,
        )
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_program_answers_in_a_process_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let workers = || answering_workers(&home, false);
        // Without the signed process nothing starts.
        let start = |program| workers().answers(Kind::Space, program);
        assert!(start(counting()).await.is_err());
        install_worker(&home, worker_binary());

        let program = start(counting()).await.unwrap();
        let said = |text: &str| Answered::Said(text.into());
        for _ in 0..2 {
            // It remembers nothing of the question before.
            assert_eq!(program.ask(b"abc").await.unwrap(), said("xxx"));
        }
        // One that stands still breaks this question, and the next one is fine.
        let broke = |answered| matches!(answered, Answered::Broke(_));
        assert!(broke(program.ask(b"").await.unwrap()));
        assert!(program.is_running().await);
        assert_eq!(program.ask(b"ab").await.unwrap(), said("xx"));
        // A question that cannot be sent ends the process. A new one goes on.
        let too_large = vec![0; 25 * 1024 * 1024];
        assert!(broke(program.ask(&too_large).await.unwrap()));
        assert!(!program.is_running().await);
        assert_eq!(program.ask(b"ab").await.unwrap(), said("xx"));

        // What is no program of this kind does not start, and says so.
        let empty = start(b"\0asm\x01\0\0\0".to_vec()).await;
        let why = format!("{:#}", empty.err().unwrap());
        assert!(why.contains("no compiler takes this program"), "{why}");
        // A changed worker is not started, also not for the next question.
        // It gets the place of the old one, which Linux lets nobody write into
        // while it runs.
        let (worker, other) = (
            home.join("bin/elastos-component-worker"),
            home.join("other"),
        );
        std::fs::copy(&worker, &other).unwrap();
        std::fs::write(&other, b"another").unwrap();
        std::fs::rename(&other, &worker).unwrap();
        assert!(start(counting()).await.is_err());
    }

    fn receipt() -> Loaded {
        Loaded {
            activation: "a".into(),
            generation: 1,
            total: 1,
            digest: [1; 32],
        }
    }

    fn event(event: Event) -> Vec<u8> {
        let mut frame = Vec::new();
        receipt().write_event(&mut frame, 2, event).unwrap();
        frame
    }

    fn says(head: FromAnswerer, bytes: &[u8]) -> Vec<u8> {
        let message = pack(&head, bytes).unwrap();
        let (mut sent, mut frames) = (0, Vec::new());
        while sent < message.len() {
            frames.extend(next_frame(&message, &mut sent));
        }
        frames
    }

    /// Home's side against a worker that answers a question with `reply`, or
    /// with nothing: what the question got, and how the driver ended.
    async fn against(
        start: Vec<u8>,
        reply: Option<Vec<u8>>,
    ) -> (Option<Answered>, Result<()>, Duration) {
        let (mut home, mut worker) = duplex(256 * 1024);
        let (_alive, mut exit) = watch::channel(None);
        let (questions, asked) = mpsc::channel(1);
        let (ready, _is_ready) = oneshot::channel();
        let began = Instant::now();
        let driver = tokio::spawn(async move {
            let end = Instant::now() + Duration::from_secs(30);
            let asked = (Kind::Space, asked, ready);
            answering(&mut home, &mut exit, &receipt(), asked, end).await
        });
        async fn frame(worker: &mut DuplexStream) -> Vec<u8> {
            read_frame(worker).await.unwrap()
        }
        let order = frame(&mut worker).await;
        receipt().order(&order, 1).unwrap();
        worker.write_all(&start).await.unwrap();
        let (answer, answered) = oneshot::channel();
        let bytes = b"may I?".to_vec();
        let (wishes, _wished) = mpsc::channel(1);
        let question = Question {
            bytes,
            answer,
            wishes,
        };
        let sent = questions.send(question).await;
        if sent.is_ok() && start == event(Event::GuestReady) {
            let mut question = Assembly::default();
            let question = question.push(&frame(&mut worker).await).unwrap().unwrap();
            let asked: (ToAnswerer, _) = unpack(question).unwrap();
            assert_eq!(asked, (ToAnswerer::Asked { number: 1 }, b"may I?".to_vec()));
            if let Some(reply) = reply {
                worker.write_all(&reply).await.unwrap();
            }
        }
        let answered = answered.await.ok().transpose().unwrap();
        drop(questions);
        (answered, driver.await.unwrap(), began.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_part_gets_only_the_allowed_answers_and_home_reports_the_limit() {
        use elastos_abilities::sandbox::MOST_ASKED;

        assert_eq!(MOST_ASKED, 4096);
        let (mut channel, mut worker) = duplex(1024);
        let (questions, _asked) = mpsc::channel(1);
        let now = tokio::sync::Mutex::new(Some(questions));
        let (answer, answered) = oneshot::channel();
        let (wishes, wished) = mpsc::channel(1);
        let question = Question {
            bytes: b"describe".to_vec(),
            answer,
            wishes,
        };
        let mut asking = Asking {
            now: now.lock().await,
            answered,
            wished,
        };
        let number = 1;
        let part = async {
            let want = says(FromAnswerer::Wants { number }, b"clock");
            for given in 0..=MOST_ASKED {
                let frame = read_frame(&mut worker).await.unwrap();
                let message = Assembly::default().push(&frame).unwrap().unwrap();
                let heard: (ToAnswerer, _) = unpack(message).unwrap();
                if given == 0 {
                    assert_eq!(heard, (ToAnswerer::Asked { number }, b"describe".to_vec()));
                } else {
                    assert_eq!(heard, (ToAnswerer::Given { number }, b"now".to_vec()));
                }
                worker.write_all(&want).await.unwrap();
            }
        };
        let home = async {
            for _ in 0..MOST_ASKED {
                let Next::Wants(wish, give) = asking.next().await else {
                    panic!("the part stopped before the limit");
                };
                assert_eq!(wish, b"clock");
                give.send(b"now".to_vec()).unwrap();
            }
            let Next::Answered(answer) = asking.next().await else {
                panic!("one more wish reached Home");
            };
            assert_eq!(
                answer,
                Answered::Broke("it asked Home too many things".into())
            );
            assert!(asking.now.is_none());
        };
        let (ended, (), ()) =
            tokio::join!(one(&mut channel, Kind::Part, number, question), part, home);
        assert_eq!(
            ended.unwrap_err().to_string(),
            "it asked Home too many things"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_dishonest_process_is_ended_and_never_waited_for() {
        let ready = || event(Event::GuestReady);
        let said = |number| FromAnswerer::Said { number };
        let good = against(ready(), Some(says(said(1), b"yes"))).await;
        assert_eq!(good.0, Some(Answered::Said(b"yes".to_vec())));
        good.1.unwrap();
        let broke = FromAnswerer::Broke { number: 1 };
        let broke = against(ready(), Some(says(broke, b"a\nfault"))).await;
        assert_eq!(broke.0, Some(Answered::Broke("afault".into())));
        broke.1.unwrap();

        let long = says(said(1), &vec![b'x'; Kind::Space.most()]);
        let wants = says(FromAnswerer::Wants { number: 1 }, b"a file");
        for (reply, why) in [
            (says(said(2), b"yes"), "another question"),
            (wants, "is no part"),
            (long, "too large"),
            (ready(), "something else"),
            (b"\0\0\0\0".to_vec(), "empty"),
        ] {
            let (answered, ended, _) = against(ready(), Some(reply)).await;
            assert_eq!(answered, None, "{why}");
            let said = format!("{:#}", ended.unwrap_err());
            assert!(said.contains(why), "{said}");
        }
        // One that says nothing has its time and no more.
        let (answered, ended, took) = against(ready(), None).await;
        assert_eq!((answered, took), (None, Kind::Space.waits()));
        assert!(ended.unwrap_err().to_string().contains("in time"));
        // One that has no program never gets a question.
        let trapped = event(Event::Ended(Outcome::Trapped));
        let (answered, ended, _) = against(trapped, None).await;
        assert_eq!(answered, None);
        assert!(ended.is_err());
    }
}
