//! Waiting for the owner's answer to a permission request.
//!
//! One call waits for [`WAIT_FOR_A_PERSON`]. Then the app hears that nobody
//! answered yet and goes on, and the question stands: it stays in Inbox until
//! the person answered it or the app ends. The next time the app asks for the
//! same, it takes this question up, or gets the answer that came meanwhile.
//! Home cannot see the end of a program beside it that is killed. The question
//! of one that says nothing for five minutes ends by itself.
//!
//! An app that gives the call up takes its question back: it leaves the Inbox,
//! and a yes given at that moment is revoked.

use std::future::Future;
use std::sync::{atomic::Ordering, Arc};
use std::time::Duration;

use elastos_runtime::capability::{
    pending::PendingRequestStore, CapabilityManager, RequestStatus, ResourceId,
};
use tokio::sync::{Mutex, MutexGuard};

use super::ActivationStopFlag;
use crate::api::handlers::capability::{
    cancel_pending_request, plan_submit_reuses_its_card, NO_LONGER_WAITING,
};

/// How long one call waits. The question itself has no such time.
pub(super) const WAIT_FOR_A_PERSON: Duration = Duration::from_secs(30);

const REMOTE_CANCEL_TIMEOUT: Duration = Duration::from_secs(2);

/// How often a program beside Home says that it is still there, while a
/// question of it stands. Home forgets the question of one that is silent.
const STILL_THERE: Duration = Duration::from_secs(60);

/// Home ends a question itself when nobody looks at it for five minutes. So after
/// as many looks without an answer there is nothing left to ask for.
const LOOKS_WITHOUT_ANSWER: usize = 5;

/// So many questions with an answer wait here for the program to ask again. One
/// session can have 32 open. Whoever asks for one that made room asks anew.
const ANSWERED_AT_MOST: usize = 256;

/// What the app hears then. It is no refusal: nobody said no.
pub(super) fn still_waits(id: u64) -> serde_json::Value {
    let words = say!("server.this_question_still_waits_for_your_answer_in_inbox");
    super::bridge_error_envelope(id, "timeout", words)
}

/// The plan submits that calls of this process wait for, one entry for each
/// wait: a repeated submit waits for the card that is already there. A call
/// holds this list while it asks and enters its wait, while it receives the
/// answer, and while it takes the request back. So no call is handed a request
/// that another call settles before its own wait has begun.
static WAITING: Mutex<Vec<String>> = Mutex::const_new(Vec::new());

/// That list, held by the call whose turn it is. Any other request belongs to
/// one call only, and needs no turn.
pub(super) type Turn = Option<MutexGuard<'static, Vec<String>>>;

/// Taken before the request is made, and given to the wait for it.
pub(super) async fn turn(resource: &ResourceId) -> Turn {
    match plan_submit_reuses_its_card(resource) {
        true => Some(WAITING.lock().await),
        false => None,
    }
}

/// One wait, until the answer is received or the call leaves.
struct Wait {
    request: Option<String>,
    shared: bool,
}

impl Wait {
    fn start(request: String, turn: Turn) -> Self {
        let shared = turn.is_some();
        if let Some(mut waiting) = turn {
            waiting.push(request.clone());
        }
        Self {
            request: Some(request),
            shared,
        }
    }

    /// The owner answered, and this call received it. That settles the request
    /// for every call that waits for it, so all its entries go.
    async fn answered(&mut self) {
        if self.shared {
            let mut waiting = WAITING.lock().await;
            waiting.retain(|other| Some(other) != self.request.as_ref());
        }
        self.request = None;
    }

    /// This call stops waiting, and `then` says what becomes of the request:
    /// not while another call waits for it, nor after one received the answer.
    fn leave<F: Future>(&mut self, then: F) -> impl Future<Output = Option<F::Output>> {
        let (request, shared) = (self.request.take(), self.shared);
        async move {
            let request = request?;
            let mut turn = None;
            if shared {
                let waiting = turn.insert(WAITING.lock().await);
                let own = waiting.iter().position(|other| *other == request)?;
                waiting.swap_remove(own);
                if waiting.contains(&request) {
                    return None;
                }
            }
            Some(then.await)
        }
    }
}

/// One wait for a request of this Runtime. Dropping it takes the request back,
/// unless it stands, the owner's answer was received or another call waits for it.
pub(super) struct PendingBridgeRequestGuard {
    store: Arc<PendingRequestStore>,
    capability_manager: Arc<CapabilityManager>,
    stop: Option<Arc<ActivationStopFlag>>,
    request_id: String,
    wait: Wait,
}

impl PendingBridgeRequestGuard {
    pub(super) fn new(
        store: Arc<PendingRequestStore>,
        capability_manager: Arc<CapabilityManager>,
        stop: Option<Arc<ActivationStopFlag>>,
        request_id: String,
        turn: Turn,
    ) -> Self {
        Self {
            store,
            capability_manager,
            stop,
            wait: Wait::start(request_id.clone(), turn),
            request_id,
        }
    }

    /// The owner answered, and this call received it.
    pub(super) async fn disarm(&mut self) {
        self.wait.answered().await;
    }

    /// Ends this wait. The end of an app settles all its requests and names its
    /// own cause.
    fn leave(&mut self) -> impl Future<Output = Option<()>> + Send + 'static {
        let (store, manager) = (self.store.clone(), self.capability_manager.clone());
        let request_id = self.request_id.clone();
        let app_ends = self.app_ends();
        self.wait.leave(async move {
            if app_ends {
                return;
            }
            let ended = cancel_pending_request(&store, &manager, &request_id, NO_LONGER_WAITING);
            if let Err(error) = ended.await {
                tracing::error!(%error, "a permission that nobody waits for is revoked, but not saved");
            }
        })
    }

    fn app_ends(&self) -> bool {
        let stop = self.stop.as_ref();
        stop.is_some_and(|stop| stop.requested.load(Ordering::Acquire))
    }

    /// Nobody needs an answer to this any more.
    pub(super) async fn take_back(mut self) {
        // A task of its own: the call that waits here can still be dropped.
        let _ = tokio::spawn(self.leave()).await;
    }

    /// The time of this call is over, and the question stays. An answer that
    /// came at this moment is handed back.
    pub(super) async fn let_stand(&mut self) -> Option<RequestStatus> {
        if self.app_ends() {
            return None;
        }
        let (store, request_id) = (self.store.clone(), self.request_id.clone());
        let stands = self
            .wait
            .leave(async move { store.let_stand(&request_id).await });
        // A task of its own, as above.
        tokio::spawn(stands).await.ok().flatten().flatten()
    }

    /// No answer comes to this call any more.
    pub(super) fn is_over(&self) -> bool {
        self.wait.request.is_none()
    }
}

impl Drop for PendingBridgeRequestGuard {
    fn drop(&mut self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(self.leave());
        }
    }
}

/// One wait for a request of a Runtime that answers over HTTP. Dropping it
/// tells that Runtime that nobody waits any more, by the same rule.
pub(super) struct RemoteCapabilityCancelGuard {
    client: reqwest::Client,
    cancel_url: reqwest::Url,
    client_token: String,
    wait: Wait,
}

impl RemoteCapabilityCancelGuard {
    pub(super) fn new(
        client: reqwest::Client,
        cancel_url: reqwest::Url,
        client_token: &str,
        turn: Turn,
    ) -> Self {
        Self {
            client,
            wait: Wait::start(cancel_url.to_string(), turn),
            cancel_url,
            client_token: client_token.to_string(),
        }
    }

    pub(super) async fn disarm(&mut self) {
        self.wait.answered().await;
    }

