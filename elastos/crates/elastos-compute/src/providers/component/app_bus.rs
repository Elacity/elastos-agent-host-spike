//! The two ends of one app's bus when the app runs in its own process.
//!
//! [`AppPort`] is the worker's end. It asks and waits. [`WorkerBus`] is Home's
//! end. It owns the grant book, the stored frame, the read budget and the
//! bridge, and it checks every call again: nothing the worker says is trusted.
use super::access::{proof_of, AccessError, AccessProof};
use super::v2::elastos::bus::types::{Event, Grant, InvokeRequest, InvokeStatus};
use super::*;
use crate::providers::bus2_stream::{ReadHold, WindowRead};
use crate::providers::bus2_ui::SELECTION;
use elastos_common::worker_load::app::{
    pack, unpack, Answer, Ask, Context as AppContext, FromHome, FromWorker, Input, Refusal,
    Undelivered, MAX_CALLS, MAX_WORDS,
};
use elastos_common::worker_load::WireError;
use std::io;
use std::sync::OnceLock;
use tokio::sync::OwnedSemaphorePermit;

type Refused = (Refusal, String);
/// A call that Home has not answered yet, by its number.
type Waiting = (u64, oneshot::Receiver<(Answer, Vec<u8>)>);
type Answered = std::result::Result<(Answer, Vec<u8>), Refused>;

fn guest_error((why, message): Refused) -> V2BusError {
    match why {
        Refusal::Denied => V2BusError::Denied(message),
        Refusal::NotFound => V2BusError::NotFound(message),
        Refusal::Invalid => V2BusError::Invalid(message),
        Refusal::Unavailable => V2BusError::Unavailable(message),
        Refusal::Timeout => V2BusError::Timeout(message),
        Refusal::Conflict => V2BusError::Conflict(message),
        Refusal::Internal => V2BusError::Internal(message),
    }
}

fn refused(err: V2BusError) -> Answer {
    let (why, message) = match err {
        V2BusError::Denied(message) => (Refusal::Denied, message),
        V2BusError::NotFound(message) => (Refusal::NotFound, message),
        V2BusError::Invalid(message) => (Refusal::Invalid, message),
        V2BusError::Unavailable(message) => (Refusal::Unavailable, message),
        V2BusError::Timeout(message) => (Refusal::Timeout, message),
        V2BusError::Conflict(message) => (Refusal::Conflict, message),
        V2BusError::Internal(message) => (Refusal::Internal, message),
    };
    Answer::Refused { why, message }
}

fn unexpected() -> V2BusError {
    V2BusError::Internal("unexpected answer".into())
}

fn message_refused(err: V2MessagingError) -> Answer {
    use V2MessagingError as E;
    let (why, message) = match err {
        E::Unreachable(message) => (Undelivered::Unreachable, message),
        E::Busy(message) => (Undelivered::Busy, message),
        E::Rejected(message) => (Undelivered::Rejected, message),
        E::NoCapability(message) => (Undelivered::NoCapability, message),
        E::Offline(message) => (Undelivered::Offline, message),
        E::Timeout(message) => (Undelivered::Timeout, message),
        E::PayloadTooLarge(message) => (Undelivered::PayloadTooLarge, message),
    };
    Answer::MessageRefused { why, message }
}

/// What a call for messages brought instead of its own answer. A call that
/// never started, or that Home had no room for, sent nothing.
fn message_error(answer: std::result::Result<Answer, Refused>) -> V2MessagingError {
    use V2MessagingError as E;
    match answer {
        Ok(Answer::MessageRefused { why, message }) => match why {
            Undelivered::Unreachable => E::Unreachable(message),
            Undelivered::Busy => E::Busy(message),
            Undelivered::Rejected => E::Rejected(message),
            Undelivered::NoCapability => E::NoCapability(message),
            Undelivered::Offline => E::Offline(message),
            Undelivered::Timeout => E::Timeout(message),
            Undelivered::PayloadTooLarge => E::PayloadTooLarge(message),
        },
        Ok(_) => E::Rejected("unexpected answer".into()),
        Err((Refusal::Denied, _)) => E::Offline("this app is stopping".into()),
        Err((Refusal::Invalid, message)) => E::PayloadTooLarge(message),
        Err((_, message)) => E::Busy(message),
    }
}

/// Tells Home that the app stopped waiting for this call, if it is dropped
/// before its answer came.
struct GiveUp<'a> {
    port: &'a AppPort,
    id: Option<u64>,
}

impl Drop for GiveUp<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let gave_up = FromWorker::<Block>::GaveUp { id };
            (self.port.send)(pack(&gave_up, &[]).expect("a short record"));
        }
    }
}

