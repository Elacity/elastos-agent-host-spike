//! Questions between the apps of two people (`elastos:carrier/call`).
//!
//! An app names a person by a conversation of its own with them, and a service
//! (see [`super::app_inbox::conversations`]). The question goes only to the device
//! that this person's signed Profile authorizes, and the other Home takes it
//! only from the device of the sender's Profile, exactly as with a message (see
//! [`super::app_inbox`]). Only a pending `next` can take the question. Its
//! answer goes back on the same line.
//!
//! | what happened | `ask` answers |
//! |---|---|
//! | an app answered | its words, or why it could not do it |
//! | no app of theirs answers this service, or their Home is too old | `unavailable` |
//! | theirs has too much to do, and never took the question | `unavailable` |
//! | nothing was sent: no route, no connection | `unavailable` |
//! | the person is no verified contact | `denied` |
//! | between waits, an app gave no answer, or the line broke off | `timeout` |
//!
//! A stranger hears the same words as somebody who asks for a service that
//! nobody has. A question is handed out once and never again, because the app
//! may have done it already. One that no app got, because Home cannot read just
//! now who asks, waits for the next `next`.

use super::app_inbox::{conversations, outcome_of_delivery, Refusal, NOT_ACCEPTED, NO_ANSWER};
use super::*;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// From Home to Home.
pub(crate) const APP_CALL_OP: &str = "app_call";
/// From an app to its own Home.
pub(super) const APP_ASK_OP: &str = "app_ask";
pub(super) const APP_NEXT_CALL_OP: &str = "app_next_call";
pub(super) const APP_ANSWER_OP: &str = "app_answer";

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_WHY_BYTES: usize = 1000;
const MAX_OPERATION_BYTES: usize = 128;
/// Questions that wait for one person's apps, taken ones among them.
const MAX_OPEN: usize = 32;
/// How long the other Home waits for its app. It lies inside the 25 s of
/// `ask`, so that its word still reaches the app that asked.
#[cfg(not(test))]
const ANSWER_WAIT: Duration = Duration::from_secs(20);
#[cfg(test)]
const ANSWER_WAIT: Duration = Duration::from_secs(2);
/// For a whole `ask`, and for one `next`. Home's child waits 28 s and the
/// app's Runtime 30 s.
const CALL_WAIT: Duration = Duration::from_secs(25);
const LOOK_AGAIN: Duration = Duration::from_millis(250);

// The local provider runs in the caller's task. Starting a fresh timer
// there would let dispatch time push its answer past the caller's deadline.
tokio::task_local! {
    static NEXT_DEADLINE: Instant;
}

const NOBODY_ANSWERS: Refusal = (
    "unavailable",
    "no app of this person answers this now, and nothing was done",
);
const NO_WAY_THERE: Refusal = (
    "unavailable",
    "there is no way to this person's Home now, and nothing was done",
);
const TOO_MUCH: Refusal = (
    "busy",
    "the other app has too much to do now, and nothing was done",
);
const BETWEEN_WAITS: Refusal = ("busy", "the app was between waits");
const NOBODY_KNOWS: Refusal = (
    "timeout",
    "no answer came in time, and nobody knows whether it was done",
);
const NO_CONTACT: Refusal = ("denied", "this person is not one of your contacts");
const NO_CONVERSATION: Refusal = ("denied", conversations::NOT_KNOWN);
const NOBODY_WAITS: Refusal = ("not_found", "nobody waits for this answer any more");
#[cfg(unix)]
const NO_QUESTION: Refusal = ("timeout", "no question came in time");
const NOT_COMPLETE: Refusal = ("invalid", "this call is not complete or over a limit");
const NOT_HERE: Refusal = ("unavailable", "this is not available on this Home");
/// The app asks again, as after a quiet wait. The question is still here.
const NOT_NAMED: &str = "this Home cannot read now who asks, and keeps the question";

fn nobody_can_tell(error: &anyhow::Error) -> Value {
    tracing::warn!(error = %format!("{error:#}"), "nobody can tell whom an app means");
    refused(NOT_HERE)
}

fn refused((code, message): (&str, &str)) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

/// What an app can ask for in the name of its person.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ConnectionCall {
    Ask {
        /// The conversation by which this app knows the person.
        to: String,
        service: String,
        operation: String,
        #[serde(with = "bytes")]
        body: Vec<u8>,
    },
    Next {
        service: String,
    },
    Answer {
        service: String,
        id: String,
        reply: Reply,
    },
}

/// What the other app says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Done(#[serde(with = "bytes")] Vec<u8>),
    Failed(String),
}

mod bytes {
    use super::BASE64;
    use base64::Engine as _;
    use serde::{de::Error as _, Deserialize as _, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&BASE64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(from)?;
        BASE64.decode(text).map_err(D::Error::custom)
    }
}

impl Reply {
    fn fits(&self) -> bool {
        match self {
            Reply::Done(body) => body.len() <= MAX_BODY_BYTES,
            Reply::Failed(why) => why.len() <= MAX_WHY_BYTES,
        }
    }
}

