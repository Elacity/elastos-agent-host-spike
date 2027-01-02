//! App messages (`elastos:messaging/inbox`). An app names a person. The
//! message goes only to the device that person's signed Profile authorizes,
//! and the receiving Home accepts it only from the device the sender's signed
//! Profile authorizes. Both ends ask the same `RuntimeDidRouteResolver`, so
//! both people must have accepted each other as contacts. While numbers are on,
//! a sender on a new device shows the newer Profile that names it.
//!
//! The Runtime names the sender. An app cannot choose who it sends as.
//!
//! A message that arrives is stored on the disk first, and then its sender
//! hears `delivered`. It waits there until an app is finished with it, also
//! while Home is off, see [`kept`]. A message whose app never comes keeps its
//! place, and senders hear that the inbox is full. One contact gets a part of
//! the places, so that they cannot take the room of all others.
//!
//! The app that sent a message, and no other app, hears what became of it:
//! `delivered` once the recipient's Home holds it, and `read` once an app of
//! the recipient is finished with it, which does not say that the person saw
//! it. While this Home runs, it retries unanswered read notices on its
//! regular delivery pass. Only the notice travels again.
//!
//! The app's Runtime names a message before it sends it. What the app hears:
//!
//! | what happened | `send` answers |
//! |---|---|
//! | the recipient's Home took the message | the message ID |
//! | its inbox has no room for it, or it could not store the message | `busy` |
//! | it refused, or is too old to know the call | `rejected` |
//! | nothing was sent: no route, no connection, Home not ready | `unreachable` |
//! | it was sent, and no answer came, or none that can be read here | `timeout` with the message ID |
//! | the recipient's Home does not know whether it stored the message | `timeout` with the message ID |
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

use super::app_calls::{APP_ANSWER_OP, APP_ASK_OP, APP_NEXT_CALL_OP};
use super::*;
use crate::carrier::{peer_answered_no, route_cause};
use crate::connection_lines::{sending, Sending};
use crate::did_route_resolver::{
    DidRouteBinding, DidRouteResolver, RuntimeDidRouteResolver, CONTACT_STORE_UNAVAILABLE,
};
use elastos_common::localhost::is_webspace_object;
use serde_json::{json, Value};
use std::time::Duration;

pub(super) mod conversations;
mod kept;
mod sent;

#[cfg(unix)]
pub(crate) use kept::Folder;
#[cfg(unix)]
pub(crate) use sent::note_withdrawal;

pub(crate) const APP_DELIVER_OP: &str = "app_deliver";
pub(crate) const APP_READ_OP: &str = "app_read";
pub(super) const APP_SEND_OP: &str = "app_send";
pub(super) const APP_NEXT_EVENT_OP: &str = "app_next_event";
/// A person was shown a message. Only an app that they allowed to tell says so.
pub(crate) const APP_SHOWN_OP: &str = "app_shown";
/// [`Asked`], from this Home. `app_call` is a question between two Homes, see
/// [`super::app_calls`].
pub(super) const APP_ASKED_OP: &str = "app_asked";
const APP_SOURCE: &str = "messaging-inbox";
const LOCAL_TRANSPORT: &str = "runtime-local-provider-plane";

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_ATTACHMENTS: usize = 16;
const MAX_ATTACHMENT_BYTES: usize = 512;
const MAX_QUEUED: usize = 64;
/// One contact's part of these places. Past it Home refuses that contact's next
/// message until an app is finished with one, and there is room for others.
const MAX_FROM_ONE: usize = MAX_QUEUED / 4;
/// Sent messages whose `read` is still open, and waiting notices, for one
/// person. The oldest gives way: a notice never stops a message.
const MAX_NOTICES: usize = 256;
const READ_RETRY_SECS: u64 = 15;
const READ_RETRIES_PER_PASS: usize = 4;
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
/// How often a waiting call looks whether its app is stopping.
#[cfg(unix)]
const NEXT_EVENT_POLL: Duration = Duration::from_millis(250);
/// How often it looks into the inbox without having heard of anything new. An
/// event that another launch gives back is found this way. The look asks for
/// everything that lets the app read, and that reads files.
#[cfg(unix)]
const NEXT_EVENT_LOOK: Duration = Duration::from_secs(1);
/// Something was put into an inbox of this process. Whoever waits looks at once.
static NEWS: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(crate) type Refusal = (&'static str, &'static str);
pub(super) const NOT_VERIFIED: Refusal = (
    "rejected",
    "this person is not one of your verified contacts",
);
/// For a name that an app kept.
const NO_CONVERSATION: Refusal = ("rejected", conversations::NOT_KNOWN);
pub(crate) const NOT_ACCEPTED: Refusal = ("rejected", "the recipient did not accept this message");
const INBOX_FULL: Refusal = ("busy", "the recipient's inbox is full");
/// These three keep the code of a full inbox, because Homes that do not know
/// them still know that code: the message did not arrive, and may later.
const SHARE_FULL: Refusal = (
    "busy",
    "too many of your messages wait in the recipient's inbox",
);
const NO_ROOM: Refusal = ("busy", "the disk of the recipient's Home is full");
const NOT_KEPT: Refusal = ("busy", "the recipient's Home could not store this message");
pub(crate) const UNREACHABLE: Refusal =
    ("unreachable", "the recipient's Home could not be reached");
/// Nobody knows whether the message arrived. The app gets its ID instead of
/// these words.
pub(crate) const NO_ANSWER: Refusal = ("timeout", "the recipient's Home gave no answer in time");
#[cfg(unix)]
const NOBODY_CHOSEN: Refusal = ("rejected", "nobody was chosen");
const UNAVAILABLE: Refusal = ("unavailable", "messages are not available on this Home");
const TOO_LARGE: Refusal = ("payload_too_large", "the message is over a size limit");
const BAD_ATTACHMENT: Refusal = ("rejected", "an attachment is not a WebSpace reference");
/// What an app hears instead of its next event. Its own loop asks again.
const NOT_NOTED: &str = "this Home could not store that the last message was taken";
/// The same. The message is still here, and Inbox says so too.
const NOT_READ: &str = "this Home cannot read its messages to apps now, and keeps them";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppMessage {
    /// Made by the app's Runtime. An app cannot choose it.
    pub(crate) message_id: String,
    /// The earlier form of an app names a person by their DID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    /// The agreed form holds a person, and its Runtime knows which conversation
    /// that is. Home then takes the message over, see [`sent`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation: Option<String>,
    body: String,
    pub(crate) attachments: Vec<String>,
}

/// What an app can ask of its person's messages.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum AppCall {
    Send(AppMessage),
    NextEvent(NextEvent),
    /// What became of the message with this ID, which this app sent.
    LookUp(String),
    /// The person has the message with this ID in front of them.
    Shown(String),
    /// The person of a conversation that this app had before.
    Again(String),
    /// The person that was just chosen in Home's own list, once.
    Chosen,
}