/// The event and the bytes that travel beside it.
fn input_of(event: Event) -> (Input, Vec<u8>) {
    let (event, selector) = guest_selector(event);
    let input = match event {
        Event::Opened => Input::Opened,
        Event::Closed => Input::Closed,
        Event::StopRequested => Input::StopRequested,
        Event::Pressed(action) => Input::Pressed(action),
        Event::TextSubmitted((action, text)) => Input::TextSubmitted(action, text),
        Event::TabSelected(action) => Input::TabSelected(action),
        Event::Confirmed(action) => Input::Confirmed(action),
        Event::ToggleChanged((action, on)) => Input::ToggleChanged(action, on),
        Event::SelectChanged((action, option)) => Input::SelectChanged(action, option),
        Event::GrantRevoked(grant) => Input::GrantRevoked(grant),
        Event::FilePicked((action, grant)) => Input::FilePicked(action, grant),
        Event::Cancelled(action) => Input::Cancelled(action),
        Event::UserInput(bytes) => return (Input::UserInput {}, bytes),
        Event::Message(bytes) => return (Input::Message { selector }, bytes),
    };
    (input, Vec::new())
}

fn event_of(input: Input, bytes: Vec<u8>) -> Event {
    match input {
        Input::Opened => Event::Opened,
        Input::Closed => Event::Closed,
        Input::StopRequested => Event::StopRequested,
        Input::Pressed(action) => Event::Pressed(action),
        Input::TextSubmitted(action, text) => Event::TextSubmitted((action, text)),
        Input::TabSelected(action) => Event::TabSelected(action),
        Input::Confirmed(action) => Event::Confirmed(action),
        Input::ToggleChanged(action, on) => Event::ToggleChanged((action, on)),
        Input::SelectChanged(action, option) => Event::SelectChanged((action, option)),
        Input::GrantRevoked(grant) => Event::GrantRevoked(grant),
        Input::FilePicked(action, grant) => Event::FilePicked((action, grant)),
        Input::Cancelled(action) => Event::Cancelled(action),
        Input::UserInput {} => Event::UserInput(bytes),
        Input::Message { selector: true } => selector_event(bytes),
        Input::Message { selector: false } => Event::Message(bytes),
    }
}

pub(super) type EventPipe = (mpsc::UnboundedSender<Event>, mpsc::UnboundedReceiver<Event>);

struct Calls {
    last: u64,
    open: HashMap<u64, oneshot::Sender<(Answer, Vec<u8>)>>,
    /// `None` once this app is stopping. No call starts after that.
    events: Option<mpsc::UnboundedSender<Event>>,
}

/// The worker's end. `send` writes one whole message or ends the process.
pub struct AppPort {
    send: Box<dyn Fn(Vec<u8>) + Send + Sync>,
    context: AppContext,
    calls: Mutex<Calls>,
    /// What this guest holds, so an open stream ends when its grant does.
    grants: Arc<Mutex<crate::providers::bus2_ui::GrantBook>>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Event>>>,
    /// Stop took a call away from this guest, so its next error is that stop's.
    cut: AtomicBool,
}

impl AppPort {
    /// `start` is Home's first message. It arrives before the guest compiles.
    pub fn new(
        start: Vec<u8>,
        send: impl Fn(Vec<u8>) + Send + Sync + 'static,
    ) -> io::Result<Arc<Self>> {
        let Ok((FromHome::Start(context), _)) = unpack(start) else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let (events, receiver) = mpsc::unbounded_channel();
        Ok(Arc::new(Self {
            send: Box::new(send),
            context,
            calls: Mutex::new(Calls {
                last: 0,
                open: HashMap::new(),
                events: Some(events),
            }),
            grants: Arc::default(),
            receiver: Mutex::new(Some(receiver)),
            cut: AtomicBool::new(false),
        }))
    }

