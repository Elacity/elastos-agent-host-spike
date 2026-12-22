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
//! An event handed to an app is lent to it. The app is finished with it when
//! it asks for the next one. Until then no other app gets the event, and when
//! the app ends, it is the next event again.

use super::*;
use crate::did_route_resolver::{
    DidRouteBinding, DidRouteResolver, RuntimeDidRouteResolver, CONTACT_STORE_UNAVAILABLE,
};
use elastos_common::localhost::is_webspace_object;
use serde_json::{json, Value};
#[cfg(unix)]
use std::time::Duration;

pub(super) const APP_DELIVER_OP: &str = "app_deliver";
pub(super) const APP_READ_OP: &str = "app_read";
pub(super) const APP_SEND_OP: &str = "app_send";
pub(super) const APP_NEXT_EVENT_OP: &str = "app_next_event";
pub(super) const APP_ENDED_OP: &str = "app_ended";
const APP_SOURCE: &str = "messaging-inbox";
const LOCAL_TRANSPORT: &str = "runtime-local-provider-plane";

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_ATTACHMENTS: usize = 16;
const MAX_ATTACHMENT_BYTES: usize = 512;
const MAX_QUEUED: usize = 64;
/// Sent messages whose `read` is still open, and waiting notices, for one
/// person. The oldest gives way: a notice never stops a message.
const MAX_NOTICES: usize = 256;
/// Connect plus reply is 7 s, inside the worker's 10 s `send` deadline.
const CONNECT_TIMEOUT_MS: u64 = 2_000;
const REPLY_WAIT_MS: u64 = 5_000;
/// Inside the worker's 30 s `next-event` deadline.
#[cfg(unix)]
const NEXT_EVENT_WAIT: Duration = Duration::from_secs(25);
#[cfg(unix)]
const NEXT_EVENT_POLL: Duration = Duration::from_millis(250);

