//! App messages (`elastos:messaging/inbox`). An app names a person. The
//! message goes only to the device that person's signed Profile authorizes,
//! and the receiving Home accepts it only from the device the sender's signed
//! Profile authorizes. Both ends ask the same `RuntimeDidRouteResolver`, so
//! both people must have accepted each other as contacts.
//!
//! The Runtime names the sender. An app cannot choose who it sends as.
//! The queue is in memory: a restart drops messages no app has taken.
//!
//! The app that sent a message, and no other app, hears what became of it:
//! `delivered` once the recipient's Home holds it, and `read` once an app of
//! the recipient is finished with it, which does not say that the person saw
//! it. A `read` notice is sent once, so one that cannot reach the sender's
//! Home is lost.
//!
//! The app's Runtime names a message before it sends it. What the app hears:
//!
//! | what happened | `send` answers |
//! |---|---|
//! | the recipient's Home took the message | the message ID |
//! | it is full | `busy` |
//! | it refused, or is too old to know the call | `rejected` |
//! | nothing was sent: no route, no connection, Home not ready | `unreachable` |
//! | it was sent, and no answer came, or none that can be read here | `timeout` with the message ID |
//! | a notice came before any of these | the message ID |
//!
//! After `timeout` a later answer or notice names that ID. Only
//! [`outcome_of_delivery`] reads what a delivery brought. The door, the bridge
//! and the app's Runtime answer `timeout` with the ID when they stop waiting.
//!
//! An event handed to an app is lent to that launch of it. The app is finished
//! with it when it asks for the next one. Until then no other launch gets the
//! event. Whenever one asks, the inbox looks up which launches may read now,
//! and an event that any other launch holds is free for it to take. So no news
//! of an ended app can be missed, and none can be old.

use super::*;
use crate::carrier::peer_answered_no;
use crate::did_route_resolver::{
    DidRouteBinding, DidRouteResolver, RuntimeDidRouteResolver, CONTACT_STORE_UNAVAILABLE,
};
use elastos_common::localhost::is_webspace_object;
use serde_json::{json, Value};
use std::time::Duration;

pub(crate) const APP_DELIVER_OP: &str = "app_deliver";
pub(super) const APP_READ_OP: &str = "app_read";
pub(super) const APP_SEND_OP: &str = "app_send";
pub(super) const APP_NEXT_EVENT_OP: &str = "app_next_event";
const APP_SOURCE: &str = "messaging-inbox";
const LOCAL_TRANSPORT: &str = "runtime-local-provider-plane";

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_ATTACHMENTS: usize = 16;
const MAX_ATTACHMENT_BYTES: usize = 512;
const MAX_QUEUED: usize = 64;
/// Sent messages whose `read` is still open, and waiting notices, for one
/// person. The oldest gives way: a notice never stops a message.
const MAX_NOTICES: usize = 256;
/// For a whole `send`, however many addresses it tries. It lies inside the
/// 9 s that Home's child waits and the worker's 10 s, and counts from the
/// moment Home gets the call. The delivery itself may go on, and its result is
/// then a notice.
const SEND_WAIT: Duration = Duration::from_millis(7_500);
const CONNECT_TIMEOUT_MS: u64 = 2_000;
/// Longer than the app waits: a late answer still becomes a notice.
const REPLY_WAIT_MS: u64 = 30_000;
/// Inside the worker's 30 s `next-event` deadline.
#[cfg(unix)]
const NEXT_EVENT_WAIT: Duration = Duration::from_secs(25);
#[cfg(unix)]
const NEXT_EVENT_POLL: Duration = Duration::from_millis(250);

pub(crate) type Refusal = (&'static str, &'static str);
const NOT_VERIFIED: Refusal = (
    "rejected",
    "this person is not one of your verified contacts",
);
pub(crate) const NOT_ACCEPTED: Refusal = ("rejected", "the recipient did not accept this message");
const INBOX_FULL: Refusal = ("busy", "the recipient's inbox is full");
pub(crate) const UNREACHABLE: Refusal =
    ("unreachable", "the recipient's Home could not be reached");
/// Nobody knows whether the message arrived. The app gets its ID instead of
/// these words.
pub(crate) const NO_ANSWER: Refusal = ("timeout", "the recipient's Home gave no answer in time");
const UNAVAILABLE: Refusal = ("unavailable", "messages are not available on this Home");
const TOO_LARGE: Refusal = ("payload_too_large", "the message is over a size limit");
const BAD_ATTACHMENT: Refusal = ("rejected", "an attachment is not a WebSpace reference");

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppMessage {
    /// Made by the app's Runtime. An app cannot choose it.
    pub(crate) message_id: String,
    to: String,
    body: String,
    pub(crate) attachments: Vec<String>,
}

/// What an app can ask of its person's messages.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum AppCall {
    Send(AppMessage),
    NextEvent(NextEvent),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NextEvent {
    /// The loan that reached the app before this call. The app's Runtime says
    /// it, not the app. Without it the app gets a lent event again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finished: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppDelivery {
    op: String,
    to: String,
    from: String,
    message_id: String,
    body: String,
    attachments: Vec<String>,
}

/// A recipient's Home says that one of their apps took a message.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppRead {
    op: String,
    to: String,
    from: String,
    message_id: String,
}

/// A message on its way to `to`. Only `app` hears what becomes of it, in the
/// launch that sent it or a later one.
struct SentMessage {
    message_id: String,
    to: String,
    app: String,
    /// The call that sent it has its answer.
    answered: bool,
    /// The app still waits for what `send` answers.
    waiting: bool,
    delivered: bool,
    read: bool,
}

/// What waits for one person's apps.
#[derive(Default)]
pub(super) struct AppInbox {
    messages: VecDeque<Value>,
    sent: VecDeque<SentMessage>,
    /// `(app, event)`, oldest first.
    notices: VecDeque<(String, Value)>,
    /// The one event each launch holds. A message keeps its place in the
    /// queue's limit, so one that comes back always fits.
    lent: BTreeMap<String, Loan>,
    loans: u64,
    /// Sender and message ID of the last messages taken in. A sender's Home
    /// that got no answer may deliver a message again. [`AppInbox::knows`]
    /// also looks at every message that is still here.
    taken_in: VecDeque<(String, String)>,
}

struct Loan {
    number: u64,
    app: String,
    event: Value,
    /// The loans of this event before, by launch. A launch that had it does
    /// not get it again, whoever had it since.
    before: Vec<(String, u64)>,
}

fn push_bounded<T>(queue: &mut VecDeque<T>, item: T) {
    if queue.len() >= MAX_NOTICES {
        queue.pop_front();
    }
    queue.push_back(item);
}

impl AppInbox {
    fn notice(&mut self, app: &str, kind: &str, message_id: &str) {
        let event = json!({"kind": kind, "message_id": message_id});
        push_bounded(&mut self.notices, (app.to_string(), event));
    }

    /// The recipient's Home holds the message. A read notice can overtake
    /// this answer; it has then said `delivered` itself.
    fn delivered(&mut self, message_id: &str) {
        let Some(sent) = self.sent.iter_mut().find(|s| s.message_id == message_id) else {
            return;
        };
        if !std::mem::replace(&mut sent.delivered, true) {
            let app = sent.app.clone();
            self.notice(&app, "delivered", message_id);
        }
    }