    /// One message from Home, on the pipe reader's thread.
    pub fn receive(&self, message: Vec<u8>) -> io::Result<()> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let (message, bytes) = unpack(message).map_err(|_| invalid())?;
        match message {
            FromHome::Start(_) => return Err(invalid()),
            FromHome::Answer { id, answer } => {
                let mut calls = self.calls.lock().expect("app calls");
                let waiting = calls.open.remove(&id).ok_or_else(invalid)?;
                // The guest may have cancelled the call. Its answer still
                // belongs to it, so it is dropped here and nothing else ends.
                let _ = waiting.send((answer, bytes));
            }
            FromHome::RevokedAll {} => {
                self.grants.lock().expect("grant book").revoke_all_held();
            }
            FromHome::Event(input) => {
                if let Input::GrantRevoked(grant) = &input {
                    // Before the guest polls, so a late chunk is not delivered.
                    self.grants.lock().expect("grant book").revoke(grant);
                }
                if let Input::FilePicked(_, grant) = &input {
                    // The worker knows the name and nothing of the file. Home's
                    // own book decides every read.
                    self.grants
                        .lock()
                        .expect("grant book")
                        .hold_picked(grant, grant, SELECTION);
                }
                if let Some(events) = &self.calls.lock().expect("app calls").events {
                    let _ = events.send(event_of(input, bytes));
                }
            }
        }
        Ok(())
    }

    /// Stop: every open call ends unanswered, and no other starts.
    pub(super) fn close(&self) {
        let mut calls = self.calls.lock().expect("app calls");
        calls.events = None;
        if !calls.open.is_empty() {
            self.cut.store(true, Ordering::Release);
        }
        calls.open.clear();
    }

    pub(super) fn cut_by_stop(&self) -> bool {
        self.cut.load(Ordering::Acquire)
    }

    pub(super) fn attach(self: &Arc<Self>, state: &mut ComponentState) {
        let context = self.context.clone();
        state.sealed = context.sealed;
        state.paid = context.holder.is_some();
        state.capsule_id = context.capsule;
        state.principal_id = context.principal;
        state.launch = LaunchContext {
            is_the_agent: context.agent_did.is_some(),
            principal_did: context.agent_did,
            cid: context.cid,
            session: context.session,
            device: context.device,
            holder: context.holder,
            ..LaunchContext::default()
        };
        state.grants = self.grants.clone();
        state.port = Some(self.clone());
    }

    /// The interface packages this guest pins, if it is of that kind.
    pub(super) fn creators(&self) -> Vec<String> {
        self.context.creators.clone()
    }

    pub(super) fn pins(&self) -> Option<&[String]> {
        self.context.pins.as_deref()
    }

    /// The guest's events, once, and the sender Stop closes them with.
    pub(super) fn events(&self) -> Option<EventPipe> {
        let receiver = self.receiver.lock().expect("app events").take()?;
        let calls = self.calls.lock().expect("app calls");
        // A stop that came first has closed them. The guest never runs then.
        let sender = calls
            .events
            .clone()
            .unwrap_or_else(|| mpsc::unbounded_channel().0);
        Some((sender, receiver))
    }

    /// Gives Home the app's own reason for its end.
    pub(super) fn ended_saying(&self, why: &str) {
        let why = why.chars().take(MAX_WORDS / 4).collect();
        let ended = FromWorker::<Block>::EndedSaying { why };
        (self.send)(pack(&ended, &[]).expect("a short record"));
    }

    pub(super) fn selector_read(&self) {
        let read = FromWorker::<Block>::SelectorRead {};
        (self.send)(pack(&read, &[]).expect("a fixed record"));
    }

    fn begin(&self, ask: Ask<Block>, bytes: &[u8]) -> std::result::Result<Waiting, Refused> {
        let (tx, rx) = oneshot::channel();
        let (id, message) = {
            let mut calls = self.calls.lock().expect("app calls");
            if calls.events.is_none() {
                self.cut.store(true, Ordering::Release);
                return Err((Refusal::Denied, BOOK_CLOSED.into()));
            }
            if calls.open.len() >= MAX_CALLS {
                let why = format!("{MAX_CALLS} calls are already open");
                return Err((Refusal::Unavailable, why));
            }
            let id = calls.last + 1;
            let message = pack(&FromWorker::Ask { id, ask }, bytes)
                .map_err(|_| (Refusal::Invalid, "the call is over its size limit".into()))?;
            calls.last = id;
            calls.open.insert(id, tx);
            (id, message)
        };
        (self.send)(message);
        Ok((id, rx))
    }

    fn answered(answer: Option<(Answer, Vec<u8>)>) -> Answered {
        match answer {
            None => Err((Refusal::Denied, BOOK_CLOSED.into())),
            Some((Answer::Refused { why, message }, _)) => Err((why, message)),
            Some(answer) => Ok(answer),
        }
    }

    /// Bus v1. The guest's thread waits. Stop closes the port, which ends this.
    pub(super) fn line(&self, line: &str) -> HostAnswer {
        let answer = self
            .begin(Ask::Line {}, line.as_bytes())
            .and_then(|(_, rx)| Self::answered(rx.blocking_recv().ok()));
        match answer {
            Ok((Answer::Line {}, line)) => {
                String::from_utf8(line).map_err(|_| "the answer is not text".into())
            }
            Ok(_) => Err("unexpected answer".into()),
            Err((_, message)) => Err(message),
        }
    }

    /// Bus v2. Home holds the deadline, so this ends with its answer or a stop.
    async fn ask(
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        port: &Self,
        ask: Ask<Block>,
        bytes: Vec<u8>,
    ) -> V2Result<(Answer, Vec<u8>)> {
        let answer = Self::ask_home(accessor, port, ask, bytes).await;
        answer.map_err(guest_error)
    }

    async fn ask_home(
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        port: &Self,
        ask: Ask<Block>,
        bytes: Vec<u8>,
    ) -> Answered {
        let (opened, bucket) = accessor.with(|mut access| {
            let opened = charge_access(&mut access);
            (opened, access.get().fuel_bucket.clone())
        });
        let _guard = arm_host_wait(opened, &bucket);
        // Home must not keep an event for a wait that nobody waits for.
        let waits = matches!(ask, Ask::NextMessage { .. });
        let answer = match port.begin(ask, &bytes) {
            Ok((id, rx)) => {
                drop(bytes);
                let id = waits.then_some(id);
                let mut give_up = GiveUp { port, id };
                let answer = rx.await;
                give_up.id = None;
                Self::answered(answer.ok())
            }
            Err(refusal) => Err(refusal),
        };
        accessor.with(|mut access| release_access(&mut access));
        answer
    }

    pub(super) async fn send_message(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        to: String,
        body: String,
        attachments: Vec<String>,
    ) -> std::result::Result<String, V2MessagingError> {
        check_message(&body, &attachments)?;
        let ask = Ask::SendMessage { to, attachments };
        match Self::ask_home(accessor, self, ask, body.into_bytes()).await {
            Ok((Answer::MessageSent { id }, _)) => Ok(id),
            other => Err(message_error(other.map(|(answer, _)| answer))),
        }
    }

    /// The event as Home's inbox wrote it, with the number of its loan.
    pub(super) async fn next_message(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        finished: Option<u64>,
    ) -> std::result::Result<serde_json::Value, V2MessagingError> {
        let ask = Ask::NextMessage { finished };
        match Self::ask_home(accessor, self, ask, Vec::new()).await {
            Ok((Answer::MessageEvent {}, event)) => serde_json::from_slice(&event)
                .map_err(|_| V2MessagingError::Rejected("unexpected answer".into())),
            other => Err(message_error(other.map(|(answer, _)| answer))),
        }
    }

    pub(super) async fn access_proof(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        nonce: Vec<u8>,
    ) -> std::result::Result<AccessProof, AccessError> {
        let unusable = || AccessError::Unavailable("Home did not answer the check".into());
        match Self::ask_home(accessor, self, Ask::AccessProof { nonce }, Vec::new()).await {
            Ok((Answer::AccessProof {}, data)) => serde_json::from_slice(&data)
                .ok()
                .and_then(proof_of)
                .ok_or_else(unusable),
            Ok(_) => Err(unusable()),
            Err((Refusal::Denied, why)) => Err(AccessError::Denied(why)),
            Err((Refusal::Invalid, why)) => Err(AccessError::Invalid(why)),
            Err((_, why)) => Err(AccessError::Unavailable(why)),
        }
    }

    pub(super) async fn request(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        resource: String,
        actions: Vec<String>,
        reason: String,
    ) -> V2Result<Grant> {
        // As in Home's own book: a revoke of everything while this request is
        // open also ends what it brings.
        let epoch = self.grants.lock().expect("grant book").epoch();
        let ask = Ask::Request {
            resource: resource.clone(),
            actions: actions.clone(),
            reason,
        };
        let (
            Answer::Granted {
                id,
                expires_at_ms,
                person_did,
            },
            _,
        ) = Self::ask(accessor, self, ask, Vec::new()).await?
        else {
            return Err(unexpected());
        };
        let grant = Grant {
            id,
            resource,
            actions,
            expires_at_ms,
        };
        self.hold_asked(&grant, epoch)?;
        if person_did.is_some() {
            accessor.with(|mut access| access.get().launch.principal_did = person_did);
        }
        Ok(grant)
    }

    /// Holds an answered request, unless the person took grants back since
    /// `epoch`. Home's own book follows the same rule.
    fn hold_asked(&self, grant: &Grant, epoch: u64) -> V2Result<()> {
        let action = grant.actions.first().map(String::as_str);
        let mut book = self.grants.lock().expect("grant book");
        if book.epoch() != epoch
            || !book.hold_limited(
                &grant.id,
                &grant.resource,
                action.unwrap_or_default(),
                None,
                grant.expires_at_ms,
            )
        {
            return Err(V2BusError::Denied("the grant was revoked".into()));
        }
        Ok(())
    }

    pub(super) async fn present(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        blocks: Vec<Block>,
    ) -> V2Result<()> {
        match Self::ask(accessor, self, Ask::Present { blocks }, Vec::new()).await? {
            (Answer::Presented {}, _) => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// Home's word on the grant, before the app may keep its body open.
    async fn may_invoke(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        request: &InvokeRequest,
    ) -> V2Result<()> {
        let ask = Ask::MayInvoke {
            resource: request.resource.clone(),
            grant: request.grant.clone(),
        };
        match Self::ask(accessor, self, ask, Vec::new()).await? {
            (Answer::MayInvoke {}, _) => Ok(()),
            _ => Err(unexpected()),
        }
    }

    pub(super) async fn invoke(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        request: InvokeRequest,
        body: Option<StreamReader<u8>>,
    ) -> V2Result<ProviderInvokeOut> {
        let streamed = body.is_some();
        let provider = uses_provider_invoke(&request);
        let bounded = if provider {
            refuse_unbounded_invoke_request(&request)
        } else if request.params.len() > invoke_body_limit(&request) {
            Err(V2BusError::Invalid("invoke body is over the cap".into()))
        } else {
            Ok(())
        };
        let admitted = match bounded {
            Ok(()) if provider && streamed => self.may_invoke(accessor, &request).await,
            bounded => bounded,
        };
        if let Err(refusal) = admitted {
            if let Some(mut body) = body {
                let _ = accessor.with(|mut access| body.close(&mut access));
            }
            return Err(refusal);
        }
        let bytes = match body {
            Some(body) if provider => {
                let limit = invoke_body_limit(&request);
                let (value, _hold) = drain_invoke_body(accessor, body, limit).await?;
                serde_json::to_vec(&value)
                    .map_err(|_| V2BusError::Internal("invoke body was not encoded".into()))?
            }
            Some(mut body) => {
                let _ = accessor.with(|mut access| body.close(&mut access));
                request.params
            }
            None => request.params,
        };
        let grant = request.grant.clone().unwrap_or_default();
        let ask = Ask::Invoke {
            resource: request.resource,
            operation: request.operation,
            grant: request.grant,
            streamed,
        };
        let (Answer::Invoked { status, audit }, bytes) =
            Self::ask(accessor, self, ask, bytes).await?
        else {
            return Err(unexpected());
        };
        let hold = accessor
            .with(|mut access| ReadHold::try_reserve(&access.get().reads, bytes.len()))
            .ok_or_else(|| V2BusError::Unavailable("the host read cap is already in use".into()))?;
        open_result(accessor, InvokeStatus { status, audit }, bytes, hold, grant)
    }
}

/// The bytes of a result as the guest's stream, and the trailer after them.
pub(super) fn open_result(
    accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
    status: InvokeStatus,
    bytes: Vec<u8>,
    hold: ReadHold,
    grant: String,
) -> V2Result<ProviderInvokeOut> {
    accessor
        .with(|mut access| {
            let state = access.get();
            let stop_requested = state.stop_requested.clone();
            let cancel_requested = state.cancel_requested.clone();
            let grants = state.grants.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let stop = Arc::new(move || {
                v2_read_stopped(&stop_requested, &cancel_requested, &grants, &grant)
            });
            let stream = StreamReader::new(
                &mut access,
                WindowRead::new(bytes, tx, hold).stop_when(stop),
            )?;
            let trailer = wasmtime::component::FutureReader::new(&mut access, async move {
                Ok::<_, wasmtime::Error>(await_read_trailer(rx).await.map_err(V2BusError::Invalid))
            })?;
            Ok((status, stream, trailer))
        })
        .map_err(|_err: wasmtime::Error| V2BusError::Internal("could not open the result".into()))
}

/// One answer on its way to the worker. Its bytes stay counted until it is
/// written.
pub struct HomeReply {
    pub message: Vec<u8>,
    _hold: Option<ReadHold>,
    _line: Option<Arc<()>>,
    _unread: Option<OwnedSemaphorePermit>,
}

/// Unread answers of one person's apps, in KiB: one app's largest answer, one
/// more, and all that the read budget lets through.
const UNREAD_KIB: usize = 64 * 1024;
/// Bus v1 calls of one person's apps that are still at work in Home.
const OPEN_LINES: usize = 32;
/// An answer this short is a refusal or a fact about a call. It needs no room.
const SHORT: usize = 1024;

/// What the workers of one person's apps may hold in Home, all together. One
/// person's apps cannot use up the room of another's.
pub(super) struct Share {
    unread: Arc<Semaphore>,
    lines: Arc<Semaphore>,
}

impl Default for Share {
    fn default() -> Self {
        Self {
            unread: Arc::new(Semaphore::new(UNREAD_KIB)),
            lines: Arc::new(Semaphore::new(OPEN_LINES)),
        }
    }
}

pub type HomeJob = Pin<Box<dyn Future<Output = HomeReply> + Send>>;

/// Home's end of one app's bus.
pub struct WorkerBus {
    state: Arc<Mutex<ComponentState>>,
    said: Arc<OnceLock<String>>,
    pins: Option<Vec<String>>,
    events: mpsc::UnboundedReceiver<Event>,
    revoked_all: watch::Receiver<u64>,
    v2: bool,
    share: Arc<Share>,
    last: u64,
    /// Held by each Bus v1 line until its answer is written.
    line: Arc<()>,
    /// The app's one wait for a message. Dropping the sender ends it.
    waiting: Option<(u64, oneshot::Sender<()>)>,
    /// The last wait the app gave up.
    gave_up: u64,
}

type Finished = (Answer, Vec<u8>, Option<ReadHold>);

impl WorkerBus {
    pub(super) fn new(
        state: ComponentState,
        manifest: &CapsuleManifest,
        share: Arc<Share>,
        events: mpsc::UnboundedReceiver<Event>,
        revoked_all: watch::Receiver<u64>,
    ) -> Self {
        let pins = manifest.wit_interfaces.keys().cloned().collect();
        Self {
            state: Arc::new(Mutex::new(state)),
            pins: manifest.is_modular_bus().then_some(pins),
            events,
            revoked_all,
            share,
            v2: manifest.uses_bounded_bus(),
            last: 0,
            line: Arc::default(),
            said: Arc::default(),
            waiting: None,
            gave_up: 0,
        }
    }

    /// Where the app's own reason for its end arrives, if it gives one.
    pub(super) fn said(&self) -> Arc<OnceLock<String>> {
        self.said.clone()
    }

    /// The first message. It says who the app runs for and carries no key.
    pub fn start_message(&self) -> std::result::Result<Vec<u8>, WireError> {
        let state = self.state.lock().expect("app state");
        let context = AppContext {
            principal: state.principal_id.clone(),
            capsule: state.capsule_id.clone(),
            session: state.launch.session.clone(),
            device: state.launch.device.clone(),
            cid: state.launch.cid.clone(),
            agent_did: (state.launch.is_the_agent)
                .then(|| state.launch.principal_did.clone())
                .flatten(),
            sealed: state.sealed,
            holder: (state.paid).then(|| state.launch.holder.clone().unwrap_or_default()),
            pins: self.pins.clone(),
            creators: state
                .modules
                .as_ref()
                .map_or(Vec::new(), |(parts, _)| parts.trusted_creators.clone()),
        };
        pack(&FromHome::Start(context), &[])
    }

    /// What the worker that compiles this app is given: these bytes, which
    /// Home admitted, and the parts it checked for them.
    pub fn source(&self, app: &[u8]) -> std::result::Result<Vec<u8>, WireError> {
        let state = self.state.lock().expect("app state");
        let parts = state.modules.as_ref().map(|(parts, _)| parts.parts());
        super::worker::pack_source(app, parts.into_iter().flatten())
    }

    /// One message from the worker. An error is a broken worker, not a refused
    /// call: the caller ends that process.
    pub fn receive(&mut self, message: Vec<u8>) -> std::result::Result<Option<HomeJob>, WireError> {
        let (id, ask, bytes) = match unpack(message)? {
            (FromWorker::Ask { id, ask }, bytes) => (id, ask, bytes),
            (FromWorker::GaveUp { id }, _) => {
                // Once for each call. A worker that repeats it keeps Home
                // reading, and its app's own events never get their turn.
                if id <= self.gave_up || id > self.last {
                    return Err(WireError::Field("call"));
                }
                self.gave_up = id;
                // The answer may be on its way already. Then this is late.
                self.waiting.take_if(|(waiting, _)| *waiting == id);
                return Ok(None);
            }
            (FromWorker::SelectorRead {}, _) => {
                let state = self.state.lock().expect("app state");
                state
                    .queued_selectors
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                    .map_err(|_| WireError::Field("selector"))?;
                return Ok(None);
            }
            (FromWorker::EndedSaying { why }, _) => {
                if why.len() > MAX_WORDS || self.said.set(why).is_err() {
                    return Err(WireError::Field("words"));
                }
                return Ok(None);
            }
        };
        if id <= self.last {
            return Err(WireError::Field("call"));
        }
        // A v1 line goes to the bridge without the grant book, so only a v1
        // app has it, and a v1 app has nothing else.
        if matches!(ask, Ask::Line {}) == self.v2 {
            return Err(WireError::Field("ask"));
        }
        // The worker links the messaging interface only to an app that pins it.
        if matches!(ask, Ask::SendMessage { .. } | Ask::NextMessage { .. }) {
            let pinned = |pins: &Vec<String>| pins.iter().any(|pin| pin == MESSAGING_PIN);
            if !self.pins.as_ref().is_some_and(pinned) {
                return Err(WireError::Field("ask"));
            }
        }
        // The worker links the proof only to an app that names a paid item.
        if matches!(ask, Ask::AccessProof { .. }) && !self.state.lock().expect("app state").paid {
            return Err(WireError::Field("ask"));
        }
        let mut given_up = None;
        if matches!(ask, Ask::NextMessage { .. }) {
            // The worker lets the app wait once, and says when it gave up.
            if self
                .waiting
                .as_ref()
                .is_some_and(|(_, wait)| !wait.is_closed())
            {
                return Err(WireError::Field("ask"));
            }
            let (wait, ended) = oneshot::channel();
            self.waiting = Some((id, wait));
            given_up = Some(ended);
        }
        self.last = id;
        // A v1 answer has no read hold, and a v1 guest waits for each one. The
        // second may arrive before the first is marked written; a third never.
        let line = matches!(ask, Ask::Line {}).then(|| self.line.clone());
        if line.is_some() && Arc::strong_count(&self.line) > 3 {
            return Err(WireError::Field("call"));
        }
        let state = self.state.clone();
        let share = self.share.clone();
        // The bytes are here already. They count before any work starts.
        let input = {
            let state = state.lock().expect("app state");
            ReadHold::try_reserve(&state.reads, bytes.len())
        };
        Ok(Some(Box::pin(async move {
            let (answer, bytes, hold) = match input {
                Some(input) => match given_up {
                    None => answer(&state, &share, ask, bytes, input).await,
                    Some(mut given_up) => tokio::select! {
                        biased;
                        // The app gave up, or it ended.
                        _ = &mut given_up => {
                            let why = "this app no longer waits".into();
                            (refused(V2BusError::Denied(why)), Vec::new(), None)
                        }
                        answer = answer(&state, &share, ask, bytes, input) => answer,
                    },
                },
                None => {
                    let why = "the host read cap is already in use".into();
                    (refused(V2BusError::Unavailable(why)), Vec::new(), None)
                }
            };
            // Home knows of a stop before the worker does, and the worker ends
            // each open call when it hears of it. A refusal that got there first
            // would look like the app's own failure, so none is sent.
            if locked(&state).book_closed() {
                std::future::pending::<()>().await;
            }
            let instead = |why: V2BusError| {
                let answer = refused(why);
                pack(&FromHome::Answer { id, answer }, &[]).expect("a short refusal")
            };
            let mut message = pack(&FromHome::Answer { id, answer }, &bytes).unwrap_or_else(|_| {
                let why = "the result is over its size limit".into();
                instead(V2BusError::Invalid(why))
            });
            let mut unread = None;
            if message.len() > SHORT {
                let room = message.len().div_ceil(1024) as u32;
                unread = share.unread.clone().try_acquire_many_owned(room).ok();
                if unread.is_none() {
                    let why = "too many answers wait to be read by this person's apps".into();
                    message = instead(V2BusError::Unavailable(why));
                }
            }
            HomeReply {
                message,
                _hold: hold,
                _line: line,
                _unread: unread,
            }
        })))
    }

    fn event_message(event: Event) -> Option<Vec<u8>> {
        let (input, bytes) = input_of(event);
        pack(&FromHome::Event(input), &bytes)
            .inspect_err(|err| tracing::warn!(%err, "an app event was not delivered"))
            .ok()
    }

    /// The next message Home starts. Dropping this future loses nothing.
    pub async fn next_event(&mut self) -> Vec<u8> {
        loop {
            tokio::select! {
                biased;
                Ok(()) = self.revoked_all.changed() => {
                    return pack(&FromHome::RevokedAll {}, &[]).expect("a fixed record");
                }
                Some(event) = self.events.recv() => {
                    if let Some(message) = Self::event_message(event) {
                        return message;
                    }
                }
                else => std::future::pending::<()>().await,
            }
        }
    }

    /// Events that were queued before a stop. They go out ahead of it.
    pub fn queued_events(&mut self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .filter_map(Self::event_message)
            .collect()
    }
}

/// Every check and every bridge call of the in-process guest, in Home.
async fn answer(
    state: &Arc<Mutex<ComponentState>>,
    share: &Arc<Share>,
    ask: Ask<Block>,
    bytes: Vec<u8>,
    input: ReadHold,
) -> Finished {
    // The worker refuses such a name before it asks. Home does not count on it.
    if let Ask::MayInvoke { resource, .. } | Ask::Invoke { resource, .. } = &ask {
        if let Err(why) = refuse_odd_name(resource) {
            return (refused(V2BusError::Invalid(why.into())), Vec::new(), None);
        }
    }
    let result = match ask {
        Ask::Line {} => line(state, share, bytes).await,
        Ask::Request {
            resource,
            actions,
            reason,
        } => grant(state, resource, actions, reason).await,
        Ask::MayInvoke { resource, grant } => {
            let request = InvokeRequest {
                resource,
                operation: String::new(),
                grant,
                params: Vec::new(),
            };
            let grant = locked(state).provider_invoke_grant(&request);
            grant.map(|_| (Answer::MayInvoke {}, Vec::new(), None))
        }
        Ask::Invoke {
            resource,
            operation,
            grant,
            streamed,
        } => {
            let request = InvokeRequest {
                resource,
                operation,
                grant,
                params: Vec::new(),
            };
            if uses_provider_invoke(&request) {
                invoke(state, request, bytes, input).await
            } else {
                read(state, request, bytes, input, streamed).await
            }
        }
        Ask::Present { blocks } => present(state, blocks).await,
        Ask::SendMessage { to, attachments } => {
            let sent = send_message(state, to, attachments, bytes, input).await;
            Ok(sent.unwrap_or_else(|err| (message_refused(err), Vec::new(), None)))
        }
        Ask::NextMessage { finished } => {
            let event = next_message(state, finished).await;
            Ok(event.unwrap_or_else(|err| (message_refused(err), Vec::new(), None)))
        }
        Ask::AccessProof { nonce } => access_proof(state, nonce).await,
    };
    result.unwrap_or_else(|err| (refused(err), Vec::new(), None))
}

fn locked(state: &Mutex<ComponentState>) -> std::sync::MutexGuard<'_, ComponentState> {
    state.lock().expect("app state")
}

