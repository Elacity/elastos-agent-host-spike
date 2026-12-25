//! Real guests, with the two ends joined by channels instead of a process.
use super::super::worker::{compile_app, run_v1_app, run_v2_app, AppCode, WorkerStop, GUEST_ERROR};
use super::*;
use elastos_common::worker_load::app::Program;
use serde_json::json;

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// The next answer that Home has ready for one of the app's open calls.
async fn answered(jobs: &mut Vec<HomeJob>) -> HomeReply {
    std::future::poll_fn(|cx| {
        for at in 0..jobs.len() {
            if let std::task::Poll::Ready(reply) = jobs[at].as_mut().poll(cx) {
                drop(jobs.swap_remove(at));
                return std::task::Poll::Ready(reply);
            }
        }
        std::task::Poll::Pending
    })
    .await
}

/// The driver's part in one task: move messages, answer calls, pass Stop on.
/// Stop goes last, as in a driver that hears of it late: an answer that Home
/// has ready by then reaches the app first.
async fn join_ends(job: WorkerJob, name_error: bool) -> WorkerEnd {
    join_ends_with(job, name_error, false).await
}

/// With `sweep`, a revoke of everything overtakes each grant on its way.
async fn join_ends_with(mut job: WorkerJob, name_error: bool, sweep: bool) -> WorkerEnd {
    let (to_home, mut from_worker) = mpsc::unbounded_channel();
    let start = job.bus.start_message().unwrap();
    let port = AppPort::new(start, move |message| {
        let _ = to_home.send(message);
    })
    .unwrap();
    let stop = Arc::new(WorkerStop::default());
    let v2 = job.manifest.uses_bounded_bus();
    let (ready, source) = (job.ready, job.bus.source(&job.bytes).unwrap());
    let mut guest = tokio::task::spawn_blocking({
        let (port, stop) = (port.clone(), stop.clone());
        move || {
            GUEST_ERROR.set(None);
            // One worker compiles the app with its parts, and one runs it.
            let program = match compile_app(source, v2) {
                Ok(Some(program)) => program,
                Ok(None) => return (Ok(Outcome::Trapped), None),
                Err(error) => return (Err(error), None),
            };
            let (Program { made, .. }, _) = unpack(program.clone()).unwrap();
            let code = AppCode::Compiled(program, made);
            let end = if v2 {
                run_v2_app(code, &stop, &port, || {
                    let _ = ready.send(());
                    Ok(())
                })
            } else {
                run_v1_app(code, &stop, &port, || {
                    let _ = ready.send(());
                })
            };
            (end, GUEST_ERROR.take())
        }
    });
    let mut jobs = Vec::new();
    let mut stopping = false;
    loop {
        tokio::select! {
            biased;
            end = &mut guest => {
                let (end, error) = end.unwrap();
                // Home reads what the worker sent before its end.
                while let Ok(message) = from_worker.try_recv() {
                    let _ = job.bus.receive(message);
                }
                return match error.filter(|_| name_error) {
                    Some(error) => Err(DriverCause::Failed(error)),
                    None => Ok(end.unwrap()),
                };
            }
            Some(message) = from_worker.recv() => {
                if let Some(job) = job.bus.receive(message).unwrap() {
                    jobs.push(job);
                }
            }
            reply = answered(&mut jobs), if !stopping => {
                let message = reply.message;
                let answer: (FromHome, _) = unpack(message.clone()).unwrap();
                let granted = |answer: &Answer| matches!(answer, Answer::Granted { .. });
                if sweep && matches!(&answer.0, FromHome::Answer { answer, .. } if granted(answer)) {
                    port.receive(pack(&FromHome::RevokedAll {}, &[]).unwrap()).unwrap();
                }
                port.receive(message).unwrap();
            }
            event = job.bus.next_event(), if !stopping => port.receive(event).unwrap(),
            _ = &mut job.stop, if !stopping => {
                stopping = true;
                for event in job.bus.queued_events() {
                    port.receive(event).unwrap();
                }
                stop.request_stop().unwrap();
            }
        }
    }
}

fn joined() -> ComponentProvider {
    joined_and(false)
}

/// With `name_error`, a guest's own error ends the run by its text.
pub(in super::super) fn joined_and(name_error: bool) -> ComponentProvider {
    ComponentProvider::in_workers(Arc::new(move |_, _| {
        Box::pin(async move {
            let start: WorkerStart = Box::new(move |job| Box::pin(join_ends(job, name_error)));
            Ok(start)
        })
    }))
}

fn manifest(v2: bool) -> CapsuleManifest {
    let mut manifest: CapsuleManifest = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/components/bus-v1/capsule.json"
    ))
    .unwrap();
    if v2 {
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    }
    manifest
}

fn journey() -> Vec<u8> {
    let text = include_str!("../../../../../tests/fixtures/components/v2-journey.wat");
    wat::parse_str(text).unwrap()
}

/// A bridge that grants `g`, then answers each use of it with a picture.
fn picture_bridge(seen: Arc<Mutex<Vec<serde_json::Value>>>) -> BridgeHostcallAsync {
    Arc::new(move |line, capsule, principal| {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        let kind = request["request"]["type"].clone();
        seen.lock().unwrap().push(json!([capsule, principal, kind]));
        let response = if kind == "request_capability" {
            json!({"type": "capability_token", "token": "g"})
        } else {
            assert_eq!(request["request"]["token"], "g");
            let picture = encode_b64(PNG);
            json!({"type": "resource_result", "audit": "read", "use_spent": true,
                   "result": {"status": "ok", "data": {"content": {"b64": picture}}}})
        };
        let answer = json!({"id": 1, "response": response}).to_string();
        Box::pin(async move { Ok(answer) })
    })
}