    fn leave(&mut self) -> impl Future<Output = Option<()>> + Send + 'static {
        let (client, cancel_url) = (self.client.clone(), self.cancel_url.clone());
        let client_token = self.client_token.clone();
        self.wait
            .leave(dispatch_remote_cancel(client, cancel_url, client_token))
    }

    /// The time of this call is over, and the question stays for as long as this
    /// program is there. It is found again by what was asked.
    pub(super) async fn let_stand(mut self, resource: &str, action: &str) {
        let one = AskedBesideHome {
            session: self.client_token.clone(),
            resource: resource.to_owned(),
            action: action.to_owned(),
            url: self.cancel_url.clone(),
            answered: false,
        };
        let client = self.client.clone();
        let stands = self.wait.leave(async move {
            standing().push(one.clone());
            tokio::spawn(one.say_that_the_program_is_there(client));
        });
        let _ = tokio::spawn(stands).await;
    }
}

/// A question of a program beside Home that stands there.
#[derive(Clone)]
struct AskedBesideHome {
    session: String,
    resource: String,
    action: String,
    /// Home gives each question an address of its own.
    url: reqwest::Url,
    answered: bool,
}

impl PartialEq for AskedBesideHome {
    fn eq(&self, other: &Self) -> bool {
        self.url == other.url
    }
}

/// Those of this process. Its end takes them back.
static STANDING: std::sync::Mutex<Vec<AskedBesideHome>> = std::sync::Mutex::new(Vec::new());

fn standing() -> std::sync::MutexGuard<'static, Vec<AskedBesideHome>> {
    STANDING.lock().unwrap_or_else(|error| error.into_inner())
}

/// This one has its answer. The oldest answers make room, and never a question
/// that is still open.
fn keep_answered(standing: &mut Vec<AskedBesideHome>, one: &AskedBesideHome) {
    let Some(at) = standing.iter().position(|other| other == one) else {
        return;
    };
    let mut one = standing.remove(at);
    one.answered = true;
    standing.push(one);
    if standing.iter().filter(|one| one.answered).count() > ANSWERED_AT_MOST {
        if let Some(oldest) = standing.iter().position(|one| one.answered) {
            standing.remove(oldest);
        }
    }
}

impl AskedBesideHome {
    async fn say_that_the_program_is_there(self, client: reqwest::Client) {
        let mut missed = 0;
        while missed < LOOKS_WITHOUT_ANSWER {
            tokio::time::sleep(STILL_THERE).await;
            if !standing().contains(&self) {
                return;
            }
            // Home counts the look itself. What it says is read when the app asks.
            // A question that Home does not know any more is over: its app ended,
            // or it was answered and tidied away. So is one of a session that ended.
            let look = client.get(self.url.clone()).bearer_auth(&self.session);
            let Ok(look) = look.timeout(REMOTE_CANCEL_TIMEOUT).send().await else {
                missed += 1;
                continue;
            };
            let gone = is_gone(look.status());
            let known = look.status().is_success();
            missed = if known { 0 } else { missed + 1 };
            let look = look.json::<serde_json::Value>().await.unwrap_or_default();
            match look["status"].as_str().filter(|_| known) {
                // Whoever asks for one whose time is over asks anew.
                it if gone || it == Some("expired") => {
                    return standing().retain(|other| *other != self);
                }
                None | Some("pending") => {}
                // One that has its answer needs no look to stay. It is still here for
                // the app, which hears of it when it asks again.
                Some(_) => return keep_answered(&mut standing(), &self),
            }
        }
        standing().retain(|other| *other != self);
    }
}

/// Home does not know this question any more, or not the session that asked it.
fn is_gone(status: reqwest::StatusCode) -> bool {
    use reqwest::StatusCode;
    matches!(status, StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED)
}

/// The question that this program asked before and that stands in Home, or was
/// answered there meanwhile. Whoever calls this waits for it from now on.
/// `None` when there is none, or Home does not know it any more.
pub(super) async fn asked_beside_home(
    client: &reqwest::Client,
    session: &str,
    resource: &str,
    action: &str,
) -> anyhow::Result<Option<reqwest::Url>> {
    let same = |one: &AskedBesideHome| {
        one.session == session && one.resource == resource && one.action == action
    };
    let Some(one) = standing().iter().find(|one| same(one)).cloned() else {
        return Ok(None);
    };
    // When Home does not answer, the question stays where it is.
    let look = client.get(one.url.clone()).bearer_auth(session);
    let look = look.timeout(REMOTE_CANCEL_TIMEOUT).send().await?;
    let gone = is_gone(look.status());
    anyhow::ensure!(
        gone || look.status().is_success(),
        "Home did not say what became of a question: HTTP {}",
        look.status()
    );
    let known = !gone && look.json::<serde_json::Value>().await?["status"] != "expired";
    let mut standing = standing();
    let found = standing.iter().position(|other| *other == one);
    let own = found.map(|at| standing.remove(at));
    Ok(own.filter(|_| known).map(|one| one.url))
}

impl Drop for RemoteCapabilityCancelGuard {
    fn drop(&mut self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(self.leave());
        }
    }
}

async fn dispatch_remote_cancel(
    client: reqwest::Client,
    cancel_url: reqwest::Url,
    client_token: String,
) {
    const MAX_ATTEMPTS: u32 = 3;
    for attempt in 1..=MAX_ATTEMPTS {
        let sent = client
            .delete(cancel_url.clone())
            .header("Authorization", format!("Bearer {client_token}"))
            .timeout(REMOTE_CANCEL_TIMEOUT)
            .send()
            .await;
        let failed = match sent {
            Ok(answer) => {
                let status = answer.status();
                let again =
                    status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
                if !again {
                    // Also when it is answered, or gone.
                    return;
                }
                format!("HTTP {status}")
            }
            Err(error) => error.without_url().to_string(),
        };
        tracing::warn!(
            "a permission request was not taken back ({attempt}/{MAX_ATTEMPTS}): {failed}"
        );
        if attempt < MAX_ATTEMPTS {
            tokio::time::sleep(Duration::from_millis(150) * attempt).await;
        }
    }
}

pub(super) fn validate_capability_request_bounds(
    id: u64,
    resource: &str,
    reason: &str,
) -> Option<serde_json::Value> {
    crate::api::handlers::capability::exceeds_field_size(resource, reason).then(|| {
        super::bridge_error_envelope(
            id,
            "invalid_request",
            "capability request exceeds maximum field size",
        )
    })
}

/// Whatever an app says to people or hears of them goes this way. Where a Home
/// has its door, in this process or in the one that started it, its record says
/// whether the app may do it, and nothing goes around it.
///
/// `elastos serve` that somebody started by hand opens no apps for people and
/// has no door. The grant that the call came with is then the only record.
#[cfg(unix)]
pub(super) async fn ask_the_door(
    ctx: &super::BridgeContext,
    call: crate::api::home_door::HomeCall,
) -> serde_json::Value {
    use super::{instance_has_ended, principal_data_dir};
    use crate::api::home_door::{ask_home_or_own, has_no_door, HomeCall};
    use crate::collaboration_direct_messages::app_inbox::{self, AppCall};
    use crate::collaboration_direct_messages::{app_calls, commands};
    let home = principal_data_dir(ctx.data_dir.as_deref()).unwrap_or_default();
    let stopped = || instance_has_ended(ctx);
    if !has_no_door(&home) {
        return ask_home_or_own(&home, &ctx.session_id, call, stopped).await;
    }
    let asker = app_inbox::Asker {
        person: ctx.principal_id.as_deref(),
        app: &ctx.session_id,
        launch: &ctx.session_id,
        since: std::time::Instant::now(),
    };
    let registry = &ctx.provider_registry;
    note_grant(ctx, &call);
    match &call {
        // Only a door knows whom the person chose, and what they look at.
        HomeCall::Message(message) if !matches!(message, AppCall::Chosen | AppCall::Shown(_)) => {
            app_inbox::ask(registry, &asker, message, stopped).await
        }
        HomeCall::Connection(question) => {
            app_calls::ask(registry, &asker, question, None, stopped).await
        }
        HomeCall::Commands(command) => commands::answer(&home, &asker, command, stopped).await,
        HomeCall::Number(number) => commands::right_by_number(&home, &asker, number, stopped).await,
        _ => ask_home_or_own(&home, &ctx.session_id, call, stopped).await,
    }
}