async fn line(
    state: &Mutex<ComponentState>,
    share: &Arc<Share>,
    line: Vec<u8>,
) -> V2Result<Finished> {
    let (hostcall, id, principal) = {
        let state = locked(state);
        if state.sealed {
            return Err(V2BusError::Denied(SEALED_BRIDGE.into()));
        }
        (
            state.hostcall.clone(),
            state.capsule_id.clone(),
            state.principal_id.clone(),
        )
    };
    let hostcall = hostcall
        .ok_or_else(|| V2BusError::Unavailable("component bridge is not configured".into()))?;
    let line = String::from_utf8(line)
        .map_err(|_| V2BusError::Invalid("the request is not text".into()))?;
    // The bridge call has a thread that nothing can stop. It keeps its place,
    // and with it this person's share, until it returns: also when the wait or
    // the person's last app has ended.
    let place = share.lines.clone().try_acquire_owned().map_err(|_| {
        V2BusError::Unavailable("too many calls of this person's apps are open".into())
    })?;
    let share = share.clone();
    let call = tokio::task::spawn_blocking(move || {
        let _place = (place, share);
        let _leg = BridgeLegGuard::enter(ComponentBridgeLeg::Caller);
        hostcall(&line, &id, principal.as_deref())
    });
    // The bridge itself ends a question to a person, a little after 30 s.
    let answer = tokio::time::timeout(COMPONENT_RUN_DEADLINE + V2_APPROVAL_DEADLINE, call)
        .await
        .map_err(|_| V2BusError::Timeout("the bridge did not answer in time".into()))?
        .map_err(|_| V2BusError::Internal("the bridge call ended".into()))?
        .map_err(V2BusError::Internal)?;
    Ok((Answer::Line {}, answer.into_bytes(), None))
}

