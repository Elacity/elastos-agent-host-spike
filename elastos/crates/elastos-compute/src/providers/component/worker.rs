//! Single-use engine entry for the confined worker.
use super::v2::elastos::bus::types::Event;
use super::{
    ActivationOutcome, ComponentProvider, ComponentState, EngineProfile, Linker, V2End,
    V2RunControl, V2_FUEL_SLICE,
};
use elastos_common::worker_load::{Input, Outcome, Proxy, WorkerLaunch, MAX_CALL_BYTES};
use elastos_common::ElastosError;
use std::collections::HashMap;
use std::io;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex,
};
use tokio::sync::{mpsc, oneshot};
use wasmtime::component::Component;
use wasmtime::Engine;

#[cfg(test)]
std::thread_local! {
    static REFUSE_ENGINE_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Admitted bytes that carry this marker sleep for the v2 stop grace after
/// GuestReady. The confined worker test measures that wait. A normal build
/// leaves `test-hooks` off, so this scan is absent.
#[cfg(feature = "test-hooks")]
pub const STOP_GRACE_MARKER: &[u8] = b"elastos-worker-stop-grace";

fn sealed_state() -> ComponentState {
    let mut state = ComponentState::new(None, String::new(), None);
    state.sealed = true;
    state
}

pub fn run_v1(bytes: Vec<u8>, ready: impl FnOnce()) -> io::Result<Outcome> {
    run_with_state(bytes, ready, sealed_state())
}

/// Only the epoch test executable uses these limits. Its spin cannot end on fuel.
#[cfg(feature = "test-hooks")]
pub fn run_v1_epoch_test(bytes: Vec<u8>, ready: impl FnOnce()) -> io::Result<Outcome> {
    let mut state = sealed_state();
    state.fuel = u64::MAX;
    state.run_deadline = std::time::Duration::from_millis(200);
    run_with_state(bytes, ready, state)
}

fn run_with_state(
    bytes: Vec<u8>,
    ready: impl FnOnce(),
    state: ComponentState,
) -> io::Result<Outcome> {
    let (engine, component) = match guest_bytes(&bytes, false)? {
        GuestBytes::Compiled(engine, component) => (engine, component),
        GuestBytes::Rejected => {
            if exports_lifecycle(&bytes, true, "elastos:bus/lifecycle@2.0.0")? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Outcome::Trapped);
        }
    };
    drop(bytes);
    // The other bus's lifecycle export is a protocol mismatch. The process
    // exits without an Ended record. Any other failed start still sends Ended.
    if component
        .get_export_index(None, "elastos:bus/lifecycle@2.0.0")
        .is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut linker = Linker::new(&engine);
    if linker.instance("elastos:bus/types@1.0.0").is_err() {
        return Ok(Outcome::Trapped);
    }
    Ok(
        match ComponentProvider::run_linked(&engine, &component, state, linker, ready) {
            Ok(()) => Outcome::Returned,
            Err(ActivationOutcome::Limited(_)) => Outcome::Limited,
            Err(_) => Outcome::Trapped,
        },
    )
}

pub type Inbox = Box<dyn Fn(Proxy) -> io::Result<()> + Send>;

pub(super) struct Port {
    pub(super) send: Box<dyn Fn(Proxy) + Send + Sync>,
    replies: Mutex<HashMap<u64, oneshot::Sender<String>>>,
    next: AtomicU64,
    pub(super) queued: AtomicUsize,
}