/// A lost message fails the test instead of holding it.
async fn within<T>(future: impl Future<Output = T>) -> T {
    let bound = Duration::from_secs(20);
    tokio::time::timeout(bound, future).await.expect("no hang")
}

async fn started(provider: &ComponentProvider, v2: bool, bytes: Vec<u8>) -> CapsuleHandle {
    let handle = provider.load_admitted(bytes, manifest(v2)).await.unwrap();
    provider
        .set_bridge_principal(&handle.id, Some("person".into()))
        .await;
    provider
        .set_activation_order(&handle.id, Arc::default())
        .await;
    handle
}

async fn frame(provider: &ComponentProvider, id: &CapsuleId) -> Frame {
    for _ in 0..500 {
        if let Some(frame) = provider.read_v2_frame(Some("person"), &id.0).await {
            return frame;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no frame");
}

/// The guest asks, reads, shows the picture, hears of the revoke, and fails
/// itself unless its next present is refused. Home answers and keeps each step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_uses_home_across_the_two_ends() {
    let provider = joined();
    let seen = Arc::new(Mutex::new(Vec::new()));
    provider.set_bus_hostcall_async(picture_bridge(seen.clone()));
    let handle = started(&provider, true, journey()).await;
    let mut run = within(provider.start_resident(&handle)).await.unwrap();
    let shown = tokio::select! {
        shown = frame(&provider, &handle.id) => shown,
        end = run.ended() => panic!("ended early: {end:?} after {:?}", seen.lock().unwrap()),
    };
    assert!(matches!(&shown.nodes[..], [Block::Image { grant, empty: false, .. }] if grant == "g"));
    assert!(provider.guest_holds_grant(&handle.id, "g").await);
    // The provider compiled and ran nothing itself.
    assert_eq!(provider.threads_live.load(Ordering::Acquire), 0);
    provider
        .deliver_grant_revoked(&handle.id, "g")
        .await
        .unwrap();
    // The picture is an empty place at once, and the guest hears of it. Its
    // next present names the ended grant, so Home refuses that one.
    let left = frame(&provider, &handle.id).await;
    assert!(matches!(
        &left.nodes[..],
        [Block::Image { empty: true, .. }]
    ));
    within(provider.stop(&handle)).await.unwrap();
    assert!(matches!(
        within(run.ended()).await,
        ActivationOutcome::Returned | ActivationOutcome::Stopped
    ));
    assert!(provider.status(&handle).await.is_err());
    assert!(provider
        .read_v2_frame(Some("person"), &handle.id.0)
        .await
        .is_none());
    let seen = seen.lock().unwrap();
    let kinds: Vec<_> = seen.iter().map(|call| call[2].as_str().unwrap()).collect();
    assert_eq!(kinds[0], "request_capability");
    assert!(seen
        .iter()
        .all(|call| call[0] == handle.id.0.as_str() && call[1] == "person"));
}

/// A grant that Home gave just before everything was revoked reaches the
/// worker after that revoke. The guest does not get it, so it never reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grant_overtaken_by_a_revoke_of_everything_is_not_held() {
    let provider = ComponentProvider::in_workers(Arc::new(|_, _| {
        Box::pin(async {
            let start: WorkerStart = Box::new(|job| Box::pin(join_ends_with(job, false, true)));
            Ok(start)
        })
    }));
    let seen = Arc::new(Mutex::new(Vec::new()));
    provider.set_bus_hostcall_async(picture_bridge(seen.clone()));
    let handle = started(&provider, true, journey()).await;
    let mut run = within(provider.start_resident(&handle)).await.unwrap();
    let end = tokio::select! {
        _ = frame(&provider, &handle.id) => panic!("the guest used a revoked grant"),
        end = run.ended() => end,
    };
    let seen = seen.lock().unwrap();
    let kinds: Vec<_> = seen.iter().map(|call| call[2].as_str().unwrap()).collect();
    assert_eq!(kinds, ["request_capability"], "{end:?}");
}

/// The app hears of the stop itself. It hears no refusal from Home before, which
/// it would take for a failure and name as the reason of its own end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_ends_a_guest_that_waits_for_an_answer() {
    let provider = joined();
    let waits = Arc::new(tokio::sync::Notify::new());
    let home_asked = waits.clone();
    provider.set_bus_hostcall_async(Arc::new(move |_, _, _| {
        home_asked.notify_one();
        Box::pin(std::future::pending())
    }));
    let handle = started(&provider, true, journey()).await;
    let mut run = within(provider.start_resident(&handle)).await.unwrap();
    within(waits.notified()).await;
    let asked = Instant::now();
    within(provider.stop(&handle)).await.unwrap();
    assert!(asked.elapsed() < Duration::from_secs(2));
    let end = within(run.ended()).await;
    assert!(
        matches!(
            end,
            ActivationOutcome::Stopped | ActivationOutcome::InterruptedAtStopDeadline
        ),
        "{end:?}"
    );
}

/// What Home has asked its worker by the time it wakes the app's open calls.
struct Refused {
    stop: Mutex<oneshot::Receiver<tokio::time::Instant>>,
    asked: OnceLock<bool>,
}

impl std::task::Wake for Refused {
    fn wake(self: Arc<Self>) {
        let asked = self.stop.lock().unwrap().try_recv().is_ok();
        let _ = self.asked.set(asked);
    }
}