async fn send_message(
    state: &Mutex<ComponentState>,
    to: String,
    attachments: Vec<String>,
    body: Vec<u8>,
    input: ReadHold,
) -> std::result::Result<Finished, V2MessagingError> {
    let body = String::from_utf8(body)
        .map_err(|_| V2MessagingError::Rejected("the message is not text".into()))?;
    drop(input);
    let sent = locked(state).begin_send(&to, &body, &attachments)?;
    let raw = await_v2_bridge(&sent.0.bridge, V2_MESSAGING_SEND_DEADLINE).await;
    let id = locked(state).finish_send(sent, raw)?;
    Ok((Answer::MessageSent { id }, Vec::new(), None))
}

async fn next_message(
    state: &Mutex<ComponentState>,
    finished: Option<u64>,
) -> std::result::Result<Finished, V2MessagingError> {
    let pending = locked(state).begin_next_event(finished)?;
    let raw = await_v2_bridge(&pending.bridge, V2_MESSAGING_NEXT_EVENT_DEADLINE).await;
    let event = locked(state).finish_next_event(pending, raw)?;
    inbox_event(&event)?;
    Ok((
        Answer::MessageEvent {},
        event.to_string().into_bytes(),
        None,
    ))
}

/// Home ends its check itself, or the app is stopped: see the in-process call.
async fn access_proof(state: &Mutex<ComponentState>, nonce: Vec<u8>) -> V2Result<Finished> {
    let refused = |err| match err {
        AccessError::Denied(why) => V2BusError::Denied(why),
        AccessError::Invalid(why) => V2BusError::Invalid(why),
        AccessError::Unavailable(why) => V2BusError::Unavailable(why),
    };
    let bridge = locked(state).begin_access_check(&nonce).map_err(refused)?;
    let raw = await_v2_bridge(&bridge, Duration::MAX).await;
    let data = locked(state).access_answer(raw).map_err(refused)?;
    Ok((Answer::AccessProof {}, data.to_string().into_bytes(), None))
}