type Refusal = (&'static str, &'static str);
const NOT_VERIFIED: Refusal = (
    "rejected",
    "this person is not one of your verified contacts",
);
const NOT_ACCEPTED: Refusal = ("rejected", "the recipient did not accept this message");
const INBOX_FULL: Refusal = ("busy", "the recipient's inbox is full");
const UNREACHABLE: Refusal = ("unreachable", "the recipient's Home could not be reached");
const UNAVAILABLE: Refusal = ("unavailable", "messages are not available on this Home");
const TOO_LARGE: Refusal = ("payload_too_large", "the message is over a size limit");
const BAD_ATTACHMENT: Refusal = ("rejected", "an attachment is not a WebSpace reference");

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppMessage {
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

/// A message on its way to `to`. Only `app` hears what becomes of it.
struct SentMessage {
    message_id: String,
    to: String,
    app: String,
    delivered: bool,
}

/// What waits for one person's apps.
#[derive(Default)]
pub(super) struct AppInbox {
    messages: VecDeque<Value>,
    sent: VecDeque<SentMessage>,
    /// `(app, event)`, oldest first.
    notices: VecDeque<(String, Value)>,
    /// The one event each app holds. A message keeps its place in the queue's
    /// limit, so one that comes back always fits.
    lent: BTreeMap<String, Loan>,
    loans: u64,
}

struct Loan {
    number: u64,
    event: Value,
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
        self.sent_to(reader, message_id).is_some_and(|index| {
            self.delivered(message_id);
            let sent = self.sent.remove(index).expect("just found");
            self.notice(&sent.app, "read", message_id);
            true
        })
    }

    fn sent_to(&self, reader: &str, message_id: &str) -> Option<usize> {
        self.sent
            .iter()
            .position(|sent| sent.message_id == message_id && sent.to == reader)
    }

    fn forget(&mut self, message_id: &str) {
        self.sent.retain(|sent| sent.message_id != message_id);
    }

    /// `app` has ended. The event it held is the next one again.
    fn take_back(&mut self, app: &str) {
        let Some(Loan { event, .. }) = self.lent.remove(app) else {
            return;
        };
        if event["kind"] == "received" {
            self.messages.push_front(event);
        } else if self.notices.len() < MAX_NOTICES {
            self.notices.push_front((app.to_string(), event));
        }
    }

    fn is_full(&self) -> bool {
        let lent = self.lent.values();
        let lent = lent.filter(|loan| loan.event["kind"] == "received");
        self.messages.len() + lent.count() >= MAX_QUEUED
    }

    /// The event that `app` is finished with, if that is the one it holds.
    fn finish(&mut self, app: &str, finished: Option<u64>) -> Option<Value> {
        let held = self.lent.get(app)?.number;
        (finished == Some(held))
            .then(|| self.lent.remove(app))
            .flatten()
            .map(|loan| loan.event)
    }

    /// The event that `app` holds, or else the next one, which it then holds:
    /// its own notices first, then a message.
    fn lend(&mut self, app: &str) -> Option<Value> {
        if !self.lent.contains_key(app) {
            let own = self.notices.iter().position(|(owner, _)| owner == app);
            let event = match own {
                Some(index) => self.notices.remove(index).map(|(_, event)| event),
                None => self.messages.pop_front(),
            }?;
            self.loans += 1;
            let number = self.loans;
            self.lent.insert(app.to_string(), Loan { number, event });
        }
        let loan = self.lent.get(app)?;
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

/// Apps of this process that may hold an event, and who lent it.
#[cfg(unix)]
static BORROWERS: Mutex<BTreeMap<String, Arc<ProviderRegistry>>> = Mutex::new(BTreeMap::new());

#[cfg(unix)]
fn borrowers() -> std::sync::MutexGuard<'static, BTreeMap<String, Arc<ProviderRegistry>>> {
    BORROWERS.lock().unwrap_or_else(|error| error.into_inner())
}

/// One app call from an app in this process.
#[cfg(unix)]
pub(crate) async fn invoke_for_app(
    registry: &Arc<ProviderRegistry>,
    principal_id: Option<&str>,
    app: &str,
    call: &AppCall,
    stopped: impl Fn() -> bool,
) -> Value {
    if matches!(call, AppCall::NextEvent(_)) && !stopped() {
        borrowers().insert(app.to_string(), registry.clone());
    }
    let answer = ask(registry, principal_id, app, call, &stopped).await;
    if stopped() {
        app_ended_here(app).await;
    }
    answer
}

/// An app of this process has ended.
#[cfg(unix)]
pub(crate) async fn app_ended_here(app: &str) {
    let lender = borrowers().remove(app);
    if let Some(registry) = lender {
        app_ended(&registry, app).await;
    }
}

/// `app` has ended, or may not read messages any more. What it held is the
/// next event again. This needs no person: it is also true when their session
/// or their passkey is gone.
#[cfg(unix)]
pub(crate) async fn app_ended(registry: &ProviderRegistry, app: &str) {
    let request = json!({"op": APP_ENDED_OP, "app": app});
    if let Err(error) = local_call(registry, APP_ENDED_OP, request).await {
        tracing::debug!(%error, "an app's event was not taken back");
    }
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
/// waits for an event until its deadline or until the app is stopped. The app
/// then holds the event until it asks again or [`app_ended`] is called.
#[cfg(unix)]
pub(crate) async fn ask(
    registry: &ProviderRegistry,
    principal_id: Option<&str>,
    app: &str,
    call: &AppCall,
    stopped: impl Fn() -> bool,
) -> Value {
    let (op, body) = match call {
        AppCall::Send(message) => (APP_SEND_OP, json!(message)),
        AppCall::NextEvent(next) => (APP_NEXT_EVENT_OP, json!(next)),
    };
    let request = json!({"op": op, "principal_id": principal_id, "app": app, "body": body});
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
        let Some(app) = request["app"].as_str().filter(|app| !app.is_empty()) else {
            return Ok(refused(UNAVAILABLE));
        };
        if request["op"] == APP_ENDED_OP {
            for inbox in self.app_inboxes().values_mut() {
                inbox.take_back(app);
            }
            return Ok(json!({"status": "ok"}));
        }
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
                (inbox.finish(app, finished), inbox.lend(app))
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
        Ok(match self.send_app_message(&context, app, message).await {
            Ok(message_id) => json!({"status": "ok", "data": {"message_id": message_id}}),
            Err(refusal) => refused(refusal),
        })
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
    ) -> Result<String, Refusal> {
        check_content(&message.body, &message.attachments)?;
        let device_did = verified_device(context, &message.to)?;
        let message_id = random_hex().map_err(|_| UNAVAILABLE)?;
        let sender = context.profile.document().profile_did.clone();
        // Noted before the call: the read notice can overtake the answer.
        let sent = SentMessage {
            message_id: message_id.clone(),
            to: message.to.clone(),
            app: app.to_string(),
            delivered: false,
        };
        push_bounded(
            &mut self.app_inboxes().entry(sender.clone()).or_default().sent,
            sent,
        );
        let delivery = AppDelivery {
            op: APP_DELIVER_OP.to_string(),
            to: message.to,
            from: sender.clone(),
            message_id: message_id.clone(),
            body: message.body,
            attachments: message.attachments,
        };
        let answer = self.call_home(device_did, APP_DELIVER_OP, &delivery).await;
        let outcome = match &answer {
            Ok(answer) if answer["status"] == "ok" => Ok(message_id.clone()),
            Ok(answer) if answer["code"] == "busy" => Err(INBOX_FULL),
            Ok(_) => Err(NOT_ACCEPTED),
            Err(refusal) => Err(*refusal),
        };
        let mut inboxes = self.app_inboxes();
        let inbox = inboxes.entry(sender).or_default();
        match outcome {
            Ok(_) => inbox.delivered(&message_id),
            Err(_) => inbox.forget(&message_id),
        }
        outcome
    }

    /// One call to another person's Home, at the device already verified.
    async fn call_home(
        &self,
        device_did: String,
        op: &str,
        request: &impl Serialize,
    ) -> Result<Value, Refusal> {
        let request = serde_json::to_value(request).map_err(|_| UNAVAILABLE)?;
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
            .map_err(|error| {
                tracing::debug!(%error, op, "a call for an app message failed");
                UNREACHABLE
            })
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
        if inbox.is_full() {
            return Err(INBOX_FULL);
        }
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
        for _ in 1..MAX_QUEUED {
            assert_eq!(direct.receive_app_message(good.clone(), device), ok);
        }
        let full = direct.receive_app_message(good.clone(), device);
        assert_eq!(full, refused(INBOX_FULL));

        // The queue answers the person's own apps, and only them.
        let registry = &direct.inner.registry;
        let owner = Some(b.store.principal_id());
        let next = AppCall::NextEvent(NextEvent::default());
        let event = invoke_for_app(registry, owner, "reader", &next, || false).await;
        assert_eq!(event["data"]["from"], alice);
        assert_eq!(event["data"]["body"], "hi");
        for principal in [None, Some("someone-else")] {
            let other = invoke_for_app(registry, principal, "reader", &next, || false).await;
            assert_eq!(other["code"], "unavailable");
        }
        // The event is lent. No other app gets it, and the same app gets the
        // same one until it says that it has it.
        let lent = event["data"]["loan"].as_u64();
        let again = invoke_for_app(registry, owner, "reader", &next, || false).await;
        assert_eq!(again, event);
        let other = invoke_for_app(registry, owner, "other", &next, || false).await;
        assert_ne!(other["data"]["loan"].as_u64(), lent);
        let done = AppCall::NextEvent(NextEvent { finished: lent });
        let following = invoke_for_app(registry, owner, "reader", &done, || false).await;
        assert_ne!(following["data"]["loan"].as_u64(), lent);
        // What an ended app held is free again, also without its person.
        let waiting = |inbox: &AppInbox| inbox.messages.len();
        let before = waiting(&direct.app_inboxes()[bob]);
        let contexts = std::mem::take(&mut *direct.inner.contexts.lock().unwrap());
        app_ended_here("reader").await;
        app_ended_here("reader").await;
        assert_eq!(waiting(&direct.app_inboxes()[bob]), before + 1);
        *direct.inner.contexts.lock().unwrap() = contexts;
        let stopped = invoke_for_app(registry, owner, "other", &next, || true).await;
        assert_eq!(stopped["code"], "stopped");
        assert_eq!(waiting(&direct.app_inboxes()[bob]), before + 2);

        let now = now_ts();
        b.service
            .remove_contact(&b.store, &b.identity.profile, alice, now)
            .await
            .unwrap();
        assert_eq!(direct.receive_app_message(good, device), refusal);
        let to_removed = AppCall::Send(AppMessage {
            to: alice.to_string(),
            body: "hi".to_string(),
            attachments: vec![],
        });
        let sent = invoke_for_app(registry, owner, "writer", &to_removed, || false).await;
        assert_eq!(sent["message"], NOT_VERIFIED.1);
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
                delivered: false,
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
        assert_eq!(inbox.lend("reader"), None);
        let mut had = None;
        let mut next = || {
            inbox.finish("writer", had.take());
            let event = inbox.lend("writer")?;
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
    #[test]
    fn an_event_taken_back_is_the_next_one() {
        let mut inbox = AppInbox::default();
        for id in ["m-1", "m-2"] {
            let message = json!({"kind": "received", "message_id": id});
            inbox.messages.push_back(message);
        }
        inbox.notice("writer", "read", "m-0");
        for app in ["writer", "reader"] {
            let event = inbox.lend(app).unwrap();
            inbox.take_back(app);
            let again = inbox.lend(app).unwrap();
            assert_eq!(again["message_id"], event["message_id"]);
            // The loan that ended is not the one the app holds now.
            assert_eq!(inbox.finish(app, event["loan"].as_u64()), None);
            assert_eq!(inbox.finish(app, None), None);
            assert_eq!(inbox.lend(app), Some(again));
        }
        assert_eq!(inbox.lend("other").unwrap()["message_id"], "m-2");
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
        inbox.lend("reader").unwrap();
        assert!(inbox.is_full());
        inbox.take_back("reader");
        assert!(inbox.is_full());
        assert_eq!(inbox.messages.len(), MAX_QUEUED);
        let loan = inbox.lend("reader").unwrap()["loan"].as_u64();
        assert_eq!(inbox.finish("reader", loan).unwrap()["message_id"], "0");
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
        assert_eq!(inbox.lend("writer").unwrap()["message_id"], "1");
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
            for op in [APP_SEND_OP, APP_NEXT_EVENT_OP, APP_ENDED_OP] {
                let call = json!({
                    "op": op, "principal_id": b.store.principal_id(),
                    "_runtime_invocation": stamp,
                });
                let registry = &direct.inner.registry;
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