impl Port {
    fn new(send: impl Fn(Proxy) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            send: Box::new(send),
            replies: Mutex::default(),
            next: AtomicU64::new(1),
            queued: AtomicUsize::new(0),
        })
    }

    async fn call(&self, line: &str) -> super::HostAnswer {
        if line.len() > MAX_CALL_BYTES {
            return Ok(r#"{"id":1,"response":{"type":"error","code":"invalid","message":"Worker call exceeds 9 MiB"}}"#.into());
        }
        let (tx, rx) = oneshot::channel();
        let call_id = self.next.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = self.replies.lock().unwrap();
            // Cancellation drops the receiver. The host still owns one reply
            // for this ID, so keep its slot in the same eight-call budget.
            if pending.len() >= 8 {
                return Ok(r#"{"id":1,"response":{"type":"error","code":"unavailable","message":"Eight worker calls are pending"}}"#.into());
            }
            pending.insert(call_id, tx);
        }
        let line = line.to_owned();
        (self.send)(Proxy::BridgeCall { call_id, line });
        rx.await.map_err(|_| "stopped".into())
    }

    fn connect(
        self: &Arc<Self>,
        state: &mut ComponentState,
        events: mpsc::UnboundedSender<Event>,
    ) -> Inbox {
        state.port = Some(self.clone());
        state.sealed = false;
        let bridge = self.clone();
        state.async_hostcall = Some(Arc::new(move |line, _, _| {
            let port = bridge.clone();
            Box::pin(async move { port.call(line).await })
        }));
        let port = self.clone();
        let stop = state.stop_requested.clone();
        let wake = state.wake.clone();
        let grants = state.grants.clone();
        let frames = state.frames.clone();
        let id = state.capsule_id.clone();
        Box::new(move |msg| {
            let invalid = io::ErrorKind::InvalidData;
            let event = match msg {
                Proxy::Stop {} => {
                    super::raise_flag(&stop, &wake);
                    return Ok(());
                }
                Proxy::BridgeReply { call_id, response } => {
                    let answer = serde_json::from_str::<super::ResponseEnvelope>(&response);
                    if !answer.is_ok_and(|answer| answer.id == 1) {
                        return Err(invalid.into());
                    }
                    let reply = port.replies.lock().unwrap().remove(&call_id);
                    let tx = reply.ok_or(invalid)?;
                    // Removal consumes the ID even if the guest stopped waiting.
                    let _ = tx.send(response);
                    return Ok(());
                }
                Proxy::RevokeGrant { grant } => Event::GrantRevoked(grant),
                Proxy::DeliverEvent { event } => match event {
                    Input::Opened => Event::Opened,
                    Input::Closed => Event::Closed,
                    Input::Pressed(v) => Event::Pressed(v),
                    Input::TextSubmitted(v) => Event::TextSubmitted(v),
                    Input::TabSelected(v) => Event::TabSelected(v),
                    Input::Confirmed(v) => Event::Confirmed(v),
                    Input::ToggleChanged(v) => Event::ToggleChanged(v),
                    Input::SelectChanged(v) => Event::SelectChanged(v),
                    Input::UserInput(v) => Event::UserInput(v),
                    Input::Message(v) => Event::Message(v),
                },
                _ => return Err(invalid.into()),
            };
            // One stdin producer. Apply revocation before the next reply, even
            // if the guest never polls. The stream releases one slot per read.
            let full = port.queued.load(Ordering::Acquire) >= 32;
            if full && !events.is_closed() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            super::note_delivered_event(&grants, &frames, &id, &event);
            if !full {
                // Reserve before publishing. The guest can read immediately
                // or drop the stream between the check and the send.
                port.queued.fetch_add(1, Ordering::Release);
                if events.send(event).is_ok() {
                    return Ok(());
                }
            }
            // The sole receiver dropped all queued events. The guest
            // can still make calls and Runtime still owns revocation.
            port.queued.store(0, Ordering::Release);
            Ok(())
        })
    }
}

fn proxied_state(launch: WorkerLaunch) -> ComponentState {
    let mut state = ComponentState::new(None, launch.activation, launch.principal);
    state.launch.cid = launch.cid;
    state.launch.device = launch.device;
    state
}

pub fn run_v2_proxied(
    bytes: Vec<u8>,
    launch: WorkerLaunch,
    ready: std::sync::mpsc::SyncSender<Inbox>,
    send: impl Fn(Proxy) + Send + Sync + 'static,
) -> io::Result<()> {
    let port = Port::new(send);
    let outcome = run_v2(bytes, proxied_state(launch), Some(port.clone()), |input| {
        let closed = io::ErrorKind::BrokenPipe;
        ready.send(input.ok_or(closed)?).map_err(|_| closed)?;
        (port.send)(Proxy::GuestReady {});
        Ok(())
    })?;
    (port.send)(Proxy::Ended { outcome });
    Ok(())
}