/// Home sends the stop before it refuses the calls the app has open. An app
/// that ends on such a refusal then has a worker that knows of the stop.
#[tokio::test]
async fn home_asks_for_a_stop_before_it_refuses_the_open_calls() {
    let slot = Arc::new(Mutex::new(None));
    let taken = slot.clone();
    let provider = ComponentProvider::in_workers(Arc::new(move |_, _| {
        let taken = taken.clone();
        Box::pin(async move {
            let start: WorkerStart = Box::new(move |job| {
                Box::pin(async move {
                    let (end, ended) = oneshot::channel();
                    *taken.lock().unwrap() = Some((job.stop, end));
                    let _ = job.ready.send(());
                    ended.await.unwrap();
                    Ok(Outcome::Stopped)
                })
            });
            Ok(start)
        })
    }));
    let app = started(&provider, true, b"app".to_vec()).await;
    let _run = within(provider.start_resident(&app)).await.unwrap();
    let (stop, end) = slot.lock().unwrap().take().unwrap();
    let refused = Arc::new(Refused {
        stop: Mutex::new(stop),
        asked: OnceLock::new(),
    });
    let wake = provider.instances.read().await[&app.id].wake.clone();
    let mut open_call = std::pin::pin!(wake.notified());
    let waker = std::task::Waker::from(refused.clone());
    let mut context = std::task::Context::from_waker(&waker);
    assert!(open_call.as_mut().poll(&mut context).is_pending());

    let worker = async { end.send(()).unwrap() };
    within(async { tokio::join!(biased; provider.stop(&app), worker) })
        .await
        .0
        .unwrap();
    assert_eq!(refused.asked.get(), Some(&true), "refused before the stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_v1_guest_uses_home_across_the_two_ends() {
    for sealed in [false, true] {
        let provider = joined();
        let lines = Arc::new(AtomicUsize::new(0));
        let count = lines.clone();
        provider.set_bus_hostcall(Arc::new(move |line, _, _| {
            count.fetch_add(1, Ordering::Relaxed);
            let request: serde_json::Value = serde_json::from_str(line).unwrap();
            Ok(
                json!({"id": request["id"], "response": {"type": "error", "code": "denied",
                "message": "refused by the test bridge"}})
                .to_string(),
            )
        }));
        let bytes = include_bytes!(
            "../../../../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"
        );
        let handle = provider
            .load_checked(bytes.to_vec(), manifest(false), sealed)
            .await
            .unwrap();
        let agent = format!("agent:v2:{}", "0".repeat(32));
        provider.set_bridge_principal(&handle.id, Some(agent)).await;
        let end = within(provider.start(&handle)).await;
        // A sealed guest's calls stop before any bridge, as they always did.
        assert_eq!(lines.load(Ordering::Relaxed) > 0, !sealed, "{end:?}");
        assert!(provider.status(&handle).await.is_err());
    }
}

type Home = (WorkerBus, mpsc::UnboundedSender<Event>, watch::Sender<u64>);

fn home(state: ComponentState) -> Home {
    home_of(true, state)
}

fn home_of(v2: bool, state: ComponentState) -> Home {
    home_with(Arc::default(), v2, state)
}

fn home_with(share: Arc<Share>, v2: bool, state: ComponentState) -> Home {
    let (sender, receiver) = mpsc::unbounded_channel();
    let revoked = watch::Sender::new(0);
    let manifest = manifest(v2);
    let bus = WorkerBus::new(state, &manifest, share, receiver, revoked.subscribe());
    (bus, sender, revoked)
}

fn state() -> ComponentState {
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    state.async_hostcall = Some(picture_bridge(Arc::default()));
    state
}

async fn asked(bus: &mut WorkerBus, id: u64, ask: Ask<Block>, bytes: &[u8]) -> (Answer, Vec<u8>) {
    let message = pack(&FromWorker::Ask { id, ask }, bytes).unwrap();
    let reply = bus.receive(message).unwrap().expect("a call").await;
    let (
        FromHome::Answer {
            id: answered,
            answer,
        },
        bytes,
    ) = unpack(reply.message).unwrap()
    else {
        panic!("not an answer");
    };
    assert_eq!(answered, id);
    (answer, bytes)
}

fn why(answer: &Answer) -> Refusal {
    match answer {
        Answer::Refused { why, .. } => *why,
        other => panic!("not refused: {other:?}"),
    }
}

/// A worker taken over by its guest can still only ask. Home refuses what the
/// app was never given, whatever the worker claims.
#[tokio::test]
async fn home_refuses_what_a_hostile_worker_claims() {
    let picture = || Ask::Present {
        blocks: vec![Block::image("stolen", "localhost://Users/other/secret.png")],
    };
    let read = |grant: Option<&str>| Ask::Invoke {
        resource: "localhost://Users/other/secret.png".into(),
        operation: "read".into(),
        grant: grant.map(str::to_owned),
        streamed: false,
    };
    let (mut bus, _events, _revoked) = home(state());
    let (answer, _) = asked(&mut bus, 1, picture(), &[]).await;
    assert_eq!(why(&answer), Refusal::Denied);
    let (answer, _) = asked(&mut bus, 2, read(None), br#"{"max_bytes":16}"#).await;
    assert_eq!(why(&answer), Refusal::Denied);
    let (mut bus, _events, _revoked) = home_of(false, state());
    let (answer, _) = asked(&mut bus, 1, Ask::Line {}, b"{}").await;
    assert_eq!(why(&answer), Refusal::Unavailable);

    for (v2, ask) in [
        (true, picture()),
        (true, read(Some("g"))),
        (false, Ask::Line {}),
    ] {
        let mut sealed = state();
        sealed.sealed = true;
        let (mut bus, _events, _revoked) = home_of(v2, sealed);
        let (answer, _) = asked(&mut bus, 1, ask, br#"{"max_bytes":16}"#).await;
        assert_eq!(why(&answer), Refusal::Denied);
    }

    // The other bus's calls are a breach. A v1 line would pass by the grants.
    for (v2, ask) in [
        (true, Ask::Line {}),
        (false, picture()),
        (false, read(Some("g"))),
    ] {
        let (mut bus, _events, _revoked) = home_of(v2, state());
        let message = pack(&FromWorker::Ask { id: 1, ask }, b"{}").unwrap();
        assert!(bus.receive(message).is_err());
    }

    // A protocol breach ends the process: a call id used twice, and a
    // selector the app was never sent.
    let (mut bus, _events, _revoked) = home(state());
    let _ = asked(&mut bus, 5, picture(), &[]).await;
    let again = pack(
        &FromWorker::Ask {
            id: 5,
            ask: picture(),
        },
        &[],
    )
    .unwrap();
    assert!(bus.receive(again).is_err());
    let read = pack(&FromWorker::<Block>::SelectorRead {}, &[]).unwrap();
    assert!(bus.receive(read).is_err());
    // The same line passes without the field nobody knows.
    let (mut bus, _events, _revoked) = home_of(false, state());
    for (id, line, known) in [(1, "{}", true), (2, r#"{"extra":1}"#, false)] {
        let json = format!(r#"{{"ask":{{"id":{id},"ask":{{"line":{line}}}}}}}"#);
        let mut message = (json.len() as u32).to_be_bytes().to_vec();
        message.extend(json.as_bytes());
        assert_eq!(bus.receive(message).is_ok(), known, "{json}");
    }
}

/// The largest read takes the whole budget, and an old-style answer carries it
/// in base64. Both pass between the two ends as they do in one process.
#[tokio::test]
async fn the_largest_read_reaches_the_bridge() {
    let largest = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
    let note = "localhost://Users/self/large.bin";
    let mut state = state();
    state.grants.lock().unwrap().hold("g", note, "read");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    state.async_hostcall = Some(Arc::new(move |_, _, _| {
        count.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Err("seen".to_string()) })
    }));
    let mut old = self::state();
    old.hostcall = Some(Arc::new(move |_, _, _| {
        Ok("A".repeat(largest.div_ceil(3) * 4))
    }));
    let (mut bus, _events, _revoked) = home(state);
    let read = Ask::Invoke {
        resource: note.into(),
        operation: "read".into(),
        grant: Some("g".into()),
        streamed: false,
    };
    let params = json!({ "max_bytes": largest }).to_string();
    let (answer, _) = asked(&mut bus, 1, read, params.as_bytes()).await;
    assert_eq!(calls.load(Ordering::Relaxed), 1, "{answer:?}");
    let (mut bus, _events, _revoked) = home_of(false, old);
    let (answer, bytes) = asked(&mut bus, 1, Ask::Line {}, b"{}").await;
    assert!(matches!(answer, Answer::Line {}), "{answer:?}");
    assert_eq!(bytes.len(), largest.div_ceil(3) * 4);
}

/// One person's apps share one room for answers that nobody has read. Another
/// person's app is not touched, and a read answer gives its room back.
#[tokio::test]
async fn unread_answers_are_counted_for_each_person() {
    const LARGE: usize = 20 * 1024 * 1024;
    let host = HostState::new();
    let (person, other) = (host.share(Some("person".into())), host.share(None));
    assert!(Arc::ptr_eq(&person, &host.share(Some("person".into()))));
    assert!(!Arc::ptr_eq(&person, &other));
    let ask = |share: &Arc<Share>| {
        let mut state = state();
        state.hostcall = Some(Arc::new(|_, _, _| Ok("A".repeat(LARGE))));
        let (mut bus, _events, _revoked) = home_with(share.clone(), false, state);
        let ask = Ask::<Block>::Line {};
        let message = pack(&FromWorker::Ask { id: 1, ask }, b"{}").unwrap();
        bus.receive(message).unwrap().expect("a call")
    };
    let mut unread = vec![];
    for _ in 0..3 {
        unread.push(ask(&person).await);
        assert!(unread.last().unwrap().message.len() > LARGE);
    }
    let refused = ask(&person).await.message;
    assert!(refused.len() <= SHORT);
    let (FromHome::Answer { answer, .. }, _) = unpack(refused).unwrap() else {
        panic!("not an answer");
    };
    assert_eq!(why(&answer), Refusal::Unavailable);
    assert!(ask(&other).await.message.len() > LARGE);
    unread.pop();
    assert!(ask(&person).await.message.len() > LARGE);
}

/// A bridge call that does not return keeps its thread, whatever becomes of the
/// app. One person can hold only so many, also after their last app has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_v1_calls_are_limited_for_each_person_also_after_their_app_ended() {
    let host = HostState::new();
    let share = || host.share(Some("person".into()));
    let open = Arc::new(AtomicBool::new(false));
    let ask = || {
        let mut state = state();
        let open = open.clone();
        state.hostcall = Some(Arc::new(move |_, _, _| {
            while !open.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(String::new())
        }));
        let (mut bus, _events, _revoked) = home_with(share(), false, state);
        let ask = Ask::<Block>::Line {};
        let message = pack(&FromWorker::Ask { id: 1, ask }, b"{}").unwrap();
        bus.receive(message).unwrap().expect("a call")
    };
    for _ in 0..OPEN_LINES {
        let mut call = ask();
        let waiting = std::future::poll_fn(|cx| std::task::Poll::Ready(call.as_mut().poll(cx)));
        assert!(waiting.await.is_pending());
        // The app ends here. Its thread waits on.
    }
    let (FromHome::Answer { answer, .. }, _) = unpack(ask().await.message).unwrap() else {
        panic!("not an answer");
    };
    assert_eq!(why(&answer), Refusal::Unavailable);
    open.store(true, Ordering::Release);
    within(async {
        while share().lines.available_permits() < OPEN_LINES {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// A person has 30 seconds to answer an app's question. The app hears that
/// answer, or that nobody answered, and not that Home was too slow.
#[tokio::test]
async fn a_v1_app_waits_as_long_as_a_person_may_take_to_answer() {
    let (answer, person) = std::sync::mpsc::channel::<String>();
    let person = Mutex::new(person);
    let mut state = state();
    state.hostcall = Some(Arc::new(move |_, _, _| {
        Ok(person.lock().unwrap().recv().unwrap())
    }));
    let (mut bus, _events, _revoked) = home_of(false, state);
    let ask = Ask::<Block>::Line {};
    let message = pack(&FromWorker::Ask { id: 1, ask }, b"{}").unwrap();
    let mut call = bus.receive(message).unwrap().expect("a call");
    let waits = std::future::poll_fn(|cx| std::task::Poll::Ready(call.as_mut().poll(cx)));
    assert!(waits.await.is_pending());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    let waits = std::future::poll_fn(|cx| std::task::Poll::Ready(call.as_mut().poll(cx)));
    assert!(
        waits.await.is_pending(),
        "Home gave up before the person's time was over"
    );
    tokio::time::resume();
    answer.send("nobody answered".into()).unwrap();
    let (FromHome::Answer { answer, .. }, bytes) = unpack(within(call).await.message).unwrap()
    else {
        panic!("not an answer");
    };
    assert!(matches!(answer, Answer::Line {}), "{answer:?}");
    assert_eq!(bytes, b"nobody answered");
}

/// A v1 answer may be large and has no read hold, so it is counted: a worker
/// that never reads one cannot ask for a third.
#[tokio::test]
async fn a_v1_worker_cannot_collect_unread_answers() {
    let (mut bus, _events, _revoked) = home_of(false, state());
    let mut ask = |id| {
        let ask = Ask::<Block>::Line {};
        bus.receive(pack(&FromWorker::Ask { id, ask }, b"{}").unwrap())
    };
    let first = ask(1).unwrap().unwrap().await;
    let second = ask(2).unwrap().unwrap().await;
    assert!(ask(3).is_err());
    drop((first, second));
    assert!(ask(4).is_ok());
}

/// Home answers after its own deadline even when the guest has gone on. That
/// late answer ends nothing, and an answer nobody asked for ends the worker.
#[tokio::test]
async fn a_late_answer_is_dropped_and_an_unknown_one_is_fatal() {
    let start = home(state()).0.start_message().unwrap();
    let port = AppPort::new(start, |_| {}).unwrap();
    let answer = |id| {
        let answer = Answer::Presented {};
        pack(&FromHome::Answer { id, answer }, &[]).unwrap()
    };
    let (_, waiting) = port.begin(Ask::Line {}, b"{}").unwrap();
    drop(waiting);
    port.receive(answer(1)).unwrap();
    assert!(port.receive(answer(1)).is_err());
    assert!(port.receive(answer(9)).is_err());

    let open: Vec<_> = (0..MAX_CALLS)
        .map(|_| port.begin(Ask::Line {}, b"{}").unwrap())
        .collect();
    let (why, _) = port.begin(Ask::Line {}, b"{}").unwrap_err();
    assert_eq!(why, Refusal::Unavailable);
    // A call over the limit is refused to the guest. The worker lives on.
    drop(open);
    port.close();
    let (why, _) = port.begin(Ask::Line {}, b"{}").unwrap_err();
    assert_eq!(why, Refusal::Denied);

    let start = home(state()).0.start_message().unwrap();
    let port = AppPort::new(start, |_| panic!("an oversized call was sent")).unwrap();
    let huge = vec![0; elastos_common::worker_load::app::MAX_MESSAGE];
    let (why, _) = port.begin(Ask::Line {}, &huge).unwrap_err();
    assert_eq!(why, Refusal::Invalid);
}

/// A revoke reaches the worker's own book before the guest polls its events,
/// one at a time or all together.
#[tokio::test]
async fn a_revoke_ends_the_workers_hold_before_the_guest_polls() {
    let (mut bus, events, revoked) = home(state());
    let port = AppPort::new(bus.start_message().unwrap(), |_| {}).unwrap();
    let held = |grant: &str| {
        let book = port.grants.lock().unwrap();
        !book.blocks_presented_image(grant)
    };
    for grant in ["one", "two", "three"] {
        let mut book = port.grants.lock().unwrap();
        assert!(book.hold(grant, "localhost://Users/self/a.png", "read"));
    }
    events.send(Event::GrantRevoked("one".into())).unwrap();
    port.receive(bus.next_event().await).unwrap();
    assert!(!held("one") && held("two") && held("three"));
    revoked.send_modify(|count| *count += 1);
    port.receive(bus.next_event().await).unwrap();
    assert!(!held("two") && !held("three"));
}

/// Home's yes and the person's "revoke all" can both be read before the guest
/// goes on. The guest then holds nothing.
#[tokio::test]
async fn a_revoke_of_all_also_ends_a_grant_the_guest_has_not_taken_up() {
    let (mut bus, _events, revoked) = home(state());
    let port = AppPort::new(bus.start_message().unwrap(), |_| {}).unwrap();
    let engine = ComponentProvider::v2_engine().unwrap();
    for take_back in [true, false] {
        let mut store = wasmtime::Store::new(&engine, state());
        store.set_fuel(1_000_000).unwrap();
        let held = store
            .run_concurrent(async |accessor| {
                let actions = vec!["read".into()];
                let request = port.request(accessor, "identity".into(), actions, String::new());
                tokio::pin!(request);
                let waits = std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(request.as_mut().poll(cx).is_pending())
                });
                assert!(waits.await);
                // Home's words are read while the guest does not run.
                let id = *port.calls.lock().unwrap().open.keys().next().unwrap();
                let answer = Answer::Granted {
                    id: "g".into(),
                    expires_at_ms: None,
                    person_did: Some("did:key:person".into()),
                };
                port.receive(pack(&FromHome::Answer { id, answer }, &[]).unwrap())
                    .unwrap();
                if take_back {
                    revoked.send_modify(|count| *count += 1);
                    port.receive(bus.next_event().await).unwrap();
                }
                request.await
            })
            .await
            .unwrap();
        match held {
            Ok(grant) => assert!(!take_back && grant.id == "g"),
            Err(why) => assert!(take_back && matches!(why, V2BusError::Denied(_)), "{why:?}"),
        }
        assert_eq!(port.grants.lock().unwrap().blocks_read("g"), take_back);
        let person = store.data().launch.principal_did.as_deref();
        assert_eq!(person, (!take_back).then_some("did:key:person"));
    }
}

/// One app that pins messages and holds both grants for them. Its bridge
/// answers `next_event` from `events`, and waits when there is none.
fn messenger(
    seen: Arc<Mutex<Vec<serde_json::Value>>>,
    events: Arc<Mutex<Vec<serde_json::Value>>>,
    waits: Arc<()>,
) -> Home {
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    state.async_hostcall = Some(Arc::new(move |line, _, _| {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        let asked = line["request"].clone();
        seen.lock().unwrap().push(asked.clone());
        let (events, wait) = (events.clone(), waits.clone());
        Box::pin(async move {
            let data = if asked["operation"] == "send" {
                match asked["body"]["body"].as_str().unwrap() {
                    "lost" => return Err("timeout".into()),
                    _ => json!({"message_id": asked["body"]["message_id"]}),
                }
            } else {
                let next = events.lock().unwrap().pop();
                match next {
                    Some(event) => event,
                    None => {
                        let _wait = wait;
                        std::future::pending().await
                    }
                }
            };
            let result = json!({"status": "ok", "data": data});
            let response =
                json!({"type": "resource_result", "uri": "", "operation": "", "result": result});
            Ok(json!({"id": 1, "response": response}).to_string())
        })
    }));
    {
        let mut grants = state.grants.lock().unwrap();
        grants.hold("may-send", MESSAGING_SEND_URI, "message");
        grants.hold("may-read", MESSAGING_NEXT_EVENT_URI, "message");
    }
    let (sender, receiver) = mpsc::unbounded_channel();
    let revoked = watch::Sender::new(0);
    let mut manifest = manifest(true);
    manifest.bus_contract = None;
    manifest.wit_world_sha256 = None;
    for pin in ["elastos:core@0.1", MESSAGING_PIN] {
        let digest = elastos_common::wit_interface_sha256(pin).unwrap();
        manifest.wit_interfaces.insert(pin.into(), digest);
    }
    let bus = WorkerBus::new(
        state,
        &manifest,
        Arc::default(),
        receiver,
        revoked.subscribe(),
    );
    (bus, sender, revoked)
}

fn message_to(to: &str) -> Ask<Block> {
    Ask::SendMessage {
        to: to.into(),
        attachments: Vec::new(),
    }
}

/// Home names a message, not the worker. The app hears the name, also when
/// nobody knows whether the message arrived.
#[tokio::test]
async fn home_names_a_message_and_says_what_became_of_it() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (mut bus, _events, _revoked) = messenger(seen.clone(), Arc::default(), Arc::default());
    let (answer, _) = asked(&mut bus, 1, message_to("bob"), b"hello").await;
    let sent = seen.lock().unwrap().pop().unwrap();
    assert_eq!(
        (&sent["body"]["to"], &sent["body"]["body"]),
        (&json!("bob"), &json!("hello"))
    );
    let named = sent["body"]["message_id"].as_str().unwrap().to_owned();
    assert_eq!(answer, Answer::MessageSent { id: named });

    let (answer, _) = asked(&mut bus, 2, message_to("bob"), b"lost").await;
    let sent = seen.lock().unwrap().pop().unwrap();
    let expected = Answer::MessageRefused {
        why: Undelivered::Timeout,
        message: sent["body"]["message_id"].as_str().unwrap().into(),
    };
    assert_eq!(answer, expected);

    let huge = vec![b'x'; V2_MESSAGING_BODY_MAX + 1];
    for (id, body, why) in [
        (3, &huge[..], Undelivered::PayloadTooLarge),
        (4, b"\xff", Undelivered::Rejected),
    ] {
        let (answer, _) = asked(&mut bus, id, message_to("bob"), body).await;
        assert!(matches!(&answer, Answer::MessageRefused { why: found, .. } if *found == why));
    }
    let gone = |why, message: &str| Answer::MessageRefused {
        why,
        message: message.into(),
    };
    bus.state
        .lock()
        .unwrap()
        .grants
        .lock()
        .unwrap()
        .revoke_all_held();
    let (answer, _) = asked(&mut bus, 5, message_to("bob"), b"hello").await;
    let missing = "missing message capability for send";
    assert_eq!(answer, gone(Undelivered::NoCapability, missing));
    assert!(
        seen.lock().unwrap().is_empty(),
        "a refused message left Home"
    );
}

/// The loan of an event goes to the app with it, and back with its next wait.
/// An app waits once at a time, and a wait it gave up ends in Home.
#[tokio::test]
async fn one_wait_at_a_time_and_a_wait_given_up_ends_in_home() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let event = json!({"kind": "delivered", "message_id": "m", "loan": 7});
    let events = Arc::new(Mutex::new(vec![event.clone()]));
    let waits = Arc::new(());
    let (mut bus, _events, _revoked) = messenger(seen.clone(), events.clone(), waits.clone());
    let next = |finished| Ask::<Block>::NextMessage { finished };
    let (answer, bytes) = asked(&mut bus, 1, next(None), &[]).await;
    assert_eq!(answer, Answer::MessageEvent {});
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        event
    );

    let idle = Arc::strong_count(&waits);
    let ask = |id, ask| pack(&FromWorker::Ask { id, ask }, &[]).unwrap();
    let wait = bus.receive(ask(2, next(Some(7)))).unwrap().unwrap();
    let mut wait = tokio::spawn(wait);
    within(async {
        while seen.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(seen.lock().unwrap()[0]["body"], json!({}));
    assert_eq!(seen.lock().unwrap()[1]["body"], json!({"finished": 7}));
    assert!(Arc::strong_count(&waits) > idle && !wait.is_finished());
    // The worker lets its app wait once. A second wait is a broken worker.
    assert!(bus.receive(ask(3, next(None))).is_err());
    // A number that is not the wait's own changes nothing.
    let gave_up = |id| pack(&FromWorker::<Block>::GaveUp { id }, &[]).unwrap();
    assert!(bus.receive(gave_up(1)).unwrap().is_none());
    assert!(bus.receive(ask(4, next(None))).is_err());
    assert!(bus.receive(gave_up(2)).unwrap().is_none());
    within(&mut wait).await.unwrap();
    assert_eq!(
        Arc::strong_count(&waits),
        idle,
        "Home still waits for an event"
    );
    events.lock().unwrap().push(event);
    let (answer, _) = asked(&mut bus, 5, next(None), &[]).await;
    assert_eq!(answer, Answer::MessageEvent {});
    // It gives up a call once, and only one that it made.
    for id in [2, 1, 6, u64::MAX] {
        assert!(bus.receive(gave_up(id)).is_err(), "{id}");
    }
}

/// A message that arrives after its grant ended stays in Home, for a revoke of
/// one grant and for a revoke of all.
#[tokio::test]
async fn a_message_after_the_end_of_its_grant_stays_in_home() {
    type End = fn(&mut crate::providers::bus2_ui::GrantBook);
    let ends: [(End, bool); 4] = [
        (|_| {}, true),
        (|book| book.revoke("may-send"), true),
        (|book| book.revoke("may-read"), false),
        (|book| book.revoke_all_held(), false),
    ];
    for (end, delivered) in ends {
        let (mut bus, _events, _revoked) = messenger(Arc::default(), Arc::default(), Arc::new(()));
        let arrived = Arc::new(tokio::sync::Notify::new());
        let asked = Arc::new(tokio::sync::Notify::new());
        let (arrives, asks) = (arrived.clone(), asked.clone());
        bus.state.lock().unwrap().async_hostcall = Some(Arc::new(move |_, _, _| {
            let (arrives, asks) = (arrives.clone(), asks.clone());
            Box::pin(async move {
                asks.notify_one();
                arrives.notified().await;
                let event = json!({"kind": "delivered", "message_id": "m", "loan": 7});
                let result = json!({"status": "ok", "data": event});
                let response = json!({"type": "resource_result", "uri": "", "operation": "",
                    "result": result});
                Ok(json!({"id": 1, "response": response}).to_string())
            })
        }));
        let ask = Ask::<Block>::NextMessage { finished: None };
        let ask = pack(&FromWorker::Ask { id: 1, ask }, &[]).unwrap();
        let wait = tokio::spawn(bus.receive(ask).unwrap().unwrap());
        within(asked.notified()).await;
        end(&mut bus.state.lock().unwrap().grants.lock().unwrap());
        arrived.notify_one();
        let reply = within(wait).await.unwrap();
        let (FromHome::Answer { answer, .. }, bytes) = unpack(reply.message).unwrap() else {
            panic!("not an answer");
        };
        if delivered {
            assert_eq!(answer, Answer::MessageEvent {});
            continue;
        }
        let refused = Answer::MessageRefused {
            why: Undelivered::NoCapability,
            message: "the grant is closed".into(),
        };
        assert_eq!((answer, bytes), (refused, Vec::new()));
    }
}

/// The worker tells Home once that nobody waits, and only then.
#[tokio::test]
async fn a_worker_says_when_its_app_gave_up_a_wait() {
    let start = home(state()).0.start_message().unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let port = AppPort::new(start, {
        let sent = sent.clone();
        move |message| sent.lock().unwrap().push(message)
    })
    .unwrap();
    drop(GiveUp {
        port: &port,
        id: None,
    });
    assert!(sent.lock().unwrap().is_empty());
    drop(GiveUp {
        port: &port,
        id: Some(4),
    });
    let message = sent.lock().unwrap().pop().unwrap();
    let (message, _): (FromWorker<Block>, _) = unpack(message).unwrap();
    assert_eq!(message, FromWorker::GaveUp { id: 4 });
}

/// The worker links messages only to an app that pins them. A worker that asks
/// for them anyway is broken.
#[tokio::test]
async fn messages_need_their_pin_in_home_too() {
    for ask in [message_to("bob"), Ask::NextMessage { finished: None }] {
        let (mut bus, _events, _revoked) = home(state());
        let message = pack(&FromWorker::Ask { id: 1, ask }, b"hello").unwrap();
        assert!(bus.receive(message).is_err());
    }
}

/// A paid app gets Home's answer across the two ends, whole, and judges it by
/// itself. It names only its challenge. A test build has too little fuel for a
/// signature check, so this proof lasts too long, which the app refuses first.
/// The installed test of paid apps has the signature.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paid_app_checks_homes_proof_across_the_two_ends() {
    let app = include_bytes!(
        "../../../../../tests/fixtures/components/bus-v2-paid/bus-v2-paid.component.wasm"
    );
    let manifest: CapsuleManifest = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/components/bus-v2-paid/capsule.json"
    ))
    .unwrap();
    let home_did = "did:key:home".to_string();
    for held in [true, false] {
        let provider = joined_and(true);
        let did = home_did.clone();
        provider.set_bus_hostcall_async(Arc::new(move |line, capsule, _| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(line["request"]["type"], "access_proof");
            let proof = elastos_common::AccessProof {
                item_id: "local-test:0xabababababababababababababababababababab:7".into(),
                holder_did: "did:key:holder".into(),
                block: 1,
                session: capsule.to_owned(),
                expires_at: 1_061,
                signer_did: did.clone(),
                nonce: serde_json::from_value(line["request"]["nonce"].clone()).unwrap(),
            };
            let response = match held {
                true => json!({"type": "ok", "data": {"checked_at": 1_000, "proof": proof,
                    "signature": vec![9; 64]}}),
                false => json!({"type": "error", "code": "access_denied", "message": "not yours"}),
            };
            let answer = json!({"id": 1, "response": response}).to_string();
            Box::pin(async move { Ok(answer) })
        }));
        let handle = provider
            .load_admitted(app.to_vec(), manifest.clone())
            .await
            .unwrap();
        provider
            .set_bridge_principal(&handle.id, Some("person".into()))
            .await;
        provider
            .set_launch_context(&handle.id, None, Some(home_did.clone()), None, false)
            .await
            .unwrap();
        provider
            .set_launch_holder(&handle.id, "did:key:holder".into())
            .await;
        provider
            .set_activation_order(&handle.id, Arc::default())
            .await;
        let mut run = within(provider.start_resident(&handle)).await.unwrap();
        let expected = match held {
            true => "Locked: access proof lasts too long",
            false => "Locked: refused: not yours",
        };
        let shown = tokio::select! {
            shown = frame(&provider, &handle.id) => shown,
            end = run.ended() => panic!("ended early: {end:?}"),
        };
        assert_eq!(shown.nodes[0], Block::text(expected));
        within(provider.stop(&handle)).await.unwrap();
    }
}