    /// `reader` can speak only for a message that was sent to them, once.
    fn read(&mut self, reader: &str, message_id: &str) -> bool {
        let unread =
            |sent: &SentMessage| sent.message_id == message_id && sent.to == reader && !sent.read;
        let Some(index) = self.sent.iter().position(unread) else {
            return false;
        };
        self.delivered(message_id);
        let sent = &mut self.sent[index];
        sent.read = true;
        let app = sent.app.clone();
        self.notice(&app, "read", message_id);
        self.forget_settled();
        true
    }

    /// The call that sent the message has ended. A message that was read did
    /// arrive, whatever became of the answer. Without an answer the message
    /// stays noted, because it can still be read.
    fn answered(&mut self, message_id: &str, outcome: Result<(), Refusal>) -> Result<(), Refusal> {
        if outcome.is_ok() {
            self.delivered(message_id);
        }
        let Some(index) = self.sent.iter().position(|s| s.message_id == message_id) else {
            return outcome;
        };
        let sent = &mut self.sent[index];
        sent.answered = true;
        let arrived = sent.delivered;
        if !arrived && outcome != Err(NO_ANSWER) {
            self.sent.remove(index);
        }
        self.forget_settled();
        match arrived {
            true => Ok(()),
            false => outcome,
        }
    }

    /// Nothing more can come about a message that was read, once its call and
    /// the app that waited for it are done.
    fn forget_settled(&mut self) {
        self.sent
            .retain(|sent| !(sent.read && sent.answered && !sent.waiting));
    }

    /// The app that sent the message stops waiting. Says whether the message
    /// is known to have arrived by then.
    fn stop_waiting(&mut self, message_id: &str) -> bool {
        let Some(sent) = self.sent.iter_mut().find(|s| s.message_id == message_id) else {
            return false;
        };
        sent.waiting = false;
        let arrived = sent.delivered;
        self.forget_settled();
        arrived
    }

    /// Whether this message was taken in before.
    fn knows(&self, from: &str, message_id: &str) -> bool {
        let held = self.lent.values().map(|loan| &loan.event);
        let mut here = self.messages.iter().chain(held);
        here.any(|event| event["from"] == from && event["message_id"] == message_id)
            || self
                .taken_in
                .iter()
                .any(|(sender, id)| sender == from && id == message_id)
    }

    fn is_full(&self) -> bool {
        let lent = self.lent.values();
        let lent = lent.filter(|loan| loan.event["kind"] == "received");
        self.messages.len() + lent.count() >= MAX_QUEUED
    }

    /// The event that `launch` is finished with: the one it holds, or one that
    /// it had before and that nobody holds now.
    fn finish(&mut self, launch: &str, finished: Option<u64>, readers: &[String]) -> Option<Value> {
        let finished = finished?;
        let (holder, _) = self.lent.iter().find(|(holder, loan)| {
            let had = (launch.to_string(), finished);
            (*holder == launch && loan.number == finished)
                || (!readers.contains(holder) && loan.before.contains(&had))
        })?;
        let holder = holder.clone();
        let event = self.lent.remove(&holder)?.event;
        self.note_taken_in(&event);
        Some(event)
    }

    /// The message was known while it was here. From now on this is what
    /// remembers it.
    fn note_taken_in(&mut self, event: &Value) {
        if let (Some(from), Some(id)) = (event["from"].as_str(), event["message_id"].as_str()) {
            let message = (from.to_string(), id.to_string());
            self.taken_in.retain(|known| *known != message);
            push_bounded(&mut self.taken_in, message);
        }
    }

    /// The oldest event of this kind that a launch holds which may not read
    /// now, and that `launch` never had. It leaves that launch here, and not
    /// before.
    fn take_free(
        &mut self,
        launch: &str,
        readers: &[String],
        wanted: impl Fn(&Loan) -> bool,
    ) -> Option<Loan> {
        let free = self.lent.iter().filter(|(holder, loan)| {
            !readers.contains(holder)
                && !loan.before.iter().any(|(had, _)| had == launch)
                && wanted(loan)
        });
        let (holder, _) = free.min_by_key(|(_, loan)| loan.number)?;
        let holder = holder.clone();
        let mut loan = self.lent.remove(&holder)?;
        loan.before.push((holder, loan.number));
        Some(loan)
    }

    /// The event that `launch` holds, or else the next one, which it then
    /// holds: first a notice for `app`, then a message. What an ended launch
    /// held comes before what nobody had yet.
    fn lend(&mut self, app: &str, launch: &str, readers: &[String]) -> Option<Value> {
        if !self.lent.contains_key(launch) {
            let is_message = |loan: &Loan| loan.event["kind"] == "received";
            let own = |loan: &Loan| loan.app == app && !is_message(loan);
            let mut loan = match self.take_free(launch, readers, own) {
                Some(loan) => loan,
                None => {
                    let notice = self.notices.iter().position(|(owner, _)| owner == app);
                    let notice = notice.and_then(|index| self.notices.remove(index));
                    let new = |event| Loan {
                        number: 0,
                        app: app.to_string(),
                        event,
                        before: Vec::new(),
                    };
                    match notice {
                        Some((_, event)) => new(event),
                        None => match self.take_free(launch, readers, is_message) {
                            Some(loan) => loan,
                            None => new(self.messages.pop_front()?),
                        },
                    }
                }
            };
            self.loans += 1;
            loan.number = self.loans;
            loan.app = app.to_string();
            self.lent.insert(launch.to_string(), loan);
            // Notices that ended launches hold have the bound of all notices.
            while self.lent.len() > MAX_NOTICES + MAX_QUEUED {
                if self
                    .take_free("", readers, |loan| !is_message(loan))
                    .is_none()
                {
                    break;
                }
            }
        }
        let loan = self.lent.get(launch)?;
        let mut event = loan.event.clone();
        event["loan"] = json!(loan.number);
        Some(event)
    }
}

/// The answer to a reference that names no WebSpace object.
#[cfg(unix)]
pub(crate) fn bad_attachment() -> Value {
    refused(BAD_ATTACHMENT)
}

fn refused((code, message): Refusal) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

/// What became of a delivery: the third column of the table above.
/// `Unavailable` and local errors come before anything is sent. After that,
/// the route says whether the other Home answered or the way broke off.
pub(crate) fn outcome_of_delivery(result: &Result<Value, ProviderError>) -> Result<(), Refusal> {
    match result {
        Ok(answer) if answer["status"] == "ok" => Ok(()),
        Ok(answer) if says(answer, INBOX_FULL) => Err(INBOX_FULL),
        Ok(answer) if says(answer, NOT_ACCEPTED) => Err(NOT_ACCEPTED),
        // An answer that is neither, or none inside the reply.
        Ok(_) => Err(NO_ANSWER),
        Err(ProviderError::Io(_)) => Err(NO_ANSWER),
        Err(ProviderError::Provider(why)) => {
            let sent = ["invocation failed: ", "route failed: "]
                .iter()
                .find_map(|end| why.split_once(end));
            match sent {
                None => Err(UNREACHABLE),
                Some((_, cause)) if peer_answered_no(cause) => Err(NOT_ACCEPTED),
                Some(_) => Err(NO_ANSWER),
            }
        }
        Err(_) => Err(UNREACHABLE),
    }
}

