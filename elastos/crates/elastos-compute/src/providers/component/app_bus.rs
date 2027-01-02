//! The two ends of one app's bus when the app runs in its own process.
//!
//! [`AppPort`] is the worker's end. It asks and waits. [`WorkerBus`] is Home's
//! end. It owns the grant book, the stored frame, the read budget and the
//! bridge, and it checks every call again: nothing the worker says is trusted.
use super::access::{proof_of, AccessError, AccessProof};
use super::commands::Asked;
use super::larger;
use super::places::{Place, REST_WAIT};
use super::resting::{Rest, Told as ToRest};
use super::v2::elastos::bus::types::{Event, Grant, InvokeRequest, InvokeStatus};
use super::Told;
use super::*;
use crate::providers::bus2_stream::{ReadHold, WindowRead};
use crate::providers::bus2_ui::SELECTION;
use crate::providers::fuel_bucket::{Held, V2_GUEST_MEMORY};
use elastos_common::command_set::{self, CommandError};
use elastos_common::worker_load::app::{
    pack, unpack, Answer, Ask, Context as AppContext, FromHome, FromWorker, Input, Messaging,
    Refusal, Undelivered, MAX_CALLS, MAX_MESSAGE, MAX_WORDS,
};
use elastos_common::worker_load::WireError;
use elastos_common::HOME_VIEW_PIN;
use elastos_frame_rules::v3 as words;
use std::io;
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

fn event_of(input: Input, revision: u64, bytes: Vec<u8>) -> Told {
    let event = match input {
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
        Input::Message { selector: true } => return selector_event(bytes),
        Input::Message { selector: false } => Event::Message(bytes),
    };
    Told { revision, event }
}

pub(super) type EventPipe = (mpsc::UnboundedSender<Told>, mpsc::UnboundedReceiver<Told>);

struct OpenCall {
    answer: oneshot::Sender<(Answer, Vec<u8>)>,
    /// The app is at work until this is answered.
    works: bool,
}

/// A call that only waits: for a person, or for news. An app may rest over it.
fn only_waits(ask: &Ask<Block>) -> bool {
    match ask {
        Ask::Request { .. } | Ask::NextMessage { .. } => true,
        Ask::Messaging { call } => {
            matches!(call, Messaging::Choose {} | Messaging::NextEvent { .. })
        }
        Ask::Command { command, .. } => {
            matches!(command, command_set::Command::NextEvent { .. })
        }
        // The next event of a larger screen.
        Ask::Screen { call } => call.get("next_events").is_some(),
        Ask::Invoke {
            resource,
            operation,
            ..
        } => {
            operation == "submit_agent_plan"
                || one_name(resource) == "localhost://people/app/summary"
                || one_name(resource) == "localhost://chat/app/news"
                // The next question of a contact's app.
                || operation == "next"
                    && one_name(resource).starts_with("elastos://connections/answer/")
        }
        _ => false,
    }
}

struct Calls {
    last: u64,
    open: HashMap<u64, OpenCall>,
    /// `None` once this app is stopping. No call starts after that.
    events: Option<mpsc::UnboundedSender<Told>>,
}

