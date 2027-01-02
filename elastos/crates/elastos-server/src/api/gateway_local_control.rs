use std::path::Path;
use std::sync::Arc;

use axum::{
    extract::State,
    http::StatusCode,
    middleware as axum_middleware,
    routing::{get, post},
    Json, Router,
};
use elastos_runtime::primitives::audit::AuditLog;
use elastos_runtime::provider::ProviderRegistry;
use elastos_runtime::session::SessionRegistry;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};

use super::{handlers, middleware, routes};

#[derive(Clone)]
struct GatewayPeerControlState {
    registry: Arc<ProviderRegistry>,
}

pub(crate) struct GatewayLocalControl {
    shutdown: Option<oneshot::Sender<()>>,
    key_tasks: watch::Sender<()>,
    task: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
    _coords: crate::runtime_control::GatewayRuntimeCoordsGuard,
    _browser_operators: Arc<super::gateway::BrowserOperatorService>,
    #[cfg(unix)]
    _home_door: super::home_door::HostedHome,
}

#[cfg(all(test, unix))]
pub(crate) async fn start_gateway_local_control(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
) -> anyhow::Result<GatewayLocalControl> {
    start_gateway_local_control_with_home_url(data_dir, registry, None, String::new(), None).await
}

pub(crate) async fn start_gateway_local_control_with_home_url(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    gateway: Option<super::gateway::GatewayState>,
    home_url: String,
    carrier: Option<iroh::Endpoint>,
) -> anyhow::Result<GatewayLocalControl> {
    // Resolve fallible release identity before opening listeners or spawning tasks.
    let binary_sha256 = crate::running_executable::RunningExecutable::current()?.sha256;
    let mut secret = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *secret)
        .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
    let mut attach_secret = zeroize::Zeroizing::new(hex::encode(secret.as_slice()));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let session_registry = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let browser_operators =
        super::gateway::register_browser_operator_sessions(data_dir, session_registry.clone());
    #[cfg(unix)]
    let rights = crate::home_access_router(registry.clone(), data_dir.into(), &attach_secret);
    #[cfg(unix)]
    let home_door = {
        let contacts = gateway
            .as_ref()
            .and_then(|state| state.collaboration_discovery_service.clone());
        super::home_door::host(data_dir, registry.clone())
            .with_contacts(contacts)
            .with_gateway(gateway)
    };
    #[cfg(not(unix))]
    drop(gateway);
    let (app, key_tasks) = gateway_local_control_router(
        data_dir,
        registry,
        session_registry,
        &attach_secret,
        carrier,
    );
    #[cfg(unix)]
    let app = app.merge(rights);
    let (shutdown, shutdown_rx) = oneshot::channel();
    let serve = async move {
        let connections = axum_server::Handle::new();
        let server = axum_server::Server::<std::net::SocketAddr>::from_listener(listener)
            .handle(connections.clone())
            .serve(app.into_make_service());
        tokio::pin!(server);
        let result = tokio::select! {
            result = &mut server => result,
            _ = shutdown_rx => {
                connections.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
                (&mut server).await
            }
        };
        connections.shutdown();
        while connections.connection_count() != 0 {
            tokio::task::yield_now().await;
        }
        result
    };

    let coords = crate::runtime_control::RuntimeCoords {
        api_url: format!("http://{address}"),
        attach_secret: std::mem::take(&mut *attach_secret),
        pid: std::process::id(),
        runtime_kind: crate::runtime_control::RUNTIME_KIND_GATEWAY.to_string(),
        binary_sha256,
        policy_sha256: String::new(),
        dependency_sha256: String::new(),
        generation: std::env::var("ELASTOS_UPDATE_GENERATION").unwrap_or_default(),
        process_start: crate::update_controller::child::process_start(std::process::id())
            .unwrap_or_default(),
        home_url,
    };
    // The listener is bound. Start accepting commands only after publication
    // succeeds, so a failed start cannot leave a worker to drain.
    let coords_guard = crate::runtime_control::publish_gateway_runtime_coords(data_dir, coords)?;
    let task = tokio::spawn(serve);

    Ok(GatewayLocalControl {
        shutdown: Some(shutdown),
        key_tasks,
        task: Some(task),
        _coords: coords_guard,
        _browser_operators: browser_operators,
        #[cfg(unix)]
        _home_door: home_door,
    })
}

impl GatewayLocalControl {
    #[cfg(all(test, unix))]
    pub(crate) async fn shutdown(mut self) -> anyhow::Result<()> {
        self.drain().await
    }

    pub(crate) async fn drain(&mut self) -> anyhow::Result<()> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        // The listener owns the router until its 2 s HTTP drain ends. A queued
        // or running command keeps its own receiver even after disconnect.
        // Wait without the Home lock, including when the listener failed.
        self.key_tasks.closed().await;
        if let Some(task) = self.task.take() {
            task.await??;
        }
        Ok(())
    }
}

impl Drop for GatewayLocalControl {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// The shared attach handler compares Strings. Give it only verifiers, so
// cloning Axum state never copies the random 256-bit attach credential.
fn attach_verifier(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(secret.as_bytes()))
}

pub(super) fn attach_router(
    data_dir: Option<std::path::PathBuf>,
    session_registry: Arc<SessionRegistry>,
    secret: &str,
    shells: handlers::attach::AttachShells,
) -> Router {
    use handlers::attach::{attach, AttachRequest, AttachState};
    Router::new()
        .route(
            "/api/auth/attach",
            post(
                |state: State<AttachState>, Json(mut body): Json<AttachRequest>| async move {
                    let supplied = zeroize::Zeroizing::new(std::mem::take(&mut body.secret));
                    body.secret = attach_verifier(&supplied);
                    drop(supplied);
                    attach(state, Json(body)).await
                },
            ),
        )
        .with_state(AttachState {
            data_dir,
            session_registry,
            secret: attach_verifier(secret),
            shells,
        })
}

fn gateway_local_control_router(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    session_registry: Arc<SessionRegistry>,
    attach_secret: &str,
    carrier: Option<iroh::Endpoint>,
) -> (Router, watch::Sender<()>) {
    let attach = attach_router(
        Some(data_dir.into()),
        session_registry.clone(),
        attach_secret,
        handlers::attach::AttachShells::default(),
    );
    let community_status =
        routes::community_status_router(Some(registry.clone()), session_registry.clone());
    let peer = Router::new()
        .merge(routes::custody_share_probe_router(Some(
            data_dir.to_path_buf(),
        )))
        .route("/api/provider/peer/get_ticket", post(peer_get_ticket))
        .with_state(GatewayPeerControlState {
            registry: registry.clone(),
        });
    let parts_registry = registry.clone();
    let (keys, key_tasks) = home_key_router(data_dir.to_owned(), Some(registry), true);
    let catalog = Router::new()
        .route(crate::app_catalog_sync::REFRESH_PATH, post(refresh_catalog))
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .with_state((data_dir.to_owned(), carrier));
    let peer = peer
        .merge(keys)
        .merge(catalog)
        .merge(crate::speed::router(data_dir))
        .merge(crate::abilities::local_route(
            data_dir.into(),
            parts_registry,
        ));
    let peer = peer
        .layer(axum_middleware::from_fn(middleware::shell_only_middleware))
        .layer(axum_middleware::from_fn_with_state(
            middleware::ApiState { session_registry },
            middleware::auth_middleware,
        ));
    let app = Router::new()
        .route("/api/health", get(routes::health))
        .merge(community_status)
        .merge(attach)
        .merge(peer);
    (app, key_tasks)
}

