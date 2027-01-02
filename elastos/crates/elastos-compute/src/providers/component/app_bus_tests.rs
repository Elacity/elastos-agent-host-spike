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
    // What came for the app while it rested.
    let mut kept = Vec::new();
    loop {
        let (turns, events) = job.bus.starts();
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
                if job.bus.at_rest() {
                    kept.push(message);
                    job.bus.wants_a_turn();
                } else {
                    port.receive(message).unwrap();
                }
            }
            turn = turns.next(), if !stopping => {
                port.receive(turn.unwrap()).unwrap();
                if !job.bus.at_rest() {
                    for message in kept.drain(..) {
                        port.receive(message).unwrap();
                    }
                }
            }
            event = events.next(), if !stopping && kept.is_empty() => {
                if job.bus.at_rest() {
                    kept.push(event);
                    job.bus.wants_a_turn();
                } else {
                    port.receive(event).unwrap();
                }
            }
            _ = &mut job.stop, if !stopping => {
                stopping = true;
                for event in kept.drain(..).chain(job.bus.queued_events()) {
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
        elastos_common::name_app_interfaces(&mut manifest);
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

type Home = (WorkerBus, mpsc::UnboundedSender<Told>, watch::Sender<u64>);

fn home(state: ComponentState) -> Home {
    home_of(true, state)
}

pub(in super::super) fn home_of(v2: bool, state: ComponentState) -> Home {
    home_with(Arc::default(), v2, state)
}

fn home_with(share: Arc<Share>, v2: bool, state: ComponentState) -> Home {
    let (sender, receiver) = mpsc::unbounded_channel();
    let revoked = watch::Sender::new(0);
    let manifest = manifest(v2);
    let bus = WorkerBus::new(state, &manifest, share, receiver, revoked.subscribe(), None);
    (bus, sender, revoked)
}

fn state() -> ComponentState {
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    state.async_hostcall = Some(picture_bridge(Arc::default()));
    state
}

pub(in super::super) async fn asked(
    bus: &mut WorkerBus,
    id: u64,
    ask: Ask<Block>,
    bytes: &[u8],
) -> (Answer, Vec<u8>) {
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

/// One app that reads none of its answers waits for itself. The room that is
/// left takes the largest answer to another app of the same person.
#[tokio::test]
async fn one_app_leaves_room_for_the_answers_of_the_others() {
    const LARGE: usize = MAX_MESSAGE - 1024;
    let share: Arc<Share> = Arc::default();
    let app = || {
        let mut state = state();
        state.hostcall = Some(Arc::new(|_, _, _| Ok("A".repeat(LARGE))));
        home_with(share.clone(), false, state)
    };
    let ask = |bus: &mut WorkerBus, id| {
        let ask = Ask::<Block>::Line {};
        let message = pack(&FromWorker::Ask { id, ask }, b"{}").unwrap();
        bus.receive(message).unwrap().expect("a call")
    };
    let (mut greedy, mut other) = (app(), app());
    let unread = ask(&mut greedy.0, 1).await;
    assert!(unread.message.len() > LARGE);
    let mut second = ask(&mut greedy.0, 2);
    let early = tokio::time::timeout(Duration::from_millis(300), &mut second).await;
    assert!(early.is_err(), "one app took the room of the others");
    assert!(ask(&mut other.0, 1).await.message.len() > LARGE);
    // It is not refused: its next answer comes when it has read the first.
    drop(unread);
    assert!(within(second).await.message.len() > LARGE);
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
        let answer = Answer::Presented { revision: 1 };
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
    events
        .send(Event::GrantRevoked("one".into()).into())
        .unwrap();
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
        let digest = super::super::tests::earlier_digest(pin);
        manifest.wit_interfaces.insert(pin.into(), digest);
    }
    let bus = WorkerBus::new(
        state,
        &manifest,
        Arc::default(),
        receiver,
        revoked.subscribe(),
        None,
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

/// Home alone ends the wait for a person: when it needs a little longer than its
/// 30 s, the answer still reaches the app, and the call is not cut off, which
/// would take the question out of Inbox. An app that drops its call ends it.
#[tokio::test(start_paused = true)]
async fn a_question_to_a_person_ends_with_home_or_with_its_app() {
    let open = Arc::new(());
    let held = open.clone();
    let mut state = state();
    state.async_hostcall = Some(Arc::new(move |_, _, _| {
        let held = held.clone();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            drop(held);
            Ok(json!({"id": 1, "response": {
                "type": "error", "code": "timeout", "message": "still waits",
            }})
            .to_string())
        })
    }));
    let (mut bus, _events, _revoked) = home(state);
    let ask = || Ask::<Block>::Request {
        resource: "localhost://Users/self/a.txt".into(),
        actions: vec!["read".into()],
        reason: String::new(),
    };
    let (answer, _) = asked(&mut bus, 1, ask(), &[]).await;
    let still_waits = Answer::Refused {
        why: Refusal::Timeout,
        message: "still waits".into(),
    };
    assert_eq!(answer, still_waits);

    let idle = Arc::strong_count(&open);
    let send = |id| pack(&FromWorker::Ask { id, ask: ask() }, &[]).unwrap();
    let mut calls = Vec::new();
    for id in [2, 3] {
        calls.push(tokio::spawn(bus.receive(send(id)).unwrap().unwrap()));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(Arc::strong_count(&open), idle + 2);
    // The later one first: an app has several questions at a time.
    let gave_up = |id| pack(&FromWorker::<Block>::GaveUp { id }, &[]).unwrap();
    for (id, call) in [(3, calls.pop()), (2, calls.pop())] {
        assert!(bus.receive(gave_up(id)).unwrap().is_none());
        within(call.unwrap()).await.unwrap();
        assert_eq!(Arc::strong_count(&open), idle + id as usize - 2);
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

/// Only a view of Home has the desktop, also when a broken worker asks for it.
/// Home keeps a scene for the person of the view, and takes nothing else.
#[tokio::test]
async fn the_desktop_needs_its_pin_in_home_too() {
    let show = || Ask::ShowDesk {};
    let (mut bus, _events, _revoked) = home(state());
    let message = pack(&FromWorker::Ask { id: 1, ask: show() }, b"{}").unwrap();
    assert!(bus.receive(message).is_err());

    let state = state();
    let desks = state.desks.clone();
    let mut manifest = manifest(true);
    manifest.bus_contract = None;
    manifest.wit_world_sha256 = None;
    for pin in ["elastos:core@0.1", HOME_VIEW_PIN] {
        let digest = super::super::tests::earlier_digest(pin);
        manifest.wit_interfaces.insert(pin.into(), digest);
    }
    let (_events, receiver) = mpsc::unbounded_channel();
    let revoked = watch::Sender::new(0);
    let seen = revoked.subscribe();
    let mut bus = WorkerBus::new(state, &manifest, Arc::default(), receiver, seen, None);
    let scene = elastos_home_desk::Scene {
        page: "tab-1".into(),
        ..Default::default()
    };
    let scene = scene.encode().unwrap();
    let (answer, _) = asked(&mut bus, 1, show(), &scene).await;
    assert_eq!(answer, Answer::Presented { revision: 0 });
    let (answer, _) = asked(&mut bus, 2, show(), b"{\"page\":\"tab-1\"}").await;
    assert!(matches!(answer, Answer::Refused { .. }), "{answer:?}");
    use super::super::desk::DeskRead;
    let read = |person: &str| desks.read(person, "app", "tab-1", 0);
    assert!(matches!(read("person"), DeskRead::Scene { scene: kept, .. } if *kept == scene));
    assert_eq!(read("somebody"), DeskRead::Nothing);
}

/// One app that pins the command set and holds four rights. Its bridge notes
/// each request and gives the next of `answers`.
fn commander(
    seen: Arc<Mutex<Vec<serde_json::Value>>>,
    answers: Vec<HostAnswer>,
    ends_meanwhile: Option<&'static str>,
) -> Home {
    let mut state = ComponentState::new(None, "app".into(), Some("person".into()));
    let answers = Mutex::new(std::collections::VecDeque::from(answers));
    let grants = state.grants.clone();
    state.async_hostcall = Some(Arc::new(move |line, _, _| {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        seen.lock().unwrap().push(line["request"].clone());
        if let Some(grant) = ends_meanwhile {
            grants.lock().unwrap().revoke(grant);
        }
        let answer = answers.lock().unwrap().pop_front().unwrap();
        Box::pin(async move { answer })
    }));
    {
        let mut grants = state.grants.lock().unwrap();
        for (id, resource, action) in [
            ("call-bob", "elastos://voicecall:did:key:z6MkBob", "message"),
            ("mail-bob", "elastos://email:did:key:z6MkBob", "message"),
            ("only-read", "elastos://voicecall:did:key:z6MkBob", "read"),
            ("old-kind", MESSAGING_SEND_URI, "message"),
        ] {
            grants.hold(id, resource, action);
        }
    }
    let (sender, receiver) = mpsc::unbounded_channel();
    let revoked = watch::Sender::new(0);
    let mut manifest = manifest(true);
    manifest.bus_contract = None;
    manifest.wit_world_sha256 = None;
    for pin in ["elastos:core@0.1", command_set::PIN] {
        manifest.wit_interfaces.insert(pin.into(), "0".repeat(64));
    }
    let share = Arc::default();
    let bus = WorkerBus::new(state, &manifest, share, receiver, revoked.subscribe(), None);
    (bus, sender, revoked)
}

fn dial_with(service: command_set::Service, capability: &str) -> Ask<Block> {
    Ask::Command {
        service: Some(service),
        capability: capability.into(),
        command: command_set::Command::Dial {
            to: "did:key:z6MkBob".into(),
            camera: false,
            microphone: true,
        },
    }
}

fn result(result: serde_json::Value) -> HostAnswer {
    let response = json!({"type": "resource_result", "uri": "", "operation": "", "result": result});
    Ok(json!({"id": 1, "response": response}).to_string())
}

fn why_refused(answer: &Answer) -> CommandError {
    match answer {
        Answer::CommandRefused { why, .. } => *why,
        other => panic!("not refused: {other:?}"),
    }
}

/// The right that the app names goes out with the command, and Home looks it
/// up by itself. A right to something else sends nothing.
#[tokio::test]
async fn a_command_leaves_with_the_right_it_names_and_never_without() {
    use command_set::{Command, Frame, MediaCall, Outcome, Service, Track};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = Outcome::Session("s".into());
    let done = Outcome::Done {};
    let ok = |outcome: &Outcome| result(json!({"status": "ok", "data": outcome}));
    let answers = vec![ok(&session), ok(&done)];
    let (mut bus, _events, _revoked) = commander(seen.clone(), answers, None);
    let (answer, _) = asked(&mut bus, 1, dial_with(Service::Voicecall, "call-bob"), &[]).await;
    assert_eq!(answer, Answer::Commanded(session));
    let sent = seen.lock().unwrap().pop().unwrap();
    assert_eq!(sent["type"], "resource_invoke");
    assert_eq!(sent["uri"], "elastos://voicecall:did:key:z6MkBob");
    assert_eq!(
        (&sent["operation"], &sent["token"]),
        (&json!("dial"), &json!("call-bob"))
    );
    assert_eq!(sent["body"]["command"]["dial"]["to"], "did:key:z6MkBob");

    // A frame is no invoke: it has a request of its own.
    let frame = Frame {
        track: Track::Voice,
        position: 3,
        bytes: vec![0, 255],
    };
    let call = MediaCall::Send {
        session: "s".into(),
        frame,
    };
    let ask = Ask::Media {
        capability: "call-bob".into(),
        call: call.clone(),
    };
    let (answer, _) = asked(&mut bus, 2, ask, &[]).await;
    assert_eq!(answer, Answer::Commanded(done));
    let sent = seen.lock().unwrap().pop().unwrap();
    assert_eq!(
        (&sent["type"], &sent["token"]),
        (&json!("media"), &json!("call-bob"))
    );
    assert_eq!(
        serde_json::from_value::<MediaCall>(sent["call"].clone()).unwrap(),
        call
    );

    let mut id = 2;
    for (service, capability) in [
        (Service::Videocall, "call-bob"),
        (Service::Voicecall, "mail-bob"),
        (Service::Voicecall, "only-read"),
        (Service::Messaging, "old-kind"),
        (Service::Voicecall, "never"),
        (Service::Voicecall, ""),
    ] {
        id += 1;
        let (answer, _) = asked(&mut bus, id, dial_with(service, capability), &[]).await;
        assert_eq!(
            why_refused(&answer),
            CommandError::NoCapability,
            "{capability}"
        );
    }
    let email = |attachment: &str| Ask::Command {
        service: Some(Service::Email),
        capability: "mail-bob".into(),
        command: Command::Send {
            to: "did:key:z6MkBob".into(),
            subject: Some("Plan".into()),
            body: String::new(),
            attachments: vec![attachment.into()],
        },
    };
    let (answer, _) = asked(&mut bus, 20, email("localhost://WebSpaces/plan.txt"), &[]).await;
    assert_eq!(why_refused(&answer), CommandError::NoCapability);
    {
        let state = bus.state.lock().unwrap();
        state.grants.lock().unwrap().revoke("call-bob");
    }
    let (answer, _) = asked(&mut bus, 21, dial_with(Service::Voicecall, "call-bob"), &[]).await;
    assert_eq!(why_refused(&answer), CommandError::NoCapability);
    assert!(
        seen.lock().unwrap().is_empty(),
        "a refused command left Home"
    );
}

/// An app asks by a number. What it holds then is the right to the person whom
/// Home names, and nothing when Home names nobody. Falsifier: hold what was asked.
#[tokio::test]
async fn a_right_asked_by_number_is_for_the_person() {
    use command_set::{Outcome, Service};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let grant = |id: &str, resource: Option<&str>| {
        let response = json!({"type": "capability_token", "token": id, "resource": resource});
        Ok(json!({"id": 1, "response": response}).to_string())
    };
    let session = Outcome::Session("s".into());
    let bob = "elastos://voicecall:did:key:z6MkBob";
    let answers = vec![
        grant("by-number", Some(bob)),
        result(json!({"status": "ok", "data": session})),
        grant("by-nobody", None),
        grant("by-self", Some("elastos://voicecall:self")),
    ];
    let (mut bus, _events, _revoked) = commander(seen.clone(), answers, None);
    let request = || Ask::Request {
        resource: "elastos://voicecall:1234-5678".into(),
        actions: vec!["message".into()],
        reason: String::new(),
    };
    let (answer, _) = asked(&mut bus, 1, request(), &[]).await;
    assert!(matches!(&answer, Answer::Granted { id, .. } if id == "by-number"));
    let dial = dial_with(Service::Voicecall, "by-number");
    let (answer, _) = asked(&mut bus, 2, dial, &[]).await;
    assert_eq!(answer, Answer::Commanded(session));
    assert_eq!(seen.lock().unwrap().pop().unwrap()["uri"], bob);
    for (id, grant) in [(3, "by-nobody"), (5, "by-self")] {
        let (answer, _) = asked(&mut bus, id, request(), &[]).await;
        assert!(matches!(answer, Answer::Refused { .. }), "{answer:?}");
        let dial = dial_with(Service::Voicecall, grant);
        let (answer, _) = asked(&mut bus, id + 1, dial, &[]).await;
        assert_eq!(why_refused(&answer), CommandError::NoCapability);
    }
}

/// Whatever goes wrong between here and the module, the app hears one of five.
#[tokio::test]
async fn every_failure_is_one_of_the_five_errors() {
    use command_set::Service;
    let failed = |code: &str| result(json!({"status": "error", "code": code, "message": "why"}));
    let error = json!({"type": "error", "code": "capability_denied", "message": "why"});
    let cases = [
        (failed("unreachable"), CommandError::Unreachable),
        (failed("busy"), CommandError::Busy),
        (failed("rejected"), CommandError::Rejected),
        (failed("no-capability"), CommandError::NoCapability),
        (failed("carrier-offline"), CommandError::CarrierOffline),
        (failed("E_SIP_486"), CommandError::Rejected),
        (failed("unavailable"), CommandError::CarrierOffline),
        (
            result(json!({"status": "ok", "data": {"odd": 1}})),
            CommandError::Rejected,
        ),
        (
            Ok(json!({"id": 1, "response": error}).to_string()),
            CommandError::NoCapability,
        ),
        (Err("timeout".into()), CommandError::Unreachable),
    ];
    let (answers, expected): (Vec<_>, Vec<_>) = cases.into_iter().unzip();
    let (mut bus, _events, _revoked) = commander(Arc::default(), answers, None);
    for (id, expected) in (1..).zip(expected) {
        let ask = dial_with(Service::Voicecall, "call-bob");
        let (answer, _) = asked(&mut bus, id, ask, &[]).await;
        assert_eq!(why_refused(&answer), expected, "{answer:?}");
    }
}

/// What comes after the right has ended does not reach the app.
#[tokio::test]
async fn an_event_after_the_end_of_its_right_stays_in_home() {
    use command_set::{Command, Event, Outcome};
    let event = Outcome::Event {
        number: 1,
        event: Event::Answered("s".into()),
    };
    let next = |id| Ask::Command {
        service: None,
        capability: id,
        command: Command::NextEvent { finished: 0 },
    };
    for (ends, reaches) in [
        (None, true),
        (Some("mail-bob"), true),
        (Some("call-bob"), false),
    ] {
        let answers = vec![result(json!({"status": "ok", "data": event}))];
        let (mut bus, _events, _revoked) = commander(Arc::default(), answers, ends);
        let (answer, _) = asked(&mut bus, 1, next("call-bob".into()), &[]).await;
        match reaches {
            true => assert_eq!(answer, Answer::Commanded(event.clone())),
            false => assert_eq!(why_refused(&answer), CommandError::NoCapability),
        }
    }
}

/// The worker links the command set only to an app that pins it.
#[tokio::test]
async fn commands_need_their_pin_in_home_too() {
    use command_set::{MediaCall, Service};
    let media = Ask::Media {
        capability: "call-bob".into(),
        call: MediaCall::Next {
            session: "s".into(),
        },
    };
    for ask in [dial_with(Service::Voicecall, "call-bob"), media] {
        let (mut bus, _events, _revoked) =
            messenger(Arc::default(), Arc::default(), Arc::default());
        let message = pack(&FromWorker::Ask { id: 1, ask }, &[]).unwrap();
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
        let revision = 0;
        let event = pack(&FromHome::Event { revision, input }, &[]).unwrap();
        port.receive(event).unwrap();
        port.grants.lock().unwrap().blocks_read(name)
    };
    assert!(tell(Input::Cancelled("open".into())));
    assert!(!tell(Input::FilePicked("open".into(), name.into())));
    assert!(tell(Input::GrantRevoked(name.into())));
}

/// The label of the one field that `v2-remembers.wat` shows: all it was given.
async fn shows(provider: &ComponentProvider, app: &CapsuleHandle, label: &str) -> u64 {
    for _ in 0..1000 {
        let frame = frame(provider, &app.id).await;
        let [Block::Composer { spans, .. }] = &frame.nodes[..] else {
            panic!("one field: {:?}", frame.nodes);
        };
        if spans[..] == [crate::providers::bus2_ui::Span::Plain(label.into())] {
            return frame.revision;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{label:?} is not shown");
}

async fn typed(provider: &ComponentProvider, app: &CapsuleHandle, at: u64, text: &str) {
    let sent = provider.submit_v2_frame(Some("person"), &app.id.0, at, "g", text);
    sent.await.unwrap();
}

fn remembers() -> Vec<u8> {
    let text = include_str!("../../../../../tests/fixtures/components/v2-remembers.wat");
    wat::parse_str(text).unwrap()
}

/// Three may run. Seven open, each keeps what was typed into it, and one that
/// rests hears of its stop as any other. The eighth is more than one person may
/// keep, and somebody else's app still opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn more_apps_than_may_run_stay_open_and_remember() {
    let provider = joined().with_resident_cap(3);
    let mut apps = Vec::new();
    for number in 0..7 {
        let app = started(&provider, true, remembers()).await;
        let run = within(provider.start_resident(&app)).await.unwrap();
        let at = shows(&provider, &app, "g").await;
        typed(&provider, &app, at, &format!("text {number}")).await;
        shows(&provider, &app, &format!("text {number}")).await;
        apps.push((app, run));
    }
    let resting = |app: &CapsuleHandle| provider.host_state.places.rests(&app.id);
    assert!(apps.iter().filter(|(app, _)| resting(app)).count() >= 4);
    for (number, (app, _)) in apps.iter().enumerate() {
        let at = shows(&provider, app, &format!("text {number}")).await;
        typed(&provider, app, at, " goes on").await;
        shows(&provider, app, &format!("text {number} goes on")).await;
    }
    let eighth = started(&provider, true, remembers()).await;
    let refused = within(provider.start_resident(&eighth)).await;
    let refused = refused.err().unwrap().to_string();
    assert!(refused.contains("v2 person share"), "{refused}");
    provider
        .set_bridge_principal(&eighth.id, Some("another".into()))
        .await;
    let another = within(provider.start_resident(&eighth)).await.unwrap();

    let at_rest = apps.iter().position(|(app, _)| resting(app)).unwrap();
    let (app, mut run) = apps.swap_remove(at_rest);
    within(provider.stop(&app)).await.unwrap();
    assert!(matches!(
        within(run.ended()).await,
        ActivationOutcome::Returned | ActivationOutcome::Stopped
    ));
    // The rest is not woken by that, and its places are its own.
    for (app, _) in &apps {
        assert_eq!(provider.status(app).await.unwrap(), CapsuleStatus::Running);
    }
    apps.push((eighth, another));
    stop_all(&provider, apps).await;
}

/// A guest here is a thread of this test, so the test waits for its end.
async fn stop_all(provider: &ComponentProvider, apps: Vec<(CapsuleHandle, ResidentActivation)>) {
    for (app, mut run) in apps {
        within(provider.stop(&app)).await.unwrap();
        within(run.ended()).await;
    }
}

/// An app sleeps on its clock and has to rest meanwhile. Its sleep still ends,
/// and it gets a place to go on by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_timer_of_an_app_at_rest_brings_it_back() {
    let provider = joined().with_resident_cap(2);
    let mut open = Vec::new();
    for _ in 0..2 {
        let app = started(&provider, true, remembers()).await;
        let run = within(provider.start_resident(&app)).await.unwrap();
        shows(&provider, &app, "g").await;
        open.push((app, run));
    }
    let sleeper = include_str!("../../../../../tests/fixtures/components/v2-sleep.wat");
    let sleeper = sleeper.replace("i64.const 400 call $sleep", "i64.const 4000 call $sleep");
    let sleeper = started(&provider, true, wat::parse_str(sleeper).unwrap()).await;
    let mut run = within(provider.start_resident(&sleeper)).await.unwrap();
    // Both others are looked at after it, so it is the one that makes room.
    for (app, _) in &open {
        let at = shows(&provider, app, "g").await;
        typed(&provider, app, at, "typed").await;
        shows(&provider, app, "typed").await;
    }
    assert!(provider.host_state.places.rests(&sleeper.id));
    assert!(run.outcome().is_none());
    let end = within(run.ended()).await;
    assert_eq!(end, ActivationOutcome::Returned);
    stop_all(&provider, open).await;
}

/// A call that waits for a person or for news is no work: an app that always
/// asks for news would never rest. Any other call is.
#[test]
fn an_app_that_only_waits_is_not_at_work() {
    let invoke = |resource: &str, operation: &str| Ask::<Block>::Invoke {
        resource: resource.into(),
        operation: operation.into(),
        grant: None,
        streamed: false,
    };
    let request = Ask::Request {
        resource: "localhost://Users/self/note".into(),
        actions: vec!["read".into()],
        reason: String::new(),
    };
    let screen = |call: words::Call| Ask::<Block>::Screen {
        call: serde_json::to_value(call).unwrap(),
    };
    let command = |command: command_set::Command| Ask::<Block>::Command {
        service: None,
        capability: String::new(),
        command,
    };
    for waits in [
        request,
        Ask::NextMessage { finished: None },
        screen(words::Call::NextEvents { wait_ms: 20_000 }),
        command(command_set::Command::NextEvent { finished: 0 }),
        invoke("localhost://people/app/summary", "summary"),
        invoke("localhost://chat/app/news", "news"),
        invoke("elastos://connections/answer/chess.example", "next"),
        invoke("localhost://inspect/submit_agent_plan", "submit_agent_plan"),
    ] {
        assert!(only_waits(&waits), "{waits:?}");
    }
    for works in [
        screen(words::Call::Badge { count: 1 }),
        command(command_set::Command::Stop {
            session: "a".into(),
        }),
        // Who is in a call hears and speaks.
        Ask::Media {
            capability: String::new(),
            call: command_set::MediaCall::Next {
                session: "a".into(),
            },
        },
        invoke("localhost://chat/app/send", "send"),
        invoke("elastos://connections/answer/chess.example", "answer"),
        invoke("elastos://connections/ask/chess.example", "ask"),
        invoke("localhost://people/app/add", "add"),
        invoke("localhost://object/archive_list", "archive_list"),
        invoke("localhost://model/runs/sha256/ab", "runs_get"),
        Ask::Present { blocks: Vec::new() },
    ] {
        assert!(!only_waits(&works), "{works:?}");
    }
}

/// The process itself knows that its app waits for an answer. It then does not
/// rest, and says so. A wait for a message does not count. After the answer the
/// app rests like any other.
#[test]
fn an_apps_process_does_not_rest_over_an_open_call() {
    let said = Arc::new(Mutex::new(Vec::new()));
    let start = pack(&FromHome::Start(AppContext::default()), &[]).unwrap();
    let port = AppPort::new(start, {
        let said = said.clone();
        move |message| said.lock().unwrap().push(message)
    });
    let port = port.unwrap();
    let told = || -> Vec<FromWorker<Block>> {
        let said = std::mem::take(&mut *said.lock().unwrap());
        said.into_iter().map(|it| unpack(it).unwrap().0).collect()
    };
    let tell = |message| port.receive(pack(&message, &[]).unwrap()).unwrap();
    let task = Mutex::new(None::<std::task::Waker>);
    let guest = std::future::poll_fn(|cx| {
        *task.lock().unwrap() = Some(cx.waker().clone());
        std::task::Poll::<()>::Pending
    });
    let mut run = std::pin::pin!(port.hold(Arc::default(), guest));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut poll = || assert!(run.as_mut().poll(&mut cx).is_pending());
    poll();
    let (_, _message) = port
        .begin(Ask::NextMessage { finished: None }, &[])
        .unwrap();
    let (call, _answer) = port
        .begin(Ask::Present { blocks: Vec::new() }, &[])
        .unwrap();
    told();
    tell(FromHome::Rest { now: false });
    poll();
    assert_eq!(told(), [FromWorker::Works {}]);
    let answer = Answer::Presented { revision: 0 };
    tell(FromHome::Answer { id: call, answer });
    task.lock().unwrap().as_ref().unwrap().wake_by_ref();
    poll();
    assert_eq!(told(), [FromWorker::Idle {}]);
    tell(FromHome::Rest { now: false });
    poll();
    assert_eq!(told(), [FromWorker::Rested { holds: 0 }]);
}

/// Home may give a first app less than one app's full share. The process then
/// holds no more than that.
#[tokio::test]
async fn a_start_caps_what_the_app_may_hold() {
    let context = AppContext {
        may: 50 * 1024,
        ..AppContext::default()
    };
    let start = pack(&FromHome::Start(context), &[]).unwrap();
    let port = AppPort::new(start, |_| {}).unwrap();
    let mut memory = crate::providers::fuel_bucket::GuestMemory::default();
    let held = memory.held();
    port.hold(held, async {
        let part = memory.reserve_part(50 * 1024);
        assert!(part.is_some());
        assert!(memory.reserve_part(1).is_none());
        drop(part);
    })
    .await;
}

/// A Home whose Library opens one file for an app.
struct OneFile(String);

impl crate::providers::screen::ScreenHome for OneFile {
    fn spool<'a>(
        &'a self,
        who: &'a crate::providers::screen::Who,
        size: u64,
    ) -> crate::providers::screen::Later<'a, Box<dyn crate::providers::screen::Spool>> {
        crate::providers::screen::BareHome.spool(who, size)
    }

    fn question<'a>(
        &'a self,
        who: &'a crate::providers::screen::Who,
        service: words::Service,
        operation: &'a str,
        params: &'a [u8],
    ) -> crate::providers::screen::Later<'a, crate::providers::screen::Question> {
        crate::providers::screen::BareHome.question(who, service, operation, params)
    }

    fn ask<'a>(
        &'a self,
        _: &'a crate::providers::screen::Who,
        _: words::Service,
        _: &'a str,
        _: Vec<u8>,
        _: Option<serde_json::Value>,
        _: crate::providers::screen::Said,
    ) -> crate::providers::screen::Later<'a, Vec<u8>> {
        Box::pin(async {
            let file = json!({
                "grant": self.0, "name": "cat.png", "size": 8,
                "media_type": "image/png", "may_change": false,
            });
            let resource = "localhost://Users/owner/Pictures/cat.png";
            let opened = json!({ "file": file, "resource": resource });
            Ok(opened.to_string().into_bytes())
        })
    }

    fn keep<'a>(
        &'a self,
        who: &'a crate::providers::screen::Who,
        file: &'a words::NewFile,
        destination: &'a crate::providers::screen::Destination,
        spool: &'a mut dyn crate::providers::screen::Spool,
    ) -> crate::providers::screen::Later<'a, Option<String>> {
        crate::providers::screen::BareHome.keep(who, file, destination, spool)
    }

    fn packed<'a>(
        &'a self,
        who: &'a crate::providers::screen::Who,
        pack: &'a str,
        from: u64,
    ) -> crate::providers::screen::Later<'a, Vec<u8>> {
        crate::providers::screen::BareHome.packed(who, pack, from)
    }

    fn used_in(&self, _: &crate::providers::screen::Who, _: &str) {}

    fn sign_in_ended<'a>(&'a self, sign_in: &'a str) -> crate::providers::screen::Later<'a, bool> {
        crate::providers::screen::BareHome.sign_in_ended(sign_in)
    }
}