/// Whether the other Home's inbox gave this refusal in so many words.
fn says(answer: &Value, (code, _): Refusal) -> bool {
    answer["status"] == "error" && answer["code"] == code
}

/// What `send` answers for a message nobody knows about. No other words come
/// with this code, because an app keeps them as the message's ID.
pub(crate) fn may_have_arrived(message_id: &str) -> Value {
    json!({"status": "error", "code": NO_ANSWER.0, "message": message_id})
}

fn check_content(body: &str, attachments: &[String]) -> Result<(), Refusal> {
    if body.len() > MAX_BODY_BYTES
        || attachments.len() > MAX_ATTACHMENTS
        || attachments.iter().any(|a| a.len() > MAX_ATTACHMENT_BYTES)
    {
        return Err(TOO_LARGE);
    }
    if !attachments.iter().all(|uri| is_webspace_object(uri)) {
        return Err(BAD_ATTACHMENT);
    }
    Ok(())
}

/// The one device `did`'s signed Profile authorizes. A key that is no
/// contact's Profile resolves as a bare device, and is refused here.
fn verified_device(context: &DirectContext, did: &str) -> Result<String, Refusal> {
    match RuntimeDidRouteResolver::new(Arc::downgrade(&context.contact_store)).resolve(did) {
        Ok(route) if route.binding == DidRouteBinding::ProfileToDevice => Ok(route.device_did),
        Err(reason) if reason == CONTACT_STORE_UNAVAILABLE => Err(UNAVAILABLE),
        _ => Err(NOT_VERIFIED),
    }
}

/// Only [`invoke_for_app`] builds this stamp. A peer's call always carries
/// the peer transport and its source device.
fn is_local_app_call(runtime: &Value) -> bool {
    runtime["source"] == APP_SOURCE
        && runtime["transport"] == LOCAL_TRANSPORT
        && runtime["carrier"].is_null()
}

/// Who asks: an app, which launch of it, and the person it was opened for.
#[cfg(unix)]
pub(crate) struct Asker<'a> {
    pub person: Option<&'a str>,
    /// Stays the same when the app is opened again.
    pub app: &'a str,
    pub launch: &'a str,
    /// When this process got the call.
    pub since: std::time::Instant,
}

/// Launches of this process that have asked for an event and not ended.
#[cfg(unix)]
static READERS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

#[cfg(unix)]
fn readers_here() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    READERS.lock().unwrap_or_else(|error| error.into_inner())
}

/// One app call from an app in this process.
#[cfg(unix)]
pub(crate) async fn invoke_for_app(
    registry: &ProviderRegistry,
    asker: &Asker<'_>,
    call: &AppCall,
    stopped: impl Fn() -> bool,
) -> Value {
    if matches!(call, AppCall::NextEvent(_)) && !stopped() {
        readers_here().insert(asker.launch.to_string());
    }
    ask(registry, asker, call, stopped).await
}

/// The launches that may read messages now, in this process and in the one
/// that Home started.
fn readers() -> Vec<String> {
    #[cfg(unix)]
    {
        let mut readers = crate::api::home_door::readers();
        readers.extend(readers_here().iter().cloned());
        readers
    }
    #[cfg(not(unix))]
    Vec::new()
}

/// This launch of an app of this process has ended.
#[cfg(unix)]
pub(crate) fn ended_here(launch: &str) {
    readers_here().remove(launch);
}