const OWNER_SIGNS: &str = say!("server.approve_this_command_with_the_owners_passkey");

type HomeKeyRoute = (
    std::path::PathBuf,
    Option<Arc<ProviderRegistry>>,
    bool,
    watch::Receiver<()>,
);

/// Shell route for this process's Home key. The caller supplies no path.
/// `owner_signs` belongs to a Home with pages: once it has an owner, only the
/// signed routes under `/api/auth/home` change its keys.
pub(crate) fn home_key_router(
    data_dir: std::path::PathBuf,
    registry: Option<Arc<ProviderRegistry>>,
    owner_signs: bool,
) -> (Router, watch::Sender<()>) {
    let (tasks, active) = watch::channel(());
    let router = Router::new().route("/api/security/:action", post(home_security));
    #[cfg(unix)]
    let router = router.route(crate::home_secrets::PATH, post(signing_key));
    let router = router
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .with_state((data_dir, registry, owner_signs, active));
    (router, tasks)
}

/// A command of this account opens or seals one signing key while Home is open.
#[cfg(unix)]
async fn signing_key(
    State((dir, ..)): State<HomeKeyRoute>,
    Json(request): Json<crate::home_secrets::Request>,
) -> Result<Json<crate::home_secrets::Answer>, (StatusCode, String)> {
    let answer = move || crate::home_secrets::answer_command(&dir, &request);
    let refused = |error: anyhow::Error| {
        let status = match error.is::<crate::home_key_custody::HomeLockedError>() {
            true => StatusCode::LOCKED,
            false => StatusCode::UNPROCESSABLE_ENTITY,
        };
        (status, error.to_string())
    };
    tokio::task::spawn_blocking(answer)
        .await
        .unwrap_or_else(|error| Err(error.into()))
        .map(Json)
        .map_err(refused)
}

#[cfg(test)]
thread_local! {
    /// Set when a command was handed to a worker, for a test on one thread.
    static HANDED_OVER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

async fn home_security(
    State((dir, registry, owner_signs, active)): State<HomeKeyRoute>,
    axum::extract::Path(action): axum::extract::Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<LocalHomeState>, (StatusCode, String)> {
    let cancel = crate::home_key_custody::CancellationFlag::new();
    let _cancel_on_drop = crate::home_key_custody::CancelOnDrop(cancel.clone());
    let phrase = zeroize::Zeroizing::new(Vec::<u8>::from(body));
    let home = dir.clone();
    // The same gate and capacity as the signed owner routes.
    #[cfg(unix)]
    let gate = crate::wallet_key_custody::operation(&dir)
        .lock_owned()
        .await;
    #[cfg(unix)]
    let permit = crate::wallet_key_custody::KDF.acquire().await;
    let work = tokio::task::spawn_blocking(move || {
        let _active = active;
        if owner_signs
            && action != "status"
            && super::auth_gateway::owner_setup_completed(&dir).unwrap_or(true)
        {
            return Err((StatusCode::FORBIDDEN, OWNER_SIGNS.to_string()));
        }
        #[cfg(unix)]
        {
            let _held = (gate, permit);
            change_home_and_wallet(dir, registry.as_deref(), action, phrase, &cancel)
        }
        #[cfg(not(unix))]
        {
            drop(registry);
            home_security_command(dir, action, phrase, Some(&cancel))
        }
    });
    #[cfg(test)]
    HANDED_OVER.set(true);
    work.await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                say!("server.home_could_not_finish_the_security_command").to_string(),
            )
        })?
        .map(|open| {
            #[cfg(unix)]
            let wallet_closed = open
                .then(|| crate::wallet_key_custody::closed_reason(&home))
                .flatten()
                .map(str::to_owned);
            #[cfg(unix)]
            let lock_unfinished = crate::api::home_lock_gateway::unfinished_lock(&home);
            #[cfg(not(unix))]
            let (wallet_closed, lock_unfinished) = {
                drop(home);
                (None, None)
            };
            Json(LocalHomeState {
                open,
                wallet_closed,
                lock_unfinished,
            })
        })
}

/// What a local command reads back. An open Home can have a closed wallet.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct LocalHomeState {
    pub(crate) open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) wallet_closed: Option<String>,
    /// Home is locked and has not confirmed yet that everything stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lock_unfinished: Option<String>,
}

/// Local commands move the wallet with the Home. A wallet that does not take
/// its key stays closed, and lock succeeds only when it let go of it.
#[cfg(unix)]
fn change_home_and_wallet(
    dir: std::path::PathBuf,
    registry: Option<&ProviderRegistry>,
    action: String,
    phrase: zeroize::Zeroizing<Vec<u8>>,
    cancel: &crate::home_key_custody::CancellationFlag,
) -> Result<bool, (StatusCode, String)> {
    use crate::wallet_key_custody as wallet;
    let auth = super::gateway::home_launch_auth_data_dir(&dir);
    let conflict = |error: anyhow::Error| (StatusCode::CONFLICT, error.to_string());
    if action == "lock" && phrase.is_empty() {
        if wallet::has_existing_key(&dir) && !wallet::passphrase_set(&dir) {
            let refusal = crate::api::home_lock_gateway::NO_PASSPHRASE;
            return Err((StatusCode::UNPROCESSABLE_ENTITY, refusal.into()));
        }
        wallet::lock_under_gate(&dir, &auth, registry, None, "operator locked home")
            .map_err(conflict)?;
        return Ok(false);
    }
    let wrap = action == "wrap-keys";
    let changes = wrap || action == "unlock";
    // No update starts until both keys have moved.
    let accepted = if wrap {
        let accepted = crate::update_controller::accepted_installation(&dir).map_err(conflict)?;
        wallet::require_wallet(&dir, registry).map_err(conflict)?;
        Some(accepted)
    } else {
        None
    };
    let open = home_security_command(dir.clone(), action, phrase, Some(cancel))?;
    if changes && open {
        let (held, who) = (accepted.is_some(), "operator unlocked home");
        let delivered =
            wallet::deliver_under_gate(&dir, &auth, registry, held, who).and_then(|()| {
                anyhow::ensure!(!cancel.is_cancelled(), "Home unlock was cancelled");
                // The passphrase is set, but a key without it can still be on disk.
                match wallet::closed_reason(&dir).filter(|_| wrap) {
                    Some(reason) => anyhow::bail!(reason),
                    None => Ok(()),
                }
            });
        if let Err(error) = delivered {
            wallet::lock_under_gate(&dir, &auth, registry, None, "Home unlock rolled back")
                .map_err(conflict)?;
            return Err(conflict(error));
        }
        wallet::unfinished_lock_is_over(&dir);
    }
    Ok(open)
}