tokio::task_local! {
    /// The grant that the call of this task came with.
    static GRANT: elastos_runtime::capability::CapabilityToken;
}

/// Runs `call` with the grant that it came with.
pub(super) async fn with_grant<T>(
    token: &elastos_runtime::capability::CapabilityToken,
    call: impl Future<Output = T>,
) -> T {
    GRANT.scope(token.clone(), call).await
}

/// Whether a grant still stands.
#[cfg(unix)]
type Stands = Box<dyn Fn() -> bool + Send>;

/// What launches of a Runtime without a door wait for, each with its grant.
#[cfg(unix)]
type Grants = std::collections::BTreeMap<(String, String), Stands>;

#[cfg(unix)]
static BY_GRANT: std::sync::Mutex<Grants> = std::sync::Mutex::new(Grants::new());

#[cfg(unix)]
fn grants() -> std::sync::MutexGuard<'static, Grants> {
    BY_GRANT.lock().unwrap_or_else(|error| error.into_inner())
}

/// A call of a Runtime without a door, whose grant was checked. While `stands`
/// says yes and the launch lasts, the launch counts among those that may hear
/// what it waits for.
#[cfg(unix)]
pub(crate) fn by_grant(
    launch: &str,
    call: &crate::api::home_door::HomeCall,
    stands: Stands,
    stopped: impl FnOnce() -> bool,
) {
    use crate::api::home_door::HomeCall;
    use crate::collaboration_direct_messages::{app_calls::ConnectionCall, app_inbox::AppCall};
    let right = match call {
        HomeCall::Message(AppCall::NextEvent(_)) => {
            crate::principal_did::MESSAGING_NEXT_EVENT.to_string()
        }
        HomeCall::Connection(call @ ConnectionCall::Next { .. }) => call.right(),
        _ => return,
    };
    // Serialize the last check and insertion with launch_ended.
    let mut grants = grants();
    if !stopped() {
        grants.insert((launch.to_string(), right), stands);
    }
}

/// The launches whose grant for `right` still stands, or only `launch`.
#[cfg(unix)]
pub(crate) fn granted(launch: Option<&str>, right: &str) -> Vec<String> {
    let grants = grants();
    let standing = grants.iter().filter(|((known, has), stands)| {
        has == right && launch.is_none_or(|launch| launch == known) && stands()
    });
    standing.map(|((known, _), _)| known.clone()).collect()
}

#[cfg(unix)]
pub(crate) fn forget_grants(launch: &str) {
    grants().retain(|(known, _), _| known != launch);
}

