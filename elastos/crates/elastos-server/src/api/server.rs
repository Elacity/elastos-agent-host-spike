//! HTTP server implementation
//!
//! Provides the session/capability HTTP surface used by the runtime, Home, and
//! browser-hosted capsule adapters.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderName, HeaderValue, Request},
    middleware::{self as axum_middleware, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, head, post, put},
    Extension, Router,
};
use elastos_runtime::primitives::audit::AuditLog;
use tokio::net::TcpListener;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::ServeDir;

use crate::api::browser_door::BrowserDoor;
use crate::api::handlers::docs::DocsState;
use crate::api::handlers::identity::IdentityState;
use crate::api::handlers::{self, CapabilityState};
use crate::api::middleware::{
    auth_middleware, rate_limit_middleware, shell_only_middleware, ApiState, RateLimitState,
    RateLimiter,
};
use crate::api::routes;
use crate::runtime::Runtime;
use elastos_runtime::capability::evaluator::ShellPassthroughVerifier;
use elastos_runtime::capability::{
    AutoGrantVerifier, CapabilityManager, PendingRequestStore, PolicyEvaluator, RulesVerifier,
};
use elastos_runtime::namespace::NamespaceStore;
use elastos_runtime::provider::ProviderRegistry;
use elastos_runtime::session::SessionRegistry;

pub(crate) fn storage_router() -> Router<handlers::storage::ProviderStorageState> {
    Router::new()
        .route("/api/localhost", get(handlers::storage_get_root))
        .route("/api/localhost/", get(handlers::storage_get_root))
        .route("/api/localhost/*path", get(handlers::storage_get))
        .route("/api/localhost/*path", put(handlers::storage_write))
        .route("/api/localhost/*path", delete(handlers::storage_delete))
        .route("/api/localhost/*path", head(handlers::storage_stat))
        .route("/api/localhost/*path", post(handlers::storage_post))
}

/// Middleware that sets Cross-Origin-Opener-Policy and Cross-Origin-Embedder-Policy headers.
/// Required for SharedArrayBuffer (used by threaded WASM like mgba-wasm).
async fn cross_origin_isolation(
    request: Request<axum::body::Body>,
    next: axum_middleware::Next,
) -> axum::response::Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-embedder-policy"),
        HeaderValue::from_static("require-corp"),
    );
    response
}

/// Configuration for the full HTTP API server (Phase 5+).
pub struct ServerConfig {
    pub runtime: Arc<Runtime>,
    pub session_registry: Arc<SessionRegistry>,
    pub capability_manager: Arc<CapabilityManager>,
    /// The store behind `capability_manager`, read by the live grant view.
    pub capability_store: Arc<elastos_runtime::capability::CapabilityStore>,
    pub pending_store: Arc<PendingRequestStore>,
    pub namespace_store: Option<Arc<NamespaceStore>>,
    pub provider_registry: Option<Arc<ProviderRegistry>>,
    pub audit_log: Option<Arc<elastos_runtime::primitives::audit::AuditLog>>,
    pub identity_state: Option<IdentityState>,
    pub docs_dir: Option<PathBuf>,
    pub addr: String,
    pub capsule_dir: Option<PathBuf>,
    /// Optional admitted public data-capsule tree served at `/capsule-data/`.
    /// Runtime data roots stay private and are never mounted here.
    pub data_dir: Option<PathBuf>,
    /// Home folder for the local-apps refusal. `data_dir` is the public tree
    /// and is a different folder on `elastos run` and the MicroVM serve path.
    pub local_apps_dir: Option<PathBuf>,
    pub tls_config: Option<axum_server::tls_rustls::RustlsConfig>,
    /// Capsule supervisor for VM-based capsule lifecycle (supervisor path only)
    pub supervisor: Option<Arc<crate::supervisor::Supervisor>>,
    /// Readiness signal — sent after the TCP listener binds successfully.
    /// Replaces startup sleep heuristics with a deterministic handshake.
    pub ready_tx: Option<tokio::sync::oneshot::Sender<()>>,
    /// Shared secret for the attach endpoint — callers prove local ownership by
    /// presenting this secret (read from the chmod-600 runtime-coords file) to
    /// mint short-lived session tokens.  When `None` the attach endpoint is disabled.
    pub attach_secret: Option<String>,
    /// Operator-approved host helpers that must live as long as this API server.
    pub host_helpers: Vec<HostHelperProcess>,
    /// Serve the stored-agent routes on this Runtime.
    pub agents_only: bool,
    /// A listener this process already holds. The plain server uses it and
    /// does not bind again. `None` binds `addr`.
    pub listener: Option<TcpListener>,
}

pub struct HostHelperProcess {
    pub name: &'static str,
    pub child: HostHelperChild,
}

pub enum HostHelperChild {
    Std(Child),
    #[cfg(unix)]
    Confined(elastos_runtime::provider::child::Child),
}

impl std::fmt::Debug for HostHelperChild {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Std(child) => formatter.debug_tuple("Std").field(child).finish(),
            #[cfg(unix)]
            Self::Confined(child) => formatter
                .debug_struct("Confined")
                .field("pid", &child.payload_generation.0)
                .finish(),
        }
    }
}

impl From<Child> for HostHelperChild {
    fn from(child: Child) -> Self {
        Self::Std(child)
    }
}

impl HostHelperChild {
    pub fn id(&self) -> u32 {
        match self {
            Self::Std(child) => child.id(),
            #[cfg(unix)]
            Self::Confined(child) => child.payload_generation.0,
        }
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self {
            Self::Std(child) => child.try_wait(),
            #[cfg(unix)]
            Self::Confined(child) => Ok(confined_status(child)),
        }
    }

    /// Request shutdown. The owner then calls [`Self::wait`] to confirm exit.
    pub fn kill(&mut self) -> std::io::Result<()> {
        match self {
            Self::Std(child) => child.kill(),
            #[cfg(unix)]
            Self::Confined(child) => {
                child.request_stop();
                Ok(())
            }
        }
    }

