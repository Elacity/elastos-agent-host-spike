//! `elastos:messaging@0.1` in its agreed form, at both ends of an app's bus.
//!
//! The app holds a person and a right as handles. Its process knows the
//! conversation behind the one and the name of the other, and asks Home with
//! these. Home's end looks both up again: the right in the book of this run,
//! the conversation in the contacts of the person. Who somebody is never comes
//! down to here.

use elastos_common::worker_load::app::Messaging;
use serde_json::{json, Value};
use wasmtime::component::Resource;

use super::handles::messaging::{inbox, people, types};
use super::handles::{name_of, Access, Held, Whom};
use super::*;
use crate::providers::bus2_stream::ReadHold;
use types::{Delivery, InboxEvent, Message, MessagingError};

type Told<T> = std::result::Result<T, MessagingError>;

fn refused(why: V2MessagingError) -> MessagingError {
    use {MessagingError as Is, V2MessagingError as Was};
    match why {
        Was::Unreachable(said) => Is::Unreachable(said),
        Was::Busy(said) => Is::Busy(said),
        Was::Rejected(said) => Is::Rejected(said),
        Was::NoCapability(said) => Is::NoCapability(said),
        Was::Offline(said) => Is::Offline(said),
        Was::Timeout(said) => Is::Timeout(said),
        Was::PayloadTooLarge(said) => Is::PayloadTooLarge(said),
    }
}

fn unreadable() -> MessagingError {
    MessagingError::Rejected("Home's answer cannot be read".into())
}

// -- in the process of the app ------------------------------------------------

/// Asks Home. An app that runs without a Home of its own has no messages.
async fn ask(access: &Access, call: Messaging, bytes: Vec<u8>) -> Told<Value> {
    let port = access.with(|mut access| access.get().port.clone());
    let nobody = || MessagingError::Offline("this app has no Home that knows people".into());
    let port = port.ok_or_else(nobody)?;
    port.messaging(access, call, bytes).await.map_err(refused)
}

fn text(said: &Value, field: &str) -> Told<String> {
    let text = said[field].as_str().filter(|text| !text.is_empty());
    text.map(str::to_owned).ok_or_else(unreadable)
}

/// The person that Home names by a conversation and a name.
fn named(said: &Value, conversation: &str) -> Told<Whom> {
    Ok(Whom {
        conversation: text(said, conversation)?,
        name: text(said, "name")?,
    })
}

fn too_many() -> MessagingError {
    MessagingError::Busy(handles::TOO_MANY.into())
}

/// Asks for a person, when the app has a place for one.
async fn ask_for(access: &Access, call: Messaging, bytes: Vec<u8>) -> Told<Resource<Whom>> {
    let place = access.with(|mut access| access.get().handles.place());
    let place = place.ok_or_else(too_many)?;
    let whom = named(&ask(access, call, bytes).await?, "conversation")?;
    Ok(access.with(|mut access| access.get().handles.give_person(whom, place)))
}

/// Who wrote. Without a place for them the message stays in Home, and comes
/// again.
fn sender(access: &Access, said: &Value) -> Told<Resource<Whom>> {
    let whom = named(said, "from")?;
    access.with(|mut access| {
        let handles = &mut access.get().handles;
        let place = handles.place().ok_or_else(too_many)?;
        Ok(handles.give_person(whom, place))
    })
}

fn delivery(said: &Value) -> Told<Delivery> {
    Ok(match said["state"].as_str() {
        Some("waiting") => Delivery::Waiting,
        Some("delivered") => Delivery::Delivered,
        Some("shown") => Delivery::Shown,
        Some("failed") => Delivery::Failed(said["why"].as_str().unwrap_or_default().into()),
        Some("expired") => Delivery::Expired,
        _ => return Err(unreadable()),
    })
}

fn event(access: &Access, said: &Value) -> Told<InboxEvent> {
    match said["kind"].as_str() {
        Some("received") => {
            let names = said["attachments"].as_array().into_iter().flatten();
            Ok(InboxEvent::Received(Message {
                id: text(said, "message_id")?,
                sender: sender(access, said)?,
                body: said["body"].as_str().unwrap_or_default().into(),
                attachments: names.filter_map(Value::as_str).map(str::to_owned).collect(),
            }))
        }
        Some("changed") => Ok(InboxEvent::Changed((
            text(said, "message_id")?,
            delivery(said)?,
        ))),
        _ => Err(unreadable()),
    }
}

impl types::Host for ComponentState {}
impl people::Host for ComponentState {}
impl people::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn choose(access: &Access, reason: String) -> Told<Resource<Whom>> {
        ask_for(access, Messaging::Choose {}, reason.into_bytes()).await
    }

    async fn again(access: &Access, conversation: String) -> Told<Resource<Whom>> {
        ask_for(access, Messaging::Again { conversation }, Vec::new()).await
    }
}

