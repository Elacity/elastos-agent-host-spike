//! Home's side of the pipe, against a worker that reads too little.
use super::*;
use elastos_common::worker_load::app::{pack, Ask, FromWorker};
use elastos_common::worker_load::{read_frame, Event, Loaded, MadeFor, Outcome};
use elastos_compute::providers::bus2_ui::Block;
use elastos_compute::providers::{
    ActivationOutcome, ComponentProvider, DriverCause, WorkerJob, WorkerStart,
};
use elastos_compute::{CapsuleHandle, ComputeProvider, ResidentLifecycle};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{duplex, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::sync::watch;

/// An answer of many frames.
const LARGE: usize = 1 << 20;

/// Where the bus of an app that has just started waits for this test.
type Slot = Arc<Mutex<Option<WorkerBus>>>;

/// A running app whose worker is this test: it holds Home's end of the bus.
async fn app() -> (ComponentProvider, CapsuleHandle, Pump) {
    let (provider, slot) = home_without_workers();
    let (app, pump) = open(&provider, &slot).await;
    (provider, app, pump)
}

fn home_without_workers() -> (ComponentProvider, Slot) {
    let slot = Slot::default();
    let taken = slot.clone();
    let provider = ComponentProvider::in_workers(Arc::new(move |_, _| {
        let taken = taken.clone();
        Box::pin(async move {
            let start: WorkerStart = Box::new(move |job| {
                Box::pin(async move {
                    let _ = job.ready.send(());
                    *taken.lock().unwrap() = Some(job.bus);
                    std::future::pending().await
                })
            });
            Ok(start)
        })
    }));
    provider.set_bus_hostcall_async(Arc::new(|_, _, _| {
        use base64::Engine;
        let large = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; LARGE]);
        let answer = serde_json::json!({"id": 1, "response": {"type": "resource_result",
            "audit": "read", "result": {"status": "ok", "data": {"content": {"b64": large}}}}});
        Box::pin(async move { Ok(answer.to_string()) })
    }));
    (provider, slot)
}

async fn open(provider: &ComponentProvider, slot: &Slot) -> (CapsuleHandle, Pump) {
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("pressed")).unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    let app = provider
        .load_admitted(b"app".to_vec(), manifest)
        .await
        .unwrap();
    provider
        .set_bridge_principal(&app.id, Some("person".into()))
        .await;
    provider.start(&app).await.unwrap();
    let bus = slot.lock().unwrap().take().unwrap();
    (app, Pump::new(bus))
}

fn button(action: &str) -> Block {
    Block::Button {
        action: action.into(),
        spans: vec![],
        grant: None,
        disabled: false,
    }
}

/// The whole messages in what the worker was sent. None is cut off.
fn messages(frames: &[u8]) -> Vec<String> {
    let mut inbox = Assembly::default();
    let messages = bodies(frames)
        .iter()
        .filter_map(|body| inbox.push(body).unwrap())
        .map(|message| String::from_utf8_lossy(&message).into_owned())
        .collect();
    assert!(!inbox.is_partial());
    messages
}

fn bodies(mut frames: &[u8]) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| read_frame(&mut frames).unwrap()).collect()
}

/// The worker reads everything that waits for it.
fn read_all(pump: &mut Pump) {
    while let Some(len) = pump.writing().map(<[u8]>::len) {
        pump.written += len;
        pump.flushed();
    }
}

/// Home accepted both presses. Stop finds the first one half way to the pipe,
/// and the worker still gets both, in order.
#[tokio::test]
async fn a_press_that_waits_for_the_pipe_is_not_lost_to_stop() {
    let (provider, app, mut pump) = app().await;
    provider.testing_store_v2_frame(
        &app.id.0,
        Some("person"),
        vec![button("first"), button("second")],
    );
    let press =
        |action: &'static str| provider.press_v2_frame(Some("person"), &app.id.0, 1, action);
    press("first").await.unwrap();
    pump.next().await.unwrap();
    assert!(pump.writing().is_some_and(|frame| !frame.is_empty()));
    press("second").await.unwrap();

    let messages = messages(&pump.close());
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("first"), "{messages:?}");
    assert!(messages[1].contains("second"), "{messages:?}");
}