/// The worker links the proof only to an app that names a paid item. A worker
/// that asks for one anyway is broken.
#[tokio::test]
async fn a_proof_needs_a_paid_app_in_home_too() {
    let message = || {
        let ask = Ask::<Block>::AccessProof { nonce: vec![1; 32] };
        pack(&FromWorker::Ask { id: 1, ask }, &[]).unwrap()
    };
    let (mut bus, _events, _revoked) = home(state());
    assert!(bus.receive(message()).is_err());
    let mut paid = state();
    paid.paid = true;
    let (mut bus, _events, _revoked) = home(paid);
    assert!(bus.receive(message()).is_ok());
}

/// The check before an install uses the same worker as a launch. It says
/// whether the app opens, asks Home for nothing, and leaves nothing behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_is_tried_in_a_worker_before_its_install() {
    let provider = Arc::new(joined());
    provider.set_bus_hostcall_async(Arc::new(|line, _, _| panic!("asked Home: {line}")));
    within(
        provider
            .clone()
            .check_startable(journey(), manifest(true), None),
    )
    .await
    .unwrap();
    let broken = b"not an app".to_vec();
    let refused = within(
        provider
            .clone()
            .check_startable(broken, manifest(true), None),
    )
    .await;
    let why = refused.unwrap_err().to_string();
    assert!(why.contains("could not be compiled"), "{why}");
    assert_eq!(provider.testing_held().await, (0, 0));
}