pub(crate) fn home_security_command(
    dir: std::path::PathBuf,
    action: String,
    phrase: zeroize::Zeroizing<Vec<u8>>,
    cancel: Option<&crate::home_key_custody::CancellationFlag>,
) -> Result<bool, (StatusCode, String)> {
    #[cfg(unix)]
    use crate::home_key_custody::HomeKeyState;
    use crate::home_key_custody::{HomePassphrase, PASSPHRASE_UNLOCK_DISABLED};
    use crate::HomeKeyVault;
    match action.as_str() {
        "status" if phrase.is_empty() => {}
        "unlock" | "wrap-keys" => {
            let text = std::str::from_utf8(&phrase).map_err(|_| {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    say!("server.home_passphrase_must_be_utf_8").to_string(),
                )
            })?;
            let parsed = HomePassphrase::from_exact(text)
                .map_err(|error| (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))?;
            #[cfg(not(unix))]
            let result = {
                let _ = (parsed, cancel);
                Err::<(), _>(anyhow::anyhow!("Home key custody runs on Unix"))
            };
            #[cfg(unix)]
            let result = if action == "unlock" {
                HomePassphrase::from_exact(text)
                    .and_then(|first| HomeKeyVault::finish_stopped_protection(&dir, first, cancel))
                    .and_then(|()| HomeKeyVault::unlock_existing(&dir, parsed, cancel))
            } else {
                HomeKeyVault::wrap_keys(&dir, parsed, cancel)
            };
            if let Err(error) = result {
                tracing::warn!(%error, "Home archive unlock failed");
                let text = error.to_string();
                let status = if text.contains(PASSPHRASE_UNLOCK_DISABLED) {
                    StatusCode::NOT_IMPLEMENTED
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                };
                return Err((status, text));
            }
        }
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                say!("server.unknown_security_command").to_string(),
            ));
        }
    }
    #[cfg(not(unix))]
    return Err((StatusCode::CONFLICT, "unsupported on this platform".into()));
    #[cfg(unix)]
    match HomeKeyVault::inspect(&dir) {
        Ok(HomeKeyState::Unlocked(_)) => Ok(true),
        Ok(HomeKeyState::LockedWrapped(summary)) => {
            let _ = summary.path;
            Ok(false)
        }
        Ok(HomeKeyState::NoPassphrase(_) | HomeKeyState::Kept { .. }) => Ok(true),
        Ok(HomeKeyState::FreshUninitialized) => Ok(false),
        Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => Ok(false),
        Err(error) => Err((StatusCode::CONFLICT, error.to_string())),
    }
}

/// `elastos catalog refresh` while this Home runs. The command shows the reason.
async fn refresh_catalog(
    State((dir, carrier)): State<(std::path::PathBuf, Option<iroh::Endpoint>)>,
    Json(request): Json<super::gateway::CatalogRefreshRequest>,
) -> Result<Json<u64>, (StatusCode, String)> {
    let refresh = super::gateway::refresh_catalog(&dir, carrier.as_ref(), &request);
    let refused = |error| (StatusCode::BAD_GATEWAY, format!("{error:#}"));
    refresh.await.map(Json).map_err(refused)
}