/// Stop finds a large answer in the middle, with a press behind it. The answer
/// is finished, so the press has its place. An answer not begun is dropped.
#[tokio::test]
async fn a_press_behind_a_half_sent_answer_is_not_lost_to_stop() {
    for frames_sent in [0, 1, 3] {
        for (cut, half) in [("before", 0), ("within", 10)] {
            let (provider, app, mut pump) = app().await;
            let provider = &provider;
            provider.testing_store_v2_frame(&app.id.0, Some("person"), vec![button("late")]);
            let message = pack(
                &FromWorker::<Block>::Ask {
                    id: 1,
                    ask: Ask::Invoke {
                        resource: "localhost://Users/self/large.bin".into(),
                        operation: "read".into(),
                        grant: Some("g".into()),
                        streamed: false,
                    },
                },
                format!(r#"{{"max_bytes":{LARGE}}}"#).as_bytes(),
            )
            .unwrap();
            let large = "localhost://Users/self/large.bin";
            provider
                .testing_hold_grant(&app.id, "g", large, "read")
                .await;
            let mut asked = vec![];
            append_frames(&mut asked, &message);
            for body in bodies(&asked) {
                pump.receive(&body, false).unwrap();
            }
            pump.next().await.unwrap();
            let mut sent = vec![];
            for _ in 0..frames_sent {
                sent.extend_from_slice(pump.writing().unwrap());
                pump.written = pump.frame.len();
                pump.flushed();
            }
            sent.extend_from_slice(&pump.writing().unwrap()[..half]);
            pump.written = half;
            let press = provider.press_v2_frame(Some("person"), &app.id.0, 1, "late");
            press.await.unwrap();

            sent.extend(pump.close());
            let got = messages(&sent);
            let answered = usize::from(frames_sent > 0 || half > 0);
            assert_eq!(got.len(), answered + 1, "{frames_sent} {cut}");
            assert!(got[answered].contains("late"), "{frames_sent} {cut}");
            assert!(answered == 0 || got[0].ends_with(&"x".repeat(LARGE)));
        }
    }
}

/// A worker that takes one frame now and then cannot hold a message for ever.
#[tokio::test]
async fn a_message_must_be_read_by_its_time() {
    let (provider, app, mut pump) = app().await;
    provider.testing_store_v2_frame(&app.id.0, Some("person"), vec![button("only")]);
    let press = provider.press_v2_frame(Some("person"), &app.id.0, 1, "only");
    press.await.unwrap();
    pump.next().await.unwrap();
    tokio::time::pause();
    tokio::time::advance(UNREAD - SECOND).await;
    assert!(pump.writing().is_some());
    let left = pump.until.unwrap() - Instant::now();
    assert!(left <= SECOND, "{left:?}");
}

/// Each refused call is answered at once. A worker that asks and does not read
/// is ended; one that reads can ask for as long as it runs.
#[tokio::test]
async fn unread_answers_count_as_open_calls() {
    let (_provider, _app, mut pump) = app().await;
    let mut id = 0;
    let mut ask = |pump: &mut Pump| {
        id += 1;
        let ask = Ask::<Block>::Request {
            resource: String::new(),
            actions: vec![],
            reason: String::new(),
        };
        let message = pack(&FromWorker::Ask { id, ask }, &[]).unwrap();
        let mut frames = vec![];
        append_frames(&mut frames, &message);
        bodies(&frames)
            .iter()
            .try_for_each(|body| pump.receive(body, false))
    };
    for _ in 0..4 * MAX_CALLS {
        ask(&mut pump).unwrap();
        pump.next().await.unwrap();
        read_all(&mut pump);
    }
    let mut accepted = 0;
    while ask(&mut pump).is_ok() {
        accepted += 1;
        assert!(accepted <= MAX_CALLS + 2, "answers pile up in Home");
        pump.next().await.unwrap();
    }
    assert!(accepted >= MAX_CALLS, "{accepted}");
}

/// A Home whose app worker is this test's pipe.
struct Driven {
    provider: ComponentProvider,
    app: CapsuleHandle,
    peer: tokio::io::Join<DuplexStream, DuplexStream>,
    exit: watch::Sender<Option<i32>>,
    closed: Arc<AtomicBool>,
}

/// Stdin that can turn into a broken pipe while stdout still reads.
struct MaybeClosed<T> {
    inner: T,
    closed: Arc<AtomicBool>,
}

impl<T: AsyncWrite + Unpin> AsyncWrite for MaybeClosed<T> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.closed.load(Ordering::SeqCst) {
            return std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        }
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.closed.load(Ordering::SeqCst) {
            return std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        }
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Stdout that tells the exit word as Home finishes one read of its choice.
struct ExitAfter<T> {
    inner: T,
    reads: usize,
    exit: watch::Sender<Option<i32>>,
}

impl<T: AsyncRead + Unpin> AsyncRead for ExitAfter<T> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let read = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        if read.is_ready() {
            self.reads = self.reads.wrapping_sub(1);
            if self.reads == 0 {
                self.exit.send_replace(Some(0));
            }
        }
        read
    }
}