/// An app that opened a file with its right to Library has it by a grant of its
/// own. That grant is good for as long as the right is, on every way that an
/// app has to the file, and the picture leaves the screen with the right.
#[tokio::test]
async fn a_file_that_an_app_opened_in_library_ends_with_its_right_to_library() {
    use crate::providers::screen::{AppScreen, Rights, Who};
    let provider = joined();
    let id = CapsuleId::new("gallery");
    let book = Arc::new(Mutex::new(crate::providers::bus2_ui::GrantBook::default()));
    provider.host_state.register_guest(id.clone(), book.clone());
    let library = words::Service::Library.resource();
    let allow = |token: &str| {
        let mut book = book.lock().unwrap();
        book.hold_named(token, &library, "read", None, None)
            .unwrap()
    };
    allow("token of the right");
    let of = |file: &str| format!("localhost://Users/owner/Pictures/{file}.png");
    let hand = |file: &str, by_library| {
        let handed = provider.hand_over_file(&id, file, &of(file), by_library);
        handed.unwrap()
    };
    let (opened, chosen) = (hand("cat", true), hand("dog", false));

    let bridge: BridgeHostcall = Arc::new(|_, _, _| {
        let data = json!({ "content": { "b64": encode_b64(PNG) }, "revision": "r1" });
        let result = json!({ "status": "ok", "data": data });
        let response = json!({ "type": "resource_result", "result": result });
        Ok(json!({ "id": 1, "response": response }).to_string())
    });
    let mut state = ComponentState::new(Some(bridge), id.0.clone(), Some("owner".into()));
    state.grants = book.clone();
    let state = Arc::new(Mutex::new(state));
    let rights: Arc<dyn Rights> = Arc::new(RunRights(state.clone()));
    let who = Who {
        person: Some("owner".into()),
        run: id.0.clone(),
        sign_in: None,
    };
    let screen = AppScreen::new(who, Arc::new(OneFile(opened.clone())));
    let screens = &provider.host_state.screens;
    screens.lock().unwrap().insert(id.clone(), screen.clone());
    let open = words::Call::Ask {
        service: words::Service::Library,
        operation: "open".into(),
    };
    let open = screen.call(&rights, open, b"{}".to_vec()).await;
    open.unwrap();
    let show = words::Call::Present {
        window: 0,
        elements: vec![words::Element {
            id: "cat".into(),
            parent: None,
            shown_on: words::ShownOn::EveryWidth,
            body: words::Body::Image(words::Image {
                source: words::Picture::File(opened.clone()),
                alt: "A cat".into(),
                size: words::Size::Medium,
            }),
        }],
    };
    screen.call(&rights, show, Vec::new()).await.unwrap();
    let shown = words::Picture::File(opened.clone());
    // As an app reads a file with a grant, without its larger screen.
    let reads = async |grant: &str| {
        let request = InvokeRequest {
            resource: crate::providers::bus2_ui::SELECTION.into(),
            operation: "read".into(),
            grant: Some(grant.to_owned()),
            params: Vec::new(),
        };
        let params = br#"{"offset":0,"length":100}"#.to_vec();
        let read = read(&state, request, params, ReadHold::empty(), false).await;
        read.map(|(_, bytes, _)| bytes)
    };
    assert_eq!(reads(&opened).await.unwrap(), PNG);
    assert!(screen.shows_picture(&shown));

    provider.host_state.revoke_grant(&id, "token of the right");
    let refused = reads(&opened).await;
    assert!(matches!(refused, Err(V2BusError::Denied(_))), "{refused:?}");
    assert!(!rights.reads(&opened));
    assert!(!screen.shows_picture(&shown));
    assert!(screen.file_picture(&opened).await.is_err());
    // What the person chose themselves is another right.
    assert_eq!(reads(&chosen).await.unwrap(), PNG);

    // Allowed once more, the app has what it opened.
    allow("token of a new right");
    assert_eq!(reads(&opened).await.unwrap(), PNG);
}