#[test]
fn an_apps_process_cannot_name_a_picture_or_its_file() {
    let present = |more: serde_json::Value| {
        let mut surface = json!({"grant": "shared-file:1", "alt": "Photo"});
        let fields = surface.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        let blocks = json!([{ "MediaSurface": surface }]);
        let ask = json!({"ask": {"id": 1, "ask": {"present": {"blocks": blocks}}}});
        unpack::<FromWorker<Block>>(pack(&ask, &[]).unwrap())
    };
    assert!(present(json!({})).is_ok());
    for named in [
        json!({"media": null}),
        json!({"media": {"mime": "image/png", "size": [1, 1], "bytes": ""}}),
        json!({"resource": "localhost://Users/self/Documents/photo"}),
    ] {
        assert!(present(named.clone()).is_err(), "{named}");
    }
}

#[test]
fn an_apps_process_holds_a_picked_file_until_home_ends_it() {
    let start = pack(&FromHome::Start(AppContext::default()), &[]).unwrap();
    let port = AppPort::new(start, |_| {}).unwrap();
    let name = "shared-file:1";
    let tell = |input| {
        let event = pack(&FromHome::Event(input), &[]).unwrap();
        port.receive(event).unwrap();
        port.grants.lock().unwrap().blocks_read(name)
    };
    assert!(tell(Input::Cancelled("open".into())));
    assert!(!tell(Input::FilePicked("open".into(), name.into())));
    assert!(tell(Input::GrantRevoked(name.into())));
}