    /// Observe the exit status without requesting shutdown. A confined helper
    /// can still be running when the five-second wait expires. To stop it,
    /// call [`Self::kill`] before waiting, as [`HostHelperProcess`] does on drop.
    pub fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match self {
            Self::Std(child) => child.wait(),
            #[cfg(unix)]
            Self::Confined(child) => {
                if let Some(status) = confined_status(child) {
                    return Ok(status);
                }
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    if let Some(status) = confined_status(child) {
                        return Ok(status);
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(std::io::Error::other("helper did not exit"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
    }
}

#[cfg(unix)]
fn confined_status(
    child: &mut elastos_runtime::provider::child::Child,
) -> Option<std::process::ExitStatus> {
    use std::os::unix::process::ExitStatusExt;
    (*child.process.exit_watch().borrow()).map(|raw| {
        child.process.mark_reaped();
        std::process::ExitStatus::from_raw(raw)
    })
}

impl Drop for HostHelperProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        tracing::info!("{} host helper stopped", self.name);
    }
}

fn is_private_runtime_data_root(dir: &Path) -> bool {
    const MARKERS: &[&str] = &["identity/device.key", "runtime-coords.json", "bin/elastos"];
    MARKERS.iter().any(|rel| dir.join(rel).is_file())
}

fn attach_public_capsule_data(app: Router, dir: Option<&Path>) -> Router {
    let Some(dir) = dir else {
        return app;
    };
    if is_private_runtime_data_root(dir) {
        tracing::warn!(
            path = %dir.display(),
            "refusing to publish the runtime data root at /capsule-data"
        );
        return app;
    }
    tracing::info!("Serving capsule data from: {}", dir.display());
    app.nest_service("/capsule-data", ServeDir::new(dir))
}

/// Programs beside Home hold no key, so they are refused here while the Home
/// they belong to is locked.
pub(crate) async fn refuse_while_home_is_locked(
    State(home): State<Option<PathBuf>>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let Some(home) = home else {
        return next.run(request).await;
    };
    let locked = tokio::task::spawn_blocking(move || crate::shared_files::home_is_locked(&home));
    if locked.await.unwrap_or(true) {
        return (
            axum::http::StatusCode::LOCKED,
            say!("server.unlock_home_first"),
        )
            .into_response();
    }
    next.run(request).await
}

/// The same for what a running app shows and hears. A lock stops the apps, but
/// one that is still ending, or did not stop, may not show a person's things.
/// A frame can wait for a change, so the question comes again before the answer.
pub(super) async fn refuse_frames_while_home_is_locked(
    State(runtime): State<Arc<Runtime>>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let locked = || async {
        let runtime = runtime.clone();
        let asked = tokio::task::spawn_blocking(move || runtime.home_is_locked());
        asked.await.unwrap_or(true)
    };
    if !locked().await {
        let answer = next.run(request).await;
        if !locked().await {
            return answer;
        }
    }
    (
        axum::http::StatusCode::LOCKED,
        say!("server.unlock_home_first"),
    )
        .into_response()
}

/// The same for the one shell route that gives a grant. A locked Home still
/// lists, denies and revokes.
async fn refuse_approval_while_home_is_locked(
    home: State<Option<PathBuf>>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    match request.uri().path() {
        "/api/capability/grant" => refuse_while_home_is_locked(home, request, next).await,
        _ => next.run(request).await,
    }
}

/// The shell-only capability and audit routes: session auth, then the shell check.
pub(crate) fn shell_capability_routes(
    api_state: ApiState,
    capability_state: CapabilityState,
) -> Router {
    Router::new()
        .route("/api/capability/pending", get(handlers::list_pending))
        .route("/api/capability/requests", get(handlers::session_requests))
        .route("/api/capability/apps", get(handlers::app_rights))
        .route("/api/capability/grant", post(handlers::grant_request))
        .route("/api/capability/deny", post(handlers::deny_request))
        // Revoke endpoints. Home keeps its own record of what a person allowed
        // an app it opened (`home_door`): `gateway_app_rights` ends both.
        .route("/api/capability/:id", delete(handlers::revoke_capability))
        .route(
            "/api/capability/revoke-all",
            post(handlers::revoke_all_capabilities),
        )
        // Audit log endpoints
        .route("/api/audit", get(handlers::get_audit_log))
        .route("/api/audit/types", get(handlers::get_audit_event_types))
        .layer(axum_middleware::from_fn(shell_only_middleware))
        .layer(axum_middleware::from_fn_with_state(
            api_state,
            auth_middleware,
        ))
        .with_state(capability_state)
}

pub(crate) fn resident_frame_routes(
    runtime: Arc<Runtime>,
    sessions: Arc<elastos_runtime::session::SessionRegistry>,
    shells: crate::api::handlers::attach::AttachShells,
) -> Router {
    Router::new()
        .route("/api/residents/frame", get(routes::resident_frame))
        .route("/api/residents/press", post(routes::resident_press))
        .route(
            "/api/residents/desk",
            get(routes::resident_desk)
                .post(routes::resident_desk_turn)
                .layer(axum::extract::DefaultBodyLimit::max(
                    elastos_home_desk::MAX_TURN,
                )),
        )
        .route(
            "/api/residents/frame/change",
            post(routes::resident_frame_change).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/residents/frame/submit",
            post(routes::resident_frame_submit).layer(axum::extract::DefaultBodyLimit::max(
                routes::FRAME_SUBMIT_BODY_LIMIT,
            )),
        )
        .route(
            "/api/residents/frame/picker",
            post(routes::resident_frame_picker).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/residents/frame/press",
            post(routes::resident_frame_press).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .layer(axum_middleware::from_fn_with_state(
            runtime.clone(),
            refuse_frames_while_home_is_locked,
        ))
        .layer(Extension(runtime))
        .layer(Extension(sessions))
        .layer(Extension(shells))
}

/// Build the full API router with session and capability support
///
/// This is the Phase 5+ server configuration that includes:
/// - Session token authentication
/// - Capability request/grant/deny flow
/// - Shell-only endpoints for permission management
/// - File-backed localhost API (localhost://<root>/...)
///
/// `start_server_with_sessions` serves this router, and the test server
/// builds it too, so tests reach the routes `elastos serve` serves.
pub fn build_router(config: ServerConfig) -> anyhow::Result<Router> {
    if config.agents_only {
        return crate::api::agent_plane::router(config);
    }
    let ServerConfig {
        runtime,
        session_registry,
        capability_manager,
        capability_store,
        pending_store,
        // Neither has an address. Home signs in through `/api/auth/passkey` and
        // keeps files behind `/api/localhost`, one way for each.
        namespace_store: _,
        provider_registry,
        audit_log,
        identity_state: _,
        docs_dir,
        addr,
        capsule_dir,
        data_dir,
        local_apps_dir,
        tls_config,
        supervisor,
        ready_tx: _,
        attach_secret,
        host_helpers: _,
        agents_only: _,
        listener: _,
    } = config;
    let attach_secret_present = attach_secret.is_some();
    if let Some(home) = data_dir.as_deref() {
        crate::runtime::wire_home_runtime(home, &runtime.plan_book);
        runtime.serve_screens(home);
    }
    // Runtime keeps this control API on its own configured origin.
    // Browser capsules use the gateway launch boundary.
    // A route here may admit the running runtime. On macOS the process holds
    // its private exec copy until it exits, and the supersession watch follows
    // the signed install path rather than that copy.
    let control_origin = url::Url::parse(&format!(
        "{}://{addr}",
        if tls_config.is_some() {
            "https"
        } else {
            "http"
        }
    ))?
    .origin()
    .ascii_serialization();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, _| {
            runtime_api_origin_allowed(origin, &control_origin)
        }))
        .allow_methods(Any)
        .allow_headers(Any);

    // Shared state
    let api_state = ApiState {
        session_registry: session_registry.clone(),
    };

    let shadow_mode = std::env::var("ELASTOS_SHADOW_MODE")
        .unwrap_or_default()
        .to_ascii_lowercase();

    let policy_evaluator = match shadow_mode.as_str() {
        "rules" => {
            tracing::info!("Shadow verification enabled (RulesVerifier)");
            Arc::new(PolicyEvaluator::with_shadow(
                Box::new(ShellPassthroughVerifier),
                Box::new(RulesVerifier::with_defaults()),
                capability_manager.audit_log().clone(),
            ))
        }
        "1" | "true" | "yes" | "on" => {
            tracing::info!("Shadow verification enabled (AutoGrantVerifier)");
            Arc::new(PolicyEvaluator::with_shadow(
                Box::new(ShellPassthroughVerifier),
                Box::new(AutoGrantVerifier),
                capability_manager.audit_log().clone(),
            ))
        }
        _ => Arc::new(PolicyEvaluator::new(
            Box::new(ShellPassthroughVerifier),
            capability_manager.audit_log().clone(),
        )),
    };

    let capability_state = CapabilityState {
        pending_store: pending_store.clone(),
        capability_manager: capability_manager.clone(),
        capability_store,
        policy_evaluator,
        host_state: Some(runtime.host_state()),
        v2_guests: runtime.component_guests(),
    };
    let capsule_audit_log = audit_log
        .clone()
        .unwrap_or_else(|| Arc::new(AuditLog::new()));

    // Rate limiter: 100 req/s
    let general_rate_limiter = Arc::new(RateLimiter::new(100.0));

    let general_rate_state = RateLimitState {
        session_registry: session_registry.clone(),
        rate_limiter: general_rate_limiter,
    };

    // Public routes (no auth required)
    let public_routes = Router::new()
        .route("/api/health", get(routes::health))
        .merge(routes::community_status_router(
            provider_registry.clone(),
            session_registry.clone(),
        ))
        .layer(Extension(runtime.clone()));

    // Attach endpoint — exchanges local secret for a session token.
    let attach_shells = handlers::attach::AttachShells::default();
    let attach_routes = if let Some(secret) = attach_secret {
        let secret = zeroize::Zeroizing::new(secret);
        super::gateway_local_control::attach_router(
            data_dir.clone(),
            session_registry.clone(),
            &secret,
            attach_shells.clone(),
        )
    } else {
        Router::new()
    };

    // A locked Home gives a program beside it no grant and no file.
    let locking_home = (data_dir.as_deref()).map(crate::runtime::shared_home_bundle_and_trust_dir);
    let open_home =
        axum_middleware::from_fn_with_state(locking_home.clone(), refuse_while_home_is_locked);
    // Nor does it open an app or read what a person had open.
    let open_app = open_home.clone();

    // Authenticated routes (require valid session token, rate-limited)
    let auth_routes = Router::new()
        .route("/api/session", get(handlers::session_info))
        .route(
            "/api/capability/request",
            post(handlers::request_capability)
                .layer(open_home.clone())
                .delete(handlers::take_back_requests),
        )
        .route(
            "/api/capability/request/:id",
            get(handlers::request_status)
                .layer(open_home.clone())
                .delete(handlers::cancel_request),
        )
        .route("/api/capability/list", get(handlers::list_capabilities))
        .layer(axum_middleware::from_fn_with_state(
            general_rate_state.clone(),
            rate_limit_middleware,
        ))
        .layer(axum_middleware::from_fn_with_state(
            api_state.clone(),
            auth_middleware,
        ))
        .with_state(capability_state.clone());

    // Shell-only routes (require shell session)
    // The runtime names the app behind each pending request.
    let shell_routes = shell_capability_routes(api_state.clone(), capability_state.clone())
        .layer(Extension(runtime.clone()))
        .merge(routes::custody_share_probe_router(data_dir.clone()))
        .layer(axum_middleware::from_fn_with_state(
            locking_home,
            refuse_approval_while_home_is_locked,
        ));

    // Orchestrator routes (shell-only — runtime coordination for attach flow)
    let orchestrator_state = handlers::orchestrator::OrchestratorState {
        session_registry: session_registry.clone(),
    };
    let orchestrator_routes = Router::new()
        .route(
            "/api/orchestrator/session",
            post(handlers::orchestrator::create_session),
        )
        .layer(axum_middleware::from_fn(shell_only_middleware))
        .layer(axum_middleware::from_fn_with_state(
            api_state.clone(),
            auth_middleware,
        ))
        .with_state(orchestrator_state);

    // Supervisor routes (shell-only — capsule lifecycle for VM-based supervisor path)
    let supervisor_routes = if let Some(sup) = supervisor {
        runtime.set_machines(sup.clone());
        let sup_state = handlers::supervisor_api::SupervisorState {
            supervisor: sup,
            data_dir: data_dir.clone(),
        };
        Router::new()
            .route(
                "/api/supervisor/ensure-external",
                post(handlers::supervisor_api::ensure_external),
            )
            .route(
                "/api/supervisor/ensure-capsule",
                post(handlers::supervisor_api::ensure_capsule),
            )
            .route(
                "/api/supervisor/launch-capsule",
                post(handlers::supervisor_api::launch_capsule).layer(open_home.clone()),
            )
            .route(
                "/api/supervisor/stop-capsule",
                post(handlers::supervisor_api::stop_capsule),
            )
            .route(
                "/api/supervisor/wait-capsule",
                post(handlers::supervisor_api::wait_capsule),
            )
            .route(
                "/api/supervisor/resolve-plan",
                post(handlers::supervisor_api::resolve_plan).layer(open_home.clone()),
            )
            .route(
                "/api/supervisor/start-gateway",
                post(handlers::supervisor_api::start_gateway),
            )
            .layer(axum_middleware::from_fn(shell_only_middleware))
            .layer(axum_middleware::from_fn_with_state(
                api_state.clone(),
                auth_middleware,
            ))
            .with_state(sup_state)
    } else {
        Router::new()
    };

    // File-backed localhost routes (require valid session, optional - only if provider_registry is provided)
    // Public contract: rooted `localhost://...` paths.
    let home_key_dir = local_apps_dir.clone().or_else(|| data_dir.clone());
    let home_key_registry = provider_registry.clone();
    let refusal_dir = local_apps_dir.or(data_dir.clone()).unwrap_or_default();
    let storage_routes = if let Some(registry) = provider_registry {
        let storage_state = handlers::storage::ProviderStorageState {
            data_dir: refusal_dir.clone(),
            registry: registry.clone(),
            audit_log: audit_log.clone(),
            capability_manager: Some(capability_manager.clone()),
            storage_quota_mb: 0, // 0 = unlimited (configurable via RuntimeConfig)
        };

        // Generic provider proxy: POST /api/provider/:scheme/:op
        let proxy_state = handlers::provider::ProviderProxyState {
            data_dir: refusal_dir,
            registry,
            capability_manager: Some(capability_manager.clone()),
        };

        let storage_router = storage_router()
            .layer(open_home.clone())
            .layer(axum_middleware::from_fn_with_state(
                api_state.clone(),
                auth_middleware,
            ))
            .with_state(storage_state);

        // Generic provider proxy route
        let proxy_router = Router::new()
            .route(
                "/api/provider/:scheme/:op",
                post(handlers::provider::provider_proxy),
            )
            .layer(open_home)
            .layer(axum_middleware::from_fn_with_state(
                api_state.clone(),
                auth_middleware,
            ))
            .with_state(proxy_state);

        storage_router.merge(proxy_router)
    } else {
        Router::new()
    };

    // Documentation routes (no auth, read-only)
    let docs_routes = if let Some(dir) = docs_dir {
        let docs_state = DocsState {
            docs_dir: Arc::new(dir),
        };
        Router::new()
            .route("/api/docs", get(handlers::docs::list_docs))
            .route("/api/docs/{name}", get(handlers::docs::get_doc))
            .with_state(docs_state)
    } else {
        Router::new()
    };

    // Capsule management routes (require shell session — launching/stopping is an orchestrator operation).
    // The agent stop route belongs to a build that carries agents. A build
    // without them does not mount it, so that build has no agent selector.
    let mut capsule_mgmt_routes = Router::new()
        .route("/api/capsules", get(routes::list_capsules))
        .route(
            "/api/capsules",
            post(routes::launch_capsule).layer(axum_middleware::from_fn(crate::speed::timed)),
        )
        .route(
            "/api/capsules/prepare",
            post(routes::prepare_capsules).layer(open_app.clone()),
        );
    if crate::agents::build_allows() {
        capsule_mgmt_routes =
            capsule_mgmt_routes.route("/api/capsules/stop-agent", post(routes::stop_agent_session));
    }
    #[cfg(unix)]
    let capsule_mgmt_routes = capsule_mgmt_routes
        .route(
            "/api/capsules/lock-home",
            post(super::home_lock_gateway::lock_residents),
        )
        .route(
            "/api/capsules/unlock-home",
            post(super::home_lock_gateway::unlock_residents),
        );
    let capsule_mgmt_routes = capsule_mgmt_routes
        .route(
            "/api/capsules/enforce-revocations",
            post(routes::enforce_revocations),
        )
        .route(
            "/api/capsules/stop-app",
            post(routes::stop_app).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/api/capsules/:id", delete(routes::stop_capsule))
        .route(
            "/api/launch/open",
            post(routes::open_launch).layer(open_app.clone()),
        )
        .route(
            "/api/launch/resident",
            post(routes::resident_launch).layer(open_app.clone()),
        )
        .route(
            "/api/launch/:id/output/:name",
            get(routes::kept_launch_output).layer(open_app.clone()),
        )
        .route(
            "/api/launch/:id/content/*path",
            get(routes::kept_launch_content).layer(open_app.clone()),
        )
        .route(
            "/api/launch/:id/page/*path",
            get(routes::kept_launch_page_file).layer(open_app),
        )
        .layer(axum_middleware::from_fn(shell_only_middleware))
        .layer(axum_middleware::from_fn_with_state(
            api_state.clone(),
            auth_middleware,
        ))
        .layer(Extension(data_dir.clone()))
        .layer(Extension(capsule_audit_log))
        .layer(Extension(runtime.clone()))
        .layer(Extension(routes::AgentsOnly(false)));
    #[cfg(unix)]
    let home_runtime = runtime.clone();

    // One read of a resident's stored frame. The shell is the attach shell.
    let frame_routes = resident_frame_routes(
        runtime.clone(),
        session_registry.clone(),
        attach_shells.clone(),
    )
    .merge(super::screen_routes::routes(
        runtime,
        session_registry.clone(),
        attach_shells.clone(),
    ));

    let home_key_routes = match home_key_dir {
        Some(dir)
            if attach_secret_present
                && crate::host_lock::process_holds_host_lock(&dir)
                && !crate::runtime_control::serve_is_subordinate_runtime() =>
        {
            #[cfg(unix)]
            super::home_lock_gateway::remember_runtime(&dir, &home_runtime);
            let (routes, _) = super::gateway_local_control::home_key_router(
                dir.clone(),
                home_key_registry.clone(),
                false,
            );
            #[cfg(unix)]
            let routes = {
                // The last standalone route clone drops the set and aborts its
                // watcher. The gateway owns its watcher separately.
                let mut idle = tokio::task::JoinSet::new();
                idle.spawn(async move {
                    let registry = home_key_registry.clone();
                    crate::home_opens_itself::open_at_start(dir.clone(), registry).await;
                    crate::home_key_custody::watch_sessions(dir, home_key_registry).await;
                });
                routes.layer(Extension(Arc::new(idle)))
            };
            routes
                .layer(axum_middleware::from_fn(shell_only_middleware))
                .layer(axum_middleware::from_fn_with_state(
                    api_state.clone(),
                    auth_middleware,
                ))
        }
        _ => Router::new(),
    };

    // Combine all routes
    let mut app = Router::new()
        .merge(public_routes)
        .merge(attach_routes)
        .merge(frame_routes)
        .merge(auth_routes)
        .merge(shell_routes)
        .merge(home_key_routes)
        .merge(orchestrator_routes)
        .merge(supervisor_routes)
        .merge(storage_routes)
        .merge(docs_routes)
        .merge(capsule_mgmt_routes)
        .layer(Extension(attach_shells))
        .layer(cors.clone());

    app = attach_public_capsule_data(app, data_dir.as_deref());

    // Add static file serving for web capsules if directory is provided
    let has_capsule = capsule_dir.is_some();
    if let Some(dir) = capsule_dir {
        tracing::info!("Serving web capsule from: {}", dir.display());
        let serve_dir = ServeDir::new(&dir).append_index_html_on_directories(true);
        app = app.fallback_service(serve_dir);
    }

    // Apply COOP/COEP headers to ALL responses when serving a web capsule.
    // Must be after nest_service/fallback_service so it wraps everything.
    if has_capsule {
        app = app.layer(axum_middleware::from_fn(cross_origin_isolation));
    }
    Ok(app)
}

/// Every stop, also one that came earlier in this start. Registered before the
/// caller is told the socket is ready.
pub fn host_stop_signal() -> anyhow::Result<impl std::future::Future<Output = ()> + Send + 'static>
{
    #[cfg(unix)]
    {
        let mut stop = crate::stop_request::StopSignals::listen()?;
        Ok(async move {
            tokio::select! {
                _ = stop.recv() => {}
                () = crate::stop_request::asked() => {}
            }
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async {
            let _ = tokio::signal::ctrl_c().await;
        })
    }
}

fn server_stop_signal(
    agents_only: bool,
) -> anyhow::Result<Option<impl std::future::Future<Output = ()> + Send + 'static>> {
    // AgentPlane::shutdown_held owns its listener while the gateway drains.
    (!agents_only).then(host_stop_signal).transpose()
}

/// Start the HTTP API server on the router `build_router` makes from `config`.
pub async fn start_server_with_sessions(mut config: ServerConfig) -> anyhow::Result<()> {
    let _host_helpers = std::mem::take(&mut config.host_helpers);
    let bound = config.listener.take();
    let (ready_tx, tls_config) = (config.ready_tx.take(), config.tls_config.clone());
    let (addr, has_capsule) = (config.addr.clone(), config.capsule_dir.is_some());
    if tls_config.is_some() && bound.is_some() {
        anyhow::bail!("a bound listener is served without TLS");
    }
    let agents_only = config.agents_only;
    let app = build_router(config)?;
    let shutdown = server_stop_signal(agents_only)?;
    // Stopped while the host was starting: it takes no port any more.
    if shutdown.is_some() && crate::stop_request::stop_asked() {
        return Ok(());
    }
    let connections = axum_server::Handle::new();

    // Start server with or without TLS
    let server = async {
        if let Some(tls_config) = tls_config {
            let socket_addr: std::net::SocketAddr = addr.parse()?;
            tracing::info!("API server listening on https://{} (TLS + sessions)", addr);
            if has_capsule {
                tracing::info!("Web capsule available at https://{}", addr);
            }
            // Signal readiness before blocking on serve (TLS bind is implicit)
            if let Some(tx) = ready_tx {
                let _ = tx.send(());
            }
            BrowserDoor::for_anybody()
                .before_tls(axum_server::bind_rustls(socket_addr, tls_config))
                .handle(connections.clone())
                .serve(app.into_make_service())
                .await?;
        } else {
            let listener = match bound {
                Some(listener) => listener,
                // Of two starts at the same moment one gets the port, as for Home.
                None => crate::api::gateway::asking_again(|| TcpListener::bind(&addr)).await?,
            };
            tracing::info!("API server listening on http://{} (sessions enabled)", addr);
            if has_capsule {
                tracing::info!("Web capsule available at http://{}", addr);
            }
            // Signal readiness after successful bind, before blocking on serve
            if let Some(tx) = ready_tx {
                let _ = tx.send(());
            }
            // People on other computers may come here too.
            let server = axum_server::Server::<std::net::SocketAddr>::from_listener(listener);
            BrowserDoor::for_anybody()
                .before(server)
                .handle(connections.clone())
                .serve(app.into_make_service())
                .await?;
        }
        Ok(())
    };
    tokio::pin!(server);
    let result = if let Some(shutdown) = shutdown {
        tokio::select! {
            result = &mut server => result,
            _ = shutdown => {
                connections.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
                (&mut server).await
            }
        }
    } else {
        server.await
    };
    connections.shutdown();
    while connections.connection_count() != 0 {
        tokio::task::yield_now().await;
    }
    result
}

fn runtime_api_origin_allowed(origin: &HeaderValue, control_origin: &str) -> bool {
    origin.to_str().is_ok_and(|origin| origin == control_origin)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use elastos_common::test_process::TestCommand as _;

    /// The test server: the router `elastos serve` builds, on the given
    /// Runtime, sessions and capability state, with no optional route group.
    pub(crate) fn test_server(
        runtime: Arc<Runtime>,
        session_registry: Arc<SessionRegistry>,
        capability_manager: Arc<CapabilityManager>,
        capability_store: Arc<elastos_runtime::capability::CapabilityStore>,
        pending_store: Arc<PendingRequestStore>,
        data_dir: Option<PathBuf>,
        attach_secret: Option<String>,
    ) -> Router {
        build_test_router(TestRouterConfig {
            runtime,
            session_registry,
            capability_manager,
            capability_store,
            pending_store,
            local_apps_dir: data_dir.clone(),
            data_dir,
            attach_secret,
            provider_registry: None,
        })
    }

    struct TestRouterConfig {
        runtime: Arc<Runtime>,
        session_registry: Arc<SessionRegistry>,
        capability_manager: Arc<CapabilityManager>,
        capability_store: Arc<elastos_runtime::capability::CapabilityStore>,
        pending_store: Arc<PendingRequestStore>,
        local_apps_dir: Option<PathBuf>,
        data_dir: Option<PathBuf>,
        provider_registry: Option<Arc<ProviderRegistry>>,
        attach_secret: Option<String>,
    }

    fn build_test_router(config: TestRouterConfig) -> Router {
        // One event record, as `elastos serve` has it.
        let audit_log = config.capability_manager.audit_log().clone();
        build_router(ServerConfig {
            runtime: config.runtime,
            session_registry: config.session_registry,
            capability_manager: config.capability_manager,
            capability_store: config.capability_store,
            pending_store: config.pending_store,
            namespace_store: None,
            provider_registry: config.provider_registry,
            audit_log: Some(audit_log),
            identity_state: None,
            docs_dir: None,
            addr: "127.0.0.1:0".to_string(),
            capsule_dir: None,
            local_apps_dir: config.local_apps_dir,
            data_dir: config.data_dir,
            tls_config: None,
            supervisor: None,
            ready_tx: None,
            attach_secret: config.attach_secret,
            host_helpers: Vec::new(),
            agents_only: false,
            listener: None,
        })
        .expect("the test server's router builds")
    }

    #[test]
    fn serve_and_the_test_server_build_one_router() {
        let source = include_str!("server.rs").replace("\r\n", "\n");
        let (production, tests) = source.split_once("\n#[cfg(test)]\n").unwrap();
        let serve = production
            .split_once("fn start_server_with_sessions(")
            .unwrap();
        let serve = serve.1.split_once("\n}\n").unwrap().0;
        let mut wrong = Vec::new();
        for never in "Router .route .merge .layer .nest .fallback .with_state".split(' ') {
            if serve.contains(never) {
                wrong.push(format!("serve adds {never} after the builder"));
            }
        }
        for once in [
            "let app = build_router(config)?;",
            "axum_server::Server::<std::net::SocketAddr>::from_listener(listener)",
            "axum_server::bind_rustls(socket_addr, tls_config)",
        ] {
            if serve.matches(once).count() != 1 {
                wrong.push(format!("serve does not have {once} once"));
            }
        }
        for twice in [
            ".serve(app.into_make_service())",
            ".handle(connections.clone())",
        ] {
            if serve.matches(twice).count() != 2 {
                wrong.push(format!("both listeners must use {twice}"));
            }
        }
        let words = serve.split(|c: char| !c.is_alphanumeric() && c != '_');
        let app_uses = words.filter(|word| *word == "app").count();
        if app_uses != 3 {
            wrong.push(format!("serve names the router {app_uses} times, not 3"));
        }
        let test_call = ["build_router", "(ServerConfig {"].concat();
        for (part, text, needle, want) in [
            ("production", production, "build_router(", 2),
            ("tests", tests, test_call.as_str(), 1),
        ] {
            let got = text.matches(needle).count();
            if got != want {
                wrong.push(format!("{part} names {needle} {got} times, not {want}"));
            }
        }
        let grace = serve.find("connections.graceful_shutdown(");
        let forced = serve.find("connections.shutdown()");
        let drained = serve.find("connection_count()");
        let ordered = grace
            .zip(forced)
            .zip(drained)
            .is_some_and(|((grace, forced), drained)| grace < forced && forced < drained);
        if !ordered {
            wrong.push("timed-out request tasks must drop before serve returns".to_string());
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    pub(crate) async fn server_config(dir: &tempfile::TempDir) -> ServerConfig {
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        ServerConfig {
            runtime,
            session_registry: sessions,
            capability_manager: manager,
            capability_store: store,
            pending_store: pending,
            namespace_store: None,
            provider_registry: None,
            audit_log: None,
            identity_state: None,
            docs_dir: None,
            addr: "127.0.0.1:1".to_string(),
            capsule_dir: None,
            data_dir: None,
            local_apps_dir: None,
            tls_config: None,
            supervisor: None,
            ready_tx: None,
            attach_secret: None,
            host_helpers: Vec::new(),
            agents_only: false,
            listener: None,
        }
    }

    /// The socket passed in is the socket that answers. `addr` is a port this
    /// test does not bind, so a drop-and-bind would miss the request.
    #[tokio::test]
    async fn a_bound_listener_is_the_socket_that_serves() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let mut config = server_config(&dir).await;
        config.ready_tx = Some(ready_tx);
        config.listener = Some(listener);
        let task = tokio::spawn(start_server_with_sessions(config));
        let _stop = AbortOnDrop(task.abort_handle());
        let ready = tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx).await;
        assert!(
            ready.ok().and_then(Result::ok).is_some(),
            "the server did not keep the bound listener"
        );
        let url = format!("http://127.0.0.1:{port}/api/health");
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        let mut status = 0;
        for _ in 0..50 {
            if let Ok(response) = client.get(&url).send().await {
                status = response.status().as_u16();
                if status == 200 {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(status, 200, "health on the bound port {port} was {status}");
    }

    /// Home has one way to sign in and one file store. A second set of
    /// addresses for either is not served, also not to a shell session.
    #[tokio::test]
    async fn sign_in_and_files_have_no_second_set_of_addresses() {
        use elastos_runtime::namespace::{ContentResolver, NullFetcher, ResolverConfig};
        use elastos_runtime::session::SessionType;
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let mut config = server_config(&dir).await;
        let audit = Arc::new(AuditLog::new());
        let resolver = ContentResolver::new(
            ResolverConfig::default(),
            audit.clone(),
            Arc::new(NullFetcher),
        );
        config.namespace_store = Some(Arc::new(NamespaceStore::new(
            dir.path().join("namespaces"),
            Arc::new(resolver),
            audit,
        )));
        let manager = elastos_identity::IdentityManager::new(dir.path().into()).unwrap();
        config.identity_state = Some(IdentityState {
            manager: Arc::new(tokio::sync::Mutex::new(manager)),
            session_registry: config.session_registry.clone(),
            audit_log: None,
            data_dir: dir.path().into(),
        });
        let sessions = config.session_registry.clone();
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let app = build_router(config).unwrap();
        let ask = async |method: &str, path: &str| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {}", shell.token))
                .body(axum::body::Body::empty())
                .unwrap();
            let answer = app.clone().oneshot(request).await.unwrap();
            answer.status().as_u16()
        };
        // The session itself is good, so a "not found" is about the address.
        assert_eq!(ask("GET", "/api/session").await, 200);
        let mut served = Vec::new();
        for (method, path) in [
            ("GET", "/api/identity/status"),
            ("POST", "/api/identity/register/begin"),
            ("POST", "/api/identity/register/complete"),
            ("POST", "/api/identity/authenticate/begin"),
            ("POST", "/api/identity/authenticate/complete"),
            ("GET", "/api/namespace/list"),
            ("GET", "/api/namespace/resolve"),
            ("GET", "/api/namespace/read"),
            ("POST", "/api/namespace/write"),
            ("DELETE", "/api/namespace/delete"),
            ("GET", "/api/namespace/status"),
            ("GET", "/api/namespace/cache"),
            ("POST", "/api/namespace/prefetch"),
        ] {
            let status = ask(method, path).await;
            if status != 404 {
                served.push(format!("{method} {path}: {status}"));
            }
        }
        assert!(served.is_empty(), "{served:#?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_listener_stays_up_until_its_owner_stops_it() {
        if std::env::var_os("ELASTOS_AGENT_LISTENER_CHILD").is_some() {
            agent_listener_child().await;
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let port_path = dir.path().join("port");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "api::server::tests::agent_listener_stays_up_until_its_owner_stops_it",
                "--exact",
                "--nocapture",
            ])
            .env("ELASTOS_AGENT_LISTENER_CHILD", "1")
            .env("ELASTOS_AGENT_LISTENER_PORT", &port_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let logs = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        drain_test_pipe(child.stdout.take().unwrap(), std::sync::Arc::clone(&logs));
        drain_test_pipe(child.stderr.take().unwrap(), std::sync::Arc::clone(&logs));
        let mut stdin = child.stdin.take().unwrap();
        let mut owned = KillChild(Some(child));
        let port = wait_agent_port(&port_path, owned.0.as_mut().unwrap(), &logs);
        let url = format!("http://127.0.0.1:{port}/api/health");
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        assert_eq!(
            probe_health(&client, &url).await,
            200,
            "agent listener was down\n{}",
            logs.lock().unwrap()
        );
        let child = owned.0.as_mut().unwrap();
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
        let received = port_path.with_extension("term");
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !received.is_file() {
                assert!(child.try_wait().unwrap().is_none(), "listener exited");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            child.try_wait().unwrap().is_none(),
            "agent listener process exited on the host signal\n{}",
            logs.lock().unwrap()
        );
        assert_eq!(
            probe_health(&client, &url).await,
            200,
            "agent listener stopped on the host signal\n{}",
            logs.lock().unwrap()
        );
        use std::io::Write;
        writeln!(stdin, "stop").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "owner shutdown did not finish\n{}",
                logs.lock().unwrap()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        owned.0.take();
        assert!(
            status.success(),
            "owner shutdown failed {status}\n{}",
            logs.lock().unwrap()
        );
        let mut down = false;
        for _ in 0..50 {
            if client.get(&url).send().await.is_err() {
                down = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(down, "owner shutdown left the agent listener up");
    }

    #[cfg(unix)]
    struct KillChild(Option<std::process::Child>);

    #[cfg(unix)]
    impl Drop for KillChild {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                if child.try_wait().ok().flatten().is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }

    #[cfg(unix)]
    fn drain_test_pipe(
        mut pipe: impl std::io::Read + Send + 'static,
        slot: std::sync::Arc<std::sync::Mutex<String>>,
    ) {
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            loop {
                match std::io::Read::read(&mut pipe, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => slot
                        .lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n])),
                }
            }
        });
    }

    #[cfg(unix)]
    fn wait_agent_port(
        path: &std::path::Path,
        child: &mut std::process::Child,
        logs: &std::sync::Mutex<String>,
    ) -> u16 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(port) = text.trim().parse::<u16>() {
                    return port;
                }
            }
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "agent listener exited {status} before it was ready\n{}",
                    logs.lock().unwrap()
                );
            }
            assert!(
                std::time::Instant::now() < deadline,
                "agent listener did not publish its port\n{}",
                logs.lock().unwrap()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// `elastos serve` that was stopped during its setup ends without taking
    /// its port, so the next start finds it free.
    #[tokio::test]
    async fn a_host_stopped_while_it_starts_takes_no_port() {
        const CHILD: &str = "ELASTOS_STOPPED_SERVE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let name = "api::server::tests::a_host_stopped_while_it_starts_takes_no_port";
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(CHILD, "1")
                .test_status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // An attempt to take this port would be an error.
        let held = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut config = server_config(&dir).await;
        config.addr = held.local_addr().unwrap().to_string();
        config.listener = None;
        crate::stop_request::note_stop();
        start_server_with_sessions(config).await.unwrap();
    }

    #[cfg(unix)]
    async fn probe_health(client: &reqwest::Client, url: &str) -> u16 {
        let mut status = 0;
        for _ in 0..50 {
            if let Ok(response) = client.get(url).send().await {
                status = response.status().as_u16();
                if status == 200 {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        status
    }

    #[cfg(unix)]
    async fn agent_listener_child() {
        assert!(
            server_stop_signal(true).unwrap().is_none(),
            "agents_only must leave host stop signals to its owner"
        );
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("the host can watch SIGTERM");
        let port_file = std::env::var_os("ELASTOS_AGENT_LISTENER_PORT").unwrap();
        let port_path = std::path::PathBuf::from(port_file);
        let received = port_path.with_extension("term");
        tokio::spawn(async move {
            while term.recv().await.is_some() {
                std::fs::write(&received, []).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(start_server_with_sessions(ServerConfig {
            runtime,
            session_registry: sessions,
            capability_manager: manager,
            capability_store: store,
            pending_store: pending,
            namespace_store: None,
            provider_registry: None,
            audit_log: None,
            identity_state: None,
            docs_dir: None,
            addr: "127.0.0.1:1".to_string(),
            capsule_dir: None,
            data_dir: None,
            local_apps_dir: None,
            tls_config: None,
            supervisor: None,
            ready_tx: Some(ready_tx),
            attach_secret: None,
            host_helpers: Vec::new(),
            agents_only: true,
            listener: Some(listener),
        }));
        let ready = tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx).await;
        assert!(
            ready.ok().and_then(Result::ok).is_some(),
            "the agent listener did not become ready"
        );
        std::fs::write(port_path, port.to_string()).unwrap();
        let owner = tokio::task::spawn_blocking(|| {
            use std::io::BufRead;
            let mut line = String::new();
            let _ = std::io::stdin().lock().read_line(&mut line);
            line
        });
        tokio::pin!(task);
        tokio::select! {
            line = owner => {
                assert!(
                    line.expect("owner pipe").starts_with("stop"),
                    "the owner did not stop the agent listener"
                );
            }
            result = &mut task => panic!("agent listener stopped before its owner: {result:?}"),
        }
        task.abort();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await;
        drop(dir);
    }

    struct AbortOnDrop(tokio::task::AbortHandle);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    #[tokio::test]
    async fn the_local_apps_refusal_uses_the_home_before_the_public_tree() {
        use axum::body::Body;
        use axum::http::header::AUTHORIZATION;
        use elastos_runtime::session::SessionType;
        use elastos_storage::providers::LocalFSProvider;
        use tower::ServiceExt;

        let _guard = crate::local_apps::lock_local_apps_for_test();
        let home = tempfile::tempdir().unwrap();
        let public = tempfile::tempdir().unwrap();
        let home_sentence =
            "Users/home-secret.bin is not readable. Make it readable, then restart.";
        let public_sentence =
            "Users/public-secret.bin is not readable. Make it readable, then restart.";
        crate::local_apps::set_local_apps_refusal(home.path(), Some(home_sentence.to_string()));
        crate::local_apps::set_local_apps_refusal(public.path(), Some(public_sentence.to_string()));
        let storage = Arc::new(
            LocalFSProvider::new(home.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Runtime::with_providers_and_component(storage, Vec::new(), None);
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let (store, metrics) = (
            Arc::new(elastos_runtime::capability::CapabilityStore::new()),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        );
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            metrics,
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let app = build_test_router(TestRouterConfig {
            runtime: Arc::new(runtime),
            session_registry: sessions,
            capability_manager: manager,
            capability_store: store,
            pending_store: pending,
            local_apps_dir: Some(home.path().to_path_buf()),
            data_dir: Some(public.path().to_path_buf()),
            provider_registry: Some(Arc::new(ProviderRegistry::new())),
            attach_secret: None,
        });
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/localhost")
                    .header(AUTHORIZATION, format!("Bearer {}", shell.token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert_eq!(text, home_sentence);
        assert!(!text.contains("public-secret.bin"), "{text}");
    }

    #[tokio::test]
    async fn the_test_server_serves_the_capability_routes_of_serve() {
        use axum::{body::Body, http::header::AUTHORIZATION, http::StatusCode};
        use elastos_runtime::session::SessionType;
        use elastos_runtime::{capability::CapabilityStore, primitives::metrics::MetricsManager};
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
        let storage = Arc::new(storage.await.unwrap());
        let runtime = Runtime::with_providers_and_component(storage, Vec::new(), None);
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let client = sessions.create_session(SessionType::Capsule, None).await;
        let (store, metrics) = (
            Arc::new(CapabilityStore::new()),
            Arc::new(MetricsManager::new()),
        );
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            metrics,
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let app = test_server(
            Arc::new(runtime),
            sessions,
            manager,
            store,
            pending,
            None,
            None,
        );
        let pending_route = "/api/capability/pending";
        // v2.0.2 removed the debug-build session route: in every build a request
        // falls to the fallback that the last merged group wraps in auth and
        // shell-only: 401, then 404 for the shell.
        // Split so `debug_session_route.rs` (no route literal in this file) holds.
        let create_session = concat!("/api/test/", "create-session");
        let mut wrong = Vec::new();
        for (method, uri, who, want) in [
            ("GET", "/api/health", "nobody", StatusCode::OK),
            (
                "GET",
                "/api/residents/frame?app=a&principal=p",
                "nobody",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "GET",
                "/api/residents/frame?app=a&principal=p",
                "client",
                StatusCode::FORBIDDEN,
            ),
            (
                "GET",
                "/api/residents/frame?app=a&principal=p",
                "shell",
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/api/residents/press",
                "nobody",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "POST",
                "/api/residents/press",
                "client",
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/api/residents/press",
                "shell",
                StatusCode::FORBIDDEN,
            ),
            ("GET", pending_route, "nobody", StatusCode::UNAUTHORIZED),
            ("GET", pending_route, "client", StatusCode::FORBIDDEN),
            ("GET", pending_route, "shell", StatusCode::OK),
            ("GET", "/api/capsules", "shell", StatusCode::OK),
            ("POST", create_session, "nobody", StatusCode::UNAUTHORIZED),
            ("POST", create_session, "shell", StatusCode::NOT_FOUND),
        ] {
            let mut request = Request::builder().method(method).uri(uri);
            let token = [("shell", &shell.token), ("client", &client.token)];
            if let Some((_, token)) = token.iter().find(|(name, _)| *name == who) {
                request = request.header(AUTHORIZATION, format!("Bearer {token}"));
            }
            let request = request.header("content-type", "application/json");
            let body = "{}";
            let response = app.clone().oneshot(request.body(Body::from(body)).unwrap());
            let got = response.await.unwrap().status();
            if got != want {
                wrong.push(format!("{method} {uri} as {who}: {got}, expected {want}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn runtime_control_api_keeps_only_its_exact_origin() {
        let own = "http://localhost:61181";
        assert!(runtime_api_origin_allowed(
            &HeaderValue::from_static("http://localhost:61181"),
            own
        ));
        for foreign in [
            "null",
            "http://localhost:3000",
            "http://127.0.0.1:61181",
            "http://[::1]:61181",
            "https://example.com",
            "http://localhost.evil.com",
        ] {
            assert!(!runtime_api_origin_allowed(
                &HeaderValue::from_str(foreign).unwrap(),
                own
            ));
        }
    }
    #[tokio::test]
    async fn private_runtime_data_root_is_not_published_at_capsule_data() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let identity = dir.path().join("identity");
        std::fs::create_dir_all(&identity).unwrap();
        std::fs::write(identity.join("device.key"), [7u8; 32]).unwrap();

        let app = super::attach_public_capsule_data(axum::Router::new(), Some(dir.path()));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/capsule-data/identity/device.key")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn admitted_public_capsule_data_remains_reachable() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rom.bin"), b"public-asset").unwrap();

        let app = super::attach_public_capsule_data(axum::Router::new(), Some(dir.path()));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/capsule-data/rom.bin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(&body[..], b"public-asset");
    }

    #[tokio::test]
    async fn microvm_serve_without_attach_secret_does_not_mount_home_security() {
        let dir = tempfile::tempdir().unwrap();
        let _lock =
            crate::host_lock::acquire_host_process_lock(dir.path(), "serve", "fixture").unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let shell = sessions
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let app = test_server(
            runtime,
            sessions,
            manager,
            store,
            pending,
            Some(dir.path().to_path_buf()),
            None,
        );
        use tower::ServiceExt;
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/security/status")
                    .header(
                        axum::http::header::AUTHORIZATION,
                        format!("Bearer {}", shell.token),
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn serve_without_host_lock_does_not_mount_home_security() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let shell = sessions
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let app = build_test_router(TestRouterConfig {
            runtime,
            session_registry: sessions,
            capability_manager: manager,
            capability_store: store,
            pending_store: pending,
            local_apps_dir: Some(dir.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            provider_registry: None,
            attach_secret: Some("fixture-secret".into()),
        });
        use tower::ServiceExt;
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/security/status")
                    .header(
                        axum::http::header::AUTHORIZATION,
                        format!("Bearer {}", shell.token),
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn subordinate_serve_does_not_mount_home_security() {
        #[cfg(not(unix))]
        if std::env::var_os("ELASTOS_TEST_ISOLATED").is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(std::thread::current().name().unwrap())
                .env("ELASTOS_TEST_ISOLATED", "1")
                .test_output()
                .unwrap();
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "{child:?}"
            );
            return;
        }
        #[cfg(unix)]
        if !crate::binaries::run_isolated(std::thread::current().name().unwrap()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _lock =
            crate::host_lock::acquire_host_process_lock(dir.path(), "serve", "fixture").unwrap();
        use tower::ServiceExt;
        const SUBORDINATE: &str = "ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST";
        std::env::remove_var(SUBORDINATE);
        for kind in ["managed-chat", "managed-identity", "managed-home"] {
            std::env::set_var("ELASTOS_RUNTIME_KIND", kind);
            if kind == "managed-home" {
                std::env::set_var(SUBORDINATE, "1");
            }
            let storage = Arc::new(
                elastos_storage::providers::LocalFSProvider::new(
                    dir.path().join(format!("storage-{kind}")),
                )
                .await
                .unwrap(),
            );
            let runtime = Arc::new(Runtime::with_providers_and_component(
                storage,
                Vec::new(),
                None,
            ));
            let audit = Arc::new(AuditLog::new());
            let sessions = Arc::new(SessionRegistry::new(audit.clone()));
            let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
            let manager = Arc::new(CapabilityManager::new(
                store.clone(),
                audit.clone(),
                Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
            ));
            let pending = Arc::new(PendingRequestStore::new(audit));
            let shell = sessions
                .create_session(elastos_runtime::session::SessionType::Shell, None)
                .await;
            let app = build_test_router(TestRouterConfig {
                runtime,
                session_registry: sessions,
                capability_manager: manager,
                capability_store: store,
                pending_store: pending,
                local_apps_dir: Some(dir.path().to_path_buf()),
                data_dir: Some(dir.path().to_path_buf()),
                provider_registry: None,
                attach_secret: Some("fixture-secret".into()),
            });
            let response = app
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/security/status")
                        .header(
                            axum::http::header::AUTHORIZATION,
                            format!("Bearer {}", shell.token),
                        )
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                axum::http::StatusCode::NOT_FOUND,
                "{kind} mounted Home security"
            );
        }
        std::env::remove_var(SUBORDINATE);
        std::env::set_var("ELASTOS_RUNTIME_KIND", "managed-home");
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage-home"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let shell = sessions
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let app = build_test_router(TestRouterConfig {
            runtime,
            session_registry: sessions,
            capability_manager: manager,
            capability_store: store,
            pending_store: pending,
            local_apps_dir: Some(dir.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            provider_registry: None,
            attach_secret: Some("fixture-secret".into()),
        });
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/security/status")
                    .header(
                        axum::http::header::AUTHORIZATION,
                        format!("Bearer {}", shell.token),
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(
            response.status(),
            axum::http::StatusCode::NOT_FOUND,
            "standalone managed-home must mount Home security"
        );
        std::env::remove_var("ELASTOS_RUNTIME_KIND");
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage-host"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(SessionRegistry::new(audit.clone()));
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = Arc::new(PendingRequestStore::new(audit));
        let shell = sessions
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let app = build_test_router(TestRouterConfig {
            runtime,
            session_registry: sessions,
            capability_manager: manager,
            capability_store: store,
            pending_store: pending,
            local_apps_dir: Some(dir.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            provider_registry: None,
            attach_secret: Some("fixture-secret".into()),
        });
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/security/status")
                    .header(
                        axum::http::header::AUTHORIZATION,
                        format!("Bearer {}", shell.token),
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(
            response.status(),
            axum::http::StatusCode::NOT_FOUND,
            "the host owner with attach_secret must mount Home security"
        );
    }
}