/// The worker's end. `send` writes one whole message or ends the process.
pub struct AppPort {
    send: Box<dyn Fn(Vec<u8>) + Send + Sync>,
    context: AppContext,
    calls: Mutex<Calls>,
    /// What this guest holds, so an open stream ends when its grant does.
    grants: Arc<Mutex<crate::providers::bus2_ui::GrantBook>>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Told>>>,
    /// Stop took a call away from this guest, so its next error is that stop's.
    cut: AtomicBool,
    /// What Home last said about how much this app may work.
    work: AtomicU64,
    /// Holds the guest still while Home has no place for it.
    rest: Rest,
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
        let mut grants = crate::providers::bus2_ui::GrantBook::default();
        // As many as Home's own book holds for this app.
        if context.pins.iter().any(|pin| pin == larger::PIN) {
            grants.hold_at_most(crate::providers::screen::MAX_GRANTS);
        }
        Ok(Arc::new(Self {
            send: Box::new(send),
            context,
            calls: Mutex::new(Calls {
                last: 0,
                open: HashMap::new(),
                events: Some(events),
            }),
            grants: Arc::new(Mutex::new(grants)),
            receiver: Mutex::new(Some(receiver)),
            cut: AtomicBool::new(false),
            work: AtomicU64::new(words::WORK_HIDDEN),
            rest: Rest::default(),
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
                let _ = waiting.answer.send((answer, bytes));
            }
            FromHome::Work { per_second } => {
                self.work
                    .store(per_second.min(words::WORK_MOVING), Ordering::Relaxed);
            }
            FromHome::Rest { now } => self.rest.begin(now),
            FromHome::Wake { may } => self.rest.end(usize::try_from(may).map_err(|_| invalid())?),
            FromHome::RevokedAll {} => {
                self.grants.lock().expect("grant book").revoke_all_held();
            }
            FromHome::Event { revision, input } => {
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
                    let _ = events.send(event_of(input, revision, bytes));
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
        drop(calls);
        self.rest.stop();
    }

    /// Runs the guest of this process, and holds it still while the app rests.
    pub(super) async fn hold<T>(&self, held: Arc<Held>, guest: impl Future<Output = T>) -> T {
        let tell = |told| {
            let told = match told {
                ToRest::Rested(holds) => FromWorker::<Block>::Rested {
                    holds: holds as u64,
                },
                ToRest::Stirred => FromWorker::Stirred {},
                ToRest::Works => FromWorker::Works {},
                ToRest::Idle => FromWorker::Idle {},
            };
            (self.send)(pack(&told, &[]).expect("a short record"));
        };
        let works = || {
            let calls = self.calls.lock().expect("app calls");
            calls.open.values().any(|call| call.works)
        };
        let may = match self.context.may {
            0 => V2_GUEST_MEMORY,
            may => usize::try_from(may).unwrap_or(V2_GUEST_MEMORY),
        };
        held.allow(may.min(V2_GUEST_MEMORY));
        self.rest.hold(held, works, tell, guest).await
    }

    pub(super) fn cut_by_stop(&self) -> bool {
        self.cut.load(Ordering::Acquire)
    }

    pub(super) fn attach(self: &Arc<Self>, state: &mut ComponentState) {
        let context = self.context.clone();
        state.sealed = context.sealed;
        state.paid = context.holder.is_some();
        state.view = context.pins.iter().any(|pin| pin == HOME_VIEW_PIN);
        state.form = self.form();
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

    pub(super) fn creators(&self) -> Vec<String> {
        self.context.creators.clone()
    }

    /// How this app holds its rights.
    pub(super) fn form(&self) -> Form {
        match self.context.handles {
            true => Form::Handles,
            false => Form::Earlier,
        }
    }

    /// The interface packages that this guest names. A v1 app names none.
    pub(super) fn pins(&self) -> &[String] {
        &self.context.pins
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
            let works = !only_waits(&ask);
            let message = pack(&FromWorker::Ask { id, ask }, bytes)
                .map_err(|_| (Refusal::Invalid, "the call is over its size limit".into()))?;
            calls.last = id;
            calls.open.insert(id, OpenCall { answer: tx, works });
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
        // Home must not keep an event for a wait that nobody waits for, nor a
        // question that the app took back.
        let waits = ask.waits_for_a_message() || ask.asks_a_person();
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

    /// A call of the agreed form, and what Home said.
    pub(super) async fn messaging(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        call: Messaging,
        bytes: Vec<u8>,
    ) -> std::result::Result<serde_json::Value, V2MessagingError> {
        let ask = Ask::Messaging { call };
        match Self::ask_home(accessor, self, ask, bytes).await {
            Ok((Answer::Messaging {}, said)) => serde_json::from_slice(&said)
                .map_err(|_| V2MessagingError::Rejected("unexpected answer".into())),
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

    /// A command or a frame of `elastos:commands`.
    pub(super) async fn ask_people(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        service: Option<command_set::Service>,
        capability: &str,
        asked: Asked,
    ) -> std::result::Result<command_set::Outcome, command_set::Refusal> {
        let capability = capability.to_string();
        let ask = match asked {
            Asked::Command(command) => Ask::Command {
                service,
                capability,
                command,
            },
            Asked::Media(call) => Ask::Media { capability, call },
        };
        let answer = Self::ask_home(accessor, self, ask, Vec::new()).await;
        Err(match answer {
            Ok((Answer::Commanded(outcome), _)) => return Ok(outcome),
            Ok((Answer::CommandRefused { why, words }, _)) => command_set::Refusal::new(why, words),
            Ok(_) => command_set::Refusal::new(CommandError::Rejected, "unexpected answer"),
            Err((Refusal::Denied, _)) => {
                command_set::Refusal::new(CommandError::CarrierOffline, "this app is stopping")
            }
            Err((Refusal::Invalid, why)) => command_set::Refusal::new(CommandError::Rejected, why),
            Err((_, why)) => command_set::Refusal::new(CommandError::Busy, why),
        })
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
        // The file of a name that Home told is in Home's book alone.
        if !grant.resource.starts_with(words::GIVEN) {
            self.hold_asked(&grant, epoch)?;
        }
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
    ) -> V2Result<u64> {
        match Self::ask(accessor, self, Ask::Present { blocks }, Vec::new()).await? {
            (Answer::Presented { revision }, _) => Ok(revision),
            _ => Err(unexpected()),
        }
    }

    pub(super) async fn show(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        scene: Vec<u8>,
    ) -> V2Result<()> {
        // Home checks what is in it. A longer one is not worth the way.
        if scene.len() > elastos_home_desk::MAX_SCENE {
            return Err(V2BusError::Invalid("the scene is over its limit".into()));
        }
        match Self::ask(accessor, self, Ask::ShowDesk {}, scene).await? {
            (Answer::Presented { .. }, _) => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// One call of the larger screen. An app that works more than Home allows
    /// it now pauses here until it has caught up; it is not ended for that.
    pub(super) async fn screen(
        &self,
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        call: words::Call,
        bytes: Vec<u8>,
    ) -> V2Result<(words::Reply, Vec<u8>)> {
        let shows = matches!(call, words::Call::Show { .. });
        let call = serde_json::to_value(&call)
            .map_err(|_| V2BusError::Internal("the call was not encoded".into()))?;
        let bucket = accessor.with(|mut access| access.get().fuel_bucket.clone());
        let work = |bucket: &Mutex<crate::providers::fuel_bucket::FuelBucket>| {
            let mut bucket = bucket.lock().expect("fuel");
            bucket.refill_at(self.work.load(Ordering::Relaxed));
            bucket.pause()
        };
        let pause = bucket
            .as_ref()
            .map_or(Duration::ZERO, |bucket| work(bucket));
        if !pause.is_zero() {
            tokio::time::sleep(pause.min(Duration::from_secs(1))).await;
        }
        let asked = Instant::now();
        let answer = match Self::ask(accessor, self, Ask::Screen { call }, bytes).await {
            Ok((Answer::Screen { reply }, bytes)) => serde_json::from_value(reply)
                .map(|reply| (reply, bytes))
                .map_err(|_| unexpected()),
            Ok(_) => Err(unexpected()),
            Err(why) => Err(why),
        };
        if let Some(bucket) = &bucket {
            work(bucket);
            if has_waited(shows, &answer, asked.elapsed()) {
                bucket.lock().expect("fuel").waited();
            }
        }
        answer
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
    ) -> V2Result<WholeAnswer> {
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
        Ok(WholeAnswer {
            status: InvokeStatus { status, audit },
            bytes,
            hold,
            grant,
        })
    }
}

/// Whether a call of the larger screen gives the app a new time slice. A picture
/// that Home took does: Home paces these itself. One that it did not take is
/// answered at once.
fn has_waited(shows: bool, answer: &V2Result<(words::Reply, Vec<u8>)>, took: Duration) -> bool {
    shows && matches!(answer, Ok((words::Reply::Yes(true), _))) || took > DEADLINE_TICK
}

/// The bytes of a result as the guest's stream, and the trailer after them.
pub(super) fn open_result(
    accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
    answer: WholeAnswer,
) -> V2Result<ProviderInvokeOut> {
    let WholeAnswer {
        status,
        bytes,
        hold,
        grant,
    } = answer;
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

mod home_end;
pub use home_end::*;

/// The next change in how much an app may work. Never, for an app without the
/// larger screen.
async fn changed_work(
    work: &mut Option<watch::Receiver<crate::providers::screen::Work>>,
) -> Option<u64> {
    match work {
        Some(work) => match work.changed().await {
            Ok(()) => Some(work.borrow_and_update().per_second()),
            Err(_) => std::future::pending().await,
        },
        None => std::future::pending().await,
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
        } => match resource.strip_prefix(words::GIVEN) {
            Some(name) => given_file(state, name, &actions),
            None => grant(state, resource, actions, reason).await,
        },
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
        Ask::ShowDesk {} => {
            drop(input);
            let kept = locked(state).keep_scene(bytes);
            kept.map(|()| (Answer::Presented { revision: 0 }, Vec::new(), None))
        }
        Ask::SendMessage { to, attachments } => {
            let sent = send_message(state, to, attachments, bytes, input).await;
            Ok(sent.unwrap_or_else(|err| (message_refused(err), Vec::new(), None)))
        }
        Ask::NextMessage { finished } => {
            let event = next_message(state, finished).await;
            Ok(event.unwrap_or_else(|err| (message_refused(err), Vec::new(), None)))
        }
        Ask::Messaging { call } => {
            let said = super::people::answer(state, call, bytes, input).await;
            Ok(said.map_or_else(
                |err| (message_refused(err), Vec::new(), None),
                |said| (Answer::Messaging {}, said.to_string().into_bytes(), None),
            ))
        }
        Ask::AccessProof { nonce } => access_proof(state, nonce).await,
        Ask::Command {
            service,
            capability,
            command,
        } => Ok(carry_out(state, service, &capability, Asked::Command(command)).await),
        Ask::Media { capability, call } => {
            Ok(carry_out(state, None, &capability, Asked::Media(call)).await)
        }
        Ask::Screen { call } => screen(state, call, bytes, input).await,
    };
    result.unwrap_or_else(|err| (refused(err), Vec::new(), None))
}

/// What this run may do now, for its larger screen.
struct RunRights(Arc<Mutex<ComponentState>>);

impl crate::providers::screen::Rights for RunRights {
    fn allows(&self, resource: &str, action: &str) -> bool {
        let state = locked(&self.0);
        let book = state.grants.lock().expect("grant book");
        !state.book_closed() && book.holds_exactly(resource, action)
    }

    fn reads(&self, grant: &str) -> bool {
        let state = locked(&self.0);
        let book = state.grants.lock().expect("grant book");
        !state.book_closed() && book.one_file(grant).is_some()
    }

    fn read<'a>(
        &'a self,
        grant: &'a str,
        from: u64,
        max: u32,
    ) -> crate::providers::screen::Later<'a, crate::providers::screen::FilePart> {
        Box::pin(async move {
            let resource = {
                let state = locked(&self.0);
                let book = state.grants.lock().expect("grant book");
                book.one_file(grant)
            };
            let resource = resource
                .ok_or_else(|| words::Refused::denied("this app may not read that file"))?;
            let request = InvokeRequest {
                resource,
                operation: "read".into(),
                grant: Some(grant.to_owned()),
                params: serde_json::json!({ "offset": from, "length": max })
                    .to_string()
                    .into_bytes(),
            };
            let pending = locked(&self.0).begin_read(&request, false);
            let pending = pending.map_err(own_refusal)?;
            let raw = await_v2_bridge(&pending.bridge, V2_HOST_DEADLINE).await;
            let read = locked(&self.0).finish_read(pending, raw);
            let read = read.map_err(own_refusal)?;
            Ok(crate::providers::screen::FilePart {
                bytes: read.bytes,
                revision: read.revision,
            })
        })
    }

    /// The same call as `providers.invoke`, with the same rules for it.
    fn invoke<'a>(
        &'a self,
        resource: String,
        operation: String,
        grant: Option<String>,
        body: Vec<u8>,
        limit: Duration,
    ) -> crate::providers::screen::Later<'a, Vec<u8>> {
        Box::pin(async move {
            refuse_odd_name(&resource).map_err(words::Refused::invalid)?;
            // It has calls of its own there, and the general one is none of them.
            if resource.starts_with(CONNECTIONS) && locked(&self.0).form == Form::Handles {
                return Err(words::Refused::denied(NOT_IN_THE_GENERAL_CALL));
            }
            let request = InvokeRequest {
                resource,
                operation,
                grant,
                params: Vec::new(),
            };
            let input = {
                let state = locked(&self.0);
                ReadHold::try_reserve(&state.reads, body.len())
            };
            let full = || words::Refused::unavailable("the host read cap is already in use");
            let input = input.ok_or_else(full)?;
            let done = match uses_provider_invoke(&request) {
                true => invoke_within(&self.0, request, body, input, limit).await,
                false => read(&self.0, request, body, input, false).await,
            };
            Ok(done.map_err(own_refusal)?.1)
        })
    }
}

fn own_refusal(err: V2BusError) -> words::Refused {
    use words::Why;
    let (why, said) = match err {
        V2BusError::Denied(said) => (Why::Denied, said),
        V2BusError::NotFound(said) => (Why::NotFound, said),
        V2BusError::Invalid(said) => (Why::Invalid, said),
        V2BusError::Unavailable(said) => (Why::Unavailable, said),
        V2BusError::Timeout(said) => (Why::Timeout, said),
        V2BusError::Conflict(said) => (Why::Conflict, said),
        V2BusError::Internal(said) => (Why::Internal, said),
    };
    words::Refused::new(why, said)
}

/// One call of the larger screen. Every check is in [`crate::providers::screen`].
async fn screen(
    state: &Arc<Mutex<ComponentState>>,
    call: serde_json::Value,
    bytes: Vec<u8>,
    input: ReadHold,
) -> V2Result<Finished> {
    let screen = {
        let state = locked(state);
        if state.sealed {
            return Err(V2BusError::Denied(SEALED_BRIDGE.into()));
        }
        state.screen.clone()
    };
    let screen = screen.ok_or_else(|| V2BusError::Unavailable("this app has no screen".into()))?;
    let call: words::Call = serde_json::from_value(call)
        .map_err(|_| V2BusError::Invalid("this is no call of the screen".into()))?;
    let rights: Arc<dyn crate::providers::screen::Rights> = Arc::new(RunRights(state.clone()));
    let answered = screen.call(&rights, call, bytes).await;
    drop(input);
    let (reply, bytes) = answered.map_err(larger::refused)?;
    let reply = serde_json::to_value(&reply)
        .map_err(|_| V2BusError::Internal("the answer was not encoded".into()))?;
    Ok((Answer::Screen { reply }, bytes, None))
}

/// The same call from an app in this process, which only a test build has. Such
/// an app holds no grants, so every call that needs one is refused.
#[cfg(any(test, feature = "test-hooks"))]
pub(super) async fn screen_here(
    screen: &Arc<crate::providers::screen::AppScreen>,
    call: words::Call,
    bytes: Vec<u8>,
) -> V2Result<(words::Reply, Vec<u8>)> {
    let nothing = ComponentState::new(None, String::new(), None);
    let rights: Arc<dyn crate::providers::screen::Rights> =
        Arc::new(RunRights(Arc::new(Mutex::new(nothing))));
    let answered = screen.call(&rights, call, bytes).await;
    answered.map_err(larger::refused)
}

pub(super) fn locked(state: &Mutex<ComponentState>) -> std::sync::MutexGuard<'_, ComponentState> {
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

/// A command or a frame, with the grant that the app names.
async fn carry_out(
    state: &Mutex<ComponentState>,
    service: Option<command_set::Service>,
    capability: &str,
    asked: Asked,
) -> Finished {
    let pending = locked(state).begin_asked(service, capability, asked);
    let outcome = match pending {
        Ok(pending) => {
            let raw = pending.answer().await;
            locked(state).finish_asked(&pending, raw)
        }
        Err(refusal) => Err(refusal),
    };
    let answer = match outcome {
        Ok(outcome) => Answer::Commanded(outcome),
        Err(command_set::Refusal { error: why, words }) => Answer::CommandRefused { why, words },
    };
    (answer, Vec::new(), None)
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
    let raw = await_v2_bridge(&pending.bridge, HOME_ENDS_IT).await;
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

/// The right to a file that this run got already, by the name in Home's answer.
/// Nobody is asked again.
fn given_file(
    state: &Arc<Mutex<ComponentState>>,
    name: &str,
    actions: &[String],
) -> V2Result<Finished> {
    let screen = locked(state).screen.clone();
    let rights: Arc<dyn crate::providers::screen::Rights> = Arc::new(RunRights(state.clone()));
    if actions != ["read"] || !screen.is_some_and(|screen| screen.has_given(&rights, name)) {
        return Err(V2BusError::Denied(
            "this app was not given such a file".into(),
        ));
    }
    let answer = Answer::Granted {
        id: name.into(),
        expires_at_ms: None,
        person_did: None,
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
    let deadline = provider_host_deadline(&request.resource, &request.operation);
    invoke_within(state, request, body, input, deadline).await
}

async fn invoke_within(
    state: &Mutex<ComponentState>,
    request: InvokeRequest,
    body: Vec<u8>,
    input: ReadHold,
    deadline: Duration,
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
    let revision = locked(state).store_present(frame, &raws, checks)?;
    Ok((Answer::Presented { revision }, Vec::new(), None))
}

#[cfg(test)]
#[path = "app_bus_tests.rs"]
pub(super) mod tests;