/// What this Home asks of a person's messages, beside sending and receiving.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Asked {
    LookUp(String),
    Shown(String),
    Again(String),
    /// How the app knows this contact.
    KnownAs(String),
    /// Everybody who can be chosen, for Home's own list.
    Contacts,
    /// The person took back that this app may send.
    Withdraw,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NextEvent {
    /// The loan that reached the app before this call. The app's Runtime says
    /// it, not the app. Without it the app gets a lent event again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finished: Option<u64>,
    /// The app has the agreed form: it hears who writes by a conversation, and
    /// of its own messages what [`sent`] knows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    handles: bool,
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
    /// The sender's signed Profile, when the recipient's Home did not take the
    /// message without it: the sender may have a new device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<Value>,
}

/// A recipient's Home says that one of their apps took a message, or that they
/// were shown it.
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
    /// Where it went: the contact's one device, or those that a number led to.
    devices: Vec<String>,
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
    /// Received, and with no app now.
    messages: VecDeque<Value>,
    /// Everything received that no app is finished with, as the disk has it.
    kept: Vec<Value>,
    on_disk: kept::OnDisk,
    sent: VecDeque<SentMessage>,
    /// `(app, event)`, oldest first.
    notices: VecDeque<(String, Value)>,
    /// Read notices for offline senders, with the earliest next attempt.
    pending_reads: VecDeque<(u64, AppRead)>,
    /// The one event each launch holds. A message keeps its place in the
    /// queue's limit, so one that comes back always fits.
    lent: BTreeMap<String, Loan>,
    loans: u64,
    /// Sender and message ID of the last messages taken in. A sender's Home
    /// that got no answer may deliver a message again. [`AppInbox::knows`]
    /// also looks at every message that is still here. The disk has these too.
    taken_in: VecDeque<(String, String)>,
    /// App, sender and message ID of what an app of the agreed form is finished
    /// with. It may still say that the person was shown it. The disk has these.
    handed: VecDeque<(String, String, String)>,
    /// Sender and message ID of what a sender was told to have been shown, or
    /// is being told.
    told_shown: VecDeque<(String, String)>,
    /// Messages of apps of the agreed form, on their way out.
    outbox: sent::Outbox,
    /// Home could not say from whom something came when an app last asked.
    unnamed: bool,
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

/// The message was known while it was here. From now on this is what
/// remembers it.
fn note_taken_in(taken_in: &mut VecDeque<(String, String)>, event: &Value) {
    if let (Some(from), Some(id)) = (event["from"].as_str(), event["message_id"].as_str()) {
        let message = (from.to_string(), id.to_string());
        taken_in.retain(|known| *known != message);
        push_bounded(taken_in, message);
    }
}