/// A task may call a provider, and that is the same call as `providers.invoke`,
/// with the same rules: a file is read by the name of its grant, in the words
/// of a read, and a right for a connection has calls of its own.
#[tokio::test]
async fn a_task_calls_a_provider_with_the_rules_of_the_general_call() {
    use crate::providers::screen::Rights;
    const FILE: &str = "localhost://Users/owner/Pictures/dog.png";
    const CONNECTED: &str = "elastos://connections/shop/orders";
    let asked = Arc::new(Mutex::new(Vec::new()));
    let bridge: BridgeHostcall = {
        let asked = asked.clone();
        Arc::new(move |line, _, _| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            asked.lock().unwrap().push(line["request"].clone());
            let data = json!({ "content": { "b64": encode_b64(PNG) }, "revision": "r1" });
            let result = json!({ "status": "ok", "data": data });
            let response = json!({ "type": "resource_result", "result": result });
            Ok(json!({ "id": 1, "response": response }).to_string())
        })
    };
    let mut state = ComponentState::new(Some(bridge), "app".into(), Some("owner".into()));
    (state.form, state.connections) = (Form::Handles, true);
    let (file, connected) = {
        let mut book = state.grants.lock().unwrap();
        book.hold_picked("file", "token of the file", FILE);
        let named = book.hold_named("token", CONNECTED, "execute", None, None);
        ("file", named.unwrap())
    };
    let rights = RunRights(Arc::new(Mutex::new(state)));
    let call = async |resource: &str, operation: &str, grant: &str, body: &[u8]| {
        let limit = Duration::from_secs(60);
        let (resource, operation) = (resource.to_owned(), operation.to_owned());
        let grant = Some(grant.to_owned());
        rights
            .invoke(resource, operation, grant, body.to_vec(), limit)
            .await
    };
    let part = br#"{"offset":0,"length":100}"#;
    assert_eq!(call(SELECTION, "read", file, part).await.unwrap(), PNG);
    let line = asked.lock().unwrap().remove(0);
    assert_eq!(
        (&line["uri"], &line["body"]["path"]),
        (&json!(FILE), &json!(FILE))
    );

    let why = async |resource: &str, operation: &str, grant: &str, body: &[u8]| {
        call(resource, operation, grant, body)
            .await
            .unwrap_err()
            .why
    };
    // The app is not told what the file is called, so it cannot call it that.
    assert_eq!(why(FILE, "read", file, part).await, words::Why::Denied);
    // These are words between Home and its bridge.
    let uncounted = br#"{"count_use":false}"#;
    assert_eq!(
        why(SELECTION, "read", file, uncounted).await,
        words::Why::Invalid
    );
    let denied = call(CONNECTED, "list", &connected, b"{}")
        .await
        .unwrap_err();
    assert_eq!(denied, words::Refused::denied(NOT_IN_THE_GENERAL_CALL));
    assert_eq!(*asked.lock().unwrap(), Vec::<serde_json::Value>::new());
}

