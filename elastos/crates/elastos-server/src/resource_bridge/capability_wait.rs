//! Waiting for the owner's answer to a permission request. When the wait ends
//! without one, because the time is over or the call was dropped, the request is
//! taken back: it leaves the Inbox, and a yes given at that moment is revoked.

use std::future::Future;
use std::sync::{atomic::Ordering, Arc};
use std::time::Duration;

use elastos_runtime::capability::{pending::PendingRequestStore, CapabilityManager, ResourceId};
use tokio::sync::{Mutex, MutexGuard};

use super::ActivationStopFlag;
use crate::api::handlers::capability::{
    cancel_pending_request, plan_submit_reuses_its_card, NO_LONGER_WAITING,
};

const REMOTE_CANCEL_TIMEOUT: Duration = Duration::from_secs(2);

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

    /// This call stops waiting, and the request is taken back: not while
    /// another call waits for it, nor after one received the answer.
    fn leave<F: Future<Output = ()>>(&mut self, take_back: F) -> impl Future<Output = ()> {
        let (request, shared) = (self.request.take(), self.shared);
        async move {
            let Some(request) = request else {
                return;
            };
            let mut turn = None;
            if shared {
                let waiting = turn.insert(WAITING.lock().await);
                let Some(own) = waiting.iter().position(|other| *other == request) else {
                    return;
                };
                waiting.swap_remove(own);
                if waiting.contains(&request) {
                    return;
                }
            }
            take_back.await;
        }
    }
}

/// One wait for a request of this Runtime. Dropping it takes the request back,
/// unless the owner's answer was received or another call waits for it.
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
    fn leave(&mut self) -> impl Future<Output = ()> + Send + 'static {
        let (store, manager) = (self.store.clone(), self.capability_manager.clone());
        let request_id = self.request_id.clone();
        let stop = self.stop.as_ref();
        let app_ends = stop.is_some_and(|stop| stop.requested.load(Ordering::Acquire));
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

    pub(super) async fn cancel_on_timeout(mut self) {
        // A task of its own: the call that waits here can still be dropped.
        let _ = tokio::spawn(self.leave()).await;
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

    fn leave(&mut self) -> impl Future<Output = ()> + Send + 'static {
        let (client, cancel_url) = (self.client.clone(), self.cancel_url.clone());
        let client_token = self.client_token.clone();
        self.wait
            .leave(dispatch_remote_cancel(client, cancel_url, client_token))
    }

    pub(super) async fn cancel_on_timeout(mut self) {
        let _ = tokio::spawn(self.leave()).await;
    }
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

    /// The app hears that its time is over, and the owner is not asked any more.
    #[tokio::test(start_paused = true)]
    async fn a_request_leaves_the_inbox_when_its_app_stops_waiting() {
        let ctx = bridge_context();
        let answer = handle_request(&ask(""), &Some(ctx.clone())).await.unwrap();
        assert_eq!(answer["response"]["code"], "timeout", "{answer}");
        assert!(ctx.pending_store.list_pending().await.is_empty());
        let id = ctx.pending_store.list_requests().await[0].id.to_string();
        taken_back(&ctx.pending_store, &id).await;
        let (_, stored) = grant(&ctx, &id).await;
        assert!(stored.is_err(), "a later yes gives nothing");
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
                waiting.cancel_on_timeout().await;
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
        waiting.cancel_on_timeout().await;
        assert_eq!(ctx.pending_store.list_pending().await.len(), 1);
    }

    /// A repeated plan submit waits for the card that is there. The card stays
    /// for as long as one of them waits.
    #[tokio::test]
    async fn a_request_stays_while_another_call_waits_for_it() {
        let ctx = bridge_context();
        let id = request(&ctx).await;
        let (first, second) = (wait(&ctx, &id).await, wait(&ctx, &id).await);
        first.cancel_on_timeout().await;
        assert_eq!(ctx.pending_store.list_pending().await.len(), 1);
        second.cancel_on_timeout().await;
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
        second.cancel_on_timeout().await;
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

        let (mut first, second) = (wait("received").await, wait("received").await);
        first.disarm().await;
        second.cancel_on_timeout().await;
        let (first, second) = (wait("open").await, wait("open").await);
        first.cancel_on_timeout().await;
        assert!(taken_back.try_recv().is_err());
        second.cancel_on_timeout().await;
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
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::api::server::tests::server_config(&dir).await;
        config.attach_secret = Some("attach-fixture".into());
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
        assert_eq!(answer["response"]["code"], "denied", "{answer}");
        let many = "Too many pending requests for this session";
        assert_eq!(answer["response"]["message"], many);
    }
}