pub fn run_v2_guest(bytes: Vec<u8>, ready: impl FnOnce() -> io::Result<()>) -> io::Result<Outcome> {
    run_v2(bytes, sealed_state(), None, |_| ready())
}

fn run_v2(
    bytes: Vec<u8>,
    mut state: ComponentState,
    port: Option<Arc<Port>>,
    ready: impl FnOnce(Option<Inbox>) -> io::Result<()>,
) -> io::Result<Outcome> {
    #[cfg(feature = "test-hooks")]
    let prove_stop_grace = bytes
        .windows(STOP_GRACE_MARKER.len())
        .any(|window| window == STOP_GRACE_MARKER);
    let (engine, component) = match guest_bytes(&bytes, true)? {
        GuestBytes::Compiled(engine, component) => (engine, component),
        GuestBytes::Rejected => {
            if exports_lifecycle(&bytes, false, "elastos:bus/lifecycle@1.0.0")? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Outcome::Trapped);
        }
    };
    drop(bytes);
    // The other bus's lifecycle export is a protocol mismatch. The process
    // exits without an Ended record. Any other failed start still sends Ended.
    if component
        .get_export_index(None, "elastos:bus/lifecycle@1.0.0")
        .is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut linker = Linker::new(&engine);
    let linked = if port.is_some() {
        use super::{v2::ProductCapsuleV2, HasSelf};
        ProductCapsuleV2::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)
    } else {
        linker.instance("elastos:bus/types@2.0.0").map(|_| ())
    };
    if linked.is_err() {
        return Ok(Outcome::Trapped);
    }
    let wake = state.wake.clone();
    let (events, receiver) = mpsc::unbounded_channel();
    let mut keep = Some(events);
    let input = port.map(|port| port.connect(&mut state, keep.take().unwrap()));
    let limited = Arc::new(AtomicBool::new(false));
    let control = V2RunControl {
        exit_order: None,
        runtime_limit: limited.clone(),
        stop_requested: state.stop_requested.clone(),
        cancel_requested: state.cancel_requested.clone(),
        stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
        #[cfg(not(any(test, feature = "test-hooks")))]
        max_ticks: super::V2_EPOCH_TICKS,
        #[cfg(any(test, feature = "test-hooks"))]
        max_ticks: super::V2_TEST_EPOCH_TICKS,
        #[cfg(not(any(test, feature = "test-hooks")))]
        fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
        #[cfg(any(test, feature = "test-hooks"))]
        fuel: super::V2_TEST_FUEL,
        fuel_slice: V2_FUEL_SLICE,
        #[cfg(test)]
        pending_read: Arc::new(AtomicBool::new(false)),
        #[cfg(test)]
        wall_clock: true,
        #[cfg(test)]
        delivered_ticks: None,
        #[cfg(feature = "test-fixtures")]
        observed_inputs: None,
    };
    let stop = control.stop_requested.clone();
    let cancel = control.cancel_requested.clone();
    let deadline = control.stop_deadline_elapsed.clone();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let (started, start) = oneshot::channel();
    let mut task = rt.spawn(ComponentProvider::run_v2_linked(
        engine,
        component,
        state,
        receiver,
        control,
        linker,
        async move |result| {
            result?;
            let (flushed, wait) = oneshot::channel();
            let closed = || ElastosError::Compute("worker Ready channel closed".into());
            started.send(flushed).map_err(|_| closed())?;
            wait.await.map_err(|_| closed())
        },
    ));
    rt.block_on(async {
        // Keep run suspended until the GuestReady flush succeeds.
        if let Ok(flushed) = start.await {
            ready(input)?;
            // GuestReady is already flushed. The first sleep lets the test
            // start its clock. The second sleep is the stop grace, in full.
            #[cfg(feature = "test-hooks")]
            if prove_stop_grace {
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::thread::sleep(super::V2_STOP_GRACE);
            }
            flushed.send(()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        let result = tokio::select! {
            result = &mut task => result,
            _ = super::wait_for_flag(&stop, &cancel, &wake) => {
                // The 200 ms grace is shorter than the 2 s host deadline.
                if let Ok(result) = tokio::time::timeout(super::V2_STOP_GRACE, &mut task).await {
                    result
                } else {
                    deadline.store(true, Ordering::Release);
                    super::raise_flag(&cancel, &wake);
                    task.abort();
                    task.await
                }
            }
        };
        let stop_armed = stop.load(Ordering::Acquire);
        let cancel_armed = cancel.load(Ordering::Acquire);
        let deadline_armed = deadline.load(Ordering::Acquire);
        match result {
            Ok(Ok(end)) => Ok(guest_end(end, stop_armed, deadline_armed)),
            Err(err) if err.is_cancelled() => {
                match cancellation(stop_armed, cancel_armed, deadline_armed) {
                    Some(outcome) => Ok(outcome),
                    None => Err(io::Error::other(err)),
                }
            }
            Err(err) => Err(io::Error::other(err)),
            Ok(Err(_)) => Ok(
                cancellation(stop_armed, cancel_armed, deadline_armed).unwrap_or(
                    if limited.load(Ordering::Acquire) {
                        Outcome::Limited
                    } else {
                        Outcome::Trapped
                    },
                ),
            ),
        }
    })
}

enum GuestBytes {
    Compiled(Engine, Component),
    Rejected,
}

fn resolve_engine(v2: bool) -> elastos_common::Result<Engine> {
    #[cfg(test)]
    if REFUSE_ENGINE_INIT.with(std::cell::Cell::get) {
        return Err(ElastosError::Compute("component engine init failed".into()));
    }
    let profile = if cfg!(target_os = "linux") {
        EngineProfile::LinuxWorker
    } else {
        EngineProfile::Standard
    };
    if v2 {
        ComponentProvider::v2_engine_for(profile)
    } else {
        ComponentProvider::engine_for(profile)
    }
}

/// Engine setup failure stays an I/O error. Rejected bytes are not a setup failure.
fn guest_bytes(bytes: &[u8], v2: bool) -> io::Result<GuestBytes> {
    let engine = resolve_engine(v2).map_err(io::Error::other)?;
    Ok(match Component::from_binary(&engine, bytes) {
        Ok(component) => GuestBytes::Compiled(engine, component),
        Err(_) => GuestBytes::Rejected,
    })
}

/// A lifecycle export compiled for the other engine. Used when the requested
/// engine rejects the bytes, so a mismatch still exits without Ended.
/// Setup failure of that engine is an I/O error, not a missing export.
fn exports_lifecycle(bytes: &[u8], as_v2: bool, export: &str) -> io::Result<bool> {
    match guest_bytes(bytes, as_v2)? {
        GuestBytes::Compiled(_, component) => {
            Ok(component.get_export_index(None, export).is_some())
        }
        GuestBytes::Rejected => Ok(false),
    }
}

/// Stop outcomes are reported only when this run armed the matching flag.
/// An unarmed flag stays trapped, so a later stop path has to arm the flag
/// before a cancellation can be trusted as a stop.
fn guest_end(end: V2End, stop: bool, deadline: bool) -> Outcome {
    match end {
        V2End::Returned => Outcome::Returned,
        V2End::Stopped if stop => Outcome::Stopped,
        V2End::StopDeadline if stop && deadline => Outcome::StopDeadline,
        V2End::Stopped | V2End::StopDeadline => Outcome::Trapped,
    }
}

fn cancellation(stop: bool, cancel: bool, deadline: bool) -> Option<Outcome> {
    if !(cancel && stop) {
        return None;
    }
    Some(if deadline {
        Outcome::StopDeadline
    } else {
        Outcome::Stopped
    })
}

#[cfg(test)]
mod tests {
    use super::super::{decode_bridge, v2_error, V2BusError, V2End};
    use super::{cancellation, guest_end};
    use elastos_common::worker_load::Outcome;
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn present_frame_keeps_each_private_grant_and_the_shell_omits_them() {
        use super::super::{CapsuleId, HostState};
        use crate::providers::bus2_ui::{
            accept_frame, encode_frame, Block, Choice, FrameControl, Item, Span, Tab,
            MAX_ANSWER_BYTES,
        };
        use elastos_common::worker_load::{Loaded, Proxy};
        use serde_json::json;

        let host = HostState::new();
        let mut state = super::ComponentState::new(
            Some(super::Arc::new(|_, _, _| {
                Ok(
                    json!({"id":1,"response":{"type":"resource_result","audit":"read",
                    "result":{"status":"ok"},"use_spent":true}})
                    .to_string(),
                )
            })),
            "app".into(),
            None,
        );
        let id = CapsuleId::new("app");
        host.register_guest(id.clone(), state.grants.clone());
        state.frames = host.frames.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let book = state.grants.clone();
        let frames = state.frames.clone();
        state.port = Some(super::Port::new(move |msg| {
            assert!(book.try_lock().is_ok());
            assert!(frames.try_lock().unwrap().contains_key("app"));
            tx.try_send(msg).unwrap();
        }));
        {
            let mut book = state.grants.lock().unwrap();
            for grant in [
                "picture", "second", "press", "write", "toggle", "select", "tab", "confirm",
            ] {
                assert!(book.hold(grant, "Photo: 🦀", "read"));
                book.note_bytes(grant, b"\x89PNG\r\n\x1a\n");
            }
        }
        let control = |action: &str| FrameControl {
            action: action.into(),
            grant: Some(action.into()),
            disabled: false,
        };
        let tab = |selection| Tab {
            spans: vec![],
            content: vec![],
            selection,
        };
        let choice = |action: &str, state| Block::Choice {
            action: action.into(),
            spans: vec![],
            grant: Some(action.into()),
            disabled: false,
            state,
        };
        state
            .present_document(vec![
                Block::image("picture", ""),
                Block::List {
                    ordered: false,
                    items: vec![
                        Item::Spans(vec![Span::Plain("List: 🦀".into())]),
                        Item::Blocks(vec![
                            Block::image("second", ""),
                            Block::Button {
                                action: "go".into(),
                                grant: Some("press".into()),
                                disabled: false,
                                spans: vec![],
                            },
                            Block::Composer {
                                action: "send".into(),
                                grant: Some("write".into()),
                                disabled: false,
                                spans: vec![],
                            },
                            choice("toggle", Choice::Toggle(true)),
                            choice(
                                "select",
                                Choice::Select {
                                    options: vec!["one".into()],
                                    selected: "one".into(),
                                },
                            ),
                        ]),
                    ],
                },
                Block::Tabs {
                    tabs: vec![tab(None), tab(Some(control("tab")))],
                },
                Block::ModalConfirm {
                    spans: vec![],
                    prompt: vec![],
                    control: control("confirm"),
                },
                Block::Button {
                    action: "free".into(),
                    grant: None,
                    disabled: false,
                    spans: vec![],
                },
            ])
            .unwrap();

        let loaded = Loaded {
            activation: "app".into(),
            generation: 1,
            total: 2,
            digest: [1; 32],
        };
        let mut wire = Vec::new();
        loaded
            .write_proxy(&mut wire, 3, rx.try_recv().unwrap())
            .unwrap();
        let Proxy::PresentFrame { revision, frame } =
            loaded.read_from_worker(&mut wire.as_slice(), 3).unwrap()
        else {
            panic!("expected PresentFrame")
        };
        let fresh = host.read_v2_frame(None, "app").unwrap();
        assert_eq!(revision, fresh.revision);
        assert_eq!(frame["revision"], revision);
        let nodes = &frame["nodes"];
        assert_eq!(nodes[0]["grant"], "picture");
        let nested = &nodes[1]["items"][1]["blocks"];
        for (index, grant) in ["second", "press", "write", "toggle", "select"]
            .iter()
            .enumerate()
        {
            assert_eq!(nested[index]["grant"], *grant);
        }
        assert!(nodes[2]["tabs"][0].get("grant").is_none());
        assert_eq!(nodes[2]["tabs"][1]["grant"], "tab");
        assert_eq!(nodes[3]["grant"], "confirm");
        assert!(nodes[4].get("grant").is_none());
        let public = accept_frame(&encode_frame(&fresh), MAX_ANSWER_BYTES).unwrap();
        assert_eq!(public.nodes[1]["items"][0]["spans"][0]["text"], "List: 🦀");
        assert!(accept_frame(&serde_json::to_vec(&frame).unwrap(), MAX_ANSWER_BYTES).is_none());
        assert_eq!(
            host.presented_picture_grant(None, "app", "Photo: 🦀")
                .as_deref(),
            Some("picture")
        );
        host.revoke_grant(&id, nodes[0]["grant"].as_str().unwrap());
        state
            .grants
            .lock()
            .unwrap()
            .testing_expire(nested[1]["grant"].as_str().unwrap());
        let after = host.read_v2_frame(None, "app").unwrap();
        let public = accept_frame(&encode_frame(&after), MAX_ANSWER_BYTES).unwrap();
        assert_eq!(public.nodes[0]["empty"], true);
        let nested = &public.nodes[1]["items"][1]["blocks"];
        assert_eq!(nested[0]["empty"], false);
        assert_eq!(nested[1]["disabled"], true);
        assert_eq!(nested[2]["disabled"], false);
    }

    #[test]
    fn private_frame_limit_precedes_grant_spend_and_storage() {
        use crate::providers::bus2_ui::{encode_frame, Block, Frame};
        use elastos_common::worker_load::{MAX_FRAME_BODY, MAX_METADATA_BYTES};
        let image = |id: &str| Block::image(id, "photo");
        let public = encode_frame(&Frame {
            revision: u64::MAX,
            nodes: vec![image("g")],
        });
        let limit = MAX_FRAME_BODY - MAX_METADATA_BYTES - public.len() - r#","grant":"""#.len();
        let mut state = super::sealed_state();
        state.sealed = false;
        state.port = Some(super::Port::new(|_| panic!("unexpected send")));
        let prepare = |grant: &str| {
            let mut book = state.grants.lock().unwrap();
            assert!(book.hold_limited(grant, "photo", "read", Some(1), None));
            book.note_bytes(grant, b"\x89PNG\r\n\x1a\n");
            drop(book);
            state.present_parts(vec![image(grant)])
        };
        assert!(prepare(&"a".repeat(limit)).is_ok());
        let over = "b".repeat(limit + 1);
        assert!(matches!(prepare(&over), Err(V2BusError::Invalid(why))
            if why == "the frame with grant IDs exceeds 63 KiB"));
        assert!(!state.grants.lock().unwrap().blocks_read(&over));
        assert!(state.frames.lock().unwrap().is_empty());
        state.port = None;
        assert!(state.present_parts(vec![image(&over)]).is_ok());
    }

    #[test]
    fn proxied_context_uses_the_admitted_activation() {
        use super::super::v2::elastos::bus::{identity, runtime};
        use elastos_common::worker_load::{Loaded, Run};
        let loaded = Loaded {
            activation: "guest-7".into(),
            generation: 1,
            total: 2,
            digest: [1; 32],
        };
        let run = serde_json::json!({
            "op":"run_proxied","v":1,"bus":2,"seq":2,"total":2,"generation":1,
            "activation":"guest-7","digest":"01".repeat(32),"cid":"bundle:01",
            "principal":"person: A 🦀","device":"desktop"
        });
        let bytes = serde_json::to_vec(&run).unwrap();
        let Run::Proxied(3, launch) = loaded.run_mode(&bytes, 1).unwrap() else {
            panic!()
        };
        let mut state = super::proxied_state(launch);
        let context = identity::Host::context(&mut state);
        assert_eq!(context.capsule, "guest-7");
        assert_eq!(context.session, "guest-7");
        assert_eq!(context.principal.as_deref(), Some("person: A 🦀"));
        assert_eq!(context.device.as_deref(), Some("desktop"));
        let info = runtime::Host::info(&mut state);
        assert_eq!(info.capsule_cid.as_deref(), Some("bundle:01"));
    }

    fn reply(call_id: u64) -> super::Proxy {
        super::Proxy::BridgeReply {
            call_id,
            response: r#"{"id":1,"response":{"type":"pong"}}"#.into(),
        }
    }

    #[test]
    fn cancelled_call_accepts_one_late_reply_and_keeps_the_next_call_live() {
        let port = super::Port::new(|_| {});
        let (events, _unpolled) = super::mpsc::unbounded_channel();
        let input = port.connect(&mut super::sealed_state(), events);
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..8 {
            let mut cancelled = Box::pin(port.call("ask"));
            assert!(cancelled.as_mut().poll(&mut cx).is_pending());
        }
        let Poll::Ready(Ok(raw)) = Box::pin(port.call("full")).as_mut().poll(&mut cx) else {
            panic!()
        };
        let refusal: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(refusal["response"]["code"], "unavailable");
        input(reply(8)).unwrap();
        let mut live = Box::pin(port.call("live"));
        assert!(live.as_mut().poll(&mut cx).is_pending());
        input(reply(1)).unwrap();
        for id in [1, 9] {
            let err = input(reply(id)).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
        assert!(live.as_mut().poll(&mut cx).is_pending());
        input(reply(10)).unwrap();
        assert!(matches!(live.as_mut().poll(&mut cx), Poll::Ready(Ok(_))));
    }

    #[test]
    fn revoke_before_reply_closes_the_unpolled_grant() {
        let port = super::Port::new(|_| {});
        let mut state = super::sealed_state();
        let (events, _unpolled) = super::mpsc::unbounded_channel();
        let input = port.connect(&mut state, events);
        assert!(state.grants.lock().unwrap().hold("g", "photo", "read"));
        let mut cx = Context::from_waker(Waker::noop());
        let mut call = Box::pin(port.call("read"));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        input(super::Proxy::RevokeGrant { grant: "g".into() }).unwrap();
        input(reply(1)).unwrap();
        assert!(matches!(call.as_mut().poll(&mut cx), Poll::Ready(Ok(_))));
        assert!(state.grants.lock().unwrap().blocks_read("g"));
    }

    #[test]
    fn dropped_event_stream_keeps_revocation_and_replies_live() {
        let port = super::Port::new(|_| {});
        let mut state = super::sealed_state();
        let (events, receiver) = super::mpsc::unbounded_channel();
        let input = port.connect(&mut state, events);
        assert!(state.grants.lock().unwrap().hold("g", "photo", "read"));
        let mut cx = Context::from_waker(Waker::noop());
        let mut call = Box::pin(port.call("read"));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        drop(receiver);
        input(super::Proxy::DeliverEvent {
            event: super::Input::Pressed("A: 🦀".into()),
        })
        .unwrap();
        input(super::Proxy::RevokeGrant { grant: "g".into() }).unwrap();
        assert!(state.grants.lock().unwrap().blocks_read("g"));
        assert_eq!(port.queued.load(super::Ordering::Acquire), 0);
        input(reply(1)).unwrap();
        assert!(matches!(call.as_mut().poll(&mut cx), Poll::Ready(Ok(_))));
        assert_eq!(
            input(reply(1)).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn full_event_queue_distinguishes_overflow_from_guest_drop() {
        let port = super::Port::new(|_| {});
        let mut state = super::sealed_state();
        let (events, receiver) = super::mpsc::unbounded_channel();
        let input = port.connect(&mut state, events);
        assert!(state.grants.lock().unwrap().hold("g", "photo", "read"));
        let opened = || super::Proxy::DeliverEvent {
            event: super::Input::Opened,
        };
        for _ in 0..32 {
            input(opened()).unwrap();
        }
        assert_eq!(receiver.len(), 32);
        assert_eq!(
            input(opened()).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(port.queued.load(super::Ordering::Acquire), 32);
        drop(receiver);
        input(super::Proxy::RevokeGrant { grant: "g".into() }).unwrap();
        assert!(state.grants.lock().unwrap().blocks_read("g"));
        assert_eq!(port.queued.load(super::Ordering::Acquire), 0);
    }

    #[test]
    fn oversized_call_is_invalid_before_registration() {
        let port = super::Port::new(|_| panic!("oversize call reached the pipe"));
        let mut cx = Context::from_waker(Waker::noop());
        let line = "a".repeat(9 * 1024 * 1024 + 1);
        let Poll::Ready(answer) = Box::pin(port.call(&line)).as_mut().poll(&mut cx) else {
            panic!()
        };
        let error = v2_error(decode_bridge(answer).unwrap_err());
        assert!(matches!(error, V2BusError::Invalid(why) if why == "Worker call exceeds 9 MiB"));
        assert!(port.replies.lock().unwrap().is_empty());
    }

    #[test]
    fn ninth_pending_call_is_refused() {
        let port = super::Port::new(|_| {});
        let mut cx = Context::from_waker(Waker::noop());
        let mut calls = [(); 9].map(|_| Box::pin(port.call("ask")));
        for call in &mut calls[..8] {
            assert!(call.as_mut().poll(&mut cx).is_pending());
        }
        let std::task::Poll::Ready(Ok(raw)) = calls[8].as_mut().poll(&mut cx) else {
            panic!()
        };
        let reply: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(reply["response"]["code"], "unavailable");
    }

    #[test]
    fn only_linux_workers_copy_static_memory() {
        use super::ComponentProvider;

        for (bus, v2, resident) in [
            ("v1", false, ComponentProvider::engine()),
            ("v2", true, ComponentProvider::v2_engine()),
        ] {
            let worker = super::resolve_engine(v2).expect("worker engine");
            let resident = resident.expect("resident engine");
            assert!(resident.get_memory_init_cow(), "{bus} resident");
            assert_eq!(
                worker.get_memory_init_cow(),
                !cfg!(target_os = "linux"),
                "{bus} worker"
            );
        }
    }

    #[test]
    fn stop_outcomes_require_the_armed_flag() {
        assert_eq!(guest_end(V2End::Returned, false, false), Outcome::Returned);
        assert_eq!(guest_end(V2End::Stopped, false, false), Outcome::Trapped);
        assert_eq!(guest_end(V2End::Stopped, true, false), Outcome::Stopped);
        assert_eq!(
            guest_end(V2End::StopDeadline, true, false),
            Outcome::Trapped
        );
        assert_eq!(
            guest_end(V2End::StopDeadline, false, true),
            Outcome::Trapped
        );
        assert_eq!(
            guest_end(V2End::StopDeadline, true, true),
            Outcome::StopDeadline
        );
        assert_eq!(cancellation(false, true, true), None);
        assert_eq!(cancellation(true, false, true), None);
        assert_eq!(cancellation(true, true, false), Some(Outcome::Stopped));
        assert_eq!(cancellation(true, true, true), Some(Outcome::StopDeadline));
    }

    struct HoldEngineRefusal;

    impl HoldEngineRefusal {
        fn enter() -> Self {
            super::REFUSE_ENGINE_INIT.with(|slot| slot.set(true));
            Self
        }
    }

    impl Drop for HoldEngineRefusal {
        fn drop(&mut self) {
            super::REFUSE_ENGINE_INIT.with(|slot| slot.set(false));
        }
    }

    fn returning_v1_bytes() -> Vec<u8> {
        wat::parse_str(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string)
                  (case "invalid" string) (case "unavailable" string)
                  (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func (export "run") (result i32) (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .expect("returning v1 guest")
    }

    fn returning_v2_bytes() -> Vec<u8> {
        let source = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
        let parked = concat!(
            "local.get $stream global.set $events\n",
            "      call $new global.set $set\n",
            "      call $next",
        );
        let guest = source.replacen(
            parked,
            "i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done i32.const 0",
            1,
        );
        assert_ne!(guest, source, "the returning edit missed the parked guest");
        wat::parse_str(guest).expect("returning v2 guest")
    }

    #[test]
    fn engine_init_failure_is_not_a_guest_trap() {
        let _hold = HoldEngineRefusal::enter();
        let v1 = super::run_v1(returning_v1_bytes(), || {});
        let v2 = super::run_v2_guest(returning_v2_bytes(), || Ok(()));
        for (bus, result) in [("v1", v1), ("v2", v2)] {
            let err = result.unwrap_err();
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::Other,
                "{bus} engine init must fail the worker, got {err}"
            );
            assert!(
                err.to_string().contains("engine"),
                "{bus} engine init error must name the engine, got {err}"
            );
        }
    }

    #[test]
    fn byte_compile_failure_stays_a_guest_trap() {
        let junk = b"not-a-component".to_vec();
        assert_eq!(
            super::run_v1(junk.clone(), || {}).unwrap(),
            Outcome::Trapped
        );
        assert_eq!(
            super::run_v2_guest(junk, || Ok(())).unwrap(),
            Outcome::Trapped
        );
    }
}