#[cfg(unix)]
async fn local_call(
    registry: &ProviderRegistry,
    op: &str,
    request: Value,
) -> Result<Value, ProviderError> {
    registry
        .invoke_provider(ProviderInvocation {
            source: APP_SOURCE.into(),
            target: DIRECT_MESSAGE_PROVIDER_SCHEME.into(),
            op: op.into(),
            request,
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await
}

/// One app call, made as the person the app was launched for. `next_event`
/// waits for an event until its deadline or until the app is stopped.
#[cfg(unix)]
pub(crate) async fn ask(
    registry: &ProviderRegistry,
    asker: &Asker<'_>,
    call: &AppCall,
    stopped: impl Fn() -> bool,
) -> Value {
    let (op, body) = match call {
        AppCall::Send(message) => (APP_SEND_OP, json!(message)),
        AppCall::NextEvent(next) => (APP_NEXT_EVENT_OP, json!(next)),
    };
    let request = json!({
        "op": op, "principal_id": asker.person, "app": asker.app, "launch": asker.launch,
        "body": body, "wait_ms": SEND_WAIT.saturating_sub(asker.since.elapsed()).as_millis() as u64,
    });
    let deadline = tokio::time::Instant::now() + NEXT_EVENT_WAIT;
    loop {
        if stopped() {
            return refused(("stopped", "this app is stopping"));
        }
        match local_call(registry, op, request.clone()).await {
            Ok(answer) if answer["status"] != "empty" => return answer,
            Ok(_) if tokio::time::Instant::now() >= deadline => {
                return refused(("timeout", "no message arrived in time"));
            }
            Ok(_) => tokio::time::sleep(NEXT_EVENT_POLL).await,
            Err(error) => {
                tracing::debug!(%error, "app message call failed");
                return refused(UNAVAILABLE);
            }
        }
    }
}

impl CollaborationDirectMessageService {
    pub(super) async fn handle_app_call(&self, request: &Value) -> Result<Value, ProviderError> {
        if !is_local_app_call(&request["_runtime_invocation"]) {
            return Err(ProviderError::Provider(
                "invalid direct message provider invocation".to_string(),
            ));
        }
        let name = |field: &str| request[field].as_str().filter(|name| !name.is_empty());
        let (Some(app), Some(launch)) = (name("app"), name("launch")) else {
            return Ok(refused(UNAVAILABLE));
        };
        let Some(context) = self.context_for_principal(request["principal_id"].as_str()) else {
            return Ok(refused(UNAVAILABLE));
        };
        let body = request["body"].clone();
        if request["op"] == APP_NEXT_EVENT_OP {
            let Ok(NextEvent { finished }) = serde_json::from_value(body) else {
                return Ok(refused(("rejected", "the request is not complete")));
            };
            let (done, next) = {
                let mut inboxes = self.app_inboxes();
                let person = context.profile.document().profile_did.clone();
                let inbox = inboxes.entry(person).or_default();
                // Looked up while nobody else can lend, so it is never older
                // than a loan.
                let readers = readers();
                if !readers.iter().any(|reader| reader == launch) {
                    return Ok(json!({"status": "empty"}));
                }
                let done = inbox.finish(launch, finished, &readers);
                (done, inbox.lend(app, launch, &readers))
            };
            if let Some(event) = done {
                self.say_read(&context, &event);
            }
            return Ok(match next {
                Some(event) => json!({"status": "ok", "data": event}),
                None => json!({"status": "empty"}),
            });
        }
        let Ok(message) = serde_json::from_value::<AppMessage>(body) else {
            return Ok(refused(("rejected", "the message is not complete")));
        };
        let wait = Duration::from_millis(request["wait_ms"].as_u64().unwrap_or_default());
        let wait = wait.min(SEND_WAIT);
        Ok(
            match self.send_app_message(&context, app, message, wait).await {
                Ok(message_id) => json!({"status": "ok", "data": {"message_id": message_id}}),
                Err(refusal) => refusal,
            },
        )
    }

    fn app_inboxes(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, AppInbox>> {
        self.inner
            .app_inboxes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn context_for_principal(&self, principal_id: Option<&str>) -> Option<DirectContext> {
        let context = self
            .inner
            .contexts
            .lock()
            .ok()?
            .values()
            .find(|context| Some(context.contact_store.principal_id()) == principal_id)
            .cloned()?;
        self.revalidate_context(&context, now_ts()).ok()?;
        Some(context)
    }

    async fn send_app_message(
        &self,
        context: &DirectContext,
        app: &str,
        message: AppMessage,
        wait: Duration,
    ) -> Result<String, Value> {
        check_content(&message.body, &message.attachments).map_err(refused)?;
        let device_did = verified_device(context, &message.to).map_err(refused)?;
        let message_id = message.message_id;
        validate_id(&message_id, "app message id")
            .map_err(|_| refused(("rejected", "the message is not complete")))?;
        let sender = context.profile.document().profile_did.clone();
        // Noted before the call: the read notice can overtake the answer.
        let sent = SentMessage {
            message_id: message_id.clone(),
            to: message.to.clone(),
            app: app.to_string(),
            answered: false,
            waiting: true,
            delivered: false,
            read: false,
        };
        {
            let mut inboxes = self.app_inboxes();
            let noted = &mut inboxes.entry(sender.clone()).or_default().sent;
            if noted.iter().any(|other| other.message_id == message_id) {
                return Err(refused(("rejected", "this message was sent before")));
            }
            push_bounded(noted, sent);
        }
        let delivery = AppDelivery {
            op: APP_DELIVER_OP.to_string(),
            to: message.to,
            from: sender.clone(),
            message_id: message_id.clone(),
            body: message.body,
            attachments: message.attachments,
        };
        let service = self.clone();
        let call = async move {
            service
                .call_home(device_did, APP_DELIVER_OP, &delivery)
                .await
        };
        self.outcome_of_send(sender, message_id, call, wait).await
    }

    /// Waits at most `wait` for what became of a message. The call goes on
    /// after that, and what it brings reaches the app as a notice.
    async fn outcome_of_send(
        &self,
        sender: String,
        message_id: String,
        call: impl std::future::Future<Output = Result<Value, ProviderError>> + Send + 'static,
        wait: Duration,
    ) -> Result<String, Value> {
        let (service, person, id) = (self.clone(), sender.clone(), message_id.clone());
        let sending = tokio::spawn(async move {
            let outcome = outcome_of_delivery(&call.await);
            let mut inboxes = service.app_inboxes();
            inboxes.entry(person).or_default().answered(&id, outcome)
        });
        let outcome = match tokio::time::timeout(wait, sending).await {
            Ok(Ok(outcome)) => outcome,
            _ => Err(NO_ANSWER),
        };
        // The record says what is known, also when the limit ends the wait.
        let mut inboxes = self.app_inboxes();
        let inbox = inboxes.entry(sender).or_default();
        let outcome = match inbox.stop_waiting(&message_id) {
            true => Ok(()),
            false => outcome,
        };
        match outcome {
            Ok(()) => Ok(message_id),
            Err(NO_ANSWER) => Err(may_have_arrived(&message_id)),
            Err(refusal) => Err(refused(refusal)),
        }
    }

    /// One call to another person's Home, at the device already verified.
    async fn call_home(
        &self,
        device_did: String,
        op: &str,
        request: &impl Serialize,
    ) -> Result<Value, ProviderError> {
        let request = serde_json::to_value(request)
            .map_err(|error| ProviderError::InvalidUri(error.to_string()))?;
        self.inner
            .registry
            .invoke_provider(ProviderInvocation {
                source: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
                target: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
                op: op.to_string(),
                request,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                    peer_did: device_did,
                    timeout_ms: Some(CONNECT_TIMEOUT_MS),
                    reply_wait_ms: Some(REPLY_WAIT_MS),
                }),
            })
            .await
            .inspect_err(|error| tracing::debug!(%error, op, "a call for an app message failed"))
    }

    /// Tells the sender's Home that an app is finished with this message. That
    /// app does not wait for it. A sender who is no verified contact any
    /// more is told nothing.
    fn say_read(&self, context: &DirectContext, event: &Value) {
        let (true, Some(sender), Some(message_id)) = (
            event["kind"] == "received",
            event["from"].as_str(),
            event["message_id"].as_str(),
        ) else {
            return;
        };
        let Ok(device_did) = verified_device(context, sender) else {
            return;
        };
        let notice = AppRead {
            op: APP_READ_OP.to_string(),
            to: sender.to_string(),
            from: context.profile.document().profile_did.clone(),
            message_id: message_id.to_string(),
        };
        let service = self.clone();
        tokio::spawn(async move {
            let _ = service.call_home(device_did, APP_READ_OP, &notice).await;
        });
    }

    /// Every refusal reads the same, as for a message.
    pub(super) fn receive_app_read(&self, request: Value, source_device: &str) -> Value {
        let accepted = serde_json::from_value::<AppRead>(request)
            .ok()
            .is_some_and(|notice| {
                self.context(&notice.to, now_ts()).is_ok_and(|context| {
                    verified_device(&context, &notice.from).is_ok_and(|d| d == source_device)
                }) && self
                    .app_inboxes()
                    .get_mut(&notice.to)
                    .is_some_and(|inbox| inbox.read(&notice.from, &notice.message_id))
            });
        if accepted {
            json!({"status": "ok"})
        } else {
            refused(NOT_ACCEPTED)
        }
    }

    /// `source_device` is the key that authenticated the connection. Every
    /// refusal but a full inbox reads the same, so a stranger learns nothing.
    pub(super) fn receive_app_message(&self, request: Value, source_device: &str) -> Value {
        match self.accept_app_message(request, source_device) {
            Ok(()) => json!({"status": "ok"}),
            Err(INBOX_FULL) => refused(INBOX_FULL),
            Err((code, _)) => {
                tracing::debug!(code, "app message refused");
                refused(NOT_ACCEPTED)
            }
        }
    }

    fn accept_app_message(&self, request: Value, source_device: &str) -> Result<(), Refusal> {
        let delivery: AppDelivery = serde_json::from_value(request).map_err(|_| NOT_ACCEPTED)?;
        check_content(&delivery.body, &delivery.attachments)?;
        validate_id(&delivery.message_id, "app message id").map_err(|_| NOT_ACCEPTED)?;
        let context = self
            .context(&delivery.to, now_ts())
            .map_err(|_| NOT_ACCEPTED)?;
        if verified_device(&context, &delivery.from)? != source_device {
            return Err(NOT_VERIFIED);
        }
        let mut inboxes = self.app_inboxes();
        let inbox = inboxes.entry(delivery.to).or_default();
        if inbox.knows(&delivery.from, &delivery.message_id) {
            return Ok(());
        }
        if inbox.is_full() {
            return Err(INBOX_FULL);
        }
        let message = (delivery.from.clone(), delivery.message_id.clone());
        push_bounded(&mut inbox.taken_in, message);
        inbox.messages.push_back(json!({
            "kind": "received",
            "message_id": delivery.message_id,
            "from": delivery.from,
            "body": delivery.body,
            "attachments": delivery.attachments,
        }));
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn delivery(to: &str, from: &str) -> Value {
        json!({
            "op": APP_DELIVER_OP, "to": to, "from": from, "message_id": "m-1",
            "body": "hi", "attachments": ["localhost://WebSpaces/Photos/a b: 1.png"],
        })
    }

    /// The loop in docs/BUS_V2.md is the very code that runs here. It shows a
    /// message that comes after a quiet wait, and other errors end it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_documented_loop_goes_on_after_a_quiet_wait() {
        use std::cell::RefCell;
        enum MessagingError {
            Timeout(()),
            Offline,
        }
        macro_rules! documented {
            ($($code:tt)*) => { (stringify!($($code)*), async { $($code)* }) };
        }
        let answers = RefCell::new(vec![
            Err(MessagingError::Offline),
            Ok("second"),
            Err(MessagingError::Timeout(())),
            Err(MessagingError::Timeout(())),
            Ok("first"),
        ]);
        let shown = &RefCell::new(Vec::new());
        let next_event = || async { answers.borrow_mut().pop().expect("the loop had ended") };
        let show_and_keep = |event: &'static str| async move { shown.borrow_mut().push(event) };
        let (code, run) = documented! {
            loop {
                match next_event().await {
                    Ok(event) => show_and_keep(event).await,
                    Err(MessagingError::Timeout(_)) => {}
                    Err(_) => break,
                }
            }
        };
        run.await;
        assert_eq!(*shown.borrow(), ["first", "second"]);

        let document = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/BUS_V2.md"),
        )
        .unwrap();
        let written = document.split_once("asks again:\n\n```rust\n").unwrap().1;
        let written = written.split_once("```").unwrap().0;
        let bare = |code: &str| {
            let lines = code.lines().map(|line| line.split("//").next().unwrap());
            lines.collect::<String>().replace(char::is_whitespace, "")
        };
        assert_eq!(bare(written), bare(code));
        let wait = format!("no event comes for {} seconds", NEXT_EVENT_WAIT.as_secs());
        assert!(document.contains(&wait), "{wait}");
    }

    /// Each refusal of `accept_app_message`, by sender, device, size and
    /// room. Dropping the `source_device` comparison fails the second row;
    /// accepting a `DirectDeviceKey` route fails the third.
    #[tokio::test]
    async fn an_app_message_is_taken_only_from_the_senders_verified_device() {
        let (_root, a, b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
        let direct = b.service.direct_message_service();
        direct
            .register_verified_context_for_test(b.store.clone(), b.identity.profile.clone())
            .unwrap();
        let (alice, bob) = (a.store.local_profile_did(), b.store.local_profile_did());
        let device = a.store.local_device_did();
        let stranger = elastos_identity::derive_did(&[7; 32]).1;
        let good = delivery(bob, alice);
        let refusal = refused(NOT_ACCEPTED);
        let ok = json!({"status": "ok"});
        assert_eq!(direct.receive_app_message(good.clone(), device), ok);
        // Alice's name from another device, then a key that vouches for itself.
        let other_device = direct.receive_app_message(good.clone(), &stranger);
        assert_eq!(other_device, refusal);
        let unverified = delivery(bob, &stranger);
        assert_eq!(direct.receive_app_message(unverified, &stranger), refusal);
        let nobody_here = delivery(alice, alice);
        assert_eq!(direct.receive_app_message(nobody_here, device), refusal);
        for (field, value) in [
            ("body", json!("x".repeat(MAX_BODY_BYTES + 1))),
            ("attachments", json!(["localhost://WebSpaces/../escape"])),
            ("message_id", json!("")),
            ("extra", json!(true)),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            assert_eq!(direct.receive_app_message(bad, device), refusal, "{field}");
        }
        let numbered = |id: usize| {
            let mut message = good.clone();
            message["message_id"] = json!(format!("n-{id}"));
            message
        };
        for id in 1..MAX_QUEUED {
            assert_eq!(direct.receive_app_message(numbered(id), device), ok);
        }
        let full = direct.receive_app_message(numbered(0), device);
        assert_eq!(full, refused(INBOX_FULL));
        // A message that arrives again is acknowledged and not queued again.
        assert_eq!(direct.receive_app_message(good.clone(), device), ok);
        assert_eq!(direct.app_inboxes()[bob].messages.len(), MAX_QUEUED);

        // The queue answers the person's own apps, and only them.
        let registry = &direct.inner.registry.held().unwrap();
        let owner = Some(b.store.principal_id());
        let next = AppCall::NextEvent(NextEvent::default());
        let ask = async |person, launch, call: &AppCall, stop: bool| {
            let app = "app";
            let asker = Asker {
                person,
                app,
                launch,
                since: std::time::Instant::now(),
            };
            invoke_for_app(registry, &asker, call, || stop).await
        };
        let event = ask(owner, "delivery-1", &next, false).await;
        assert_eq!(event["data"]["message_id"], "m-1");
        assert_eq!(event["data"]["from"], alice);
        assert_eq!(event["data"]["body"], "hi");
        for person in [None, Some("someone-else")] {
            let other = ask(person, "delivery-1", &next, false).await;
            assert_eq!(other["code"], "unavailable");
        }
        // The event is lent. No other launch gets it, and the same one gets
        // it again until it says that it has it.
        assert_eq!(ask(owner, "delivery-1", &next, false).await, event);
        // This call is made before another launch may read, and arrives after
        // that launch got its event. It takes nothing from it.
        let early = json!({
            "op": APP_NEXT_EVENT_OP, "principal_id": owner, "app": "app", "launch": "delivery-0",
            "body": {},
        });
        readers_here().insert("delivery-0".to_string());
        let other = ask(owner, "delivery-2", &next, false).await;
        assert_eq!(other["data"]["message_id"], "n-1");
        let late = local_call(registry, APP_NEXT_EVENT_OP, early)
            .await
            .unwrap();
        assert_eq!(late["data"]["message_id"], "n-2");
        assert_eq!(ask(owner, "delivery-2", &next, false).await, other);
        let done = AppCall::NextEvent(NextEvent {
            finished: event["data"]["loan"].as_u64(),
        });
        let following = ask(owner, "delivery-1", &done, false).await;
        assert_eq!(following["data"]["message_id"], "n-3");
        assert_eq!(direct.receive_app_message(good.clone(), device), ok);
        // Two launches end. Nobody has to say so to the inbox: what they held
        // comes next, the older message first.
        ended_here("delivery-1");
        ended_here("delivery-2");
        let stopped = ask(owner, "delivery-1", &next, true).await;
        assert_eq!(stopped["code"], "stopped");
        for (launch, id) in [("delivery-3", "n-1"), ("delivery-4", "n-3")] {
            let event = ask(owner, launch, &next, false).await;
            assert_eq!(event["data"]["message_id"], id);
        }

        let now = now_ts();
        b.service
            .remove_contact(&b.store, &b.identity.profile, alice, now)
            .await
            .unwrap();
        assert_eq!(direct.receive_app_message(good, device), refusal);
        let to_removed = AppCall::Send(AppMessage {
            message_id: "to-removed".to_string(),
            to: alice.to_string(),
            body: "hi".to_string(),
            attachments: vec![],
        });
        let sent = ask(owner, "delivery-3", &to_removed, false).await;
        assert_eq!(sent["message"], NOT_VERIFIED.1);
    }

    /// Two people of one Home. An app gets the messages of the person it was
    /// opened for, and none of the other one, whatever launch it names. When
    /// the right to read is taken back from one app, its message goes to the
    /// next app of the same person, and never to the first one again.
    #[tokio::test]
    async fn an_app_gets_only_the_messages_of_its_own_person() {
        let (_root, a, b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
        let direct = b.service.direct_message_service();
        for person in [&a, &b] {
            let (store, profile) = (person.store.clone(), person.identity.profile.clone());
            direct
                .register_verified_context_for_test(store, profile)
                .unwrap();
        }
        let (alice, bob) = (a.store.local_profile_did(), b.store.local_profile_did());
        for (to, from) in [(bob, alice), (alice, bob)] {
            let message = json!({"kind": "received", "message_id": "m-1", "from": from});
            let mut inboxes = direct.app_inboxes();
            let inbox = inboxes.entry(to.into()).or_default();
            inbox.messages.push_back(message);
        }
        let ask = async |person: &str, launch: &str| {
            let request = json!({
                "op": APP_NEXT_EVENT_OP, "principal_id": person, "app": "chat", "launch": launch,
                "body": {},
            });
            let registry = direct.inner.registry.held().unwrap();
            local_call(&registry, APP_NEXT_EVENT_OP, request)
                .await
                .unwrap()
        };
        let may_read = |launch: &str| readers_here().insert(launch.to_string());
        let people = [
            (a.store.principal_id(), bob, "two-people-a"),
            (b.store.principal_id(), alice, "two-people-b"),
        ];
        for (person, other, launch) in people {
            let second = format!("{launch}-second");
            may_read(launch);
            may_read(&second);
            assert_eq!(ask(person, launch).await["data"]["from"], other);
            assert_eq!(ask(person, &second).await["status"], "empty");
        }
        // Alice takes the right back from her first app. Her second one gets
        // the message, and Bob's apps go on with his.
        let (hers, his) = (a.store.principal_id(), b.store.principal_id());
        ended_here("two-people-a");
        assert_eq!(ask(hers, "two-people-a").await["status"], "empty");
        assert_eq!(ask(his, "two-people-b-second").await["status"], "empty");
        assert_eq!(ask(his, "two-people-b").await["data"]["from"], alice);
        let moved = ask(hers, "two-people-a-second").await;
        assert_eq!(moved["data"]["from"], bob);
        // Her first app may read again, and the second one ends.
        may_read("two-people-a");
        ended_here("two-people-a-second");
        assert_eq!(ask(hers, "two-people-a").await["status"], "empty");
        assert_eq!(ask(his, "two-people-b-second").await["status"], "empty");
    }

    /// `read` is believed only from the recipient's verified device, for a
    /// message sent to them, and once. It carries `delivered` with it when it
    /// overtakes the answer to `send`. Only the sending app hears either.
    #[tokio::test]
    async fn only_the_recipient_can_say_a_message_was_read() {
        let (_root, a, b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
        let direct = b.service.direct_message_service();
        direct
            .register_verified_context_for_test(b.store.clone(), b.identity.profile.clone())
            .unwrap();
        let (alice, bob) = (a.store.local_profile_did(), b.store.local_profile_did());
        let device = a.store.local_device_did();
        let stranger = elastos_identity::derive_did(&[7; 32]).1;
        for (message_id, to) in [("m-1", alice), ("m-2", alice), ("m-3", stranger.as_str())] {
            let sent = SentMessage {
                message_id: message_id.into(),
                to: to.into(),
                app: "writer".into(),
                answered: message_id != "m-2",
                waiting: false,
                delivered: false,
                read: false,
            };
            let mut inboxes = direct.app_inboxes();
            inboxes.entry(bob.into()).or_default().sent.push_back(sent);
        }
        let notice = |from: &str, message_id: &str| json!({"op": APP_READ_OP, "to": bob, "from": from, "message_id": message_id});
        let refusal = refused(NOT_ACCEPTED);
        for (request, source) in [
            (notice(alice, "m-1"), stranger.as_str()),
            (notice(alice, "m-3"), device),
            (notice(alice, "m-9"), device),
            (notice(&stranger, "m-3"), stranger.as_str()),
        ] {
            assert_eq!(direct.receive_app_read(request, source), refusal);
        }
        direct.app_inboxes().get_mut(bob).unwrap().delivered("m-1");
        for message_id in ["m-2", "m-1"] {
            let read = direct.receive_app_read(notice(alice, message_id), device);
            assert_eq!(read, json!({"status": "ok"}));
            let again = direct.receive_app_read(notice(alice, message_id), device);
            assert_eq!(again, refusal);
        }
        let mut inboxes = direct.app_inboxes();
        let inbox = inboxes.get_mut(bob).unwrap();
        // The answer to `send` never came, and the message was read.
        assert_eq!(inbox.answered("m-2", Err(UNREACHABLE)), Ok(()));
        assert_eq!(inbox.answered("m-3", Err(UNREACHABLE)), Err(UNREACHABLE));
        assert_eq!(inbox.answered("m-9", Err(UNREACHABLE)), Err(UNREACHABLE));
        assert!(inbox.sent.is_empty());
        assert_eq!(inbox.lend("reader", "r", &[]), None);
        let mut had = None;
        let mut next = || {
            inbox.finish("w", had.take(), &[]);
            let event = inbox.lend("writer", "w", &[])?;
            had = event["loan"].as_u64();
            Some(event)
        };
        let heard: Vec<_> = std::iter::from_fn(&mut next)
            .map(|e| format!("{} {}", e["kind"], e["message_id"]).replace('"', ""))
            .collect();
        assert_eq!(
            heard,
            ["delivered m-1", "delivered m-2", "read m-2", "read m-1"]
        );
    }

    /// An app that ends with an event in its hands leaves it as the next one.
    /// Its notices wait for the next launch of the same app.
    #[test]
    fn an_event_of_an_ended_launch_is_the_next_one() {
        let mut inbox = AppInbox::default();
        for id in ["m-1", "m-2"] {
            let message = json!({"kind": "received", "message_id": id});
            inbox.messages.push_back(message);
        }
        inbox.notice("writer", "read", "m-0");
        let open = |launches: &[&str]| -> Vec<String> {
            launches.iter().map(|launch| launch.to_string()).collect()
        };
        for (app, other_gets) in [("writer", "m-1"), ("reader", "m-2")] {
            let first = open(&["first"]);
            let event = inbox.lend(app, "first", &first).unwrap();
            assert_eq!(inbox.lend(app, "first", &first).as_ref(), Some(&event));
            // Another app takes a message, and never this app's notice.
            let both = open(&["first", "third"]);
            let other = inbox.lend("other", "third", &both).unwrap();
            assert_eq!(other["message_id"], other_gets);
            // Both launches end. The app is opened again.
            let second = open(&["second"]);
            let again = inbox.lend(app, "second", &second).unwrap();
            assert_eq!(again["message_id"], event["message_id"]);
            // The loan that ended is not the one that is held now.
            assert_eq!(
                inbox.finish("second", event["loan"].as_u64(), &second),
                None
            );
            assert_eq!(inbox.finish("second", None, &second), None);
            assert_eq!(inbox.lend(app, "second", &second).as_ref(), Some(&again));
            assert!(inbox
                .finish("second", again["loan"].as_u64(), &second)
                .is_some());
            if app == "writer" {
                // What the third launch held is before what nobody had.
                let next = inbox.take_free("", &[], |_| true).unwrap().event;
                assert_eq!(next["message_id"], "m-1");
                inbox.messages.push_front(next);
            }
        }
    }

    /// Only a call that never left is a failure. One that got no answer in
    /// time says so with the message's ID, and a later answer or a later
    /// `read` tells the app under that ID that the message arrived.
    #[tokio::test]
    async fn a_send_without_an_answer_is_not_called_a_failure() {
        let (_root, a, _b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
        // From here the waits below end in the order of their lengths, also
        // when this thread gets the processor late.
        tokio::time::pause();
        let direct = a.service.direct_message_service();
        let wait = Duration::from_millis(100);
        let sent = |id: &str| {
            let sent = SentMessage {
                message_id: id.into(),
                to: "bob".into(),
                app: "writer".into(),
                answered: false,
                waiting: true,
                delivered: false,
                read: false,
            };
            let mut inboxes = direct.app_inboxes();
            inboxes
                .entry("alice".into())
                .or_default()
                .sent
                .push_back(sent);
        };
        let outcome = async |id: &str, after: u64, answer: Result<Value, ProviderError>| {
            sent(id);
            let call = async move {
                tokio::time::sleep(Duration::from_millis(after)).await;
                answer
            };
            direct
                .outcome_of_send("alice".into(), id.into(), call, wait)
                .await
        };
        let ok = || Ok(json!({"status": "ok"}));
        let away = || Err(ProviderError::Unavailable("no route".into()));
        let cut_off = || Err(ProviderError::Io(std::io::ErrorKind::TimedOut.into()));
        assert_eq!(outcome("quick", 0, ok()).await, Ok("quick".into()));
        assert_eq!(outcome("away", 0, away()).await, Err(refused(UNREACHABLE)));
        let unknown = |id: &str| Err(may_have_arrived(id));
        assert_eq!(outcome("cut", 0, cut_off()).await, unknown("cut"));
        assert_eq!(outcome("slow", 400, ok()).await, unknown("slow"));
        let heard = || -> Vec<String> {
            let inboxes = direct.app_inboxes();
            let notices = inboxes["alice"].notices.iter();
            notices
                .map(|(_, e)| format!("{} {}", e["kind"], e["message_id"]).replace('"', ""))
                .collect()
        };
        assert_eq!(heard(), ["delivered quick"]);
        assert!(direct
            .app_inboxes()
            .get_mut("alice")
            .unwrap()
            .read("bob", "cut"));
        for _ in 0..500 {
            if heard().len() == 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let all = [
            "delivered quick",
            "delivered cut",
            "read cut",
            "delivered slow",
        ];
        assert_eq!(heard(), all);
        // The notice came while the answer was still out: the message arrived.
        let read_first = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let mut inboxes = direct.app_inboxes();
            inboxes.get_mut("alice").unwrap().read("bob", "early")
        };
        let (early, read) = tokio::join!(outcome("early", 400, cut_off()), read_first);
        assert_eq!((early, read), (Ok("early".into()), true));
    }

    /// The answer and the limit can meet. A message that was read stays on
    /// record until the app that waits has its answer.
    #[test]
    fn a_read_message_is_on_record_until_its_app_has_the_answer() {
        let mut inbox = AppInbox::default();
        let sent = |id: &str| SentMessage {
            message_id: id.into(),
            to: "bob".into(),
            app: "writer".into(),
            answered: false,
            waiting: true,
            delivered: false,
            read: false,
        };
        inbox.sent.extend([sent("m-1"), sent("m-2"), sent("m-3")]);
        assert!(inbox.read("bob", "m-1"));
        assert_eq!(inbox.answered("m-1", Ok(())), Ok(()));
        assert!(inbox.stop_waiting("m-1"));
        assert!(!inbox.stop_waiting("m-2"));
        assert_eq!(inbox.answered("m-2", Err(NO_ANSWER)), Err(NO_ANSWER));
        assert!(inbox.read("bob", "m-2"));
        assert_eq!(inbox.answered("m-3", Err(UNREACHABLE)), Err(UNREACHABLE));
        assert!(!inbox.stop_waiting("m-3"));
        assert!(inbox.sent.is_empty());
    }

    /// The rows of the table that do not need a route. The route's own rows
    /// are in `carrier_peer_route`.
    #[test]
    fn what_a_delivery_brought_is_read_in_one_place() {
        let provider = |why: &str| Err(ProviderError::Provider(why.to_string()));
        for (result, expected) in [
            (Ok(json!({"status": "ok"})), Ok(())),
            (Ok(refused(INBOX_FULL)), Err(INBOX_FULL)),
            (Ok(refused(NOT_ACCEPTED)), Err(NOT_ACCEPTED)),
            // A reply without a result, and results that say neither.
            (Ok(Value::Null), Err(NO_ANSWER)),
            (Ok(json!("anything else")), Err(NO_ANSWER)),
            (Ok(json!({"status": "error"})), Err(NO_ANSWER)),
            (Ok(json!({"code": "rejected"})), Err(NO_ANSWER)),
            (
                Ok(refused(("unavailable", "not ready"))),
                Err(NO_ANSWER),
            ),
            (
                Err(ProviderError::Unavailable("no verified Carrier route".into())),
                Err(UNREACHABLE),
            ),
            (Err(ProviderError::NoProvider("x".into())), Err(UNREACHABLE)),
            // These stop on this Home.
            (
                provider("Carrier provider invocation requires registered Carrier invoker: x"),
                Err(UNREACHABLE),
            ),
            (provider("the dispatch fence is closed"), Err(UNREACHABLE)),
            (
                provider("Carrier provider invocation peer_did is invalid"),
                Err(UNREACHABLE),
            ),
            // The other Home answered.
            (
                provider("Carrier provider invocation peer_did route failed: provider_error"),
                Err(NOT_ACCEPTED),
            ),
            (
                provider("Carrier provider invocation failed: ticket[0] connect failed | ticket[1] denied"),
                Err(NOT_ACCEPTED),
            ),
            // An answer that this Home could not read says nothing.
            (
                provider("Carrier provider invocation peer_did route failed: failed"),
                Err(NO_ANSWER),
            ),
            (
                provider("Carrier provider invocation failed: ticket[0] invoke failed"),
                Err(NO_ANSWER),
            ),
            // No answer, and the message was on its way.
            (
                provider("Carrier provider invocation peer_did route failed: in_transit"),
                Err(NO_ANSWER),
            ),
            (
                provider("Carrier provider invocation failed: ticket[0] connect failed | ticket[1] in_transit"),
                Err(NO_ANSWER),
            ),
            (
                provider("Carrier provider invocation failed: ticket[0] invoke response timed out after 2s"),
                Err(NO_ANSWER),
            ),
            (
                Err(ProviderError::Io(std::io::ErrorKind::TimedOut.into())),
                Err(NO_ANSWER),
            ),
        ] {
            assert_eq!(outcome_of_delivery(&result), expected, "{result:?}");
        }
    }

    /// However many came after it, a message that is still here is known.
    #[test]
    fn a_held_message_is_known_when_it_arrives_again() {
        let mut inbox = AppInbox::default();
        for id in ["held", "waiting"] {
            let message = json!({"kind": "received", "message_id": id, "from": "a"});
            inbox.messages.push_back(message);
        }
        inbox.lend("reader", "first", &[]).unwrap();
        for id in 0..=MAX_NOTICES {
            push_bounded(&mut inbox.taken_in, ("a".to_string(), id.to_string()));
        }
        for (from, id, known) in [
            ("a", "held", true),
            ("a", "waiting", true),
            ("b", "held", false),
            ("a", "1", true),
            ("a", "0", false),
        ] {
            assert_eq!(inbox.knows(from, id), known, "{from} {id}");
        }
        // It stays known after the app is finished with it.
        let loan = inbox.lend("reader", "first", &[]).unwrap()["loan"].as_u64();
        assert_eq!(
            inbox.finish("first", loan, &[]).unwrap()["message_id"],
            "held"
        );
        assert!(inbox.lent.is_empty());
        assert!(inbox.knows("a", "held"));
        assert_eq!(inbox.taken_in.len(), MAX_NOTICES);
    }

    /// The right to read is taken back from an open app that holds a message.
    /// Another app that asks may get its own notice and leave the message, or
    /// take it. The first app goes on after its message in both cases.
    #[test]
    fn an_app_gets_no_message_twice_when_its_right_comes_back() {
        for another_takes_it in [false, true] {
            let mut inbox = AppInbox::default();
            let message = json!({"kind": "received", "message_id": "m-1"});
            inbox.messages.push_back(message);
            inbox.notice("mail", "read", "m-0");
            let open = ["open".to_string()];
            let loan = inbox.lend("chat", "open", &open).unwrap()["loan"].as_u64();
            let other = ["other".to_string()];
            let notice = inbox.lend("mail", "other", &other).unwrap();
            assert_eq!(notice["message_id"], "m-0");
            if another_takes_it {
                inbox
                    .finish("other", notice["loan"].as_u64(), &other)
                    .unwrap();
                let taken = inbox.lend("mail", "other", &other).unwrap();
                assert_eq!(taken["message_id"], "m-1");
            }
            let both = ["open".to_string(), "other".to_string()];
            let done = inbox.finish("open", loan, &both);
            assert_eq!(done.is_some(), !another_takes_it, "read is said once");
            assert_eq!(inbox.lend("chat", "open", &both), None);
        }
    }

    /// The other app took the message and ended without finishing it. The first
    /// app had it, so it never gets it again. Its next question says that it is
    /// finished, or a third app gets the message.
    #[test]
    fn a_launch_never_gets_a_message_again() {
        for third_is_first in [false, true] {
            let mut inbox = AppInbox::default();
            for id in ["m-1", "m-2"] {
                let message = json!({"kind": "received", "message_id": id});
                inbox.messages.push_back(message);
            }
            let only = |launch: &str| [launch.to_string()];
            let loan = inbox.lend("chat", "open", &only("open")).unwrap()["loan"].as_u64();
            let taken = inbox.lend("mail", "other", &only("other")).unwrap();
            assert_eq!(taken["message_id"], "m-1");
            if third_is_first {
                let third = inbox.lend("list", "third", &only("third")).unwrap();
                assert_eq!(third["message_id"], "m-1");
                // While the third app holds it, it is not the first one's to end.
                let both = ["open".to_string(), "third".to_string()];
                assert_eq!(inbox.finish("open", loan, &both), None);
                assert_eq!(
                    inbox.lend("chat", "open", &both).unwrap()["message_id"],
                    "m-2"
                );
                assert!(inbox
                    .finish("third", third["loan"].as_u64(), &both)
                    .is_some());
            } else {
                // It asks without a word about its loan, and then with it.
                let next = inbox.lend("chat", "open", &only("open")).unwrap();
                assert_eq!(next["message_id"], "m-2");
                let done = inbox.finish("open", loan, &only("open")).unwrap();
                assert_eq!(done["message_id"], "m-1");
                assert!(inbox
                    .finish("open", next["loan"].as_u64(), &only("open"))
                    .is_some());
                assert!(inbox.lent.is_empty());
            }
        }
    }

    /// A message that an app holds keeps its place until the app is finished.
    #[test]
    fn a_lent_message_keeps_its_place() {
        let mut inbox = AppInbox::default();
        for id in 0..MAX_QUEUED {
            assert!(!inbox.is_full());
            let message = json!({"kind": "received", "message_id": id.to_string()});
            inbox.messages.push_back(message);
        }
        inbox.lend("reader", "first", &[]).unwrap();
        assert!(inbox.is_full());
        assert_eq!(inbox.messages.len(), MAX_QUEUED - 1);
        let loan = inbox.lend("reader", "second", &[]).unwrap()["loan"].as_u64();
        let done = inbox.finish("second", loan, &[]).unwrap();
        assert_eq!(done["message_id"], "0");
        assert!(!inbox.is_full());
    }

    /// The oldest notice gives way, and notices take no room from messages.
    #[test]
    fn notices_are_bounded() {
        let mut inbox = AppInbox::default();
        for index in 0..=MAX_NOTICES {
            inbox.notice("writer", "read", &index.to_string());
        }
        assert_eq!(inbox.notices.len(), MAX_NOTICES);
        assert_eq!(inbox.lend("writer", "w", &[]).unwrap()["message_id"], "1");
        assert!(inbox.messages.is_empty());
    }

    /// Dropping the `is_local_app_call` check fails this test.
    #[tokio::test]
    async fn an_app_call_without_the_runtimes_own_stamp_is_refused() {
        let (_root, _a, b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
        let direct = b.service.direct_message_service();
        let peer = json!({
            "source": APP_SOURCE, "transport": "carrier-provider-plane",
            "carrier": {"source_endpoint_did": b.store.local_device_did()},
        });
        for stamp in [Value::Null, peer] {
            for op in [APP_SEND_OP, APP_NEXT_EVENT_OP] {
                let call = json!({
                    "op": op, "principal_id": b.store.principal_id(),
                    "_runtime_invocation": stamp,
                });
                let registry = direct.inner.registry.held().unwrap();
                let answer = registry
                    .send_raw(DIRECT_MESSAGE_PROVIDER_SCHEME, &call)
                    .await;
                let error = answer.unwrap_err().to_string();
                assert!(error.contains("invalid direct message provider invocation"));
            }
        }
    }

    #[test]
    fn app_message_limits_and_webspace_references() {
        let photo = "localhost://WebSpaces/Photos/été 1.png".to_string();
        let body = "x".repeat(MAX_BODY_BYTES);
        assert_eq!(
            check_content(&body, &vec![photo.clone(); MAX_ATTACHMENTS]),
            Ok(())
        );
        let long = format!("localhost://WebSpaces/{}", "a".repeat(MAX_ATTACHMENT_BYTES));
        for (body, attachments) in [
            (format!("{body}x"), vec![]),
            (String::new(), vec![photo; MAX_ATTACHMENTS + 1]),
            (String::new(), vec![long]),
        ] {
            assert_eq!(check_content(&body, &attachments), Err(TOO_LARGE));
        }
        for bad in [
            "",
            "localhost://WebSpaces",
            "localhost://WebSpaces/a//b",
            "localhost://WebSpaces/a/./b",
            "localhost://WebSpaces/../escape",
            "localhost://webspaces/a",
            "localhost://Users/self/a",
            "https://example.org/a",
        ] {
            assert_eq!(
                check_content("", &[bad.to_string()]),
                Err(BAD_ATTACHMENT),
                "{bad}"
            );
        }
    }
}