fn plain_operation(operation: &str) -> bool {
    (1..=MAX_OPERATION_BYTES).contains(&operation.len()) && !operation.contains(char::is_control)
}

impl ConnectionCall {
    pub(crate) fn service(&self) -> &str {
        match self {
            ConnectionCall::Ask { service, .. }
            | ConnectionCall::Next { service }
            | ConnectionCall::Answer { service, .. } => service,
        }
    }

    /// The right that this call needs, by its one name.
    #[cfg(unix)]
    pub(crate) fn right(&self) -> String {
        match self {
            ConnectionCall::Ask { service, .. } => crate::principal_did::right_to_ask(service),
            ConnectionCall::Next { service } | ConnectionCall::Answer { service, .. } => {
                crate::principal_did::right_to_answer(service)
            }
        }
    }

    fn is_whole(&self) -> bool {
        crate::principal_did::is_service_name(self.service())
            && match self {
                ConnectionCall::Ask {
                    operation, body, ..
                } => plain_operation(operation) && body.len() <= MAX_BODY_BYTES,
                ConnectionCall::Next { .. } => true,
                ConnectionCall::Answer { reply, .. } => reply.fits(),
            }
    }

    /// What the app hears when Home had the call and gave no answer.
    #[cfg(unix)]
    pub(crate) fn no_answer(&self) -> Value {
        refused(match self {
            ConnectionCall::Next { .. } => NO_QUESTION,
            ConnectionCall::Ask { .. } | ConnectionCall::Answer { .. } => NOBODY_KNOWS,
        })
    }
}

/// A question on its way from one Home to the other.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerQuestion {
    op: String,
    to: String,
    from: String,
    service: String,
    operation: String,
    #[serde(with = "bytes")]
    body: Vec<u8>,
}

/// A question that still has no answer.
struct OpenQuestion {
    id: String,
    question: PeerQuestion,
    /// The launch that got it. No other launch may answer it. `None` while Home
    /// cannot say who asks: then no app has it.
    taken_by: Option<String>,
    reply: oneshot::Sender<Reply>,
}

/// One call to `next`. A delayed task can still hold the receiver after its deadline.
struct NextWait {
    until: Instant,
    /// Which call of Home's door this is, when it came through the door.
    door: Option<u64>,
    /// The question that this call gets, by its ID.
    sender: oneshot::Sender<String>,
}

/// Whether the door still holds this call. It forgets a call that was replaced or
/// cancelled at once, before the task of that call has seen it.
fn still_asked(door: Option<u64>, launch: &str, service: &str) -> bool {
    #[cfg(unix)]
    {
        door.is_none_or(|id| crate::api::home_door::waiting_for_question(launch, service, id))
    }
    #[cfg(not(unix))]
    {
        let _ = (launch, service);
        door.is_none()
    }
}

/// What one person's apps have to answer.
#[derive(Default)]
pub(super) struct AppCalls {
    open: Vec<OpenQuestion>,
    /// Each launch can have one pending `next` per service. A dropped receiver
    /// or a spent sender leaves the app open, but cannot accept another call.
    answering: BTreeMap<(String, String), Option<NextWait>>,
}

impl AppCalls {
    fn is_answered(&self, service: &str) -> bool {
        let mut answering = self.answering.keys();
        answering.any(|(launch, name)| name == service && may_answer(launch, name))
    }

    /// Why this question waits no longer. One that is not here any more has its
    /// answer, and whoever waits for it finds that at the next look: it was
    /// done, also when the app ended right after it.
    fn given_up(&self, id: &str, late: bool) -> Option<Refusal> {
        let open = self.open.iter().find(|open| open.id == id)?;
        let service = &open.question.service;
        match &open.taken_by {
            // Whoever has it ended, or may not answer any more.
            Some(launch) if late || !may_answer(launch, service) => Some(NOBODY_KNOWS),
            Some(_) => None,
            None if !self.is_answered(service) => Some(NOT_ACCEPTED),
            None => late.then_some(TOO_MUCH),
        }
    }
}

/// Takes the question out when its call ends, however it ends.
struct Waits<'a> {
    service: &'a CollaborationDirectMessageService,
    person: String,
    id: String,
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        let mut people = self.service.app_calls();
        if let Some(calls) = people.get_mut(&self.person) {
            calls.open.retain(|open| open.id != self.id);
        }
    }
}

/// Whether an app of this launch is open and its person lets it answer.
fn may_answer(launch: &str, service: &str) -> bool {
    #[cfg(unix)]
    {
        crate::api::home_door::may_do(launch, &crate::principal_did::right_to_answer(service))
    }
    #[cfg(not(unix))]
    {
        let _ = (launch, service);
        false
    }
}