async fn driven() -> Driven {
    driven_until(0).await
}

/// The worker exits as Home finishes read number `reads`. Zero never comes.
async fn driven_until(reads: usize) -> Driven {
    let (exit, exit_rx) = watch::channel(None);
    let (home_read, worker_write) = duplex(64 * 1024);
    let (worker_read, home_write) = duplex(64 * 1024);
    let closed = Arc::new(AtomicBool::new(false));
    let io = tokio::io::join(
        ExitAfter {
            inner: home_read,
            reads,
            exit: exit.clone(),
        },
        MaybeClosed {
            inner: home_write,
            closed: closed.clone(),
        },
    );
    let peer = tokio::io::join(worker_read, worker_write);
    let io = Arc::new(Mutex::new(Some(io)));
    let exit_rx = Arc::new(Mutex::new(Some(exit_rx)));
    let provider = ComponentProvider::in_workers(Arc::new({
        let io = io.clone();
        let exit_rx = exit_rx.clone();
        move |_, _| {
            let io = io.clone();
            let exit_rx = exit_rx.clone();
            Box::pin(async move {
                let start: WorkerStart = Box::new(move |job: WorkerJob| {
                    Box::pin(async move {
                        let mut io = io.lock().unwrap().take().expect("one worker");
                        let mut exit = exit_rx.lock().unwrap().take().expect("one exit");
                        let digest: [u8; 32] = Sha256::digest(&job.bytes).into();
                        let loaded = Loaded {
                            activation: "driven".into(),
                            generation: 1,
                            total: job.bytes.len() as u64,
                            digest,
                        };
                        let request = Resident {
                            manifest: job.manifest,
                            ready: job.ready,
                            stop: job.stop,
                            mode: TestStop::Cooperate,
                            order: job.order,
                            bus: Some(job.bus),
                            made: Some((
                                MadeFor {
                                    app: hex::encode(digest),
                                    engine: "test".into(),
                                },
                                digest,
                            )),
                            start_by: None,
                            run_sent: None,
                        };
                        drive(&mut io, |_| {}, &mut exit, loaded, request)
                            .await
                            .map_err(|err| DriverCause::Failed(format!("{err:#}")))
                    })
                });
                Ok(start)
            })
        }
    }));
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("ending")).unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    let app = provider
        .load_admitted(b"app".to_vec(), manifest)
        .await
        .unwrap();
    provider
        .set_bridge_principal(&app.id, Some("person".into()))
        .await;
    provider.set_activation_order(&app.id, Arc::default()).await;
    Driven {
        provider,
        app,
        peer,
        exit,
        closed,
    }
}

async fn read_body(peer: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let size = peer.read_u32().await.unwrap();
    let mut body = vec![0; size as usize];
    peer.read_exact(&mut body).await.unwrap();
    body
}