/// Notes that this launch waits with the grant of its call. The launch counts
/// while that grant is neither withdrawn nor expired.
#[cfg(unix)]
fn note_grant(ctx: &super::BridgeContext, call: &crate::api::home_door::HomeCall) {
    let Ok(token) = GRANT.try_with(Clone::clone) else {
        return;
    };
    let manager = ctx.capability_manager.clone();
    let caller = ctx.capsule_id.clone();
    let stands = move || {
        let now = crate::auth::now_ts();
        if super::plan_grant_spend_is_refused(token.id())
            || crate::app_answers::ended_unused(&caller, token.id(), now)
        {
            return false;
        }
        // While the list of withdrawn grants is written, this is no.
        manager.stands_now(&token)
    };
    by_grant(&ctx.session_id, call, Box::new(stands), || {
        super::instance_has_ended(ctx)
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::bridge_context;
    use super::super::{handle_remote_request, handle_request, BridgeContext};
    use super::*;
    use crate::api::handlers::capability::{cancel_pending_request, CancelPendingOutcome};
    use elastos_runtime::capability::{
        Action, CapabilityToken, GrantDuration, RequestStatus, ResourceId, Settler,
        TokenConstraints,
    };
    use elastos_runtime::primitives::time::SecureTimestamp;
    use elastos_runtime::session::SessionId;

    const FILE: &str = "localhost://Local/SharedByLocalUsersAndBots/Home/a.txt";

    fn ask(reason: &str) -> String {
        serde_json::json!({"id": 5, "request": {
            "type": "request_capability", "resource": FILE, "action": "read", "reason": reason,
        }})
        .to_string()
    }

    const PLAN: &str = "localhost://inspect/submit_agent_plan";

    fn submit_a_plan() -> String {
        serde_json::json!({"id": 6, "request": {
            "type": "request_capability", "resource": PLAN, "action": "write", "reason": "",
        }})
        .to_string()
    }

    /// The id of the one request the owner is asked.
    async fn asked(store: &PendingRequestStore) -> String {
        until(async || {
            let open = store.list_pending().await;
            assert!(open.len() < 2);
            open.first().map(|request| request.id.to_string())
        })
        .await
    }

    async fn until<T>(mut there: impl AsyncFnMut() -> Option<T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(value) = there().await {
                    return value;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("it never came")
    }

    async fn taken_back(store: &PendingRequestStore, id: &str) {
        until(async || {
            let status = store.get_request(id).await.unwrap().status;
            match status {
                RequestStatus::Pending => None,
                RequestStatus::Denied { reason, settled_by } => {
                    assert_eq!(
                        (reason.as_str(), settled_by),
                        (NO_LONGER_WAITING, Settler::Runtime)
                    );
                    Some(())
                }
                other => panic!("{other:?}"),
            }
        })
        .await;
        assert!(store.list_pending().await.is_empty());
    }

    /// What the owner's yes does.
    async fn grant(ctx: &BridgeContext, id: &str) -> (CapabilityToken, Result<(), String>) {
        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(FILE),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let session = GrantDuration::Session;
        let stored = ctx.pending_store.grant_request(id, token.clone(), session);
        let stored = stored.await;
        (token, stored)
    }

    async fn request(ctx: &BridgeContext) -> String {
        let session = SessionId(ctx.capsule_id.clone());
        let store = &ctx.pending_store;
        let request = store.create_request(session, ResourceId::new(FILE), Action::Read);
        request.await.id.to_string()
    }

    async fn wait(ctx: &BridgeContext, id: &str) -> PendingBridgeRequestGuard {
        let turn = Some(WAITING.lock().await);
        PendingBridgeRequestGuard::new(
            ctx.pending_store.clone(),
            ctx.capability_manager.clone(),
            ctx.stop.clone(),
            id.to_string(),
            turn,
        )
    }

    async fn asks(ctx: &BridgeContext) -> serde_json::Value {
        let answer = handle_request(&ask(""), &Some(ctx.clone())).await.unwrap();
        answer["response"].clone()
    }

    /// Nobody answers for a minute. The app goes on after each of its waits, and
    /// the person still has the one question. Their yes reaches the app when it
    /// asks again, and it holds for what the question says.
    #[tokio::test(start_paused = true)]
    async fn a_question_stands_while_its_app_goes_on() {
        let ctx = bridge_context();
        let start = tokio::time::Instant::now();
        let first = asks(&ctx).await;
        assert_eq!(first["code"], "timeout", "nobody said no: {first}");
        let waited = start.elapsed();
        assert!(waited >= WAIT_FOR_A_PERSON && waited < WAIT_FOR_A_PERSON * 2);
        let id = asked(&ctx.pending_store).await;
        let row = async || ctx.pending_store.get_request(&id).await.unwrap();
        assert!(row().await.stands);
        // The clock of the computer is moved by years, and it stays.
        assert!(!row()
            .await
            .expires_at
            .is_before(&SecureTimestamp::at(u64::MAX - 1)));
        ctx.pending_store.cleanup_expired().await;
        assert_eq!(asks(&ctx).await["code"], "timeout");
        assert_eq!(
            asked(&ctx.pending_store).await,
            id,
            "the person is asked once"
        );

        let (token, stored) = grant(&ctx, &id).await;
        stored.unwrap();
        let start = tokio::time::Instant::now();
        let given = asks(&ctx).await;
        assert_eq!(given["type"], "capability_token", "{given}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "the answer was there"
        );
        assert!(ctx.capability_manager.can_still_validate(&token).await);
        // It was heard, so the next ask is a new question.
        assert_eq!(asks(&ctx).await["code"], "timeout");
        assert_ne!(asked(&ctx.pending_store).await, id);
    }

    /// A yes that comes while the app waits for the second time ends that wait.
    #[tokio::test]
    async fn a_question_that_is_taken_up_is_waited_for() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        assert!(wait(&ctx, &id).await.let_stand().await.is_some());
        let yes = async {
            until(async || {
                let row = ctx.pending_store.get_request(&id).await.unwrap();
                (!row.stands).then_some(())
            })
            .await;
            grant(&ctx, &id).await.1.unwrap();
        };
        let (answer, ()) = tokio::join!(asks(&ctx), yes);
        assert_eq!(answer["type"], "capability_token", "{answer}");
        assert_eq!(ctx.pending_store.list_requests().await.len(), 1);
    }

    /// The person said no while nobody waited. The app hears that no once, and
    /// may ask anew.
    #[tokio::test(start_paused = true)]
    async fn a_no_to_a_question_that_stands_is_heard_once() {
        let ctx = bridge_context();
        assert_eq!(asks(&ctx).await["code"], "timeout");
        let id = asked(&ctx.pending_store).await;
        let no = ctx.pending_store.deny_request_by(&id, "no", Settler::Shell);
        no.await.unwrap();
        let heard = asks(&ctx).await;
        assert_eq!(
            (&heard["code"], &heard["message"]),
            (&"denied".into(), &"no".into())
        );
        assert_eq!(asks(&ctx).await["code"], "timeout");
        assert_ne!(asked(&ctx.pending_store).await, id);
    }

    /// The person took the right back in System before the app fetched it.
    #[tokio::test(start_paused = true)]
    async fn a_right_that_was_taken_back_meanwhile_is_not_given() {
        let ctx = bridge_context();
        assert_eq!(asks(&ctx).await["code"], "timeout");
        let id = asked(&ctx.pending_store).await;
        let (token, stored) = grant(&ctx, &id).await;
        stored.unwrap();
        ctx.capability_manager
            .revoke(*token.id(), "")
            .await
            .unwrap();
        let store = &ctx.pending_store;
        store
            .revoke_request_by(&id, "taken back", Settler::Shell)
            .await;
        assert_eq!(asks(&ctx).await["code"], "denied");
    }

    /// An app that gives up a wait for a question that stood takes it back.
    #[tokio::test]
    async fn a_dropped_call_takes_back_a_question_that_stood() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        assert!(wait(&ctx, &id).await.let_stand().await.is_some());
        assert_eq!(asked(&ctx.pending_store).await, id);
        let some = ctx.clone();
        let call = tokio::spawn(async move { asks(&some).await });
        until(async || {
            let row = ctx.pending_store.get_request(&id).await.unwrap();
            (!row.stands).then_some(())
        })
        .await;
        call.abort();
        taken_back(&ctx.pending_store, &id).await;
    }

    /// A question that ended with a run of the app is no answer to the next ask,
    /// and another app or another action has a question of its own.
    #[tokio::test]
    async fn a_question_that_stands_belongs_to_what_was_asked() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        assert!(wait(&ctx, &id).await.let_stand().await.is_some());
        let store = &ctx.pending_store;
        let (own, other) = (SessionId(ctx.capsule_id.clone()), SessionId("other".into()));
        let (file, folder) = (
            ResourceId::new(FILE),
            ResourceId::new("localhost://Local/*"),
        );
        for (session, did, resource, action) in [
            (&other, None, &file, Action::Read),
            (&own, Some("did:key:somebody"), &file, Action::Read),
            (&own, None, &folder, Action::Read),
            (&own, None, &file, Action::Write),
        ] {
            assert!(store
                .take_up(session, did, resource, action)
                .await
                .is_none());
        }
        let ended = store.deny_request_by(&id, "instance ended", Settler::Runtime);
        ended.await.unwrap();
        assert!(store
            .take_up(&own, None, &file, Action::Read)
            .await
            .is_none());
    }

    /// So many questions wait that there is no room. Nobody said no to that.
    #[tokio::test]
    async fn one_question_too_many_is_not_called_a_no() {
        use elastos_runtime::capability::pending::MAX_PENDING_PER_SESSION;
        let ctx = bridge_context();
        for at in 0..MAX_PENDING_PER_SESSION {
            let session = SessionId(ctx.capsule_id.clone());
            let other = ResourceId::new(format!("{FILE}{at}"));
            let made = ctx
                .pending_store
                .create_request(session, other, Action::Read);
            let id = made.await.id.to_string();
            assert!(wait(&ctx, &id).await.let_stand().await.is_some());
        }
        assert_eq!(asks(&ctx).await["code"], "unavailable");
        let open = ctx.pending_store.list_pending().await.len();
        assert_eq!(open, MAX_PENDING_PER_SESSION);
    }

    /// Two calls wait for one card. When the first goes on, the other still
    /// waits, and the card stands only when both are gone.
    #[tokio::test]
    async fn a_shared_question_stands_when_the_last_call_goes_on() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        let (mut first, mut second) = (wait(&ctx, &id).await, wait(&ctx, &id).await);
        let row = async || ctx.pending_store.get_request(&id).await.unwrap();
        assert!(first.let_stand().await.is_none() && first.is_over());
        assert!(!row().await.stands);
        assert!(second.let_stand().await.is_some() && second.is_over());
        assert!(row().await.stands);
        drop((first, second));
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(asked(&ctx.pending_store).await, id);
    }

    /// A yes in time reaches the app, and the end of the wait leaves it alone.
    #[tokio::test]
    async fn a_permission_given_in_time_stays() {
        let ctx = bridge_context();
        let some = Some(ctx.clone());
        let line = ask("");
        let yes = async { grant(&ctx, &asked(&ctx.pending_store).await).await };
        let (answer, (token, stored)) = tokio::join!(handle_request(&line, &some), yes);
        stored.unwrap();
        assert_eq!(answer.unwrap()["response"]["type"], "capability_token");
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(ctx.capability_manager.can_still_validate(&token).await);
        assert!(ctx.pending_store.list_requests().await[0].is_granted());
    }

    #[tokio::test]
    async fn a_dropped_call_takes_its_request_back() {
        let ctx = bridge_context();
        let some = Some(ctx.clone());
        let call = tokio::spawn(async move { handle_request(&ask(""), &some).await });
        let id = asked(&ctx.pending_store).await;
        call.abort();
        taken_back(&ctx.pending_store, &id).await;
    }

    /// The yes and the end of the wait can come together. Nobody receives the
    /// right then, so it does not stay.
    #[tokio::test]
    async fn a_yes_at_the_moment_the_wait_ends_is_revoked() {
        for dropped in [false, true] {
            let ctx = bridge_context();
            let id = request(&ctx).await;
            let waiting = wait(&ctx, &id).await;
            let (token, stored) = grant(&ctx, &id).await;
            stored.unwrap();
            if dropped {
                drop(waiting);
            } else {
                waiting.take_back().await;
            }
            until(async || {
                let request = ctx.pending_store.get_request(&id).await.unwrap();
                request.is_denied().then_some(())
            })
            .await;
            assert!(!ctx.capability_manager.can_still_validate(&token).await);
            taken_back(&ctx.pending_store, &id).await;
        }
    }

    /// The end of an app settles its requests with its own cause.
    #[tokio::test]
    async fn the_end_of_an_app_settles_what_it_still_asks() {
        let mut ctx = bridge_context();
        ctx.stop = Some(Arc::default());
        let id = request(&ctx).await;
        let waiting = wait(&ctx, &id).await;
        let stop = ctx.stop.as_ref().unwrap();
        stop.requested.store(true, Ordering::Release);
        waiting.take_back().await;
        assert_eq!(ctx.pending_store.list_pending().await.len(), 1);
    }

    /// A repeated plan submit waits for the card that is there. The card stays
    /// for as long as one of them waits.
    #[tokio::test]
    async fn a_request_stays_while_another_call_waits_for_it() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        let (first, second) = (wait(&ctx, &id).await, wait(&ctx, &id).await);
        first.take_back().await;
        assert_eq!(ctx.pending_store.list_pending().await.len(), 1);
        second.take_back().await;
        taken_back(&ctx.pending_store, &id).await;
    }

    /// One call received the right. The end of the other waits leaves it alone.
    #[tokio::test]
    async fn a_right_that_one_call_received_outlives_the_other_waits() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        let (mut first, second, third) = (
            wait(&ctx, &id).await,
            wait(&ctx, &id).await,
            wait(&ctx, &id).await,
        );
        let (token, stored) = grant(&ctx, &id).await;
        stored.unwrap();
        first.disarm().await;
        second.take_back().await;
        drop(third);
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(ctx.capability_manager.can_still_validate(&token).await);
        let request = ctx.pending_store.get_request(&id).await.unwrap();
        assert!(request.is_granted());
    }

    /// A program beside Home has the same rule for calls that share a request:
    /// the last wait takes it back, and none does after one received the answer.
    #[tokio::test]
    async fn waits_beside_home_take_a_shared_request_back_once() {
        let (heard, mut taken_back) = tokio::sync::mpsc::unbounded_channel();
        let cancel = move |axum::extract::Path(id): axum::extract::Path<String>| async move {
            heard.send(id).unwrap();
        };
        let app = axum::Router::new().route("/:id", axum::routing::delete(cancel));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let home = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move { axum::serve(listener, app).await });
        let wait = async |id: &str| {
            let turn = Some(WAITING.lock().await);
            let url = reqwest::Url::parse(&format!("{home}/{id}")).unwrap();
            RemoteCapabilityCancelGuard::new(reqwest::Client::new(), url, "client", turn)
        };

        let (mut first, mut second) = (wait("received").await, wait("received").await);
        first.disarm().await;
        second.leave().await;
        let (mut first, mut second) = (wait("open").await, wait("open").await);
        first.leave().await;
        assert!(taken_back.try_recv().is_err());
        second.leave().await;
        assert_eq!(taken_back.try_recv().unwrap(), "open");
        served.abort();
    }

    type BesideHome = (
        Arc<PendingRequestStore>,
        Arc<CapabilityManager>,
        String,
        tokio::task::JoinHandle<()>,
    );

    /// A Runtime that answers programs beside it over HTTP.
    async fn home_beside(on_the_way: impl FnOnce(axum::Router) -> axum::Router) -> BesideHome {
        use elastos_runtime::capability::pending::DEFAULT_REQUEST_TIMEOUT_SECS;
        home_that_waits(DEFAULT_REQUEST_TIMEOUT_SECS, on_the_way).await
    }

    /// Such a Home keeps a question this long after it last heard from who asked.
    async fn home_that_waits(
        seconds: u64,
        on_the_way: impl FnOnce(axum::Router) -> axum::Router,
    ) -> BesideHome {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::api::server::tests::server_config(&dir).await;
        config.attach_secret = Some("attach-fixture".into());
        let audit = config.pending_store.audit_log();
        config.pending_store = Arc::new(PendingRequestStore::with_timeout(audit, seconds));
        let store = config.pending_store.clone();
        let manager = config.capability_manager.clone();
        let router = on_the_way(crate::api::server::build_router(config).unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move {
            let _dir = dir;
            axum::serve(listener, router).await.unwrap()
        });
        (store, manager, url, served)
    }

    async fn attach(url: &str) -> String {
        let attach = reqwest::Client::new().post(format!("{url}/api/auth/attach"));
        let secret = serde_json::json!({"secret": "attach-fixture", "scope": "client"});
        let attached = attach.json(&secret).send().await.unwrap();
        let attached: serde_json::Value = attached.json().await.unwrap();
        attached["token"].as_str().unwrap().to_string()
    }

    /// Two calls of a program beside Home submit a plan, and Home gives both the
    /// same card. The second hears of it when the first has the owner's yes, and
    /// ends at once. The right stays. A submit that comes while a card is taken
    /// back gets a card of its own.
    #[tokio::test]
    async fn a_plan_submit_never_waits_for_a_card_that_is_settled() {
        use axum::http::{Method, StatusCode};
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use tokio::sync::Notify;

        #[derive(Default)]
        struct Way {
            asks: AtomicUsize,
            granted: AtomicBool,
            heard: Notify,
            late: AtomicBool,
            polled: Notify,
            taking_back: Notify,
        }
        if !crate::agents::build_allows() {
            return;
        }
        let way = Arc::new(Way::default());
        let pause = Duration::from_millis(300);
        let seen = way.clone();
        let layer = axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let way = seen.clone();
                async move {
                    let method = request.method().clone();
                    if !request.uri().path().starts_with("/api/capability/") {
                        return next.run(request).await;
                    }
                    if method == Method::DELETE {
                        way.taking_back.notify_one();
                        tokio::time::sleep(pause).await;
                    }
                    if method == Method::GET && way.late.load(Ordering::Acquire) {
                        return (StatusCode::LOCKED, "locked").into_response();
                    }
                    let granted = way.granted.load(Ordering::Acquire);
                    let answer = next.run(request).await;
                    if method == Method::GET {
                        if way.asks.load(Ordering::Acquire) == 3 {
                            way.polled.notify_one();
                        }
                        if granted {
                            way.heard.notify_one();
                        }
                    }
                    if method == Method::POST && way.asks.fetch_add(1, Ordering::AcqRel) == 1 {
                        way.heard.notified().await;
                        // Time in which the first call could end its wait.
                        tokio::time::sleep(pause).await;
                        way.late.store(true, Ordering::Release);
                    }
                    answer
                }
            },
        );
        let (store, manager, url, served) = home_beside(|router| router.layer(layer)).await;
        let own = attach(&url).await;
        let call = || {
            let (url, own) = (url.clone(), own.clone());
            let ceiling = vec![elastos_common::AuthorityBound::from(PLAN.to_string())];
            tokio::spawn(async move {
                let line = submit_a_plan();
                handle_remote_request(&line, &url, &own, "program", &ceiling, None).await
            })
        };
        let yes = async |id: &str| {
            let session = store.get_request(id).await.unwrap().session_id;
            let token = manager.grant(
                session.as_str(),
                ResourceId::new(PLAN),
                Action::Write,
                TokenConstraints::default(),
                None,
            );
            let granted = store.grant_request(id, token.clone(), GrantDuration::Session);
            granted.await.unwrap();
            token
        };

        let first = call();
        let id = asked(&store).await;
        let second = call();
        until(async || (way.asks.load(Ordering::Acquire) == 2).then_some(())).await;
        assert_eq!(asked(&store).await, id, "one card for both");
        let token = yes(&id).await;
        way.granted.store(true, Ordering::Release);
        let first = first.await.unwrap().unwrap();
        assert_eq!(first["response"]["type"], "capability_token", "{first}");
        assert!(second.await.unwrap().is_err(), "it could not read the card");
        tokio::time::sleep(pause * 2).await;
        assert!(manager.can_still_validate(&token).await);
        assert!(store.get_request(&id).await.unwrap().is_granted());

        way.late.store(false, Ordering::Release);
        way.granted.store(false, Ordering::Release);
        let dropped = call();
        let taken = asked(&store).await;
        way.polled.notified().await;
        dropped.abort();
        way.taking_back.notified().await;
        let next = call();
        let id = until(async || {
            assert!(!next.is_finished(), "it heard the end of another call");
            let open = store.list_pending().await;
            let new = open.iter().find(|request| request.id.as_str() != taken);
            new.map(|request| request.id.to_string())
        })
        .await;
        yes(&id).await;
        taken_back(&store, &taken).await;
        let next = next.await.unwrap().unwrap();
        assert_eq!(next["response"]["type"], "capability_token", "{next}");
        served.abort();
    }

    /// A program beside Home that is killed takes nothing back. Its question stays
    /// while Home heard from it a moment ago, and then Home itself ends it: a yes
    /// that comes later is refused.
    #[tokio::test]
    async fn home_ends_the_question_of_a_program_that_was_killed() {
        let kept = Duration::from_secs(3);
        let (store, manager, url, served) = home_that_waits(kept.as_secs(), |router| router).await;
        let own = attach(&url).await;
        let client = reqwest::Client::new();
        let request = client.post(format!("{url}/api/capability/request"));
        let request = request.bearer_auth(&own).json(&serde_json::json!({
            "resource": FILE, "action": "read", "reason": "",
        }));
        assert!(request.send().await.unwrap().status().is_success());
        let id = asked(&store).await;
        for _ in 0..4 {
            tokio::time::sleep(kept / 3).await;
            let look = client.get(format!("{url}/api/capability/request/{id}"));
            let look = look.bearer_auth(&own).send().await.unwrap();
            let look: serde_json::Value = look.json().await.unwrap();
            assert_eq!(look["status"], "pending", "{look}");
        }
        // It is killed here.
        tokio::time::sleep(kept + Duration::from_secs(1)).await;
        assert!(store.list_pending().await.is_empty(), "it stands for ever");
        let session = store.get_request(&id).await.unwrap().session_id;
        let token = manager.grant(
            session.as_str(),
            ResourceId::new(FILE),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let late = store.grant_request(&id, token, GrantDuration::Session);
        assert!(late.await.is_err());
        served.abort();
    }

    /// A program beside Home goes on, and its question stands in Home while the
    /// program is there. The next ask finds it, and the answer that came.
    #[tokio::test]
    async fn a_question_of_a_program_beside_home_stands() {
        let (store, manager, url, served) = home_beside(|router| router).await;
        let own = attach(&url).await;
        let ceiling = vec![elastos_common::AuthorityBound::from(FILE.to_string())];
        let line = ask("");
        let call = || handle_remote_request(&line, &url, &own, "program", &ceiling, None);
        let mut first = Box::pin(call());
        let id = tokio::select! {
            id = asked(&store) => id,
            answer = &mut first => panic!("nobody answered: {answer:?}"),
        };
        tokio::time::pause();
        tokio::time::advance(WAIT_FOR_A_PERSON).await;
        tokio::time::resume();
        let went_on = first.await.unwrap();
        assert_eq!(went_on["response"]["code"], "timeout", "{went_on}");
        assert_eq!(asked(&store).await, id);
        let session = store.get_request(&id).await.unwrap().session_id;
        let token = manager.grant(
            session.as_str(),
            ResourceId::new(FILE),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let granted = store.grant_request(&id, token, GrantDuration::Session);
        granted.await.unwrap();
        let given = call().await.unwrap();
        assert_eq!(given["response"]["type"], "capability_token", "{given}");
        assert_eq!(
            store.list_requests().await.len(),
            1,
            "nobody was asked twice"
        );

        // Home forgot one: the program asks anew.
        let gone = format!("{url}/api/capability/request/gone");
        let gone = reqwest::Url::parse(&gone).unwrap();
        let guard = RemoteCapabilityCancelGuard::new(reqwest::Client::new(), gone, &own, None);
        guard.let_stand(FILE, "read").await;
        let anew = tokio::select! {
            anew = asked(&store) => anew,
            answer = call() => panic!("nobody answered: {answer:?}"),
        };
        assert_ne!(anew, id);

        // The app of another one has ended, and nobody asks for it again. The
        // program does not go on asking Home about it for ever.
        let over = format!("{url}/api/capability/request/over");
        let over = reqwest::Url::parse(&over).unwrap();
        let client = reqwest::Client::new();
        let guard = RemoteCapabilityCancelGuard::new(client, over.clone(), &own, None);
        guard.let_stand("localhost://Local/over", "read").await;
        let stands = || standing().iter().any(|one| one.url == over);
        assert!(stands());
        tokio::time::pause();
        tokio::time::advance(STILL_THERE).await;
        tokio::time::resume();
        for _ in 0..500 {
            if !stands() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!stands(), "Home is asked about a question that it forgot");
        served.abort();
    }

    /// The person answered while the program went on. Home is not asked about that
    /// question any more, and the program still gets the answer when it asks again.
    #[tokio::test]
    async fn a_question_that_is_answered_is_looked_at_no_more() {
        use std::sync::atomic::AtomicUsize;
        let looks = Arc::new(AtomicUsize::new(0));
        let seen = looks.clone();
        let layer = axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let looks = seen.clone();
                async move {
                    if request.method() == axum::http::Method::GET {
                        looks.fetch_add(1, Ordering::AcqRel);
                    }
                    next.run(request).await
                }
            },
        );
        let (store, _manager, url, served) = home_beside(|router| router.layer(layer)).await;
        let own = attach(&url).await;
        let client = reqwest::Client::new();
        let made = client.post(format!("{url}/api/capability/request"));
        let file = serde_json::json!({"resource": FILE, "action": "read", "reason": ""});
        let made = made.bearer_auth(&own).json(&file).send().await.unwrap();
        assert!(made.status().is_success());
        let id = asked(&store).await;
        let at = format!("{url}/api/capability/request/{id}");
        let at = reqwest::Url::parse(&at).unwrap();
        RemoteCapabilityCancelGuard::new(client, at, &own, None)
            .let_stand(FILE, "read")
            .await;
        let some_time = || tokio::time::sleep(Duration::from_millis(300));
        let a_minute = async || {
            some_time().await;
            tokio::time::pause();
            tokio::time::advance(STILL_THERE).await;
            tokio::time::resume();
            some_time().await;
            looks.load(Ordering::Acquire)
        };
        assert_eq!((a_minute().await, a_minute().await), (1, 2), "it is open");
        let no = store.deny_request_by(&id, "no", Settler::Shell);
        no.await.unwrap();
        assert_eq!((a_minute().await, a_minute().await), (3, 3), "it is over");
        let ceiling = vec![elastos_common::AuthorityBound::from(FILE.to_string())];
        let line = ask("");
        let heard = handle_remote_request(&line, &url, &own, "program", &ceiling, None).await;
        assert_eq!(heard.unwrap()["response"]["code"], "denied");
        assert_eq!(
            store.list_requests().await.len(),
            1,
            "nobody is asked twice"
        );
        served.abort();
    }

    /// A question whose time is over, or whose session ended, is not kept, and one
    /// with an answer is.
    #[tokio::test]
    async fn a_question_that_is_over_makes_room() {
        use axum::http::StatusCode;
        let away = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let is_away = away.clone();
        let look = |axum::extract::Path(id): axum::extract::Path<String>| async move {
            let status = match id.as_str() {
                _ if is_away.load(Ordering::Acquire) => StatusCode::BAD_GATEWAY,
                "ended" => StatusCode::UNAUTHORIZED,
                _ => StatusCode::OK,
            };
            (status, axum::Json(serde_json::json!({ "status": id })))
        };
        let app = axum::Router::new().route("/:id", axum::routing::get(look));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let home = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move { axum::serve(listener, app).await });
        let all = ["denied", "pending", "expired", "ended"];
        for id in all {
            let url = reqwest::Url::parse(&format!("{home}/{id}")).unwrap();
            let client = reqwest::Client::new();
            RemoteCapabilityCancelGuard::new(client, url, "over", None)
                .let_stand(id, "read")
                .await;
        }
        let stand = || {
            let standing = standing();
            let own = |one: &&AskedBesideHome| one.url.as_str().starts_with(&home);
            let mut own: Vec<_> = standing.iter().filter(own).cloned().collect();
            own.sort_by(|a, b| a.resource.cmp(&b.resource));
            own.into_iter()
                .map(|one| (one.resource, one.answered))
                .collect::<Vec<_>>()
        };
        assert_eq!(stand().len(), all.len());
        tokio::time::pause();
        tokio::time::advance(STILL_THERE).await;
        tokio::time::resume();
        let left = [("denied".to_string(), true), ("pending".to_string(), false)];
        for _ in 0..500 {
            if stand() == left {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(stand(), left);

        // Whoever asks before the next look hears the same of an ended session.
        let client = reqwest::Client::new();
        let ended = reqwest::Url::parse(&format!("{home}/ended")).unwrap();
        RemoteCapabilityCancelGuard::new(client.clone(), ended, "over", None)
            .let_stand("ended", "read")
            .await;
        let again = asked_beside_home(&client, "over", "ended", "read").await;
        assert_eq!(again.unwrap(), None);
        assert_eq!(stand(), left);

        // Home does not come back.
        away.store(true, Ordering::Release);
        for _ in 0..LOOKS_WITHOUT_ANSWER {
            assert!(stand().contains(&left[1]), "it can come back meanwhile");
            tokio::time::pause();
            tokio::time::advance(STILL_THERE).await;
            tokio::time::resume();
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        assert_eq!(stand(), [left[0].clone()]);
        served.abort();
    }

    #[test]
    fn the_oldest_answers_make_room_and_no_open_question_does() {
        let one = |id: usize| AskedBesideHome {
            session: "own".into(),
            resource: id.to_string(),
            action: "read".into(),
            url: reqwest::Url::parse(&format!("http://home/{id}")).unwrap(),
            answered: false,
        };
        let mut standing: Vec<_> = (0..ANSWERED_AT_MOST + 3).map(one).collect();
        // The first stays open, and the others get their answers backwards.
        for id in (1..standing.len()).rev() {
            keep_answered(&mut standing, &one(id));
        }
        assert_eq!(standing.len(), ANSWERED_AT_MOST + 1);
        assert!(standing.contains(&one(0)) && standing.contains(&one(1)));
        for id in [ANSWERED_AT_MOST + 1, ANSWERED_AT_MOST + 2] {
            assert!(!standing.contains(&one(id)), "{id} was answered first");
        }
        // One that the program took back meanwhile does not come again.
        keep_answered(&mut standing, &one(ANSWERED_AT_MOST + 2));
        assert_eq!(standing.len(), ANSWERED_AT_MOST + 1);
    }

    /// A program beside Home submits a plan again whose question stands. It takes
    /// the question up in its turn: a call that ends before that leaves it there.
    #[tokio::test]
    async fn a_submit_that_waits_for_its_turn_leaves_the_question_standing() {
        if !crate::agents::build_allows() {
            return;
        }
        let (store, _manager, url, served) = home_beside(|router| router).await;
        let own = attach(&url).await;
        let client = reqwest::Client::new();
        let made = client.post(format!("{url}/api/capability/request"));
        let plan = serde_json::json!({"resource": PLAN, "action": "write", "reason": ""});
        let made = made.bearer_auth(&own).json(&plan).send().await.unwrap();
        assert!(made.status().is_success());
        let id = asked(&store).await;
        let at = format!("{url}/api/capability/request/{id}");
        let at = reqwest::Url::parse(&at).unwrap();
        let guard = RemoteCapabilityCancelGuard::new(client, at.clone(), &own, None);
        guard.let_stand(PLAN, "write").await;
        let stands = || standing().iter().any(|one| one.url == at);
        let call = || {
            let (url, own) = (url.clone(), own.clone());
            let ceiling = vec![elastos_common::AuthorityBound::from(PLAN.to_string())];
            tokio::spawn(async move {
                let line = submit_a_plan();
                handle_remote_request(&line, &url, &own, "program", &ceiling, None).await
            })
        };
        let turn = WAITING.lock().await;
        let dropped = call();
        for _ in 0..40 {
            assert!(stands(), "it was taken up before its turn");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        dropped.abort();
        assert!(dropped.await.unwrap_err().is_cancelled());
        drop(turn);
        assert!(stands());
        let next = call();
        until(async || (!stands()).then_some(())).await;
        assert_eq!(asked(&store).await, id, "nobody is asked twice");
        next.abort();
        taken_back(&store, &id).await;
        served.abort();
    }

    /// A plan submit inside Home takes its turn before it asks. Other requests
    /// have one call each and wait for nobody.
    #[tokio::test]
    async fn only_a_plan_submit_waits_for_its_turn() {
        if !crate::agents::build_allows() {
            return;
        }
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = vec![FILE.to_string().into(), PLAN.to_string().into()];
        let some = Some(ctx.clone());
        let turn = WAITING.lock().await;
        let plan = tokio::spawn(async move { handle_request(&submit_a_plan(), &some).await });
        let some = Some(ctx.clone());
        let file = tokio::spawn(async move { handle_request(&ask(""), &some).await });
        let id = asked(&ctx.pending_store).await;
        let open = ctx.pending_store.get_request(&id).await.unwrap();
        assert_eq!(open.resource.as_str(), FILE);
        file.abort();
        taken_back(&ctx.pending_store, &id).await;
        drop(turn);
        let id = asked(&ctx.pending_store).await;
        let open = ctx.pending_store.get_request(&id).await.unwrap();
        assert_eq!(open.resource.as_str(), PLAN);
        plan.abort();
        taken_back(&ctx.pending_store, &id).await;
    }

    /// A Runtime that answers over HTTP hears that nobody waits any more. Only
    /// the session that asked can say so.
    #[tokio::test]
    async fn a_program_beside_home_takes_its_request_back() {
        let (store, manager, url, served) = home_beside(|router| router).await;
        let client = reqwest::Client::new();
        let (own, other) = (attach(&url).await, attach(&url).await);
        let cancel = async |id: &str, token: &str| {
            let cancel = client.delete(format!("{url}/api/capability/request/{id}"));
            let answer = cancel.bearer_auth(token).send().await.unwrap();
            answer.status().as_u16()
        };
        let call = || {
            let (url, own) = (url.clone(), own.clone());
            let ceiling = vec![elastos_common::AuthorityBound::from(FILE.to_string())];
            tokio::spawn(async move {
                handle_remote_request(&ask(""), &url, &own, "program", &ceiling, None).await
            })
        };

        let dropped = call();
        let id = asked(&store).await;
        assert_eq!(cancel(&id, &other).await, 403);
        assert_eq!(asked(&store).await, id);
        dropped.abort();
        taken_back(&store, &id).await;
        assert_eq!(cancel(&id, &own).await, 409);
        assert_eq!(cancel("none", &own).await, 404);

        // A yes that comes together with the end of the wait is revoked.
        let held = call();
        let id = asked(&store).await;
        let session = store.get_request(&id).await.unwrap().session_id;
        let token = manager.grant(
            session.as_str(),
            ResourceId::new(FILE),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let yes = store.grant_request(&id, token.clone(), GrantDuration::Session);
        yes.await.expect("the yes comes first");
        held.abort();
        until(async || {
            store
                .get_request(&id)
                .await
                .unwrap()
                .is_denied()
                .then_some(())
        })
        .await;
        assert!(!manager.can_still_validate(&token).await);
        let revoked = cancel_pending_request(&store, &manager, &id, NO_LONGER_WAITING).await;
        assert_eq!(revoked.unwrap(), CancelPendingOutcome::AlreadyTerminal);
        served.abort();
    }

    /// Nobody is asked with a text that no screen can show.
    #[tokio::test]
    async fn a_request_that_is_too_long_asks_nobody() {
        use elastos_runtime::capability::MAX_CAPABILITY_REASON_BYTES;
        let ctx = bridge_context();
        let line = ask(&"r".repeat(MAX_CAPABILITY_REASON_BYTES + 1));
        let here = handle_request(&line, &Some(ctx.clone())).await.unwrap();
        // No Runtime listens there: the program is refused before it calls one.
        let ceiling = vec![elastos_common::AuthorityBound::from(FILE.to_string())];
        let beside = handle_remote_request(&line, "http://127.0.0.1:9", "t", "p", &ceiling, None);
        for answer in [here, beside.await.unwrap()] {
            assert_eq!(answer["id"], 5);
            assert_eq!(answer["response"]["code"], "invalid_request", "{answer}");
        }
        assert!(ctx.pending_store.list_requests().await.is_empty());
    }

    /// The name counts as Home keeps it, with the person's own folder in it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_name_that_grows_too_long_asks_nobody() {
        use crate::resource_bridge::handle_remote_request_with_audit_dir;
        use elastos_runtime::capability::MAX_CAPABILITY_RESOURCE_BYTES;
        let person = "person:local:active";
        let home = tempfile::tempdir().unwrap();
        crate::auth::store_test_human_principal(home.path(), person);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(person.to_string());
        ctx.data_dir = Some(home.path().to_path_buf());
        let start = "localhost://Users/self/";
        let name = "a".repeat(MAX_CAPABILITY_RESOURCE_BYTES - start.len());
        let line = serde_json::json!({"id": 5, "request": {
            "type": "request_capability", "resource": format!("{start}{name}"), "action": "read",
        }})
        .to_string();
        ctx.manifest_capabilities = vec![format!("{start}*").into()];
        let here = handle_request(&line, &Some(ctx.clone())).await.unwrap();
        // No Runtime listens there: the program is refused before it calls one.
        let beside = handle_remote_request_with_audit_dir(
            &line,
            "http://127.0.0.1:9",
            "t",
            "p",
            &ctx.manifest_capabilities,
            Some(person),
            Some(home.path()),
        );
        for answer in [here, beside.await.unwrap()] {
            assert_eq!(answer["response"]["code"], "invalid_request", "{answer}");
        }
        assert!(ctx.pending_store.list_requests().await.is_empty());
    }

    /// An app that asks too much hears that, and not that Inbox is full.
    #[tokio::test]
    async fn an_app_with_too_many_open_requests_hears_that() {
        use elastos_runtime::capability::pending::MAX_PENDING_PER_SESSION;
        let ctx = bridge_context();
        for _ in 0..MAX_PENDING_PER_SESSION {
            request(&ctx).await;
        }
        let answer = handle_request(&ask(""), &Some(ctx)).await.unwrap();
        // No person said no.
        assert_eq!(answer["response"]["code"], "unavailable", "{answer}");
        let many = "Many questions of this app wait in Inbox already. Answer some of them, then try again.";
        assert_eq!(answer["response"]["message"], many);
    }

    #[cfg(unix)]
    async fn wait_with(
        ctx: &BridgeContext,
        token: &CapabilityToken,
        operation: &str,
        body: serde_json::Value,
    ) {
        let request = serde_json::json!({
            "type": "resource_invoke",
            "uri": token.resource().as_str(),
            "operation": operation,
            "token": super::super::encode_bridge_capability_token(token),
            "body": body,
        });
        let answer = super::super::authorize_and_dispatch_resource_invoke(&request, ctx).await;
        assert_eq!(answer["type"], "resource_result", "{answer}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_launch_without_a_door_reads_only_while_its_grant_holds() {
        use crate::api::home_door::{has_no_door, launch_ended, may_do, readers};
        let dir = tempfile::tempdir().unwrap();
        let id = "grant-holds";
        let mut ctx = super::super::tests::plan_wait_bridge_for_test(dir.path(), "bob", id, id);
        assert!(has_no_door(dir.path()));
        let inbox = "elastos://messaging/inbox/next_event";
        let answer = crate::principal_did::right_to_answer("chess.example");
        ctx.manifest_capabilities = vec![inbox.to_string().into(), answer.clone().into()];
        let manager = ctx.capability_manager.clone();
        let give = |right: &str, uses: Option<u32>, expiry: Option<SecureTimestamp>| {
            manager.grant(
                id,
                ResourceId::new(right),
                Action::Message,
                TokenConstraints::new(0, false, None, uses),
                expiry,
            )
        };
        let reads = || readers().contains(&id.to_string());
        let event = serde_json::json!({});
        let next = serde_json::json!({"service": "chess.example"});

        let token = give(inbox, None, None);
        wait_with(&ctx, &token, "next_event", event.clone()).await;
        assert!(reads());
        manager.revoke(*token.id(), "test").await.unwrap();
        assert!(!reads(), "a withdrawn grant");

        let token = give(&answer, None, None);
        wait_with(&ctx, &token, "next", next.clone()).await;
        assert!(may_do(id, &answer));
        manager.revoke(*token.id(), "test").await.unwrap();
        assert!(!may_do(id, &answer), "a withdrawn grant to answer");

        let expiry = SecureTimestamp::after_secs(5);
        let token = give(inbox, None, Some(expiry));
        wait_with(&ctx, &token, "next_event", event.clone()).await;
        assert!(reads());
        until(async || expiry.is_expired().then_some(())).await;
        assert!(!reads(), "an expired grant");

        let token = give(inbox, Some(1), None);
        wait_with(&ctx, &token, "next_event", event.clone()).await;
        assert!(reads(), "a grant for one call that was used");
        manager.revoke(*token.id(), "test").await.unwrap();
        assert!(!reads(), "a withdrawn grant for one call");

        let token = give(inbox, None, None);
        wait_with(&ctx, &token, "next_event", event).await;
        assert!(reads());
        manager.revoke_all("test").unwrap();
        assert!(!reads(), "all grants withdrawn");
        launch_ended(id);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_grant_does_not_stand_while_the_list_of_withdrawn_grants_is_written() {
        use crate::api::home_door::{launch_ended, may_do, readers};
        use elastos_runtime::capability::CapabilityStore;
        use futures_util::FutureExt;
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("grants");
        let id = "grant-busy";
        let mut ctx = super::super::tests::plan_wait_bridge_for_test(dir.path(), "bob", id, id);
        let store = Arc::new(CapabilityStore::with_persistence(&saved).await.unwrap());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            ctx.capability_manager.audit_log().clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        ctx.capability_manager = manager.clone();
        let inbox = "elastos://messaging/inbox/next_event";
        let answer = crate::principal_did::right_to_answer("chess.example");
        ctx.manifest_capabilities = vec![inbox.to_string().into(), answer.clone().into()];
        let give = |right: &str| {
            let constraints = TokenConstraints::default();
            manager.grant(
                id,
                ResourceId::new(right),
                Action::Message,
                constraints,
                None,
            )
        };
        let stands = || (readers().contains(&id.to_string()), may_do(id, &answer));

        let token = give(inbox);
        wait_with(&ctx, &token, "next_event", serde_json::json!({})).await;
        let next = serde_json::json!({"service": "chess.example"});
        wait_with(&ctx, &give(&answer), "next", next).await;
        assert_eq!(stands(), (true, true));

        // Another grant is withdrawn, and its save waits for the folder.
        let held = std::fs::File::open(&saved).unwrap();
        held.try_lock().unwrap();
        let other = *give(inbox).id();
        let writer = std::thread::spawn(move || {
            futures_lite::future::block_on(manager.revoke(other, "test"))
        });
        until(async || {
            store
                .is_token_revoked(token.id())
                .now_or_never()
                .is_none()
                .then_some(())
        })
        .await;
        let during = stands();
        drop(held);
        writer.join().unwrap().unwrap();

        assert_eq!(during, (false, false), "while the list is written");
        assert_eq!(stands(), (true, true), "once the list is free again");
        launch_ended(id);
    }
}