impl inbox::Host for ComponentState {}
impl inbox::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn send(
        access: &Access,
        to: Resource<Whom>,
        permission: Resource<Held>,
        body: String,
        attachments: Vec<String>,
    ) -> Told<String> {
        check_message(&body, &attachments).map_err(refused)?;
        let conversation = access.with(|mut access| {
            let whom = access.get().handles.person(&to);
            whom.conversation.clone()
        });
        let call = Messaging::Send {
            conversation,
            permission: name_of(access, permission),
            attachments,
        };
        text(&ask(access, call, body.into_bytes()).await?, "message_id")
    }

    async fn look_up(
        access: &Access,
        permission: Resource<Held>,
        message: String,
    ) -> Told<Delivery> {
        let permission = name_of(access, permission);
        let call = Messaging::LookUp {
            permission,
            message,
        };
        delivery(&ask(access, call, Vec::new()).await?)
    }

    async fn next_event(access: &Access, permission: Resource<Held>) -> Told<InboxEvent> {
        let (one_wait, finished) = access.with(|mut access| {
            let state = access.get();
            (EventWait::begin(&state.event_wait), state.received_loan)
        });
        let _one_wait = one_wait.ok_or_else(|| MessagingError::Busy(ONE_WAIT.into()))?;
        let permission = name_of(access, permission);
        let call = Messaging::NextEvent {
            permission,
            finished,
        };
        let said = ask(access, call, Vec::new()).await?;
        let event = event(access, &said)?;
        // The app has it from here on. Its next wait says so to Home.
        access.with(|mut access| access.get().received_loan = said["loan"].as_u64());
        Ok(event)
    }

    async fn shown(access: &Access, permission: Resource<Held>, message: String) -> Told<()> {
        let permission = name_of(access, permission);
        let call = Messaging::Shown {
            permission,
            message,
        };
        ask(access, call, Vec::new()).await.map(|_| ())
    }
}

// -- in Home ------------------------------------------------------------------

impl ComponentState {
    /// The call `operation` with the right that the app lent to it. It has to be
    /// the right for this call, and still there.
    fn lent_messaging(
        &self,
        permission: String,
        (resource, operation): (&str, &str),
        body: Value,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        self.may_message()?;
        let fits = {
            let book = self.grants.lock().expect("grant book");
            book.live_resource(&permission, "message") == Some(resource)
        };
        if !fits {
            let why = format!("this is no right for {operation}, or it is over");
            return Err(V2MessagingError::NoCapability(why));
        }
        self.open_messaging(resource, operation, body, permission)
    }

    /// A question about people. The person's answer, or a conversation that this
    /// app was told, is what it needs.
    fn ask_about_people(
        &self,
        request: Value,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        self.may_message()?;
        self.messaging_line(json!({ "id": 1, "request": request }).to_string(), None)
    }
}

/// Home's end of one of these calls. The caller looked that the app may name
/// the interface.
pub(super) async fn answer(
    state: &Arc<Mutex<ComponentState>>,
    call: Messaging,
    bytes: Vec<u8>,
    input: ReadHold,
) -> std::result::Result<Value, V2MessagingError> {
    let words = String::from_utf8(bytes)
        .map_err(|_| V2MessagingError::Rejected("this is not text".into()))?;
    drop(input);
    let locked = || state.lock().expect("app state");
    let (pending, deadline) = match call {
        Messaging::Choose {} => {
            let request = json!({ "type": "choose_person", "reason": words });
            (locked().ask_about_people(request)?, HOME_ENDS_IT)
        }
        Messaging::Again { conversation } => {
            let request = json!({ "type": "person_again", "conversation": conversation });
            (
                locked().ask_about_people(request)?,
                V2_MESSAGING_SEND_DEADLINE,
            )
        }
        Messaging::Send {
            conversation,
            permission,
            attachments,
        } => {
            check_message(&words, &attachments)?;
            // Named here, so whoever stops waiting can say which one it was.
            let message_id = uuid::Uuid::new_v4().simple().to_string();
            let body = json!({
                "message_id": message_id, "conversation": conversation,
                "body": words, "attachments": attachments,
            });
            let pending = {
                let state = locked();
                if !state.may_read_attachments(&attachments) {
                    let why = "this app may not read an attachment";
                    return Err(V2MessagingError::NoCapability(why.into()));
                }
                state.lent_messaging(permission, (MESSAGING_SEND_URI, "send"), body)?
            };
            let raw = await_v2_bridge(&pending.bridge, V2_MESSAGING_SEND_DEADLINE).await;
            let id = locked().finish_send((pending, message_id), raw)?;
            return Ok(json!({ "message_id": id }));
        }
        Messaging::NextEvent {
            permission,
            finished,
        } => {
            let mut body = json!({ "handles": true });
            if let Some(finished) = finished {
                body["finished"] = json!(finished);
            }
            let call = (MESSAGING_NEXT_EVENT_URI, "next_event");
            let pending = locked().lent_messaging(permission, call, body)?;
            let raw = await_v2_bridge(&pending.bridge, V2_MESSAGING_NEXT_EVENT_DEADLINE).await;
            return locked().finish_next_event(pending, raw);
        }
        // What became of a message comes with the right to its events.
        Messaging::LookUp {
            permission,
            message,
        } => {
            let call = (MESSAGING_NEXT_EVENT_URI, "look_up");
            let body = json!({ "message_id": message });
            (
                locked().lent_messaging(permission, call, body)?,
                V2_MESSAGING_SEND_DEADLINE,
            )
        }
        Messaging::Shown {
            permission,
            message,
        } => {
            let call = (MESSAGING_SHOWN_URI, "shown");
            let body = json!({ "message_id": message });
            (
                locked().lent_messaging(permission, call, body)?,
                V2_MESSAGING_SEND_DEADLINE,
            )
        }
    };
    let raw = await_v2_bridge(&pending.bridge, deadline).await;
    locked().finish_messaging(pending, raw)
}