/// One call, made as the person the app was opened for.
#[cfg(unix)]
pub(crate) async fn ask(
    registry: &ProviderRegistry,
    asker: &super::app_inbox::Asker<'_>,
    call: &ConnectionCall,
    door: Option<u64>,
    stopped: impl Fn() -> bool,
) -> Value {
    if !call.is_whole() {
        return refused(NOT_COMPLETE);
    }
    let op = match call {
        ConnectionCall::Ask { .. } => APP_ASK_OP,
        ConnectionCall::Next { .. } => APP_NEXT_CALL_OP,
        ConnectionCall::Answer { .. } => APP_ANSWER_OP,
    };
    let request = json!({
        "op": op, "principal_id": asker.person, "app": asker.app, "launch": asker.launch,
        "body": call, "door": door,
        "wait_ms": CALL_WAIT.saturating_sub(asker.since.elapsed()).as_millis() as u64,
    });
    let deadline = asker.since + CALL_WAIT;
    let one = || super::app_inbox::local_call(registry, op, request.clone());
    let over = || refused(("stopped", "this app is stopping"));
    if !matches!(call, ConnectionCall::Next { .. }) {
        // An `ask` that is under way is not taken back: the other app may have it.
        return match stopped() {
            true => over(),
            false => one().await.unwrap_or_else(|_| refused(NOT_HERE)),
        };
    }
    // Keep the same receiver alive between checks. Dropping the call on
    // cancellation or timeout closes that receiver, even if this task ends.
    let waiting = NEXT_DEADLINE.scope(deadline, one());
    tokio::pin!(waiting);
    if stopped() {
        return over();
    }
    loop {
        let check = deadline.min(Instant::now() + LOOK_AGAIN);
        match tokio::time::timeout_at(check.into(), &mut waiting).await {
            // Replacing a wait or taking back its right can drop its sender.
            Ok(Ok(_)) | Err(_) if stopped() => return over(),
            Ok(Ok(answer)) if answer["status"] == "empty" => {
                let why = answer["message"].as_str().unwrap_or(NO_QUESTION.1);
                return refused((NO_QUESTION.0, why));
            }
            Ok(Ok(answer)) => return answer,
            Ok(Err(error)) => {
                tracing::debug!(%error, "a call between two apps failed");
                return refused(NOT_HERE);
            }
            Err(_) if Instant::now() >= deadline => return refused(NO_QUESTION),
            Err(_) => continue,
        }
    }
}

/// What became of a question at the other Home.
fn outcome(result: Result<Value, ProviderError>) -> Result<Reply, Refusal> {
    match outcome_of_delivery(&result) {
        Ok(()) => {
            let mut answer = result.unwrap_or_default();
            serde_json::from_value::<Reply>(answer["data"].take())
                .ok()
                .filter(Reply::fits)
                .ok_or(NOBODY_KNOWS)
        }
        Err(NOT_ACCEPTED) => Err(NOBODY_ANSWERS),
        Err(NO_ANSWER) => Err(NOBODY_KNOWS),
        Err(("busy", _)) if result.as_ref().is_ok_and(|answer| answer["missed"] == true) => {
            Err(NOBODY_KNOWS)
        }
        Err(("busy", _)) => Err(("unavailable", TOO_MUCH.1)),
        Err(_) => Err(NO_WAY_THERE),
    }
}