/// An app with the larger screen holds as many rights in its own process as in
/// Home, so the first ones are as good as the last.
#[test]
fn an_apps_process_holds_as_many_rights_as_home_does() {
    let holds = |pins: Vec<String>, most: usize| {
        let context = AppContext {
            pins,
            ..AppContext::default()
        };
        let start = pack(&FromHome::Start(context), &[]).unwrap();
        let port = AppPort::new(start, |_| {}).unwrap();
        for number in 0..=most {
            let grant = Grant {
                id: format!("right:{number}"),
                resource: format!("elastos://home/{number}"),
                actions: vec!["read".into()],
                expires_at_ms: None,
            };
            port.hold_asked(&grant, 0).unwrap();
        }
        let book = port.grants.lock().unwrap();
        assert!(book.blocks_read("right:0"), "one more than it may hold");
        (1..=most).all(|number| book.holds_unexpired(&format!("right:{number}")))
    };
    assert!(holds(Vec::new(), 32));
    assert!(holds(
        vec![larger::PIN.into()],
        crate::providers::screen::MAX_GRANTS
    ));
}

/// A loop of pictures keeps time by itself: Home takes at most 60 in a second.
/// One that Home did not take comes back at once, so it is no wait, and an app
/// that sends nothing else runs as long as any other app without a call.
#[test]
fn only_a_picture_that_home_took_is_a_wait() {
    let now = Duration::ZERO;
    let taken = |yes| Ok((words::Reply::Yes(yes), Vec::new()));
    assert!(has_waited(true, &taken(true), now));
    assert!(!has_waited(true, &taken(false), now));
    let refused = Err(V2BusError::Invalid("no such surface".into()));
    assert!(!has_waited(true, &refused, now));
    assert!(!has_waited(false, &taken(true), now));
    let long = DEADLINE_TICK * 2;
    assert!(has_waited(true, &refused, long) && has_waited(false, &taken(false), long));
}