async fn grant(
    state: &Mutex<ComponentState>,
    resource: String,
    actions: Vec<String>,
    reason: String,
) -> V2Result<Finished> {
    let pending = locked(state)
        .begin_grant(elastos::bus::types::CapabilityRequest {
            resource,
            actions,
            reason,
        })
        .map_err(v2_error)?;
    let raw = await_v2_bridge(&pending.bridge, V2_APPROVAL_DEADLINE).await;
    let (grant, end, person_did) = {
        let mut state = locked(state);
        let grant = state.finish_grant(pending, raw);
        let mut book = state.grants.lock().expect("grant book");
        let let_go = book.take_let_go();
        let named = !state.launch.is_the_agent
            && book.holds_read_of(elastos_common::localhost::PERSON_IDENTITY_URI);
        drop(book);
        let person = state.launch.principal_did.clone().filter(|_| named);
        (grant, state.end_let_go.clone().filter(|_| let_go), person)
    };
    // The new grant can push out a shared file, as a newer file does.
    if let Some(end) = end {
        end().await;
    }
    let grant = grant.map_err(v2_error)?;
    let answer = Answer::Granted {
        id: grant.id,
        expires_at_ms: grant.expires_at_ms,
        person_did,
    };
    Ok((answer, Vec::new(), None))
}