impl CollaborationDirectMessageService {
    fn app_calls(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, AppCalls>> {
        self.inner
            .app_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) async fn handle_connection_call(
        &self,
        context: &DirectContext,
        launch: &str,
        request: &Value,
    ) -> Value {
        let Ok(call) = serde_json::from_value::<ConnectionCall>(request["body"].clone()) else {
            return refused(NOT_COMPLETE);
        };
        if !call.is_whole() {
            return refused(NOT_COMPLETE);
        }
        let person = context.profile.document().profile_did.clone();
        let app = request["app"].as_str().unwrap_or_default();
        match call {
            ConnectionCall::Ask {
                to,
                service,
                operation,
                body,
            } => {
                let wait = Duration::from_millis(request["wait_ms"].as_u64().unwrap_or_default());
                let contacts = &context.contact_store;
                let meant = conversations::app_key(contacts, app)
                    .and_then(|known| conversations::meant_by(contacts, &known, &to));
                let to = match meant {
                    Ok(Some((to, _))) => to,
                    Ok(None) => return refused(NO_CONVERSATION),
                    Err(error) => return nobody_can_tell(&error),
                };
                let question = PeerQuestion {
                    op: APP_CALL_OP.to_string(),
                    to,
                    from: person,
                    service,
                    operation,
                    body,
                };
                let asked = self.ask_a_contact(context, question, wait.min(CALL_WAIT));
                match asked.await {
                    Ok(reply) => json!({"status": "ok", "data": reply}),
                    Err(refusal) => refused(refusal),
                }
            }
            ConnectionCall::Next { service } => {
                let door = request["door"].as_u64();
                let until = NEXT_DEADLINE.try_with(|end| *end).unwrap_or_else(|_| {
                    let wait = request["wait_ms"].as_u64().unwrap_or_default();
                    Instant::now() + Duration::from_millis(wait).min(CALL_WAIT)
                });
                let mut quiet = json!({"status": "empty"});
                loop {
                    let next = self.next_question(&person, launch, &service, until, door);
                    let Some(id) = next.await else { return quiet };
                    match self.named_for(context, app, &id) {
                        Ok(Some(question)) => return question,
                        Ok(None) => continue,
                        Err(error) => {
                            let error = format!("{error:#}");
                            tracing::debug!(error, "nobody can tell who asks an app");
                            self.cannot_name(context);
                        }
                    }
                    quiet["message"] = json!(NOT_NAMED);
                    let again = Instant::now() + LOOK_AGAIN;
                    tokio::time::sleep_until(again.min(until).into()).await;
                }
            }
            ConnectionCall::Answer { service, id, reply } => {
                match self.answer_question(&person, launch, &service, &id, reply) {
                    Ok(()) => json!({"status": "ok", "data": null}),
                    Err(refusal) => refused(refusal),
                }
            }
        }
    }

    /// The question as this app gets it: who asks is a conversation and a name.
    /// While nobody can read those, no app has it. `None`: whoever asked waits no
    /// longer.
    fn named_for(
        &self,
        context: &DirectContext,
        app: &str,
        id: &str,
    ) -> anyhow::Result<Option<Value>> {
        let store = &context.contact_store;
        let mut people = self.app_calls();
        let mut open = people.values_mut().flat_map(|calls| &mut calls.open);
        let Some(open) = open.find(|open| open.id == id) else {
            return Ok(None);
        };
        let question = &open.question;
        let somebody = conversations::app_key(store, app)
            .and_then(|app| conversations::somebody(store, &app, &question.from))
            .inspect_err(|_| open.taken_by = None)?;
        Ok(Some(json!({"status": "ok", "data": {
            "id": id, "from": somebody, "operation": question.operation,
            "body": BASE64.encode(&question.body),
        }})))
    }

    async fn ask_a_contact(
        &self,
        context: &DirectContext,
        question: PeerQuestion,
        wait: Duration,
    ) -> Result<Reply, Refusal> {
        let device = match super::app_inbox::verified_device(context, &question.to) {
            Ok(device) => device,
            Err(("unavailable", _)) => return Err(NOT_HERE),
            Err(_) => return Err(NO_CONTACT),
        };
        let call = self.call_home(&question.to, device, APP_CALL_OP, &question);
        match tokio::time::timeout(wait, call).await {
            Ok(result) => outcome(result),
            Err(_) => Err(NOBODY_KNOWS),
        }
    }

    /// The question that this launch has from now on: first one that is here and
    /// that no app got.
    async fn next_question(
        &self,
        person: &str,
        launch: &str,
        service: &str,
        until: Instant,
        door: Option<u64>,
    ) -> Option<String> {
        let (sender, receive) = oneshot::channel();
        {
            let mut people = self.app_calls();
            if !still_asked(door, launch, service) {
                return None;
            }
            let calls = people.entry(person.to_string()).or_default();
            let answering = &mut calls.answering;
            answering.retain(|(launch, service), _| may_answer(launch, service));
            let left = |open: &&mut OpenQuestion| {
                open.taken_by.is_none() && open.question.service == service
            };
            let mut open = calls.open.iter_mut();
            let left = open.find(left).filter(|_| Instant::now() < until);
            let left = left.map(|open| {
                open.taken_by = Some(launch.to_string());
                open.id.clone()
            });
            let wait = left.is_none().then_some(NextWait {
                until,
                door,
                sender,
            });
            answering.insert((launch.to_string(), service.to_string()), wait);
            if left.is_some() {
                return left;
            }
        }
        tokio::time::timeout_at(until.into(), receive)
            .await
            .ok()?
            .ok()
    }

    /// Everything is looked at before the question is used up.
    fn answer_question(
        &self,
        person: &str,
        launch: &str,
        service: &str,
        id: &str,
        reply: Reply,
    ) -> Result<(), Refusal> {
        let mut people = self.app_calls();
        let calls = people.get_mut(person).ok_or(NOBODY_WAITS)?;
        let mine = |open: &OpenQuestion| {
            open.id == id
                && open.question.service == service
                && open.taken_by.as_deref() == Some(launch)
        };
        let index = calls.open.iter().position(mine).ok_or(NOBODY_WAITS)?;
        let open = calls.open.swap_remove(index);
        open.reply.send(reply).map_err(|_| NOBODY_WAITS)
    }

    /// `source_device` is the key that authenticated the connection. A stranger,
    /// a wrong name and a service that no app answers read the same.
    pub(super) async fn receive_app_call(&self, request: Value, source_device: &str) -> Value {
        let accepted = serde_json::from_value::<PeerQuestion>(request)
            .ok()
            .filter(|question| {
                crate::principal_did::is_service_name(&question.service)
                    && plain_operation(&question.operation)
                    && question.body.len() <= MAX_BODY_BYTES
            })
            .filter(|question| {
                let context = self.context(&question.to, now_ts());
                context.is_ok_and(|context| {
                    let device = super::app_inbox::verified_device(&context, &question.from);
                    device.is_ok_and(|device| device == source_device)
                })
            });
        let Some(question) = accepted else {
            return refused(NOT_ACCEPTED);
        };
        match self.wait_for_an_app(question).await {
            Ok(reply) => json!({"status": "ok", "data": reply}),
            // Keep the peer's busy code distinct from a full queue on this
            // Home. The asking app hears timeout for a missed wait.
            Err(BETWEEN_WAITS) => {
                let mut answer = refused(BETWEEN_WAITS);
                answer["missed"] = true.into();
                answer
            }
            Err(refusal) => refused(refusal),
        }
    }

    async fn wait_for_an_app(&self, question: PeerQuestion) -> Result<Reply, Refusal> {
        let person = question.to.clone();
        let (reply, mut answer) = oneshot::channel();
        let id = elastos_runtime::capability::pending::RequestId::new().to_string();
        let waits = {
            let mut people = self.app_calls();
            let calls = people.get_mut(&person).ok_or(NOT_ACCEPTED)?;
            if !calls.is_answered(&question.service) {
                return Err(NOT_ACCEPTED);
            }
            if calls.open.len() >= MAX_OPEN {
                return Err(TOO_MUCH);
            }
            let mut taken_by = None;
            for ((launch, service), waiting) in &mut calls.answering {
                if service != &question.service || !may_answer(launch, service) {
                    continue;
                }
                let Some(wait) = waiting.take() else { continue };
                if Instant::now() >= wait.until || !still_asked(wait.door, launch, service) {
                    continue;
                }
                if wait.sender.send(id.clone()).is_ok() {
                    taken_by = Some(launch.clone());
                    break;
                }
            }
            let launch = taken_by.ok_or(BETWEEN_WAITS)?;
            calls.open.push(OpenQuestion {
                id: id.clone(),
                question,
                taken_by: Some(launch),
                reply,
            });
            Waits {
                service: self,
                person,
                id,
            }
        };
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            if let Ok(reply) = tokio::time::timeout(LOOK_AGAIN, &mut answer).await {
                return reply.map_err(|_| NOBODY_KNOWS);
            }
            let people = self.app_calls();
            let calls = people.get(&waits.person).ok_or(NOBODY_KNOWS)?;
            if let Some(refusal) = calls.given_up(&waits.id, Instant::now() >= deadline) {
                return Err(refusal);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::app_inbox::Asker;
    use super::*;
    use crate::api::home_door::{by_grant, launch_ended as closes, HomeCall};

    const CHESS: &str = "chess.example";

    use super::super::app_inbox::tests::tears;

    /// The person lets this launch answer.
    fn lets(launch: &str, service: &str) {
        let service = service.to_string();
        let next = ConnectionCall::Next { service };
        by_grant(
            launch,
            &HomeCall::Connection(next),
            Box::new(|| true),
            || false,
        );
    }

    /// One call of an app that was let in.
    async fn let_in(
        registry: &ProviderRegistry,
        asker: &Asker<'_>,
        call: &ConnectionCall,
        stopped: impl Fn() -> bool,
    ) -> Value {
        if matches!(call, ConnectionCall::Next { .. }) && !stopped() {
            lets(asker.launch, CHESS);
        }
        ask(registry, asker, call, None, stopped).await
    }

    fn question(to: &str, from: &str) -> Value {
        json!({
            "op": APP_CALL_OP, "to": to, "from": from, "service": CHESS, "operation": "move",
            "body": BASE64.encode("e4"),
        })
    }

    struct Bob {
        _root: tempfile::TempDir,
        alice: crate::did_route_resolver::tests::contacts::Home,
        home: crate::did_route_resolver::tests::contacts::Home,
        direct: CollaborationDirectMessageService,
    }

    impl Bob {
        async fn new() -> Self {
            let (_root, alice, home) =
                crate::did_route_resolver::tests::contacts::crossed_pair().await;
            let direct = home.service.direct_message_service();
            direct
                .register_verified_context_for_test(
                    home.store.clone(),
                    home.identity.profile.clone(),
                )
                .unwrap();
            Self {
                _root,
                alice,
                home,
                direct,
            }
        }

        /// One call of an app that Bob opened.
        async fn app(&self, launch: &str, call: ConnectionCall) -> Value {
            let registry = self.direct.inner.registry.held().unwrap();
            let asker = Asker {
                person: Some(self.home.store.principal_id()),
                app: "app",
                launch,
                since: Instant::now(),
            };
            let_in(&registry, &asker, &call, || false).await
        }

        async fn next(&self, launch: &str) -> Value {
            let service = CHESS.to_string();
            self.app(launch, ConnectionCall::Next { service }).await
        }

        async fn answer(&self, launch: &str, id: &Value, reply: Reply) -> Value {
            let (service, id) = (CHESS.to_string(), id.as_str().unwrap().to_string());
            let answer = ConnectionCall::Answer { service, id, reply };
            self.app(launch, answer).await
        }

        /// Alice's app asks, from Alice's own device.
        async fn asked(&self) -> Value {
            let (bob, alice) = (self.home.store.local_profile_did(), &self.alice.store);
            let question = question(bob, alice.local_profile_did());
            let device = alice.local_device_did();
            self.direct.receive_app_call(question, device).await
        }
    }

    #[tokio::test]
    async fn a_cancelled_wait_leaves_no_question_for_the_next_wait() {
        let bob = Bob::new().await;
        let launch = "calls-cancelled";
        let missed = || async {
            let answer = tokio::time::timeout(LOOK_AGAIN, bob.asked()).await.unwrap();
            assert_eq!(answer["missed"], true);
            assert_eq!(outcome(Ok(answer)), Err(NOBODY_KNOWS));
        };
        {
            let wait = bob.next(launch);
            tokio::pin!(wait);
            assert!(futures_util::poll!(&mut wait).is_pending());
        }
        // The app itself is still open. Nobody waits for its next question.
        missed().await;
        let later = bob.next(launch);
        tokio::pin!(later);
        assert!(futures_util::poll!(&mut later).is_pending());
        assert!(bob
            .direct
            .app_calls()
            .values()
            .all(|calls| calls.open.is_empty()));
        closes(launch);
    }

    #[tokio::test]
    async fn home_door_replacement_and_cancel_end_a_parked_wait() {
        let bob = Bob::new().await;
        let did = bob.home.store.local_profile_did();
        let launch = "calls-door";
        let registry = bob.direct.inner.registry.held().unwrap();
        let (_home, next) =
            crate::api::home_door::question_door(&bob.home, registry, launch, CHESS);

        // Keep the waits asleep while the child replaces and cancels Next.
        tokio::time::pause();
        let deadline = Instant::now() + Duration::from_secs(5);
        let parked = async |id| loop {
            if bob.direct.app_calls().get(did).is_some_and(|calls| {
                let wait = calls.answering.get(&(launch.into(), CHESS.into()));
                wait.is_some_and(|wait| wait.as_ref().is_some_and(|wait| wait.door == Some(id)))
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "Next {id} did not register");
            tokio::task::yield_now().await;
        };
        let original = next();
        parked(0).await;
        let replacement = next();
        parked(1).await;
        assert!(!still_asked(Some(0), launch, CHESS));
        // A call that was replaced before it registered does not push the new one out.
        let late =
            bob.direct
                .next_question(did, launch, CHESS, Instant::now() + CALL_WAIT, Some(0));
        assert_eq!(futures_lite::future::poll_once(late).await, Some(None));
        parked(1).await;

        // Dropping the child's open call sends FromApps::Cancel.
        replacement.abort();
        assert!(replacement.await.unwrap_err().is_cancelled());
        while still_asked(Some(1), launch, CHESS) {
            assert!(Instant::now() < deadline, "Cancel did not reach Home");
            tokio::task::yield_now().await;
        }
        let answer = futures_lite::future::poll_once(bob.asked()).await;
        assert_eq!(
            answer.expect("no wait took it")["missed"],
            true,
            "a cancelled wait took a question"
        );
        tokio::time::advance(LOOK_AGAIN).await;
        assert_eq!(original.await.unwrap().unwrap()["code"], "stopped");
    }

    #[tokio::test]
    async fn an_app_of_a_contact_gets_one_answer_to_one_question() {
        let bob = Bob::new().await;
        let serve = async {
            let got = bob.next("calls-one").await["data"].take();
            let alice = bob.alice.store.local_profile_did();
            let alice = conversations::somebody(&bob.home.store, "app", alice).unwrap();
            assert_eq!(got["from"], json!(alice), "an app hears no DID");
            assert_eq!(
                (&got["operation"], &got["body"]),
                (&"move".into(), &"ZTQ=".into())
            );
            // What is too long does not use the question up, and no other app
            // of Bob may answer it.
            let long = Reply::Done(vec![0; MAX_BODY_BYTES + 1]);
            assert_eq!(
                bob.answer("calls-one", &got["id"], long).await["code"],
                "invalid"
            );
            let reply = Reply::Done(b"e5".to_vec());
            let other = bob.answer("calls-two", &got["id"], reply.clone()).await;
            assert_eq!(other["code"], "not_found");
            assert_eq!(
                bob.answer("calls-one", &got["id"], reply.clone()).await["status"],
                "ok"
            );
            let again = bob.answer("calls-one", &got["id"], reply).await;
            assert_eq!(again["code"], "not_found");
        };
        let ask = async {
            // Bob's app is open before the question comes.
            tokio::time::sleep(LOOK_AGAIN).await;
            bob.asked().await
        };
        let (reply, ()) = tokio::join!(ask, serve);
        assert_eq!(reply, json!({"status": "ok", "data": {"done": "ZTU="}}));
        assert!(bob
            .direct
            .app_calls()
            .values()
            .all(|calls| calls.open.is_empty()));
        closes("calls-one");
        // Without the app the same question reads as from a stranger.
        assert_eq!(bob.asked().await, refused(NOT_ACCEPTED));
        // A conversation that this Home does not know, or not any more.
        let ask = ConnectionCall::Ask {
            to: "0".repeat(32),
            service: CHESS.into(),
            operation: "move".into(),
            body: Vec::new(),
        };
        let lost = bob.app("calls-lost", ask).await;
        assert_eq!(lost["code"], "denied");
        assert_eq!(lost["message"], conversations::NOT_KNOWN);
    }

    #[tokio::test]
    async fn dispatch_time_counts_towards_the_next_question_deadline() {
        let bob = Bob::new().await;
        let registry = bob.direct.inner.registry.held().unwrap();
        let launch = "calls-delayed";
        let asker = Asker {
            person: Some(bob.home.store.principal_id()),
            app: "app",
            launch,
            since: Instant::now(),
        };
        let next = ConnectionCall::Next {
            service: CHESS.into(),
        };
        lets(launch, CHESS);
        // The request is ready, but the local provider has yet to start.
        let waiting = ask(&registry, &asker, &next, None, || {
            std::thread::sleep(Duration::from_millis(2));
            false
        });
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let people = bob.direct.app_calls();
        let calls = &people[bob.home.store.local_profile_did()];
        let wait = &calls.answering[&(launch.into(), CHESS.into())];
        let until = wait.as_ref().unwrap().until;
        drop(people);
        closes(launch);
        assert_eq!(until, asker.since + CALL_WAIT);
    }

    /// Home cannot read just now who asks. Then no app has the question. The app
    /// hears a quiet wait, and gets the question once Home can read again.
    #[tokio::test]
    async fn a_question_waits_until_home_can_read_who_asks() {
        let bob = Bob::new().await;
        let registry = bob.direct.inner.registry.held().unwrap();
        let folder = bob.home.store.localhost_root();
        let file = format!("{folder}/.AppData/ElastOS/Messages/app-conversations.json");
        let root = bob.home.store.data_root();
        let file = elastos_common::localhost::rooted_localhost_fs_path(root, &file).unwrap();
        tears(&file);
        let serve = async {
            let asker = Asker {
                person: Some(bob.home.store.principal_id()),
                app: "app",
                launch: "calls-torn-1",
                since: Instant::now() - (CALL_WAIT - LOOK_AGAIN * 2),
            };
            let next = ConnectionCall::Next {
                service: CHESS.into(),
            };
            let quiet = let_in(&registry, &asker, &next, || false).await;
            assert_eq!(quiet, refused(("timeout", NOT_NAMED)));
            std::fs::remove_file(&file).unwrap();
            // Nobody had it, so another app of Bob can take it.
            let got = bob.next("calls-torn-2").await["data"].take();
            assert_eq!(got["operation"], "move");
            let reply = Reply::Done(b"e5".to_vec());
            let first = bob.answer("calls-torn-1", &got["id"], reply.clone()).await;
            assert_eq!(first["code"], "not_found");
            bob.answer("calls-torn-2", &got["id"], reply).await
        };
        let (answered, reply) = tokio::join!(biased; serve, bob.asked());
        closes("calls-torn-1");
        closes("calls-torn-2");
        assert_eq!(answered["status"], "ok");
        assert_eq!(outcome(Ok(reply)), Ok(Reply::Done(b"e5".to_vec())));
    }

    #[tokio::test]
    async fn a_replaced_wait_stops_when_the_new_wait_drops_its_sender() {
        let bob = Bob::new().await;
        let launch = "calls-replaced";
        let registry = bob.direct.inner.registry.held().unwrap();
        let asker = Asker {
            person: Some(bob.home.store.principal_id()),
            app: "app",
            launch,
            since: Instant::now(),
        };
        let next = ConnectionCall::Next {
            service: CHESS.into(),
        };
        let replaced = std::cell::Cell::new(false);
        let first = let_in(&registry, &asker, &next, || replaced.get());
        let second = bob.next(launch);
        tokio::pin!(first, second);
        assert!(futures_util::poll!(&mut first).is_pending());
        replaced.set(true);
        assert!(futures_util::poll!(&mut second).is_pending());
        let std::task::Poll::Ready(answer) = futures_util::poll!(&mut first) else {
            panic!("the new wait must wake the old one before the next timer check");
        };
        assert_eq!(answer["code"], "stopped");
        closes(launch);
    }

    #[tokio::test]
    async fn a_question_between_waits_is_lost_and_the_caller_hears_timeout() {
        let bob = Bob::new().await;
        let launch = "calls-between";
        let registry = bob.direct.inner.registry.held().unwrap();
        let asker = Asker {
            person: Some(bob.home.store.principal_id()),
            app: "app",
            launch,
            since: Instant::now() - CALL_WAIT,
        };
        let next = ConnectionCall::Next {
            service: CHESS.into(),
        };
        let first = let_in(&registry, &asker, &next, || false).await;
        assert_eq!(first, refused(NO_QUESTION));

        // Poll in order: a question in the gap, a new wait, then a fresh
        // question. Only the last caller can receive the app's answer.
        let serve = async {
            let got = bob.next(launch).await;
            assert_eq!(got["status"], "ok");
            let answer = bob
                .answer(launch, &got["data"]["id"], Reply::Done(vec![1]))
                .await;
            assert_eq!(answer["status"], "ok");
        };
        let (missed, (), fresh) = tokio::join!(biased; bob.asked(), serve, bob.asked());
        closes(launch);
        assert_eq!(outcome(Ok(missed)), Err(NOBODY_KNOWS));
        assert_eq!(outcome(Ok(fresh)), Ok(Reply::Done(vec![1])));
    }

    /// Every refusal reads the same, so nobody learns which apps Bob has.
    #[tokio::test]
    async fn a_stranger_learns_nothing() {
        let bob = Bob::new().await;
        let did = bob.home.store.local_profile_did();
        let (alice, device) = (
            bob.alice.store.local_profile_did(),
            bob.alice.store.local_device_did(),
        );
        let stranger = elastos_identity::derive_did(&[7; 32]).1;
        let call = ConnectionCall::Next {
            service: CHESS.into(),
        };
        lets("calls-open", CHESS);
        let person = bob.home.store.principal_id();
        let asked = json!({
            "op": APP_NEXT_CALL_OP, "principal_id": person, "app": "app",
            "launch": "calls-open", "body": call,
        });
        let registry = bob.direct.inner.registry.held().unwrap();
        let empty = super::super::app_inbox::local_call(&registry, APP_NEXT_CALL_OP, asked).await;
        assert_eq!(empty.unwrap()["status"], "empty");
        let mut other_service = question(did, alice);
        other_service["service"] = "go.example".into();
        let mut odd_service = question(did, alice);
        odd_service["service"] = "Chess".into();
        let mut long = question(did, alice);
        long["body"] = BASE64.encode(vec![0; MAX_BODY_BYTES + 1]).into();
        let mut more = question(did, alice);
        more["device"] = "x".into();
        for (question, device) in [
            (question(did, alice), &stranger[..]),
            (question(did, &stranger), &stranger),
            (question(alice, alice), device),
            (other_service, device),
            (odd_service, device),
            (long, device),
            (more, device),
        ] {
            let said = question.to_string();
            let answer = bob.direct.receive_app_call(question, device).await;
            assert_eq!(answer, refused(NOT_ACCEPTED), "{said:.300}");
        }
        closes("calls-open");
    }

    /// Whoever took a question may have done what it asks. Nobody else gets it,
    /// and the other person hears that it is unknown.
    #[tokio::test]
    async fn a_question_that_an_ended_app_took_is_neither_yes_nor_no() {
        let bob = Bob::new().await;
        for ends in [true, false] {
            let serve = async {
                assert_eq!(bob.next("calls-late").await["status"], "ok");
                if ends {
                    closes("calls-late");
                }
            };
            let ask = async {
                tokio::time::sleep(LOOK_AGAIN).await;
                bob.asked().await
            };
            let (reply, ()) = tokio::join!(ask, serve);
            assert_eq!(reply, refused(NOBODY_KNOWS), "{ends}");
        }
        // The app is still open, but the next question falls between waits.
        let missed = bob.asked().await;
        assert_eq!(missed["code"], "busy");
        assert_eq!(missed["missed"], true);
        assert_eq!(outcome(Ok(missed)), Err(NOBODY_KNOWS));
        closes("calls-late");
    }

    /// The answer is there and its app has ended, both between two looks.
    #[test]
    fn a_question_that_has_its_answer_is_not_given_up() {
        let (reply, _answer) = oneshot::channel();
        let mut calls = AppCalls::default();
        calls.open.push(OpenQuestion {
            id: "one".into(),
            question: serde_json::from_value(question("bob", "alice")).unwrap(),
            taken_by: None,
            reply,
        });
        assert_eq!(calls.given_up("one", false), Some(NOT_ACCEPTED));
        calls.open[0].taken_by = Some("calls-gone".into());
        assert_eq!(calls.given_up("one", false), Some(NOBODY_KNOWS));
        calls.open.clear();
        assert_eq!(calls.given_up("one", true), None);
    }

    #[test]
    fn what_became_of_a_question_is_said_as_it_is() {
        let sent = |why: &str| {
            Err(ProviderError::Provider(format!(
                say!("server.carrier_provider_invocation_failed_errors"),
                errors = why
            )))
        };
        let answer = |code: &str| Ok(json!({"status": "error", "code": code, "message": "x"}));
        let done = json!({"status": "ok", "data": {"done": "ZTU="}});
        assert_eq!(outcome(Ok(done)), Ok(Reply::Done(b"e5".to_vec())));
        let why = json!({"status": "ok", "data": {"failed": "no"}});
        assert_eq!(outcome(Ok(why)), Ok(Reply::Failed("no".into())));
        for (result, expected) in [
            (answer(NOT_ACCEPTED.0), NOBODY_ANSWERS),
            (answer("busy"), ("unavailable", TOO_MUCH.1)),
            (answer("timeout"), NOBODY_KNOWS),
            (Ok(json!({"status": "ok"})), NOBODY_KNOWS),
            (
                Ok(json!({"status": "ok", "data": {"done": "%"}})),
                NOBODY_KNOWS,
            ),
            (sent("the line broke"), NOBODY_KNOWS),
            (
                Err(ProviderError::Unavailable("no route".into())),
                NO_WAY_THERE,
            ),
        ] {
            assert_eq!(outcome(result), Err(expected));
        }
    }
}