/// Home's Run and Start, then GuestReady. The returned receipt writes Ended.
async fn ready(peer: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Loaded {
    let run: serde_json::Value = serde_json::from_slice(&read_body(peer).await).unwrap();
    let loaded = Loaded {
        activation: run["activation"].as_str().unwrap().into(),
        generation: run["generation"].as_u64().unwrap(),
        total: run["total"].as_u64().unwrap(),
        digest: {
            let mut digest = [0; 32];
            hex::decode_to_slice(run["digest"].as_str().unwrap(), &mut digest).unwrap();
            digest
        },
    };
    let mut inbox = Assembly::default();
    loop {
        let body = read_body(peer).await;
        if inbox.push(&body).unwrap().is_some() {
            break;
        }
    }
    let mut bytes = Vec::new();
    loaded
        .write_event(&mut bytes, 2, Event::GuestReady)
        .unwrap();
    peer.write_all(&bytes).await.unwrap();
    loaded
}

async fn write_app(peer: &mut (impl AsyncWrite + Unpin), message: &[u8]) {
    let mut frames = Vec::new();
    append_frames(&mut frames, message);
    peer.write_all(&frames).await.unwrap();
}

fn ending_reason() -> Vec<u8> {
    pack(
        &FromWorker::<Block>::EndedSaying {
            why: "fuel ran out".into(),
        },
        &[],
    )
    .unwrap()
}

fn ask_line(id: u64) -> Vec<u8> {
    pack(
        &FromWorker::<Block>::Ask {
            id,
            ask: Ask::Request {
                resource: String::new(),
                actions: vec![],
                reason: String::new(),
            },
        },
        &[],
    )
    .unwrap()
}

/// The exit word arrives while the last lines are still in the pipe. The
/// person still reads the app's own reason, and an Ask in that drain is not
/// answered.
#[tokio::test(start_paused = true)]
async fn exit_before_the_reason_keeps_the_apps_own_words() {
    let Driven {
        provider,
        app,
        mut peer,
        exit,
        ..
    } = driven().await;
    let start = provider.start_resident(&app);
    tokio::pin!(start);
    let loaded = tokio::select! {
        _ = &mut start => panic!("ready before GuestReady"),
        loaded = ready(&mut peer) => loaded,
    };
    let mut resident = start.await.unwrap();
    exit.send_replace(Some(0));
    tokio::time::sleep(Duration::from_millis(100)).await;
    for id in 1..=MAX_CALLS as u64 + 3 {
        write_app(&mut peer, &ask_line(id)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut probe = [0u8; 1];
    let answered = tokio::time::timeout(Duration::from_millis(20), peer.read(&mut probe)).await;
    assert!(
        answered.is_err(),
        "an Ask was answered while the app was ending"
    );
    write_app(&mut peer, &ending_reason()).await;
    let mut bytes = Vec::new();
    loaded
        .write_event(&mut bytes, 3, Event::Ended(Outcome::Trapped))
        .unwrap();
    peer.write_all(&bytes).await.unwrap();
    peer.shutdown().await.unwrap();
    let ending = resident.ended().await.to_string();
    assert!(ending.contains("the app ended: fuel ran out"), "{ending}");
}

/// A write that finds the worker already gone still reads the reason that
/// follows, and a cut-off message is still refused by Ended.
#[tokio::test(start_paused = true)]
async fn a_broken_pipe_keeps_the_reason_and_the_partial_frame_check() {
    let Driven {
        provider,
        app,
        mut peer,
        exit,
        closed,
    } = driven().await;
    let start = provider.start_resident(&app);
    tokio::pin!(start);
    let loaded = tokio::select! {
        _ = &mut start => panic!("ready before GuestReady"),
        loaded = ready(&mut peer) => loaded,
    };
    let mut resident = start.await.unwrap();
    closed.store(true, Ordering::SeqCst);
    write_app(&mut peer, &ask_line(1)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    write_app(&mut peer, &ending_reason()).await;
    let mut bytes = Vec::new();
    loaded
        .write_event(&mut bytes, 3, Event::Ended(Outcome::Trapped))
        .unwrap();
    peer.write_all(&bytes).await.unwrap();
    peer.shutdown().await.unwrap();
    exit.send_replace(Some(0));
    let ending = resident.ended().await.to_string();
    assert!(ending.contains("the app ended: fuel ran out"), "{ending}");

    let Driven {
        provider,
        app,
        mut peer,
        exit,
        closed,
    } = driven().await;
    let start = provider.start_resident(&app);
    tokio::pin!(start);
    let loaded = tokio::select! {
        _ = &mut start => panic!("ready before GuestReady"),
        loaded = ready(&mut peer) => loaded,
    };
    let mut resident = start.await.unwrap();
    closed.store(true, Ordering::SeqCst);
    write_app(&mut peer, &ask_line(1)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut cut = Vec::new();
    let partial = [0u8, b'{', b'"'];
    cut.extend((partial.len() as u32).to_be_bytes());
    cut.extend(partial);
    peer.write_all(&cut).await.unwrap();
    let mut bytes = Vec::new();
    loaded
        .write_event(&mut bytes, 3, Event::Ended(Outcome::Trapped))
        .unwrap();
    peer.write_all(&bytes).await.unwrap();
    peer.shutdown().await.unwrap();
    exit.send_replace(Some(0));
    let ending = resident.ended().await.to_string();
    assert!(ending.contains("app message cut off by Ended"), "{ending}");
}

/// What an app may write without pause: it asks and gives up, each call once.
fn calls_without_pause() -> Vec<u8> {
    let mut frames = Vec::new();
    for id in 1..=200 {
        let ask = Ask::<Block>::MayInvoke {
            resource: "r".into(),
            grant: None,
        };
        append_frames(
            &mut frames,
            &pack(&FromWorker::Ask { id, ask }, &[]).unwrap(),
        );
        let gave_up = FromWorker::<Block>::GaveUp { id };
        append_frames(&mut frames, &pack(&gave_up, &[]).unwrap());
    }
    frames
}

/// An app that writes without pause is stopped like any other: Home reads its
/// end after the Stop, and the worker's own exit confirms it.
#[tokio::test(start_paused = true)]
async fn stop_reads_the_end_of_an_app_that_never_pauses() {
    let Driven {
        provider,
        app,
        mut peer,
        exit,
        ..
    } = driven().await;
    let start = provider.start_resident(&app);
    tokio::pin!(start);
    let loaded = tokio::select! {
        _ = &mut start => panic!("ready before GuestReady"),
        loaded = ready(&mut peer) => loaded,
    };
    let mut resident = start.await.unwrap();
    let frames = calls_without_pause();
    assert!(frames.len() < 64 * 1024, "all of it waits in the pipe");
    peer.write_all(&frames).await.unwrap();
    let worker = async {
        loop {
            let body = read_body(&mut peer).await;
            match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(control) if control["op"] == "stop" => break,
                _ => {}
            }
        }
        let mut bytes = Vec::new();
        loaded
            .write_event(&mut bytes, 3, Event::Ended(Outcome::Stopped))
            .unwrap();
        peer.write_all(&bytes).await.unwrap();
        peer.shutdown().await.unwrap();
        exit.send_replace(Some(0));
    };
    let (stopped, ()) = tokio::join!(provider.stop(&app), worker);
    stopped.unwrap();
    let ending = resident.ended().await.to_string();
    assert!(!ending.contains("unconfirmed"), "{ending}");
}

/// The app ends in the very turn in which its Stop is taken up. Home reads the
/// rest of the pipe, and the stop is confirmed by the app's own end.
#[tokio::test(start_paused = true)]
async fn an_app_that_ends_as_its_stop_is_taken_up_is_read_to_its_end() {
    let Driven {
        provider,
        app,
        mut peer,
        ..
    } = driven_until(64).await;
    let start = provider.start_resident(&app);
    tokio::pin!(start);
    let loaded = tokio::select! {
        _ = &mut start => panic!("ready before GuestReady"),
        loaded = ready(&mut peer) => loaded,
    };
    let mut resident = start.await.unwrap();
    let mut frames = calls_without_pause();
    loaded
        .write_event(&mut frames, 3, Event::Ended(Outcome::Returned))
        .unwrap();
    assert!(frames.len() < 64 * 1024, "all of it waits in the pipe");
    peer.write_all(&frames).await.unwrap();
    peer.shutdown().await.unwrap();
    provider.stop(&app).await.unwrap();
    let ending = resident.ended().await.to_string();
    assert!(!ending.contains("timeout"), "{ending}");
}

/// Home is asked to stop the app while it answers one of its calls, and refuses
/// that call. The worker reads the stop and never the refusal, so the app ends
/// as stopped and not on an error of its own. A worker that is gone by then is
/// still read to its end.
#[tokio::test(start_paused = true)]
async fn a_call_refused_by_a_stop_does_not_reach_the_app_ahead_of_it() {
    for gone in [false, true] {
        let Driven {
            provider,
            app,
            mut peer,
            exit,
            ..
        } = driven().await;
        let provider = Arc::new(provider);
        let (home, called) = (Arc::downgrade(&provider), app.clone());
        let left = exit.clone();
        let answered = Arc::new(tokio::sync::Notify::new());
        let answer = answered.clone();
        provider.set_bus_hostcall_async(Arc::new(move |_, _, _| {
            let (home, called, left) = (home.clone(), called.clone(), left.clone());
            let answer = answer.clone();
            Box::pin(async move {
                // The stop is asked for at its first step. It then waits for the end.
                // The driver looked for a stop before it ran this call, so it has
                // the answer in hand before it sees the stop.
                let home = home.upgrade().unwrap();
                let mut stop = Box::pin(async move { home.stop(&called).await });
                assert!(futures_util::poll!(stop.as_mut()).is_pending());
                tokio::spawn(stop);
                if gone {
                    left.send_replace(Some(0));
                }
                answer.notify_one();
                Ok(r#"{"id":1,"response":{"type":"resource_result","result":{}}}"#.into())
            })
        }));
        let start = provider.start_resident(&app);
        tokio::pin!(start);
        let loaded = tokio::select! {
            _ = &mut start => panic!("ready before GuestReady"),
            loaded = ready(&mut peer) => loaded,
        };
        let mut resident = start.await.unwrap();
        let file = "localhost://Users/self/open.md";
        provider
            .testing_hold_grant(&app.id, "g", file, "read")
            .await;
        let ask = Ask::Invoke {
            resource: file.into(),
            operation: "read".into(),
            grant: Some("g".into()),
            streamed: false,
        };
        let ask = FromWorker::<Block>::Ask { id: 1, ask };
        let few = br#"{"max_bytes":16}"#;
        write_app(&mut peer, &pack(&ask, few).unwrap()).await;
        let asked = tokio::time::timeout(SECOND, answered.notified()).await;
        assert!(asked.is_ok(), "the call was not answered");
        let mut bytes = Vec::new();
        if gone {
            write_app(&mut peer, &ending_reason()).await;
            loaded
                .write_event(&mut bytes, 3, Event::Ended(Outcome::Trapped))
                .unwrap();
        } else {
            let first = read_body(&mut peer).await;
            let first = String::from_utf8_lossy(&first);
            assert!(first.contains(r#""stop""#), "ahead of the stop: {first}");
            loaded
                .write_event(&mut bytes, 3, Event::Ended(Outcome::Stopped))
                .unwrap();
        }
        peer.write_all(&bytes).await.unwrap();
        peer.shutdown().await.unwrap();
        exit.send_replace(Some(0));
        let ending = resident.ended().await;
        if gone {
            let ending = ending.to_string();
            assert!(ending.contains("the app ended: fuel ran out"), "{ending}");
        } else {
            assert!(matches!(ending, ActivationOutcome::Stopped), "{ending}");
        }
    }
}

/// What the worker of `pump` says.
fn says(pump: &mut Pump, said: &FromWorker<Block>) -> Result<()> {
    let mut frames = vec![];
    append_frames(&mut frames, &pack(said, &[]).unwrap());
    bodies(&frames)
        .iter()
        .try_for_each(|body| pump.receive(body, false))
}

/// Everything that lies ready for the worker, which reads it now.
fn reads(pump: &mut Pump) -> Vec<String> {
    let mut frames = vec![];
    while let Some(bytes) = pump.writing().map(<[u8]>::to_vec) {
        pump.written += bytes.len();
        frames.extend(bytes);
        pump.flushed();
    }
    messages(&frames)
}

/// The worker is told to rest, and does.
async fn rests(pump: &mut Pump) {
    tokio::time::timeout(20 * SECOND, pump.next())
        .await
        .expect("it is asked to rest")
        .unwrap();
    let told = reads(pump);
    assert!(told.len() == 1 && told[0].contains("rest"), "{told:?}");
    says(pump, &FromWorker::Rested { holds: 65536 }).unwrap();
}

/// Sixteen apps run, and one more is opened: the two that nobody looked at for
/// the longest time rest for it. What comes for the first one then waits, and
/// reaches it in its order once it has a place again. Its process stays.
#[tokio::test]
async fn what_comes_for_an_app_at_rest_reaches_it_when_it_goes_on() {
    let (provider, slot) = home_without_workers();
    let mut apps = Vec::new();
    for _ in 0..16 {
        apps.push(open(&provider, &slot).await);
    }
    let [first, second, third, ..] = &mut apps[..] else {
        unreachable!()
    };
    let shown = vec![button("one"), button("two")];
    provider.testing_store_v2_frame(&first.0.id.0, Some("person"), shown);
    let (_seventeenth, ()) = tokio::join!(open(&provider, &slot), async {
        rests(&mut first.1).await;
        rests(&mut second.1).await;
    });

    let id = first.0.id.0.clone();
    for action in ["one", "two"] {
        let press = provider.press_v2_frame(Some("person"), &id, 1, action);
        press.await.unwrap();
    }
    first.1.next().await.unwrap();
    assert!(reads(&mut first.1).is_empty(), "it has no place yet");
    // The press asks for a place, and the third app makes it.
    rests(&mut third.1).await;
    let mut told = vec![];
    for _ in 0..2 {
        first.1.next().await.unwrap();
        told.extend(reads(&mut first.1));
    }
    assert_eq!(told.len(), 3, "{told:?}");
    for (message, wanted) in told.iter().zip(["wake", "one", "two"]) {
        assert!(message.contains(wanted), "{told:?}");
    }

    // A stop does not lose what waited for an app at rest.
    let shown = vec![button("late")];
    provider.testing_store_v2_frame(&second.0.id.0, Some("person"), shown);
    let press = provider.press_v2_frame(Some("person"), &second.0.id.0, 1, "late");
    press.await.unwrap();
    second.1.next().await.unwrap();
    let last = messages(&second.1.close());
    assert!(last.len() == 1 && last[0].contains("late"), "{last:?}");
}

/// An app that is asked to rest while it is at work goes on, and gets at once
/// what came in the meantime. Another app rests for it. It is asked again only
/// after it said that its work is done.
#[tokio::test]
async fn an_app_at_work_goes_on_and_loses_nothing() {
    let (provider, slot) = home_without_workers();
    let mut apps = Vec::new();
    for _ in 0..16 {
        apps.push(open(&provider, &slot).await);
    }
    let [first, second, third, ..] = &mut apps[..] else {
        unreachable!()
    };
    let shown = vec![button("one")];
    provider.testing_store_v2_frame(&first.0.id.0, Some("person"), shown);
    let (_seventeenth, ()) = tokio::join!(open(&provider, &slot), async {
        first.1.next().await.unwrap();
        assert!(reads(&mut first.1)[0].contains("rest"));
        let press = provider.press_v2_frame(Some("person"), &first.0.id.0, 1, "one");
        press.await.unwrap();
        first.1.next().await.unwrap();
        assert!(reads(&mut first.1).is_empty(), "it may rest now");
        says(&mut first.1, &FromWorker::Works {}).unwrap();
        let told = reads(&mut first.1);
        assert!(told.len() == 1 && told[0].contains("one"), "{told:?}");
        rests(&mut second.1).await;
        rests(&mut third.1).await;
    });
    says(&mut first.1, &FromWorker::Idle {}).unwrap();
}

/// A process cannot claim a rest that nobody asked for, more memory than an app
/// may hold, or a timer again and again. Each of these ends it.
#[tokio::test]
async fn a_worker_cannot_play_with_its_rest() {
    let (provider, slot) = home_without_workers();
    let mut apps = Vec::new();
    for _ in 0..16 {
        apps.push(open(&provider, &slot).await);
    }
    let rested = |holds| FromWorker::Rested { holds };
    for (_, pump) in &mut apps {
        assert!(says(pump, &rested(1)).is_err());
        assert!(says(pump, &FromWorker::Stirred {}).is_err());
        assert!(says(pump, &FromWorker::Works {}).is_err());
        assert!(says(pump, &FromWorker::Idle {}).is_err());
    }
    let [first, second, ..] = &mut apps[..] else {
        unreachable!()
    };
    let (_seventeenth, ()) = tokio::join!(open(&provider, &slot), async {
        first.1.next().await.unwrap();
        assert!(says(&mut first.1, &rested(1 << 40)).is_err());
        assert!(says(&mut first.1, &rested(1)).is_ok());
        assert!(says(&mut first.1, &rested(1)).is_err());
        rests(&mut second.1).await;
    });
    assert!(says(&mut second.1, &FromWorker::Stirred {}).is_ok());
    assert!(says(&mut second.1, &FromWorker::Stirred {}).is_err());
}

/// An app that calls Home without a pause is told to rest all the same, and a
/// process that does not let it rest is ended.
#[tokio::test]
async fn a_worker_that_does_not_rest_is_ended() {
    let (provider, slot) = home_without_workers();
    let mut apps = Vec::new();
    for _ in 0..16 {
        apps.push(open(&provider, &slot).await);
    }
    let first = &mut apps[0].1;
    let one_more = open(&provider, &slot);
    tokio::pin!(one_more);
    tokio::select! {
        _ = &mut one_more => panic!("nobody made room"),
        next = first.next() => next.unwrap(),
    }
    assert!(reads(first)[0].contains("rest"));
    tokio::time::pause();
    let told = Instant::now();
    let ended = first.next().await;
    assert!(ended.is_err());
    assert!(told.elapsed() >= 29 * SECOND, "{:?}", told.elapsed());
}