async fn read(
    state: &Mutex<ComponentState>,
    mut request: InvokeRequest,
    params: Vec<u8>,
    input: ReadHold,
    streamed: bool,
) -> V2Result<Finished> {
    // A full read needs the whole budget. Its few bytes of input are let go
    // here, in the same step that reserves the result.
    request.params = params;
    drop(input);
    let pending = locked(state).begin_read(&request, streamed)?;
    drop(request);
    let raw = await_v2_bridge(&pending.bridge, V2_HOST_DEADLINE).await;
    let read = locked(state).finish_read(pending, raw)?;
    let answer = Answer::Invoked {
        status: read_status(read.revision),
        audit: read.audit,
    };
    Ok((answer, read.bytes, Some(read.hold)))
}

async fn invoke(
    state: &Mutex<ComponentState>,
    request: InvokeRequest,
    body: Vec<u8>,
    input: ReadHold,
) -> V2Result<Finished> {
    let pending = {
        let state = locked(state);
        state.provider_invoke_grant(&request)?;
        refuse_unbounded_invoke_request(&request)?;
        let limit = invoke_body_limit(&request);
        if body.len() > limit {
            return Err(V2BusError::Invalid("invoke body is over the cap".into()));
        }
        let value = invoke_body_object(&body, limit)?;
        drop(body);
        state.begin_provider_invoke(&request, value, input)?
    };
    let deadline = provider_host_deadline(&request.resource, &request.operation);
    let raw = await_v2_bridge(&pending.bridge, deadline).await;
    let done = locked(state).finish_provider_invoke(pending, raw)?;
    let answer = Answer::Invoked {
        status: done.status,
        audit: done.audit,
    };
    Ok((answer, done.bytes, Some(done.hold)))
}

async fn present(state: &Mutex<ComponentState>, blocks: Vec<Block>) -> V2Result<Finished> {
    let prepared = locked(state).present_parts(blocks);
    let (frame, raws, checks) = present_checks(prepared).await?;
    locked(state).store_present(frame, &raws, checks)?;
    Ok((Answer::Presented {}, Vec::new(), None))
}

#[cfg(test)]
#[path = "app_bus_tests.rs"]
pub(super) mod tests;