impl AppInbox {
    fn notice(&mut self, app: &str, kind: &str, message_id: &str) {
        let event = json!({"kind": kind, "message_id": message_id});
        push_bounded(&mut self.notices, (app.to_string(), event));
        NEWS.notify_waiters();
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

    /// Whether this message went to `reader` at this device.
    fn went_to(&self, message_id: &str, reader: &str, device: &str) -> bool {
        self.sent.iter().any(|sent| {
            sent.message_id == message_id
                && sent.to == reader
                && sent.devices.iter().any(|known| known == device)
        })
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

    /// Those of these events whose senders may hear `read`. What an app of the
    /// agreed form had is not among them: only `shown` says more than that the
    /// message is there, and the person has to allow it.
    fn not_handed(&self, finished: impl IntoIterator<Item = Value>) -> Vec<Value> {
        let handed = |event: &Value| {
            let mut handed = self.handed.iter();
            handed.any(|(_, from, id)| event["from"] == *from && event["message_id"] == *id)
        };
        finished
            .into_iter()
            .filter(|event| !handed(event))
            .collect()
    }

    /// The messages that take a place: those that wait, and those that apps hold.
    fn taking_places(&self) -> impl Iterator<Item = &Value> {
        let held = self.lent.values().map(|loan| &loan.event);
        let held = held.filter(|event| event["kind"] == "received");
        self.messages.iter().chain(held)
    }

    fn is_full(&self) -> bool {
        self.taking_places().count() >= MAX_QUEUED
    }

    fn has_no_room_for(&self, from: &str) -> bool {
        let theirs = self.taking_places().filter(|event| event["from"] == from);
        theirs.count() >= MAX_FROM_ONE
    }

    /// Takes in a message that arrived, once. [`AppInbox::open`] came before.
    fn take_in(
        &mut self,
        person: &crate::collaboration_contact_store::CollaborationContactStore,
        delivery: AppDelivery,
    ) -> Result<(), Refusal> {
        if self.knows(&delivery.from, &delivery.message_id) {
            return Ok(());
        }
        if self.is_full() {
            return Err(INBOX_FULL);
        }
        if self.has_no_room_for(&delivery.from) {
            return Err(SHARE_FULL);
        }
        let message = json!({
            "kind": "received",
            "message_id": delivery.message_id,
            "from": delivery.from,
            "body": delivery.body,
            "attachments": delivery.attachments,
        });
        self.store_received(person, &message)
            .map_err(|why| match why {
                kept::NotStored::NoRoom => NO_ROOM,
                kept::NotStored::Failed => NOT_KEPT,
                kept::NotStored::Unsure => NO_ANSWER,
            })?;
        self.messages.push_back(message);
        Ok(())
    }

    /// Who holds the event that `launch` is finished with: the one it holds, or
    /// one that it had before and that nobody holds now.
    fn finishing(&self, launch: &str, finished: Option<u64>, readers: &[String]) -> Option<String> {
        let finished = finished?;
        let (holder, _) = self.lent.iter().find(|(holder, loan)| {
            let had = (launch.to_string(), finished);
            (*holder == launch && loan.number == finished)
                || (!readers.contains(holder) && loan.before.contains(&had))
        })?;
        Some(holder.clone())
    }

    /// The event that `launch` is finished with. Nobody gets it again.
    fn finish(&mut self, launch: &str, finished: Option<u64>, readers: &[String]) -> Option<Value> {
        let holder = self.finishing(launch, finished, readers)?;
        let event = self.lent.remove(&holder)?.event;
        note_taken_in(&mut self.taken_in, &event);
        Some(event)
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

    /// Who sent the message that this app has, or had.
    fn sender_of(&self, key: &str, launch: &str, message_id: &str) -> Option<String> {
        let held = self.lent.get(launch).map(|loan| &loan.event);
        let held = held.filter(|it| it["kind"] == "received" && it["message_id"] == message_id);
        let mut had = self.handed.iter().rev();
        match held {
            Some(event) => event["from"].as_str().map(str::to_string),
            None => had
                .find(|(app, _, id)| app == key && id == message_id)
                .map(|(_, from, _)| from.clone()),
        }
    }

    /// What became of a message of the app `key` and is new to it, unless some
    /// launch has that now.
    fn news_for(&self, key: Option<&str>) -> Option<Value> {
        let held = |event: &Value| self.lent.values().any(|loan| loan.event == *event);
        self.outbox.news_for(key?, held)
    }

    /// The event that `launch` holds, or else the next one, which it then
    /// holds: first a notice for `app`, then a message. What an ended launch
    /// held comes before what nobody had yet.
    /// `key` is there for an app of the agreed form.
    fn lend(
        &mut self,
        (app, key): (&str, Option<&str>),
        launch: &str,
        readers: &[String],
    ) -> Option<Value> {
        if !self.lent.contains_key(launch) {
            let is_message = |loan: &Loan| loan.event["kind"] == "received";
            let own = |loan: &Loan| loan.app == app && !is_message(loan);
            let mut loan = match self.take_free(launch, readers, own) {
                Some(loan) => loan,
                None => {
                    let notice = self.notices.iter().position(|(owner, _)| owner == app);
                    let notice = notice.and_then(|index| self.notices.remove(index));
                    let news = || self.news_for(key).map(|event| (String::new(), event));
                    let notice = notice.or_else(news);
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

/// A file cannot be read just now. What came stays, and Home looks again as long
/// as the app waits.
fn not_read(error: &anyhow::Error) -> Value {
    tracing::debug!(error = %format!("{error:#}"), "messages to apps are unreadable");
    json!({"status": "empty", "message": NOT_READ})
}

/// What became of a delivery: the third column of the table above.
/// `Unavailable` and local errors come before anything is sent. After that,
/// the route says whether the other Home answered or the way broke off.
pub(crate) fn outcome_of_delivery(result: &Result<Value, ProviderError>) -> Result<(), Refusal> {
    match result {
        Ok(answer) if answer["status"] == "ok" => Ok(()),
        Ok(answer) if says(answer, INBOX_FULL) => Err([SHARE_FULL, NO_ROOM, NOT_KEPT]
            .into_iter()
            .find(|(_, words)| answer["message"] == *words)
            .unwrap_or(INBOX_FULL)),
        Ok(answer) if says(answer, NOT_ACCEPTED) => Err(NOT_ACCEPTED),
        // An answer that is neither, or none inside the reply.
        Ok(_) => Err(NO_ANSWER),
        Err(ProviderError::Io(_)) => Err(NO_ANSWER),
        Err(ProviderError::Provider(why)) => match route_cause(why) {
            None => Err(UNREACHABLE),
            Some(cause) if peer_answered_no(cause) => Err(NOT_ACCEPTED),
            Some(_) => Err(NO_ANSWER),
        },
        Err(_) => Err(UNREACHABLE),
    }
}

/// Of the answers of several devices, none of which took the message: one that
/// leaves open whether it arrived counts more than a refusal, and a refusal
/// more than a device that is away.
fn says_more(new: Result<(), Refusal>, best: Result<(), Refusal>) -> bool {
    match new {
        Err(NO_ANSWER) => true,
        Err(UNREACHABLE) => false,
        _ => best == Err(UNREACHABLE),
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
pub(super) fn verified_device(context: &DirectContext, did: &str) -> Result<String, Refusal> {
    match RuntimeDidRouteResolver::new(Arc::downgrade(&context.contact_store)).resolve(did) {
        Ok(route) if route.binding == DidRouteBinding::ProfileToDevice => Ok(route.device_did),
        Err(reason) if reason == CONTACT_STORE_UNAVAILABLE => Err(UNAVAILABLE),
        _ => Err(NOT_VERIFIED),
    }
}

/// Only [`local_call`] builds this stamp. A peer's call always carries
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

/// The launches that may read messages now.
fn readers() -> Vec<String> {
    #[cfg(unix)]
    {
        crate::api::home_door::readers()
    }
    #[cfg(not(unix))]
    Vec::new()
}

#[cfg(unix)]
pub(super) async fn local_call(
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
        AppCall::LookUp(id) => (APP_ASKED_OP, json!(Asked::LookUp(id.clone()))),
        AppCall::Shown(id) => (APP_ASKED_OP, json!(Asked::Shown(id.clone()))),
        AppCall::Again(name) => (APP_ASKED_OP, json!(Asked::Again(name.clone()))),
        // Only the door knows whom the person chose, see [`known_as`].
        AppCall::Chosen => return refused(NOBODY_CHOSEN),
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
        // Heard from here on, so nothing falls between the look and the wait.
        let news = NEWS.notified();
        tokio::pin!(news);
        news.as_mut().enable();
        match local_call(registry, op, request.clone()).await {
            Ok(answer) if answer["status"] != "empty" => return answer,
            Ok(answer) if tokio::time::Instant::now() >= deadline => {
                let why = answer["message"]
                    .as_str()
                    .unwrap_or("no message arrived in time");
                return json!({"status": "error", "code": "timeout", "message": why});
            }
            Ok(_) => {
                let look = deadline.min(tokio::time::Instant::now() + NEXT_EVENT_LOOK);
                while tokio::time::Instant::now() < look && !stopped() {
                    if tokio::time::timeout(NEXT_EVENT_POLL, news.as_mut())
                        .await
                        .is_ok()
                    {
                        break;
                    }
                }
            }
            Err(error) => {
                tracing::debug!(%error, "app message call failed");
                return refused(UNAVAILABLE);
            }
        }
    }
}

/// A question of Home itself about the messages of one person's app.
#[cfg(unix)]
async fn ask_inside(registry: &ProviderRegistry, person: &str, app: &str, asked: Asked) -> Value {
    let request = json!({
        "op": APP_ASKED_OP, "principal_id": person, "app": app, "launch": app,
        "body": asked, "wait_ms": 0,
    });
    let answer = local_call(registry, APP_ASKED_OP, request).await;
    answer.unwrap_or_else(|_| refused(UNAVAILABLE))
}

/// How `app` knows the contact that the person chose for it.
#[cfg(unix)]
pub(crate) async fn known_as(
    registry: &ProviderRegistry,
    person: &str,
    app: &str,
    contact: Option<String>,
) -> Value {
    match contact {
        Some(contact) => ask_inside(registry, person, app, Asked::KnownAs(contact)).await,
        None => refused(NOBODY_CHOSEN),
    }
}

/// A contact, for Home's own list. `did` goes to no app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Contact {
    pub(crate) did: String,
    pub(crate) name: String,
}

/// Everybody that this person can choose, by name. `None` when nobody can say.
#[cfg(unix)]
pub(crate) async fn contacts(registry: &ProviderRegistry, person: &str) -> Option<Vec<Contact>> {
    let mut answer = ask_inside(registry, person, "home", Asked::Contacts).await;
    let found = (answer["status"] == "ok").then(|| answer["data"].take())?;
    serde_json::from_value(found).ok()
}

/// The person took back that this app may send in their name, see
/// [`note_withdrawal`]. What waits does not go out any more. While that cannot be
/// done it is tried again, for as long as this Home runs. Waiting for it keeps no
/// Home from ending.
#[cfg(unix)]
pub(crate) async fn withdraw(home: std::sync::Weak<ProviderRegistry>, person: &str, app: &str) {
    let mut pause = Duration::from_secs(1);
    while let Some(registry) = home.upgrade() {
        let answer = ask_inside(&registry, person, app, Asked::Withdraw).await;
        if answer["status"] == "ok" {
            return;
        }
        drop(registry);
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(60));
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
        if [APP_ASK_OP, APP_NEXT_CALL_OP, APP_ANSWER_OP]
            .iter()
            .any(|op| request["op"] == *op)
        {
            return Ok(self.handle_connection_call(&context, launch, request).await);
        }
        let body = request["body"].clone();
        if request["op"] == APP_ASKED_OP {
            let Ok(asked) = serde_json::from_value(body) else {
                return Ok(refused(("rejected", "the request is not complete")));
            };
            let answer = self.answer_asked(&context, (app, launch), asked);
            return Ok(answer.unwrap_or_else(refused));
        }
        if request["op"] == APP_NEXT_EVENT_OP {
            let Ok(NextEvent { finished, handles }) = serde_json::from_value(body) else {
                return Ok(refused(("rejected", "the request is not complete")));
            };
            let key = handles.then(|| conversations::app_key(&context.contact_store, app));
            let key = match key.transpose() {
                Ok(key) => key,
                Err(error) => return Ok(not_read(&error)),
            };
            let key = key.as_deref();
            let mut done = Vec::new();
            let answer = 'asked: {
                let mut inboxes = self.app_inboxes();
                let person = context.profile.document().profile_did.clone();
                let inbox = inboxes.entry(person).or_default();
                match inbox.open(&context.contact_store) {
                    Ok(finished) => done.extend(inbox.not_handed(finished)),
                    Err(error) => break 'asked not_read(&error),
                }
                let store = &context.contact_store;
                if let Err(error) = key.map_or(Ok(()), |_| inbox.outbox.open(store)) {
                    break 'asked not_read(&error);
                }
                // Looked up while nobody else can lend, so it is never older
                // than a loan.
                let readers = readers();
                if !readers.iter().any(|reader| reader == launch) {
                    break 'asked json!({"status": "empty"});
                }
                // The app asks again until this is stored. If Home ended now,
                // the message would come back although the app had it.
                if let Err(why) = inbox.store_finished(store, (key, launch), finished, &readers) {
                    tracing::debug!(?why, "a message stays with its app");
                    break 'asked json!({"status": "empty", "message": NOT_NOTED});
                }
                let had = inbox.finish(launch, finished, &readers);
                if let Some(event) = had.as_ref().filter(|event| event["kind"] == "changed") {
                    inbox.outbox.told(store, event);
                }
                done.extend(inbox.not_handed(had));
                let Some(mut event) = inbox.lend((app, key), launch, &readers) else {
                    break 'asked json!({"status": "empty"});
                };
                if let (Some(key), Some(from)) = (key, event["from"].as_str()) {
                    // It stays with this launch, which gets it when it asks again.
                    let sender = conversations::somebody(store, key, from);
                    inbox.unnamed = sender.is_err();
                    let sender = match sender {
                        Ok(sender) => sender,
                        Err(error) => break 'asked not_read(&error),
                    };
                    event["from"] = json!(sender.conversation);
                    event["name"] = json!(sender.name);
                }
                json!({"status": "ok", "data": event})
            };
            for event in &done {
                self.say_read(&context, event);
            }
            if answer["status"] == "ok" {
                let event = &answer["data"];
                crate::sealed::received::keep(&context.contact_store, app, event, now_ts());
            }
            return Ok(answer);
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

    /// The rest of what an app, or Home, can ask. Nothing of it waits.
    fn answer_asked(
        &self,
        context: &DirectContext,
        (app, launch): (&str, &str),
        asked: Asked,
    ) -> Result<Value, Refusal> {
        let store = &context.contact_store;
        let unread = |error: anyhow::Error| {
            tracing::warn!(error = %format!("{error:#}"), "contacts are unreadable");
            UNAVAILABLE
        };
        let key = conversations::app_key(store, app).map_err(unread)?;
        let ok = |data: Value| Ok(json!({"status": "ok", "data": data}));
        match asked {
            Asked::LookUp(id) => {
                let known = self.with_outbox(context, |outbox, _| outbox.look_up(&key, &id));
                ok(known??)
            }
            Asked::Shown(id) => {
                let mut inboxes = self.app_inboxes();
                let person = context.profile.document().profile_did.clone();
                let inbox = inboxes.entry(person).or_default();
                let finished = inbox.open(store).map_err(unread)?;
                let sender = inbox.sender_of(&key, launch, &id);
                let told = (sender.ok_or(sent::NOT_KNOWN)?, id);
                let new = !inbox.told_shown.contains(&told);
                if new {
                    push_bounded(&mut inbox.told_shown, told.clone());
                }
                let finished = inbox.not_handed(finished);
                drop(inboxes);
                for event in &finished {
                    self.say_read(context, event);
                }
                if new {
                    self.say_shown(context, told);
                }
                ok(Value::Null)
            }
            Asked::Again(conversation) => {
                let known = conversations::meant_by(store, &key, &conversation).map_err(unread)?;
                ok(json!(known.ok_or(NO_CONVERSATION)?.1))
            }
            Asked::KnownAs(contact) => {
                // They may have been removed while the list stood there.
                verified_device(context, &contact)?;
                ok(json!(
                    conversations::somebody(store, &key, &contact).map_err(unread)?
                ))
            }
            Asked::Contacts => {
                let contacts = store.snapshot().map_err(unread)?;
                let contacts = contacts.contacts().iter().map(|contact| Contact {
                    did: contact.remote_profile_did().to_string(),
                    name: contact.remote_display_name().to_string(),
                });
                let can = |contact: &Contact| verified_device(context, &contact.did).is_ok();
                let mut contacts: Vec<_> = contacts.filter(can).collect();
                contacts.sort_by_cached_key(|it| (it.name.to_lowercase(), it.did.clone()));
                ok(json!(contacts))
            }
            Asked::Withdraw => {
                // Each look at the outbox ends what was taken back before it. This
                // one can come late, when the app has a new right and sends again.
                match self.with_outbox(context, |outbox, _| outbox.has_withdrawn())? {
                    true => ok(Value::Null),
                    false => Err(UNAVAILABLE),
                }
            }
        }
    }

    /// Whether Home can read now what waits for the apps of this person, what those
    /// sent, and how they name people. The installed app list can change while
    /// Home runs. The contacts are read only after they failed an app.
    pub(crate) fn reads_app_messages(&self, principal_id: &str) -> bool {
        let Some(context) = self.context_for_principal(Some(principal_id)) else {
            return true;
        };
        let store = &context.contact_store;
        let mut finished = Vec::new();
        let read = (|| {
            crate::app_install::list_installed_apps(store.data_root())?;
            let mut inboxes = self.app_inboxes();
            let person = context.profile.document().profile_did.clone();
            let inbox = inboxes.entry(person).or_default();
            finished = inbox.open(store)?;
            finished = inbox.not_handed(std::mem::take(&mut finished));
            inbox.outbox.open(store)?;
            conversations::can_be_read(store)?;
            if inbox.unnamed {
                store.read_only_snapshot()?;
                inbox.unnamed = false;
            }
            Ok::<_, anyhow::Error>(())
        })();
        for event in &finished {
            self.say_read(&context, event);
        }
        read.inspect_err(|error| tracing::warn!("messages of apps are unreadable: {error:#}"))
            .is_ok()
    }

    /// A question that came cannot be given to an app now, see [`super::app_calls`].
    pub(super) fn cannot_name(&self, context: &DirectContext) {
        let person = context.profile.document().profile_did.clone();
        let mut inboxes = self.app_inboxes();
        inboxes.entry(person).or_default().unnamed = true;
    }

    fn app_inboxes(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, AppInbox>> {
        self.inner
            .app_inboxes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn context_for_principal(
        &self,
        principal_id: Option<&str>,
    ) -> Option<DirectContext> {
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
        let to = match (&message.to, &message.conversation) {
            (Some(to), None) => to.clone(),
            (None, Some(conversation)) => {
                let conversation = conversation.clone();
                return self.take_over(context, app, &conversation, message);
            }
            _ => return Err(refused(("rejected", "the message is not complete"))),
        };
        check_content(&message.body, &message.attachments).map_err(refused)?;
        let since = std::time::Instant::now();
        let recipient = self.recipient(context, app, &to, wait).await;
        let numbers::Recipient { person, devices } = recipient.map_err(refused)?;
        let wait = wait.saturating_sub(since.elapsed());
        let message_id = message.message_id;
        validate_id(&message_id, "app message id")
            .map_err(|_| refused(("rejected", "the message is not complete")))?;
        let sender = context.profile.document().profile_did.clone();
        // Noted before the call: the read notice can overtake the answer.
        let sent = SentMessage {
            message_id: message_id.clone(),
            to: person.clone(),
            devices: devices.clone(),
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
            to: person,
            from: sender.clone(),
            message_id: message_id.clone(),
            body: message.body,
            attachments: message.attachments,
            profile: None,
        };
        let about = Sending {
            app: app.to_string(),
            from: sender.clone(),
            to: delivery.to.clone(),
            message_id: message_id.clone(),
        };
        let (service, shown) = (self.clone(), numbers::profile_to_show(context));
        let call = async move { service.ring(devices, delivery, shown, about).await };
        self.outcome_of_send(sender, message_id, call, wait).await
    }

    /// Brings a message to every device of a person at once. The first one that
    /// takes it answers for all. The others still get it. One that refuses is
    /// asked once more with the sender's Profile, `shown`.
    async fn ring(
        &self,
        devices: Vec<String>,
        delivery: AppDelivery,
        shown: Option<Value>,
        about: Sending,
    ) -> Result<Value, ProviderError> {
        let to = delivery.to.clone();
        let with_profile = shown.map(|shown| {
            let mut delivery = json!(delivery);
            delivery["profile"] = shown;
            delivery
        });
        let delivery = Arc::new((delivery, with_profile));
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        for device in devices {
            let (service, delivery, tell) = (self.clone(), delivery.clone(), tell.clone());
            let to = to.clone();
            // A task of its own does not know which message it brings.
            tokio::spawn(sending(about.clone(), async move {
                let (delivery, with_profile) = &*delivery;
                let call = service.call_home(&to, device.clone(), APP_DELIVER_OP, delivery);
                let mut result = call.await;
                if let (Err(NOT_ACCEPTED), Some(delivery)) =
                    (outcome_of_delivery(&result), with_profile)
                {
                    let call = service.call_home(&to, device, APP_DELIVER_OP, delivery);
                    result = call.await;
                }
                let _ = tell.send(result);
            }));
        }
        drop(tell);
        let mut best = Err(ProviderError::Unavailable("no device to call".into()));
        while let Some(result) = told.recv().await {
            let outcome = outcome_of_delivery(&result);
            if outcome.is_ok() {
                return result;
            }
            if says_more(outcome, outcome_of_delivery(&best)) {
                best = result;
            }
        }
        best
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

    /// One call to another person at their Home, at the device already
    /// verified.
    pub(super) async fn call_home(
        &self,
        person_did: &str,
        device_did: String,
        op: &str,
        request: &impl Serialize,
    ) -> Result<Value, ProviderError> {
        let request = serde_json::to_value(request)
            .map_err(|error| ProviderError::InvalidUri(error.to_string()))?;
        let call = self.inner.registry.invoke_provider(ProviderInvocation {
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
        });
        crate::sealed::call::meant_for(person_did, call)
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
        self.send_read(notice, device_did);
    }

    fn send_read(&self, notice: AppRead, device_did: String) {
        let about = Sending {
            app: String::new(),
            from: notice.from.clone(),
            to: notice.to.clone(),
            message_id: String::new(),
        };
        let service = self.clone();
        tokio::spawn(sending(about, async move {
            let call = service.call_home(&notice.to, device_did, APP_READ_OP, &notice);
            if matches!(
                outcome_of_delivery(&call.await),
                Err(UNREACHABLE | NO_ANSWER)
            ) {
                service.keep_read(notice);
            }
        }));
    }

    fn keep_read(&self, notice: AppRead) {
        if let Some(inbox) = self.app_inboxes().get_mut(&notice.from) {
            push_bounded(
                &mut inbox.pending_reads,
                (now_ts().saturating_add(READ_RETRY_SECS), notice),
            );
        }
    }

    pub(super) fn retry_reads(&self, now: u64) {
        // Take a small batch per person before looking up any routes.
        let mut due = Vec::new();
        for inbox in self.app_inboxes().values_mut() {
            for _ in 0..READ_RETRIES_PER_PASS {
                let Some((_, notice)) = inbox.pending_reads.pop_front_if(|(at, _)| *at <= now)
                else {
                    break;
                };
                due.push(notice);
            }
        }
        for notice in due {
            let Ok(context) = self.context(&notice.from, now) else {
                self.keep_read(notice);
                continue;
            };
            match verified_device(&context, &notice.to) {
                Ok(device) => self.send_read(notice, device),
                Err(UNAVAILABLE) => self.keep_read(notice),
                Err(_) => {}
            }
        }
    }

    /// Every refusal reads the same, as for a message.
    pub(super) fn receive_app_shown(&self, request: Value, source_device: &str) -> Value {
        let notice = serde_json::from_value::<AppRead>(request).ok();
        let accepted = notice.is_some_and(|notice| {
            let context = self.context(&notice.to, now_ts()).ok();
            context.is_some_and(|context| {
                self.heard_of_message(&context, &notice, source_device, sent::Became::Shown)
            })
        });
        match accepted {
            true => json!({"status": "ok"}),
            false => refused(NOT_ACCEPTED),
        }
    }

    /// Every refusal reads the same, as for a message.
    pub(super) fn receive_app_read(&self, request: Value, source_device: &str) -> Value {
        let accepted = serde_json::from_value::<AppRead>(request)
            .ok()
            .is_some_and(|notice| {
                // An app of the agreed form hears no more of it than that the
                // message is there: nobody said that anybody saw it.
                let context = self.context(&notice.to, now_ts()).ok();
                context.is_some_and(|context| {
                    let there = sent::Became::Delivered;
                    self.heard_of_message(&context, &notice, source_device, there)
                }) || {
                    self.context(&notice.to, now_ts()).is_ok_and(|context| {
                        verified_device(&context, &notice.from).is_ok_and(|known| {
                            known == source_device || {
                                let inboxes = self.app_inboxes();
                                let inbox = inboxes.get(&notice.to);
                                inbox.is_some_and(|inbox| {
                                    inbox.went_to(&notice.message_id, &notice.from, source_device)
                                })
                            }
                        })
                    }) && self
                        .app_inboxes()
                        .get_mut(&notice.to)
                        .is_some_and(|inbox| inbox.read(&notice.from, &notice.message_id))
                }
            });
        if accepted {
            json!({"status": "ok"})
        } else {
            refused(NOT_ACCEPTED)
        }
    }

    /// `source_device` is the key that authenticated the connection. Every
    /// refusal reads the same, so a stranger learns nothing. Only a verified
    /// contact hears that there is no room, or that the message may be there.
    pub(super) fn receive_app_message(&self, request: Value, source_device: &str) -> Value {
        match self.accept_app_message(request, source_device) {
            Ok(()) => json!({"status": "ok"}),
            Err(refusal @ (INBOX_FULL | SHARE_FULL)) => refused(refusal),
            Err(refusal @ (NO_ROOM | NOT_KEPT | NO_ANSWER)) => {
                tracing::warn!(
                    why = refusal.1,
                    "a message to this person's apps was not taken in"
                );
                refused(refusal)
            }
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
        let known = verified_device(&context, &delivery.from)?;
        let newer =
            |shown| numbers::newer_profile_names(&context, &delivery.from, shown, source_device);
        if known != source_device && !delivery.profile.as_ref().is_some_and(newer) {
            return Err(NOT_VERIFIED);
        }
        let from = delivery.from.clone();
        let (finished, taken) = {
            let mut inboxes = self.app_inboxes();
            let inbox = inboxes.entry(delivery.to.clone()).or_default();
            let finished = inbox.open(&context.contact_store).map_err(|error| {
                tracing::warn!(error = %format!("{error:#}"), "messages to apps are unreadable");
                // This message may be among them, if it came by another way.
                NO_ANSWER
            })?;
            let finished = inbox.not_handed(finished);
            (finished, inbox.take_in(&context.contact_store, delivery))
        };
        for event in &finished {
            self.say_read(&context, event);
        }
        if taken.is_ok() {
            NEWS.notify_waiters();
            self.their_home_is_on(&context, &from);
        }
        taken
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    pub(super) use crate::api::home_door::launch_ended as closes;
    use crate::api::home_door::{by_grant, HomeCall};

    /// A file of Home's messages that nobody can read, in a folder as Home makes it.
    pub(crate) fn tears(file: &Path) {
        use std::os::unix::fs::DirBuilderExt;
        let mut folder = std::fs::DirBuilder::new();
        let folder = folder.recursive(true).mode(0o700);
        folder.create(file.parent().unwrap()).unwrap();
        std::fs::write(file, "torn").unwrap();
    }

    /// The person lets this launch read.
    pub(super) fn may_read(launch: &str) {
        let next = AppCall::NextEvent(NextEvent::default());
        by_grant(launch, &HomeCall::Message(next), Box::new(|| true), || {
            false
        });
    }

    /// One call of an app that was let in.
    pub(crate) async fn let_in(
        registry: &ProviderRegistry,
        asker: &Asker<'_>,
        call: &AppCall,
        stopped: impl Fn() -> bool,
    ) -> Value {
        if matches!(call, AppCall::NextEvent(_)) && !stopped() {
            may_read(asker.launch);
        }
        ask(registry, asker, call, stopped).await
    }

    fn delivery(to: &str, from: &str) -> Value {
        json!({
            "op": APP_DELIVER_OP, "to": to, "from": from, "message_id": "m-1",
            "body": "hi", "attachments": ["localhost://WebSpaces/Photos/a b: 1.png"],
        })
    }

    /// Other contacts of `person` take the places that are left, each as many
    /// as one contact may have.
    pub(super) fn fill_with_others(
        inbox: &mut AppInbox,
        person: &crate::collaboration_contact_store::CollaborationContactStore,
    ) {
        for id in 0..=MAX_QUEUED {
            if inbox.is_full() {
                return;
            }
            let from = format!("did:key:other-{}", id / MAX_FROM_ONE);
            let mut message = delivery(person.local_profile_did(), &from);
            message["message_id"] = json!(format!("other-{id}"));
            let message = serde_json::from_value(message).unwrap();
            assert_eq!(inbox.take_in(person, message), Ok(()));
        }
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
        let permission = ();
        let next_event = |_: &()| async { answers.borrow_mut().pop().expect("the loop had ended") };
        let show_and_keep = |event: &'static str| async move { shown.borrow_mut().push(event) };
        let (code, run) = documented! {
            loop {
                match next_event(&permission).await {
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
        for id in 1..MAX_FROM_ONE {
            assert_eq!(direct.receive_app_message(numbered(id), device), ok);
        }
        fill_with_others(direct.app_inboxes().get_mut(bob).unwrap(), &b.store);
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
            let_in(registry, &asker, call, || stop).await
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
        may_read("delivery-0");
        let other = ask(owner, "delivery-2", &next, false).await;
        assert_eq!(other["data"]["message_id"], "n-1");
        let late = local_call(registry, APP_NEXT_EVENT_OP, early)
            .await
            .unwrap();
        assert_eq!(late["data"]["message_id"], "n-2");
        assert_eq!(ask(owner, "delivery-2", &next, false).await, other);
        let done = AppCall::NextEvent(NextEvent {
            finished: event["data"]["loan"].as_u64(),
            handles: false,
        });
        let following = ask(owner, "delivery-1", &done, false).await;
        assert_eq!(following["data"]["message_id"], "n-3");
        assert_eq!(direct.receive_app_message(good.clone(), device), ok);
        // Two launches end. Nobody has to say so to the inbox: what they held
        // comes next, the older message first.
        closes("delivery-1");
        closes("delivery-2");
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
            to: Some(alice.to_string()),
            conversation: None,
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
        closes("two-people-a");
        assert_eq!(ask(hers, "two-people-a").await["status"], "empty");
        assert_eq!(ask(his, "two-people-b-second").await["status"], "empty");
        assert_eq!(ask(his, "two-people-b").await["data"]["from"], alice);
        let moved = ask(hers, "two-people-a-second").await;
        assert_eq!(moved["data"]["from"], bob);
        // Her first app may read again, and the second one ends.
        may_read("two-people-a");
        closes("two-people-a-second");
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
                devices: vec![device.into()],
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
        assert_eq!(inbox.lend(("reader", None), "r", &[]), None);
        let mut had = None;
        let mut next = || {
            inbox.finish("w", had.take(), &[]);
            let event = inbox.lend(("writer", None), "w", &[])?;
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
            let event = inbox.lend((app, None), "first", &first).unwrap();
            assert_eq!(
                inbox.lend((app, None), "first", &first).as_ref(),
                Some(&event)
            );
            // Another app takes a message, and never this app's notice.
            let both = open(&["first", "third"]);
            let other = inbox.lend(("other", None), "third", &both).unwrap();
            assert_eq!(other["message_id"], other_gets);
            // Both launches end. The app is opened again.
            let second = open(&["second"]);
            let again = inbox.lend((app, None), "second", &second).unwrap();
            assert_eq!(again["message_id"], event["message_id"]);
            // The loan that ended is not the one that is held now.
            assert_eq!(
                inbox.finish("second", event["loan"].as_u64(), &second),
                None
            );
            assert_eq!(inbox.finish("second", None, &second), None);
            assert_eq!(
                inbox.lend((app, None), "second", &second).as_ref(),
                Some(&again)
            );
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
                devices: vec![],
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

    /// Two people use one Home, whose connection is shut down here. An app of
    /// one writes to the other inside the program, by the same checks.
    /// Falsifier: call this Home over its connection like any other, and
    /// nothing arrives.
    #[tokio::test]
    async fn apps_of_one_home_write_to_each_other_without_a_connection() {
        let root = tempfile::tempdir().unwrap();
        let mut pair =
            crate::collaboration_discovery_runtime::tests::same_runtime_profile_pair(root.path())
                .await;
        pair.node.take().unwrap().shutdown().await;
        let direct = pair.service.direct_message_service();
        let did =
            |profile: &VerifiedCollaborationProfileDocument| profile.document().profile_did.clone();
        let (alice, bob) = (did(&pair.profile_a), did(&pair.profile_b));
        let ask = async |person: &str, app: &str, call: AppCall| {
            let context = direct.context(person, now_ts()).unwrap();
            let asker = Asker {
                person: Some(context.contact_store.principal_id()),
                app,
                launch: app,
                since: std::time::Instant::now(),
            };
            let registry = direct.inner.registry.held().unwrap();
            let_in(&registry, &asker, &call, || false).await
        };
        let letter = |id: &str, to: &str| {
            AppCall::Send(AppMessage {
                message_id: id.into(),
                to: Some(to.into()),
                conversation: None,
                body: "hi".into(),
                attachments: vec![],
            })
        };
        let sent = ask(&alice, "one-home-writer", letter("m-1", &bob)).await;
        assert_eq!(sent["status"], "ok", "{sent}");
        assert_eq!(sent["data"], json!({"message_id": "m-1"}));
        let next = AppCall::NextEvent(NextEvent::default());
        let got = ask(&bob, "one-home-reader", next).await;
        assert_eq!(got["data"]["message_id"], "m-1");
        assert_eq!(got["data"]["from"], alice);
        let stranger = elastos_identity::derive_did(&[7; 32]).1;
        let sent = ask(&alice, "one-home-writer", letter("m-2", &stranger)).await;
        let refusal = refused(NOT_VERIFIED);
        for field in ["status", "code", "message"] {
            assert_eq!(sent[field], refusal[field]);
        }
    }

    /// The answer and the limit can meet. A message that was read stays on
    /// record until the app that waits has its answer.
    #[test]
    fn a_read_message_is_on_record_until_its_app_has_the_answer() {
        let mut inbox = AppInbox::default();
        let sent = |id: &str| SentMessage {
            message_id: id.into(),
            to: "bob".into(),
            devices: vec![],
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
        // The very sentence that the route says, whatever its words are today.
        let ticket = |why: &str| {
            Err(ProviderError::Provider(format!(
                say!("server.carrier_provider_invocation_failed_errors"),
                errors = why
            )))
        };
        for (result, expected) in [
            (Ok(json!({"status": "ok"})), Ok(())),
            (Ok(refused(INBOX_FULL)), Err(INBOX_FULL)),
            (Ok(refused(NOT_ACCEPTED)), Err(NOT_ACCEPTED)),
            (Ok(refused(SHARE_FULL)), Err(SHARE_FULL)),
            (Ok(refused(NO_ROOM)), Err(NO_ROOM)),
            (Ok(refused(NOT_KEPT)), Err(NOT_KEPT)),
            // A later Home may have a reason that this one does not know.
            (Ok(refused(("busy", "a new reason"))), Err(INBOX_FULL)),
            // The other Home does not know whether it stored the message.
            (Ok(refused(NO_ANSWER)), Err(NO_ANSWER)),
            // A reply without a result, and results that say neither.
            (Ok(Value::Null), Err(NO_ANSWER)),
            (Ok(json!("anything else")), Err(NO_ANSWER)),
            (Ok(json!({"status": "error"})), Err(NO_ANSWER)),
            (Ok(json!({"code": "rejected"})), Err(NO_ANSWER)),
            (Ok(refused(("unavailable", "not ready"))), Err(NO_ANSWER)),
            (
                Err(ProviderError::Unavailable(
                    "no verified Carrier route".into(),
                )),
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
                ticket("ticket[0] connect failed | ticket[1] denied"),
                Err(NOT_ACCEPTED),
            ),
            // An answer that this Home could not read says nothing.
            (
                provider("Carrier provider invocation peer_did route failed: failed"),
                Err(NO_ANSWER),
            ),
            (ticket("ticket[0] invoke failed"), Err(NO_ANSWER)),
            // No answer, and the message was on its way.
            (
                provider("Carrier provider invocation peer_did route failed: in_transit"),
                Err(NO_ANSWER),
            ),
            (
                ticket("ticket[0] connect failed | ticket[1] in_transit"),
                Err(NO_ANSWER),
            ),
            (
                ticket("ticket[0] invoke response timed out after 2s"),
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
    /// Falsifier: let `says_more` answer yes always, and the last device decides.
    #[test]
    fn of_several_devices_the_most_telling_answer_counts() {
        for (answers, told) in [
            (vec![UNREACHABLE, INBOX_FULL, UNREACHABLE], INBOX_FULL),
            (vec![NOT_ACCEPTED, NO_ANSWER, INBOX_FULL], NO_ANSWER),
            (vec![NO_ANSWER, UNREACHABLE], NO_ANSWER),
            (vec![UNREACHABLE], UNREACHABLE),
        ] {
            let mut best = UNREACHABLE;
            for answer in answers {
                if says_more(Err(answer), Err(best)) {
                    best = answer;
                }
            }
            assert_eq!(best, told);
        }
    }

    #[test]
    fn a_held_message_is_known_when_it_arrives_again() {
        let mut inbox = AppInbox::default();
        for id in ["held", "waiting"] {
            let message = json!({"kind": "received", "message_id": id, "from": "a"});
            inbox.messages.push_back(message);
        }
        inbox.lend(("reader", None), "first", &[]).unwrap();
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
        let loan = inbox.lend(("reader", None), "first", &[]).unwrap()["loan"].as_u64();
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
            let loan = inbox.lend(("chat", None), "open", &open).unwrap()["loan"].as_u64();
            let other = ["other".to_string()];
            let notice = inbox.lend(("mail", None), "other", &other).unwrap();
            assert_eq!(notice["message_id"], "m-0");
            if another_takes_it {
                inbox
                    .finish("other", notice["loan"].as_u64(), &other)
                    .unwrap();
                let taken = inbox.lend(("mail", None), "other", &other).unwrap();
                assert_eq!(taken["message_id"], "m-1");
            }
            let both = ["open".to_string(), "other".to_string()];
            let done = inbox.finish("open", loan, &both);
            assert_eq!(done.is_some(), !another_takes_it, "read is said once");
            assert_eq!(inbox.lend(("chat", None), "open", &both), None);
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
            let loan = inbox.lend(("chat", None), "open", &only("open")).unwrap()["loan"].as_u64();
            let taken = inbox.lend(("mail", None), "other", &only("other")).unwrap();
            assert_eq!(taken["message_id"], "m-1");
            if third_is_first {
                let third = inbox.lend(("list", None), "third", &only("third")).unwrap();
                assert_eq!(third["message_id"], "m-1");
                // While the third app holds it, it is not the first one's to end.
                let both = ["open".to_string(), "third".to_string()];
                assert_eq!(inbox.finish("open", loan, &both), None);
                assert_eq!(
                    inbox.lend(("chat", None), "open", &both).unwrap()["message_id"],
                    "m-2"
                );
                assert!(inbox
                    .finish("third", third["loan"].as_u64(), &both)
                    .is_some());
            } else {
                // It asks without a word about its loan, and then with it.
                let next = inbox.lend(("chat", None), "open", &only("open")).unwrap();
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
        inbox.lend(("reader", None), "first", &[]).unwrap();
        assert!(inbox.is_full());
        assert_eq!(inbox.messages.len(), MAX_QUEUED - 1);
        let loan = inbox.lend(("reader", None), "second", &[]).unwrap()["loan"].as_u64();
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
        assert_eq!(
            inbox.lend(("writer", None), "w", &[]).unwrap()["message_id"],
            "1"
        );
        assert!(inbox.messages.is_empty());
    }

    /// Whoever waits hears of each thing that Home puts into an inbox.
    #[tokio::test]
    async fn a_waiting_app_is_woken_by_a_message_and_by_a_notice() {
        let (_root, a, b) = crate::did_route_resolver::tests::contacts::crossed_pair().await;
        let direct = b.service.direct_message_service();
        direct
            .register_verified_context_for_test(b.store.clone(), b.identity.profile.clone())
            .unwrap();
        let message = delivery(b.store.local_profile_did(), a.store.local_profile_did());
        let woken = |put: &dyn Fn()| {
            let mut news = Box::pin(NEWS.notified());
            news.as_mut().enable();
            put();
            futures_util::FutureExt::now_or_never(news).is_some()
        };
        assert!(woken(&|| {
            let taken = direct.receive_app_message(message.clone(), a.store.local_device_did());
            assert_eq!(taken, json!({"status": "ok"}));
        }));
        assert!(woken(&|| AppInbox::default().notice("app", "read", "m-1")));
    }

    /// An inbox that has nothing until `arrives`.
    struct LateMessage(std::sync::atomic::AtomicBool);

    #[async_trait::async_trait]
    impl Provider for LateMessage {
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("not used here".into()))
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec![DIRECT_MESSAGE_PROVIDER_SCHEME]
        }
        fn name(&self) -> &'static str {
            "late-message"
        }
        async fn send_raw(&self, _: &Value) -> Result<Value, ProviderError> {
            Ok(match self.0.load(std::sync::atomic::Ordering::SeqCst) {
                true => json!({"status": "ok", "data": {"kind": "received"}}),
                false => json!({"status": "empty"}),
            })
        }
    }

    /// The clock of this test stands while anything runs, so the times are of
    /// waiting alone.
    #[tokio::test(start_paused = true)]
    async fn a_waiting_app_hears_of_a_message_at_once_and_of_its_own_end_soon() {
        use std::sync::atomic::Ordering::SeqCst;
        use tokio::time::Instant as Clock;
        let registry = ProviderRegistry::new();
        let inbox = Arc::new(LateMessage(false.into()));
        registry
            .register_sub_provider(DIRECT_MESSAGE_PROVIDER_SCHEME, inbox.clone())
            .await
            .unwrap();
        let asker = Asker {
            person: Some("person"),
            app: "app",
            launch: "launch",
            since: std::time::Instant::now(),
        };
        let next = AppCall::NextEvent(NextEvent::default());

        let begun = Clock::now();
        let arrives = async {
            tokio::time::sleep(Duration::from_millis(3_100)).await;
            inbox.0.store(true, SeqCst);
            NEWS.notify_waiters();
            Clock::now()
        };
        let (answer, arrived) = tokio::join!(ask(&registry, &asker, &next, || false), arrives);
        assert_eq!(answer["status"], "ok");
        assert!(Clock::now() - arrived < Duration::from_millis(10));
        assert!(arrived - begun >= Duration::from_millis(3_100));

        // One that nobody announced, as when another launch gives it back.
        inbox.0.store(false, SeqCst);
        let quietly = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            inbox.0.store(true, SeqCst);
            Clock::now()
        };
        let (answer, arrived) = tokio::join!(ask(&registry, &asker, &next, || false), quietly);
        assert_eq!(answer["status"], "ok");
        assert!(Clock::now() - arrived <= NEXT_EVENT_LOOK + NEXT_EVENT_POLL);

        inbox.0.store(false, SeqCst);
        let begun = Clock::now();
        let stopped = || Clock::now() - begun >= Duration::from_millis(500);
        let answer = ask(&registry, &asker, &next, stopped).await;
        assert_eq!(answer["code"], "stopped");
        assert!(Clock::now() - begun <= Duration::from_millis(500) + NEXT_EVENT_POLL);

        let begun = Clock::now();
        let answer = ask(&registry, &asker, &next, || false).await;
        assert_eq!(answer["code"], "timeout");
        assert!(Clock::now() - begun >= NEXT_EVENT_WAIT);
        assert!(Clock::now() - begun <= NEXT_EVENT_WAIT + NEXT_EVENT_POLL);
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
