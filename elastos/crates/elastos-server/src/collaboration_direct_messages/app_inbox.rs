//! App messages (`elastos:messaging/inbox`). An app names a person. The
//! message goes only to the device that person's signed Profile authorizes,
//! and the receiving Home accepts it only from the device the sender's signed
//! Profile authorizes. Both ends ask the same `RuntimeDidRouteResolver`, so
//! both people must have accepted each other as contacts.
//!
//! The Runtime names the sender. An app cannot choose who it sends as.
//! The queue is in memory: a restart drops messages no app has taken.

use super::*;
use crate::did_route_resolver::{
    DidRouteBinding, DidRouteResolver, RuntimeDidRouteResolver, CONTACT_STORE_UNAVAILABLE,
};
use elastos_common::localhost::parse_localhost_uri;
use serde_json::{json, Value};
use std::time::Duration;

pub(super) const APP_DELIVER_OP: &str = "app_deliver";
pub(super) const APP_SEND_OP: &str = "app_send";
pub(super) const APP_NEXT_EVENT_OP: &str = "app_next_event";
const APP_SOURCE: &str = "messaging-inbox";
const LOCAL_TRANSPORT: &str = "runtime-local-provider-plane";

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_ATTACHMENTS: usize = 16;
const MAX_ATTACHMENT_BYTES: usize = 512;
const MAX_QUEUED: usize = 64;
/// Connect plus reply is 7 s, inside the worker's 10 s `send` deadline.
const CONNECT_TIMEOUT_MS: u64 = 2_000;
const REPLY_WAIT_MS: u64 = 5_000;
/// Inside the worker's 30 s `next-event` deadline.
const NEXT_EVENT_WAIT: Duration = Duration::from_secs(25);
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

#[derive(Deserialize)]
struct AppMessage {
    to: String,
    body: String,
    attachments: Vec<String>,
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

fn refused((code, message): Refusal) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

fn is_webspace_ref(uri: &str) -> bool {
    matches!(parse_localhost_uri(uri), Some(("WebSpaces", path))
        if path.split('/').all(|part| !matches!(part.trim(), "" | "." | "..")))
}

fn check_content(body: &str, attachments: &[String]) -> Result<(), Refusal> {
    if body.len() > MAX_BODY_BYTES
        || attachments.len() > MAX_ATTACHMENTS
        || attachments.iter().any(|a| a.len() > MAX_ATTACHMENT_BYTES)
    {
        return Err(TOO_LARGE);
    }
    if !attachments.iter().all(|uri| is_webspace_ref(uri)) {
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

/// One app call, made as the person the app was launched for. `next_event`
/// waits for a message until its deadline or until the app is stopped.
pub(crate) async fn invoke_for_app(
    registry: &ProviderRegistry,
    principal_id: Option<&str>,
    operation: &str,
    message: &Value,
    stopped: impl Fn() -> bool,
) -> Value {
    let op = match operation {
        "send" => APP_SEND_OP,
        "next_event" => APP_NEXT_EVENT_OP,
        _ => return refused(UNAVAILABLE),
    };
    let request = json!({"op": op, "principal_id": principal_id, "message": message});
    let deadline = tokio::time::Instant::now() + NEXT_EVENT_WAIT;
    loop {
        if stopped() {
            return refused(("stopped", "this app is stopping"));
        }
        let answer = registry
            .invoke_provider(ProviderInvocation {
                source: APP_SOURCE.into(),
                target: DIRECT_MESSAGE_PROVIDER_SCHEME.into(),
                op: op.into(),
                request: request.clone(),
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Local,
            })
            .await;
        match answer {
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
        let Some(context) = self.context_for_principal(request["principal_id"].as_str()) else {
            return Ok(refused(UNAVAILABLE));
        };
        if request["op"] == APP_NEXT_EVENT_OP {
            let event = self
                .app_inboxes()
                .get_mut(&context.profile.document().profile_did)
                .and_then(VecDeque::pop_front);
            return Ok(match event {
                Some(event) => json!({"status": "ok", "data": event}),
                None => json!({"status": "empty"}),
            });
        }
        let Ok(message) = serde_json::from_value::<AppMessage>(request["message"].clone()) else {
            return Ok(refused(("rejected", "the message is not complete")));
        };
        Ok(match self.send_app_message(&context, message).await {
            Ok(message_id) => json!({"status": "ok", "data": {"message_id": message_id}}),
            Err(refusal) => refused(refusal),
        })
    }

    fn app_inboxes(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, VecDeque<Value>>> {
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
        message: AppMessage,
    ) -> Result<String, Refusal> {
        check_content(&message.body, &message.attachments)?;
        let device_did = verified_device(context, &message.to)?;
        let message_id = random_hex().map_err(|_| UNAVAILABLE)?;
        let request = serde_json::to_value(AppDelivery {
            op: APP_DELIVER_OP.to_string(),
            to: message.to,
            from: context.profile.document().profile_did.clone(),
            message_id: message_id.clone(),
            body: message.body,
            attachments: message.attachments,
        })
        .map_err(|_| UNAVAILABLE)?;
        let answer = self
            .inner
            .registry
            .invoke_provider(ProviderInvocation {
                source: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
                target: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
                op: APP_DELIVER_OP.to_string(),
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
                tracing::debug!(%error, "app message was not delivered");
                UNREACHABLE
            })?;
        match (answer["status"].as_str(), answer["code"].as_str()) {
            (Some("ok"), _) => Ok(message_id),
            (_, Some("busy")) => Err(INBOX_FULL),
            _ => Err(NOT_ACCEPTED),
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
        if inbox.len() >= MAX_QUEUED {
            return Err(INBOX_FULL);
        }
        inbox.push_back(json!({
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
        let none = Value::Null;
        let event = invoke_for_app(registry, owner, "next_event", &none, || false).await;
        assert_eq!(event["data"]["from"], alice);
        assert_eq!(event["data"]["body"], "hi");
        for principal in [None, Some("someone-else")] {
            let other = invoke_for_app(registry, principal, "next_event", &none, || false).await;
            assert_eq!(other["code"], "unavailable");
        }
        let stopped = invoke_for_app(registry, owner, "next_event", &none, || true).await;
        assert_eq!(stopped["code"], "stopped");

        let now = now_ts();
        b.service
            .remove_contact(&b.store, &b.identity.profile, alice, now)
            .await
            .unwrap();
        assert_eq!(direct.receive_app_message(good, device), refusal);
        let to_removed = json!({"to": alice, "body": "hi", "attachments": []});
        let sent = invoke_for_app(registry, owner, "send", &to_removed, || false).await;
        assert_eq!(sent["message"], NOT_VERIFIED.1);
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