async fn peer_get_ticket(
    State(state): State<GatewayPeerControlState>,
    body: String,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| (StatusCode::BAD_REQUEST, "invalid request body".to_string()))?;
    if value.as_object().is_none_or(|object| !object.is_empty()) {
        return Err((
            StatusCode::BAD_REQUEST,
            "get_ticket accepts only an empty object".to_string(),
        ));
    }
    state
        .registry
        .send_raw("peer", &serde_json::json!({"op": "get_ticket"}))
        .await
        .map(Json)
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "local Carrier Provider get_ticket failed".to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn security_command(
        dir: std::path::PathBuf,
        action: String,
        phrase: zeroize::Zeroizing<String>,
    ) -> Result<bool, (StatusCode, String)> {
        home_security_command(
            dir,
            action,
            zeroize::Zeroizing::new(phrase.as_bytes().to_vec()),
            None,
        )
    }
    #[cfg(unix)]
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    #[cfg(unix)]
    use std::sync::Mutex;

    #[tokio::test]
    async fn router_accepts_only_the_original_attach_secret() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let secret = zeroize::Zeroizing::new("fixture-secret".to_owned());
        let verifier = attach_verifier(&secret);
        assert_ne!(verifier, *secret);
        let router = attach_router(
            None,
            Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
            &secret,
            Default::default(),
        );
        drop(secret);
        for (input, status) in [
            (verifier.as_str(), StatusCode::FORBIDDEN),
            ("wrong", StatusCode::FORBIDDEN),
            ("fixture-secret", StatusCode::OK),
        ] {
            let request = Request::post("/api/auth/attach")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"secret":input}).to_string()))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                status
            );
        }
    }

    #[tokio::test]
    async fn security_body_limit_rejects_one_extra_byte_before_dispatch() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let (router, _) = home_key_router(home.path().into(), None, false);
        for (size, expected) in [
            (4096, StatusCode::BAD_REQUEST),
            (4097, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let request = Request::post("/api/security/status")
                .body(Body::from(vec![b'x'; size]))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                expected
            );
        }
        assert_eq!(home.path().read_dir().unwrap().count(), 0);
    }

    #[tokio::test]
    async fn only_the_owners_own_session_asks_another_home_about_parts() {
        use axum::{body::Body, http::Request};
        use elastos_runtime::session::SessionType;
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let app = sessions.create_session(SessionType::Capsule, None).await;
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let registry = Arc::new(ProviderRegistry::new());
        let (router, _) =
            gateway_local_control_router(home.path(), registry, sessions, "secret", None);
        let asked = serde_json::json!({"home": "did:key:z", "question": {"op": "describe"}});
        for (token, status) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some("wrong".to_string()), StatusCode::UNAUTHORIZED),
            (Some(app.token.to_string()), StatusCode::FORBIDDEN),
            // The owner's session gets through, and the switch is off.
            (Some(shell.token.to_string()), StatusCode::NOT_FOUND),
        ] {
            let mut request = Request::post("/api/abilities/elsewhere");
            if let Some(token) = &token {
                request = request.header("Authorization", format!("Bearer {token}"));
            }
            let request = request.header("content-type", "application/json");
            let request = request.body(Body::from(asked.to_string())).unwrap();
            let answer = router.clone().oneshot(request).await.unwrap();
            assert_eq!(answer.status(), status, "{token:?}");
        }
    }

    #[test]
    fn passphrase_cap_counts_characters() {
        let phrase = "🌱".repeat(128);
        assert_eq!(
            crate::HomePassphrase::from_exact(&phrase).unwrap().as_str(),
            phrase
        );
        assert_eq!(
            crate::HomePassphrase::from_exact(&(phrase + "x"))
                .err()
                .unwrap()
                .to_string(),
            "Use 12 to 128 characters"
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn unsupported_custody_refuses_before_writing_home() {
        let home = tempfile::tempdir().unwrap();
        for action in ["unlock", "wrap-keys"] {
            let error = home_security_command(
                home.path().into(),
                action.into(),
                zeroize::Zeroizing::new(b"twelve chars".to_vec()),
                None,
            )
            .unwrap_err();
            assert_eq!(error.0, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error.1, "Home key custody runs on Unix");
        }
        assert!(!crate::HomeKeyVault::is_unlocked(home.path()));
        assert_eq!(home.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn malformed_passphrase_refuses_before_opening_home() {
        let home = tempfile::tempdir().unwrap();
        for action in ["unlock", "wrap-keys"] {
            let error = home_security_command(
                home.path().to_owned(),
                action.into(),
                zeroize::Zeroizing::new(vec![0xff; 12]),
                None,
            )
            .unwrap_err();
            assert_eq!(error.0, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error.1, "Home passphrase must be UTF-8");
            assert!(!crate::HomeKeyVault::is_unlocked(home.path()));
            assert_eq!(home.path().read_dir().unwrap().count(), 0);
        }
    }

    #[cfg(unix)]
    struct TicketProvider {
        requests: Mutex<Vec<serde_json::Value>>,
        ticket: String,
        node_id: String,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for TicketProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".to_string()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["elastos"]
        }

        fn name(&self) -> &'static str {
            "gateway-ticket-test"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().unwrap().push(request.clone());
            Ok(serde_json::json!({
                "status": "ok",
                "data": {
                    "ticket": self.ticket,
                    "node_id": self.node_id
                }
            }))
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn local_share_probe_requires_shell_and_a_live_matching_provider_key() {
        use axum::{body::Body, http::Request};
        use elastos_runtime::session::SessionType;
        use tower::ServiceExt as _;

        let temp = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = temp.path().join("data");
        crate::protected_content_config::tests::owner_only_dir(&data_dir);
        crate::host_trust::seed_wci_host_for_test(&data_dir);
        crate::custody_pool_setup::tests::write_included_node(&data_dir, "Home", "Paris");
        let key = format!(
            "0x{}",
            hex::encode(
                ed25519_dalek::SigningKey::from_bytes(&[0x5a; 32])
                    .verifying_key()
                    .as_bytes()
            )
        );
        // The box lets a program write beside itself only in the temporary folder.
        let scripts = tempfile::tempdir().unwrap();
        let (binary, _, _) =
            crate::protected_content_runtime::tests::write_mock_custody_provider_with_status(
                scripts.path(),
                &crate::protected_content_runtime::tests::custody_status_with_roots(&key),
            );
        let registry = Arc::new(ProviderRegistry::new());
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let capsule = sessions.create_session(SessionType::Capsule, None).await;
        let (app, _key_tasks) =
            gateway_local_control_router(&data_dir, registry.clone(), sessions, "test", None);
        let probe = |key: &str, token: &str| {
            app.clone().oneshot(
                Request::builder()
                    .uri(format!("/api/custody/local-share/{key}"))
                    .header("Authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        assert_eq!(
            probe(&key, &shell.token).await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        crate::protected_content_runtime::register_custody_provider(&registry, &binary, &data_dir)
            .await
            .unwrap();
        assert_eq!(
            probe(&key, &shell.token).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            probe("different", &shell.token).await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            probe(&key, &capsule.token).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        registry
            .unregister_runtime_provider_target("custody")
            .await
            .unwrap();
        assert_eq!(
            probe(&key, &shell.token).await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn gateway_coordinate_is_exact_private_narrow_and_cleaned_up() {
        let temp = tempfile::tempdir().unwrap();
        let id = iroh::SecretKey::from_bytes(&[247; 32]).public();
        let encode = |addr: iroh::EndpointAddr| {
            data_encoding::BASE32_NOPAD
                .encode(
                    &serde_json::to_vec(&serde_json::json!({"topic": null, "endpoints": [addr]}))
                        .unwrap(),
                )
                .to_ascii_lowercase()
        };
        // With the meeting point off, exported bootstrap data retains the
        // local provider's address so LAN and routed peers can still connect.
        let local_ticket =
            encode(iroh::EndpointAddr::new(id).with_ip_addr("127.0.0.1:0".parse().unwrap()));
        let exported_ticket = local_ticket.clone();
        let provider = Arc::new(TicketProvider {
            requests: Mutex::new(Vec::new()),
            ticket: local_ticket,
            node_id: id.to_string(),
        });
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("peer", provider.clone())
            .await
            .unwrap();

        let control = start_gateway_local_control(temp.path(), registry)
            .await
            .unwrap();
        let coordinate_path = crate::runtime_control::gateway_runtime_coord_path(temp.path());
        let coords = crate::runtime_control::read_attachable_runtime_coords(
            temp.path(),
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .unwrap();
        assert!(coords.is_gateway_runtime());
        assert_eq!(coords.pid, std::process::id());
        assert!(coords.api_url.starts_with("http://127.0.0.1:"));
        assert!(!coords.attach_secret.is_empty());
        assert_eq!(
            coords.binary_sha256,
            crate::runtime_control::sha256_file(&std::env::current_exe().unwrap()).unwrap()
        );
        assert!(coords.home_url.is_empty());
        assert!(crate::runtime_control::read_attachable_runtime_coords(
            temp.path(),
            crate::runtime_control::AttachableRuntimeKind::Operator,
        )
        .await
        .is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&coordinate_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        let (ticket, node_id) = crate::operator_control::fetch_local_carrier_bootstrap(
            temp.path(),
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .unwrap();
        assert_eq!(ticket, exported_ticket);
        assert_eq!(node_id, id.to_string());
        assert_eq!(
            provider.requests.lock().unwrap().as_slice(),
            &[serde_json::json!({"op": "get_ticket"})]
        );

        let mut operator_coords = coords.clone();
        operator_coords.runtime_kind = crate::runtime_control::RUNTIME_KIND_OPERATOR.to_string();
        crate::runtime_control::write_runtime_coords(
            &crate::runtime_control::runtime_coord_path(temp.path()),
            &operator_coords,
        )
        .unwrap();
        assert_eq!(
            crate::operator_control::fetch_local_carrier_bootstrap(
                temp.path(),
                crate::runtime_control::AttachableRuntimeKind::Operator,
            )
            .await
            .unwrap(),
            (exported_ticket, id.to_string())
        );

        let client = reqwest::Client::new();
        let attach = client
            .post(format!("{}/api/auth/attach", coords.api_url))
            .json(&serde_json::json!({
                "secret": coords.attach_secret,
                "scope": "shell"
            }))
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let token = attach["token"].as_str().unwrap();
        assert!(!token.is_empty());
        assert_eq!(attach["session_type"], "shell");
        let response = client
            .post(format!("{}/api/provider/peer/list_peers", coords.api_url))
            .bearer_auth(token)
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(provider.requests.lock().unwrap().len(), 2);

        for forbidden in ["identity", "device.key", "wallet", "chat", "room"] {
            assert!(!temp.path().join(forbidden).exists());
        }
        control.shutdown().await.unwrap();
        assert!(!coordinate_path.exists());
    }
    /// `keys publisher`, `capsule sign` and the like ask an open Home for the
    /// key, and a program that runs an app asks every two seconds whether Home is
    /// open. Home keeps every session that nobody ends.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_command_that_asks_home_leaves_no_session() {
        use crate::home_secrets::{ask_running_home, Request};
        use crate::runtime_control as control;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        elastos_identity::load_or_create_did(&dir).unwrap();
        let phrase = crate::HomePassphrase::from_exact("test Home passphrase").unwrap();
        crate::HomeKeyVault::unlock_with_kek(&dir, phrase).unwrap();
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let (app, _tasks) = gateway_local_control_router(
            &dir,
            Arc::new(ProviderRegistry::new()),
            sessions.clone(),
            "attach-secret",
            None,
        );
        // A Home that is ending can fail at the question itself, after it opened the session for it.
        let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fails = failing.clone();
        let app = app.layer(axum_middleware::from_fn(
            move |request: axum::extract::Request, next: axum_middleware::Next| {
                let asked = request.uri().path() == "/api/security/status";
                let fail = asked && fails.load(std::sync::atomic::Ordering::SeqCst);
                async move {
                    match fail {
                        true => axum::response::IntoResponse::into_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                        ),
                        false => next.run(request).await,
                    }
                }
            },
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let coords = crate::runtime_control::RuntimeCoords {
            api_url: format!("http://{}", listener.local_addr().unwrap()),
            attach_secret: "attach-secret".into(),
            pid: std::process::id(),
            runtime_kind: crate::runtime_control::RUNTIME_KIND_GATEWAY.into(),
            binary_sha256: crate::running_executable::RunningExecutable::current()
                .unwrap()
                .sha256,
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: crate::update_controller::child::process_start(std::process::id())
                .unwrap_or_default(),
            home_url: String::new(),
        };
        let _coords = crate::runtime_control::publish_gateway_runtime_coords(&dir, coords).unwrap();
        let home = tokio::spawn(async move { axum::serve(listener, app).await });
        for _ in 0..2 {
            let from = dir.clone();
            let ask = move || ask_running_home(&from, &Request::default());
            let answer = tokio::task::spawn_blocking(ask).await.unwrap().unwrap();
            assert!(answer.is_some(), "Home is open and answers");
            assert_eq!(sessions.session_count().await, 0, "after the signing key");
            let coords = control::running_home(&dir).await.unwrap();
            assert_eq!(sessions.session_count().await, 0, "after the look for Home");
            assert!(control::ask_whether_home_is_open(&coords).await.unwrap());
            assert_eq!(sessions.session_count().await, 0, "after the question");
        }
        crate::HomeKeyVault::lock(&dir);
        let start = control::refuse_start_while_home_is_locked(&dir).await;
        assert!(start.unwrap_err().to_string().starts_with("Home is locked"));
        assert_eq!(sessions.session_count().await, 0, "after a refused start");
        let app = std::future::pending::<()>();
        let ended = control::until_home_locks_or_ends(&dir, app).await;
        assert!(ended.unwrap_err().to_string().starts_with("Home is locked"));
        assert_eq!(sessions.session_count().await, 0, "after an app ended");
        failing.store(true, std::sync::atomic::Ordering::SeqCst);
        let app = std::future::pending::<()>();
        let ended = control::until_home_locks_or_ends(&dir, app).await;
        let said = ended.unwrap_err().to_string();
        assert!(said.starts_with("Home did not say"), "{said}");
        let left = sessions.session_count().await;
        assert_eq!(left, 0, "after two questions without an answer");
        home.abort();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_does_not_remove_a_foreign_start_coordinate() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let control = start_gateway_local_control(temp.path(), registry)
            .await
            .unwrap();
        let coordinate_path = crate::runtime_control::gateway_runtime_coord_path(temp.path());
        let mut replacement: crate::runtime_control::RuntimeCoords =
            serde_json::from_slice(&std::fs::read(&coordinate_path).unwrap()).unwrap();
        replacement.attach_secret = "foreign-start-secret".to_string();
        crate::runtime_control::write_runtime_coords(&coordinate_path, &replacement).unwrap();
        control.shutdown().await.unwrap();
        assert_eq!(
            serde_json::from_slice::<crate::runtime_control::RuntimeCoords>(
                &std::fs::read(&coordinate_path).unwrap()
            )
            .unwrap(),
            replacement
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn stale_and_substituted_gateway_coordinates_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let control = start_gateway_local_control(temp.path(), Arc::new(ProviderRegistry::new()))
            .await
            .unwrap();
        let coordinate_path = crate::runtime_control::gateway_runtime_coord_path(temp.path());
        let original: crate::runtime_control::RuntimeCoords =
            serde_json::from_slice(&std::fs::read(&coordinate_path).unwrap()).unwrap();

        let mut substituted = original.clone();
        substituted.runtime_kind = crate::runtime_control::RUNTIME_KIND_MANAGED_HOME.to_string();
        crate::runtime_control::write_runtime_coords(&coordinate_path, &substituted).unwrap();
        assert!(crate::runtime_control::read_attachable_runtime_coords(
            temp.path(),
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .is_none());

        let mut stale = original;
        stale.pid = u32::MAX;
        crate::runtime_control::write_runtime_coords(&coordinate_path, &stale).unwrap();
        let left = std::fs::read(&coordinate_path).unwrap();
        assert!(crate::runtime_control::read_attachable_runtime_coords(
            temp.path(),
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .is_none());
        // Refused, and left for the next Home to replace.
        assert_eq!(std::fs::read(&coordinate_path).unwrap(), left);
        control.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gateway_coordinate_writer_rejects_a_symlink_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("foreign.json");
        std::fs::write(&target, b"foreign-bytes").unwrap();
        symlink(
            &target,
            crate::runtime_control::gateway_runtime_coord_path(temp.path()),
        )
        .unwrap();

        assert!(
            start_gateway_local_control(temp.path(), Arc::new(ProviderRegistry::new()))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(target).unwrap(), b"foreign-bytes");
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn fresh_home_unlock_creates_wrapped_key_without_plaintext() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        assert!(!plain.exists());
        let open = security_command(
            dir.to_owned(),
            "wrap-keys".into(),
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .unwrap();
        assert!(open);
        assert!(plain.with_extension("key.enc").is_file());
        assert!(!plain.exists());
        crate::auth::load_or_create_recovery_archive_key(dir).unwrap();
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn restored_plaintext_beside_envelope_is_a_custody_error() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let run = |action: &str, phrase: &str| {
            let phrase = zeroize::Zeroizing::new(phrase.to_owned());
            security_command(dir.to_owned(), action.into(), phrase).unwrap()
        };
        assert!(run("wrap-keys", "twelve chars"));
        assert!(run("status", ""));
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        crate::auth_state_files::open_new_secret_file(&plain)
            .unwrap()
            .write_all(&[9; 32])
            .unwrap();
        let refused = security_command(
            dir.to_owned(),
            "status".into(),
            zeroize::Zeroizing::new(String::new()),
        )
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::CONFLICT);
        assert!(
            refused
                .1
                .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE),
            "{}",
            refused.1
        );
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn missing_or_replaced_envelope_never_reports_unlocked() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let run = |dir: &std::path::Path, action: &str, phrase: &str| {
            let phrase = zeroize::Zeroizing::new(phrase.to_owned());
            security_command(dir.to_owned(), action.into(), phrase)
        };
        for dir in [home.path(), other.path()] {
            elastos_identity::load_or_create_did(dir).unwrap();
            assert_eq!(run(dir, "wrap-keys", "twelve chars"), Ok(true));
        }
        let wrapped = "ElastOS/System/Auth/recovery-archive.key.enc";
        let enc = home.path().join(wrapped);
        let saved = std::fs::read(&enc).unwrap();
        std::fs::copy(other.path().join(wrapped), &enc).unwrap();
        assert!(run(home.path(), "status", "").is_err(), "replaced envelope");
        std::fs::write(&enc, saved).unwrap();
        assert_eq!(run(home.path(), "status", ""), Ok(true));
        std::fs::remove_file(&enc).unwrap();
        assert!(run(home.path(), "status", "").is_err(), "missing envelope");
        assert!(crate::HomeKeyVault::is_unlocked(home.path()));
        crate::HomeKeyVault::lock(home.path());
        crate::HomeKeyVault::lock(other.path());
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn legacy_home_wrap_keys_migrates_plaintext() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
        crate::auth_state_files::open_new_secret_file(&plain)
            .unwrap()
            .write_all(&[7; 32])
            .unwrap();
        let existing = crate::auth::load_or_create_recovery_archive_key(dir).unwrap();
        assert_eq!(existing[..], [7; 32]);
        let open = security_command(
            dir.to_owned(),
            "wrap-keys".into(),
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .unwrap();
        assert!(open);
        assert!(!plain.exists());
        assert!(plain.with_extension("key.enc").is_file());
        crate::HomeKeyVault::lock(dir);
    }

    /// The local command follows the same order as the owner's page: a wallet
    /// that does not take its key stops the change before anything moves.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_local_passphrase_waits_for_the_wallet_to_take_its_key() {
        use std::io::Write;
        use std::os::unix::fs::DirBuilderExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        elastos_identity::load_or_create_did(&dir).unwrap();
        let archive = dir.join("ElastOS/System/Auth/recovery-archive.key");
        let wallet = dir.join("ElastOS/SystemServices/Wallet/wallet-key.hex");
        let hex = "11".repeat(32);
        for (path, bytes) in [(&archive, &[7; 32][..]), (&wallet, hex.as_bytes())] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path.parent().unwrap())
                .unwrap();
            crate::auth_state_files::open_new_secret_file(path)
                .unwrap()
                .write_all(bytes)
                .unwrap();
        }
        let home = dir.clone();
        let refused = tokio::task::spawn_blocking(move || {
            change_home_and_wallet(
                home,
                Some(&ProviderRegistry::new()),
                "wrap-keys".into(),
                zeroize::Zeroizing::new("twelve chars".into()),
                &crate::home_key_custody::CancellationFlag::new(),
            )
        })
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::CONFLICT);
        assert_eq!(refused.1, crate::wallet_key_custody::MIGRATION);
        assert_eq!(std::fs::read(&archive).unwrap(), [7; 32]);
        assert_eq!(std::fs::read(&wallet).unwrap(), hex.as_bytes());
        assert!(!crate::wallet_key_custody::passphrase_set(&dir));
    }

    /// On a full disk the right passphrase opens Home from the terminal too. A
    /// wrong one costs nothing of what Home keeps for that.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_disk_lets_a_local_command_unlock() {
        use crate::disk_reserve::tests::{full, kept};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        elastos_identity::load_or_create_did(&dir).unwrap();
        let right = "twelve chars";
        crate::HomeKeyVault::unlock_with_kek(&dir, zeroize::Zeroizing::new(right.to_owned()))
            .unwrap();
        crate::HomeKeyVault::lock(&dir);
        let reserve = kept(&dir);
        // Work that waited for the unlock writes too, so it finds the room.
        let had_room = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (looked, held) = (had_room.clone(), reserve.clone());
        let waits = crate::home_key_custody::StartupTask::PublishedCids;
        crate::HomeKeyVault::run_startup(&dir, waits, move |home| {
            crate::HomeKeyVault::archive_key(home)?;
            looked.lock().unwrap().push(!held.exists());
            Ok(())
        })
        .unwrap();
        for (phrase, opens) in [("twelve other chars", false), (right, true)] {
            let home = dir.clone();
            let opened = tokio::task::spawn_blocking(move || {
                let _full = full(&home);
                change_home_and_wallet(
                    home,
                    None,
                    "unlock".into(),
                    zeroize::Zeroizing::new(phrase.into()),
                    &crate::home_key_custody::CancellationFlag::new(),
                )
            })
            .await
            .unwrap();
            assert_eq!(opened.is_ok_and(|open| open), opens, "{phrase}");
            assert_eq!(reserve.exists(), !opens, "{phrase}");
        }
        assert_eq!(*had_room.lock().unwrap(), [true]);
        assert!(crate::HomeKeyVault::is_unlocked(&dir));
        crate::HomeKeyVault::lock(&dir);
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn short_home_passphrase_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let error = security_command(
            dir.to_owned(),
            "unlock".into(),
            zeroize::Zeroizing::new("eleven char".into()),
        )
        .unwrap_err();
        assert_eq!(error.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.1, "Use 12 to 128 characters");
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        assert!(!dir
            .join("ElastOS/System/Auth/recovery-archive.key.enc")
            .exists());
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn unlock_keeps_passphrase_spaces_and_strips_only_line_endings() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let spaced = "  twelve chars  ";
        crate::HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new(spaced.to_owned()))
            .unwrap();
        crate::HomeKeyVault::lock(dir);
        let unlock = |phrase: &str| {
            security_command(
                dir.to_owned(),
                "unlock".into(),
                zeroize::Zeroizing::new(phrase.to_owned()),
            )
        };
        let newline = unlock(&format!("{spaced}\n")).unwrap_err();
        assert_eq!(newline.0, StatusCode::UNPROCESSABLE_ENTITY);
        crate::HomeKeyVault::lock(dir);
        let trimmed = unlock("twelve chars").unwrap_err();
        assert_eq!(trimmed.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        assert_eq!(unlock(spaced), Ok(true));
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(unix)]
    #[test]
    fn unknown_security_action_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        for action in [
            "UNLOCK",
            "Unlock",
            "unlocks",
            "wrapKeys",
            "wrap_keys",
            "unlock/../lock",
            "lock?",
            "lock#",
            ".",
            "..",
            "::1",
            "",
        ] {
            let error = security_command(
                temp.path().to_owned(),
                action.into(),
                zeroize::Zeroizing::new(String::new()),
            )
            .unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST, "{action}");
            assert_eq!(error.1, "Unknown security command", "{action}");
        }
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn operator_unlock_survives_session_check_without_browser() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = sessions
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let (router, _) = gateway_local_control_router(
            dir,
            Arc::new(ProviderRegistry::new()),
            sessions,
            "fixture-secret",
            None,
        );
        for action in ["wrap-keys", "lock", "unlock"] {
            let request = Request::post(format!("/api/security/{action}"))
                .header("Authorization", format!("Bearer {}", shell.token))
                .body(Body::from(if action == "lock" {
                    ""
                } else {
                    "twelve chars"
                }))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{action}");
            crate::wallet_key_custody::lock_if_idle(dir, None, None)
                .await
                .unwrap();
            assert_eq!(
                crate::HomeKeyVault::is_unlocked(dir),
                action != "lock",
                "{action}"
            );
        }
        let watcher = tokio::spawn(crate::home_key_custody::watch_sessions(dir.into(), None));
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        watcher.abort();
        let _ = watcher.await;
        let key = crate::auth::reads::load_existing_recovery_archive_key(dir);
        crate::HomeKeyVault::lock(dir);
        key.unwrap();
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn an_owned_home_refuses_local_key_changes_without_the_passkey() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = sessions
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let (router, _) = gateway_local_control_router(
            dir,
            Arc::new(ProviderRegistry::new()),
            sessions,
            "fixture-secret",
            None,
        );
        let ask = |action: &str| {
            let request = Request::post(format!("/api/security/{action}"))
                .header("Authorization", format!("Bearer {}", shell.token))
                .body(Body::from(match action {
                    "status" | "lock" => "",
                    _ => "twelve chars",
                }))
                .unwrap();
            router.clone().oneshot(request)
        };
        assert_eq!(ask("wrap-keys").await.unwrap().status(), StatusCode::OK);
        crate::auth::mutate_auth_state_for_test(dir, |state| {
            state.owner_setup_completed_at = Some(1);
        });
        for action in ["wrap-keys", "unlock", "lock"] {
            let status = ask(action).await.unwrap().status();
            assert_eq!(status, StatusCode::FORBIDDEN, "{action}");
        }
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        assert_eq!(ask("status").await.unwrap().status(), StatusCode::OK);
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn local_control_unlock_opens_a_fresh_home() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let control = start_gateway_local_control(dir, Arc::new(ProviderRegistry::new()))
            .await
            .unwrap();
        let coords = crate::runtime_control::read_attachable_runtime_coords(
            dir,
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .unwrap();
        let tokens = crate::runtime_control::attach_to_runtime(&coords)
            .await
            .unwrap();
        let client = crate::tls_provider::reqwest_client_builder()
            .no_proxy()
            .build()
            .unwrap();
        let denied = client
            .post(format!("{}/api/security/unlock", coords.api_url))
            .body("twelve chars")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        let refused = client
            .post(format!("{}/api/security/unlock", coords.api_url))
            .header("Authorization", format!("Bearer {}", tokens.shell_token))
            .body("twelve chars")
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let response = client
            .post(format!("{}/api/security/wrap-keys", coords.api_url))
            .header("Authorization", format!("Bearer {}", tokens.shell_token))
            .body("twelve chars")
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        assert!(response.json::<LocalHomeState>().await.unwrap().open);
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        assert!(plain.with_extension("key.enc").is_file() && !plain.exists());
        let too_long = client
            .post(format!("{}/api/security/unlock", coords.api_url))
            .header("Authorization", format!("Bearer {}", tokens.shell_token))
            .body("x".repeat(4097))
            .send()
            .await
            .unwrap();
        assert_eq!(too_long.status(), StatusCode::PAYLOAD_TOO_LARGE);
        crate::HomeKeyVault::lock(dir);
        control.shutdown().await.unwrap();
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn locked_status_refuses_unsafe_or_missing_envelopes() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        crate::auth::store_test_principal_root_protection(dir, "person:local:owner");
        crate::HomeKeyVault::lock(dir);
        std::fs::remove_file(dir.join("ElastOS/System/Auth/recovery-archive.key.enc")).unwrap();
        let error = security_command(
            dir.to_owned(),
            "status".into(),
            zeroize::Zeroizing::new(String::new()),
        )
        .unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);

        assert!(security_command(
            dir.to_owned(),
            "wrap-keys".into(),
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .is_err());
        // Fresh wrap is refused while protections exist. Build a wrapped Home
        // without protections, then lock and damage the envelope.
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        assert_eq!(
            security_command(
                home.path().to_owned(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new("twelve chars".into()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(home.path());
        let enc = home
            .path()
            .join("ElastOS/System/Auth/recovery-archive.key.enc");
        std::fs::write(&enc, b"{").unwrap();
        assert!(security_command(
            home.path().to_owned(),
            "status".into(),
            zeroize::Zeroizing::new(String::new()),
        )
        .is_err());
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(security_command(
            home.path().to_owned(),
            "status".into(),
            zeroize::Zeroizing::new(String::new()),
        )
        .is_err());
        let saved = home.path().join("saved.enc");
        std::fs::rename(&enc, &saved).unwrap();
        symlink(&saved, &enc).unwrap();
        assert!(security_command(
            home.path().to_owned(),
            "status".into(),
            zeroize::Zeroizing::new(String::new()),
        )
        .is_err());
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn unlock_refuses_a_fresh_home_and_wrap_keys_requires_verified_auth() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let refused = security_command(
            dir.to_owned(),
            "unlock".into(),
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused.1, "This Home has no wrapped recovery key");
        crate::auth::archive_custody::assert_no_archive_key_files(dir).unwrap();
        assert_eq!(
            security_command(
                dir.to_owned(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new("twelve chars".into()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(dir);

        let tampered = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(tampered.path()).unwrap();
        let auth = tampered.path().join("ElastOS/System/Auth/auth-state.json");
        if let Some(parent) = auth.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &auth,
            br#"{
              "schema":"elastos.auth.state/v1",
              "challenges":[],
              "principals":[],
              "sessions":[],
              "principal_root_protections":[],
              "audit":[],
              "audit_chain":[],
              "audit_chain_state":{
                "schema":"elastos.audit.chain-state/v1",
                "activated_at":1,
                "head_sequence":0,
                "head_hash":"00",
                "signer_did":"did:key:invalid",
                "signature":"00"
              },
              "guest_registration_enabled":false
            }"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&auth).unwrap()).unwrap();
        let refused = security_command(
            tampered.path().to_owned(),
            "wrap-keys".into(),
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .unwrap_err();
        assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            refused.1.contains("audit"),
            "wrap-keys must refuse a parseable failed audit chain, got {}",
            refused.1
        );
        assert!(
            !refused.1.contains("failed to parse"),
            "the fixture must parse, got {}",
            refused.1
        );
        crate::auth::archive_custody::assert_no_archive_key_files(tampered.path()).unwrap();
        assert!(!crate::HomeKeyVault::is_unlocked(tampered.path()));
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn cancelled_unlock_does_not_publish_the_vault() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        assert_eq!(
            security_command(
                dir.to_owned(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new("twelve chars".into()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(dir);
        let cancel = crate::home_key_custody::CancellationFlag::new();
        cancel.cancel();
        let error = home_security_command(
            dir.to_owned(),
            "unlock".into(),
            zeroize::Zeroizing::new(b"twelve chars".to_vec()),
            Some(&cancel),
        )
        .unwrap_err();
        assert_eq!(error.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.1, "Home unlock was cancelled");
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn cancelled_local_wrap_keeps_the_original_plaintext() {
        use std::io::Write;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
        crate::auth_state_files::open_new_secret_file(&plain)
            .unwrap()
            .write_all(&[7; 32])
            .unwrap();
        let cancel = crate::home_key_custody::CancellationFlag::new();
        cancel.cancel();
        let result = home_security_command(
            dir.into(),
            "wrap-keys".into(),
            zeroize::Zeroizing::new(b"twelve chars".to_vec()),
            Some(&cancel),
        );
        assert_eq!(
            result,
            Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                "Home unlock was cancelled".into()
            ))
        );
        assert!(!plain.with_extension("key.enc").try_exists().unwrap());
        assert_eq!(std::fs::read(plain).unwrap(), [7; 32]);
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn local_drain_waits_for_detached_security_command() {
        use axum::{body::Body, http::Request};
        use std::time::Duration;
        use tower::ServiceExt;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path();
            elastos_identity::load_or_create_did(dir).unwrap();
            crate::HomeKeyVault::unlock_for_test(dir).unwrap();
            let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
            let shell = sessions
                .create_session(elastos_runtime::session::SessionType::Shell, None)
                .await;
            let operators =
                super::super::gateway::register_browser_operator_sessions(dir, sessions.clone());
            let (app, key_tasks) = gateway_local_control_router(
                dir,
                Arc::new(ProviderRegistry::new()),
                sessions,
                "fixture-secret",
                None,
            );
            let coords = serde_json::from_value(serde_json::json!({
                "api_url": "http://127.0.0.1:61180", "pid": std::process::id(),
                "attach_secret": "fixture-secret", "runtime_kind": "gateway"
            }))
            .unwrap();
            let mut control = GatewayLocalControl {
                shutdown: None,
                key_tasks,
                task: Some(tokio::spawn(async {
                    Err(std::io::Error::other("listener stopped"))
                })),
                _coords: crate::runtime_control::publish_gateway_runtime_coords(dir, coords)
                    .unwrap(),
                _browser_operators: operators,
                #[cfg(unix)]
                _home_door: crate::api::home_door::host(dir, Arc::new(ProviderRegistry::new())),
            };
            let request = Request::post("/api/security/lock")
                .header("Authorization", format!("Bearer {}", shell.token))
                .body(Body::empty())
                .unwrap();
            let slots = crate::wallet_key_custody::KDF
                .acquire_many(2)
                .await
                .unwrap();
            // The single worker stays occupied for at most 5 s. Give the
            // completed listener 100 ms to return early, then release the lock job.
            let (release, held) = std::sync::mpsc::sync_channel(1);
            let blocker =
                tokio::task::spawn_blocking(move || held.recv_timeout(Duration::from_secs(5)));
            HANDED_OVER.set(false);
            use crate::api::home_lock_gateway::test_hooks::detach;
            detach(app.oneshot(request), slots, || HANDED_OVER.get()).await;
            let mut drain = Box::pin(control.drain());
            let early = tokio::time::timeout(Duration::from_millis(100), &mut drain).await;
            release.send(()).unwrap();
            blocker.await.unwrap().unwrap();
            let result = match early {
                Ok(_) => panic!("drain returned before the detached command"),
                Err(_) => tokio::time::timeout(Duration::from_secs(5), drain)
                    .await
                    .unwrap(),
            };
            assert_eq!(result.unwrap_err().to_string(), "listener stopped");
            assert!(!crate::HomeKeyVault::is_unlocked(dir));
        });
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn disconnected_unlock_does_not_publish_the_vault() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        assert_eq!(
            security_command(
                dir.to_owned(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new("twelve chars".into()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(dir);
        let control = start_gateway_local_control(dir, Arc::new(ProviderRegistry::new()))
            .await
            .unwrap();
        let coords = crate::runtime_control::read_attachable_runtime_coords(
            dir,
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .unwrap();
        let tokens = crate::runtime_control::attach_to_runtime(&coords)
            .await
            .unwrap();
        // The publish hold expires after 30 s. Each wait here has 10 s,
        // and only the disconnect wait runs inside the hold.
        let (entered, release) = crate::home_key_custody::arm_unlock_publish_hold(dir);
        let finished = crate::home_key_custody::arm_unlock_commit_done(dir);
        let handler_dropped = crate::home_key_custody::arm_unlock_handler_drop();
        let url = format!("{}/api/security/unlock", coords.api_url);
        let token = tokens.shell_token.clone();
        let request = tokio::spawn(async move {
            crate::tls_provider::reqwest_client_builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(url)
                .header("Authorization", format!("Bearer {token}"))
                .body("twelve chars")
                .send()
                .await
        });
        tokio::task::spawn_blocking(move || {
            entered
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("unlock reached publish");
        })
        .await
        .unwrap();
        request.abort();
        let _ = request.await;
        tokio::task::spawn_blocking(move || {
            handler_dropped
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("disconnect dropped the unlock handler");
        })
        .await
        .unwrap();
        release.send(()).unwrap();
        tokio::task::spawn_blocking(move || {
            finished
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("unlock worker finished");
        })
        .await
        .unwrap();
        assert!(
            !crate::HomeKeyVault::is_unlocked(dir),
            "a disconnected unlock published the vault"
        );
        control.shutdown().await.unwrap();
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn cli_to_server_unlock_keeps_spaces_and_a_literal_trailing_cr() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let spaced = "  twelve chars  ";
        let literal = "twelve chars\r";
        assert_eq!(
            security_command(
                dir.to_owned(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new(spaced.to_owned()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(dir);
        let parsed = crate::HomePassphrase::from_stdin_line(&format!("{spaced}\n")).unwrap();
        assert_eq!(parsed.as_str(), spaced);
        assert_eq!(
            security_command(
                dir.to_owned(),
                "unlock".into(),
                zeroize::Zeroizing::new(parsed.as_str().to_owned()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(dir);

        let other = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(other.path()).unwrap();
        assert_eq!(
            security_command(
                other.path().to_owned(),
                "wrap-keys".into(),
                zeroize::Zeroizing::new(literal.to_owned()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(other.path());
        let parsed = crate::HomePassphrase::from_stdin_line("twelve chars\r\r\n").unwrap();
        assert_eq!(parsed.as_str(), literal);
        assert_eq!(
            security_command(
                other.path().to_owned(),
                "unlock".into(),
                zeroize::Zeroizing::new(parsed.as_str().to_owned()),
            ),
            Ok(true)
        );
        crate::HomeKeyVault::lock(other.path());

        let control = start_gateway_local_control(dir, Arc::new(ProviderRegistry::new()))
            .await
            .unwrap();
        let coords = crate::runtime_control::read_attachable_runtime_coords(
            dir,
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .unwrap();
        let tokens = crate::runtime_control::attach_to_runtime(&coords)
            .await
            .unwrap();
        let client = crate::tls_provider::reqwest_client_builder()
            .no_proxy()
            .build()
            .unwrap();
        let parsed = crate::HomePassphrase::from_stdin_line(&format!("{spaced}\r\n")).unwrap();
        let response = client
            .post(format!("{}/api/security/unlock", coords.api_url))
            .header("Authorization", format!("Bearer {}", tokens.shell_token))
            .body(parsed.as_str().as_bytes().to_vec())
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        assert!(response.json::<LocalHomeState>().await.unwrap().open);
        crate::HomeKeyVault::lock(dir);
        control.shutdown().await.unwrap();
    }
}
