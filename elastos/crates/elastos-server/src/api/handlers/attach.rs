use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use elastos_runtime::session::{SessionRegistry, SessionType};

/// Frame shells this process keeps. The gateway frame slot uses this same cap.
pub(crate) const FRAME_SHELL_CAP: usize = 32;

#[derive(Default)]
struct NotedShells {
    /// Frame shells, each bound to the principal named when it was minted.
    /// An ordinary attach is not recorded: it answers the frame route as it
    /// does without this list.
    frame: Vec<(String, String)>,
    /// Sessions for the larger screen of one app, for the person who opened it.
    screens: Vec<(String, ScreenViewer)>,
}

/// Who looks at the larger screen of which app, by the launch Home signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreenViewer {
    pub(crate) principal: String,
    pub(crate) app: String,
    /// The sign-in behind that launch. What the person hands over ends with it.
    pub(crate) sign_in: String,
}

/// Screens that may be open at once: eight windows of each of eight apps.
pub(crate) const SCREEN_SESSION_CAP: usize = 64;

/// Frame shells minted by attach with the secret. A shell created another way
/// is not in this set. A validate miss drops the token. Past the cap, the
/// oldest token is returned so attach can end that session.
#[derive(Clone, Default)]
pub struct AttachShells {
    inner: Arc<std::sync::Mutex<NotedShells>>,
}

impl AttachShells {
    /// Records a frame shell. Returns the token that lost its slot, if the
    /// cap was already full. That token is no longer a frame shell.
    pub fn note_frame(&self, token: &str, principal: &str) -> Option<String> {
        let Ok(mut set) = self.inner.lock() else {
            return None;
        };
        if let Some(found) = set.frame.iter_mut().find(|(kept, _)| kept == token) {
            found.1 = principal.to_string();
            return None;
        }
        let dropped = if set.frame.len() >= FRAME_SHELL_CAP {
            Some(set.frame.remove(0).0)
        } else {
            None
        };
        set.frame.push((token.to_string(), principal.to_string()));
        dropped
    }

    /// The principal bound to this frame shell. An ordinary shell has none.
    pub fn frame_principal(&self, token: &str) -> Option<String> {
        self.inner.lock().ok().and_then(|set| {
            set.frame
                .iter()
                .find(|(kept, _)| kept == token)
                .map(|(_, principal)| principal.clone())
        })
    }

    /// Records a session for a screen. Returns the one that lost its place.
    pub(crate) fn note_screen(&self, token: &str, viewer: ScreenViewer) -> Option<String> {
        let mut set = self.inner.lock().ok()?;
        let dropped = (set.screens.len() >= SCREEN_SESSION_CAP).then(|| set.screens.remove(0).0);
        set.screens.push((token.to_string(), viewer));
        dropped
    }

    pub(crate) fn screen_viewer(&self, token: &str) -> Option<ScreenViewer> {
        let set = self.inner.lock().ok()?;
        let known = set.screens.iter().find(|(kept, _)| kept == token);
        known.map(|(_, viewer)| viewer.clone())
    }

    pub fn forget(&self, token: &str) {
        let Ok(mut set) = self.inner.lock() else {
            return;
        };
        set.frame.retain(|(kept, _)| kept != token);
        set.screens.retain(|(kept, _)| kept != token);
    }

    #[cfg(test)]
    pub(crate) fn frame_tokens(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|set| set.frame.iter().map(|(token, _)| token.clone()).collect())
            .unwrap_or_default()
    }
}

/// Shared state for the attach endpoint.
#[derive(Clone)]
pub struct AttachState {
    pub data_dir: Option<std::path::PathBuf>,
    pub session_registry: Arc<SessionRegistry>,
    /// The expected secret (from runtime-coords.json).
    pub secret: String,
    pub shells: AttachShells,
}

#[derive(serde::Deserialize)]
pub struct AttachRequest {
    /// The attach secret from runtime-coords.json.
    pub secret: String,
    /// Requested scope: "shell" or "client" (default: "client"). With "check"
    /// a program asks only whether it knows the secret, and gets no session.
    #[serde(default = "default_scope")]
    pub scope: String,
    /// Legacy field. Runtime only accepts an empty value.
    #[serde(default)]
    pub principal: String,
    /// Gateway carries the signed Home credential only for a frame shell.
    pub home_token: Option<String>,
    /// The app whose screen is to be shown, for the scope "screen". Its own
    /// launch token stands in `home_token` then.
    #[serde(default)]
    pub app: Option<String>,
}

fn default_scope() -> String {
    "client".into()
}

#[derive(serde::Serialize)]
pub struct AttachResponse {
    pub token: String,
    pub session_type: String,
}

/// POST /api/auth/attach
///
/// Compares the posted secret with the process secret and returns a session token.
pub async fn attach(
    State(state): State<AttachState>,
    Json(body): Json<AttachRequest>,
) -> impl IntoResponse {
    if body.secret != state.secret || !body.principal.is_empty() {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "invalid attach request"})),
        )
            .into_response();
    }

    if body.scope == "screen" {
        return attach_screen(&state, body.home_token, body.app).await;
    }
    if body.app.is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let principal = match (body.home_token, state.data_dir, body.scope.as_str()) {
        (None, _, _) => None,
        (Some(token), Some(dir), "shell") => {
            let Ok(id) = crate::api::gateway::verify_frame_principal(&dir, &token) else {
                return StatusCode::FORBIDDEN.into_response();
            };
            Some(id)
        }
        _ => return StatusCode::FORBIDDEN.into_response(),
    };
    if body.scope == "check" {
        return Json(serde_json::json!({ "session_type": "none" })).into_response();
    }

    let session_type = match body.scope.as_str() {
        "shell" => SessionType::Shell,
        _ => SessionType::Capsule,
    };

    let session = state
        .session_registry
        .create_session(session_type, None)
        .await;
    if let Some(principal) = principal {
        // The dropped shell is a dead session. The next poll is 401 and
        // attaches once more. An ordinary shell is not in this list.
        if let Some(old) = state.shells.note_frame(&session.token, &principal) {
            state.session_registry.invalidate_session(&old).await;
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!(AttachResponse {
            token: session.token,
            session_type: session.session_type.to_string(),
        })),
    )
        .into_response()
}

/// A session that reaches the larger screen of one app for one person, and
/// nothing else. The signed launch of that very app stands for both.
async fn attach_screen(
    state: &AttachState,
    token: Option<String>,
    app: Option<String>,
) -> axum::response::Response {
    let viewer = state
        .data_dir
        .as_ref()
        .zip(token.as_ref().zip(app.as_ref()));
    let viewer = viewer.and_then(|(dir, (token, app))| {
        crate::api::gateway::verify_screen_launch(dir, token, app).ok()
    });
    let Some(viewer) = viewer else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let sessions = &state.session_registry;
    let session = sessions.create_session(SessionType::Capsule, None).await;
    if let Some(old) = state.shells.note_screen(&session.token, viewer) {
        sessions.invalidate_session(&old).await;
    }
    Json(serde_json::json!(AttachResponse {
        token: session.token,
        session_type: "screen".into(),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::post, Router};
    use elastos_runtime::primitives::audit::AuditLog;
    use tower::ServiceExt;

    fn test_router(secret: &str) -> Router {
        let state = AttachState {
            data_dir: None,
            session_registry: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
            secret: secret.to_string(),
            shells: AttachShells::default(),
        };
        Router::new()
            .route("/api/auth/attach", post(attach))
            .with_state(state)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn attach_uses_configured_home_on_both_server_routers() {
        use crate::api::server::{build_router, ServerConfig};
        use elastos_runtime::capability::{
            CapabilityManager, CapabilityStore, PendingRequestStore,
        };
        use elastos_runtime::primitives::metrics::MetricsManager;

        if !crate::binaries::run_isolated(
            "api::handlers::attach::tests::attach_uses_configured_home_on_both_server_routers",
        ) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_DATA_HOME", home.path().join("default"));
        std::env::remove_var("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR");
        let dir = tempfile::tempdir().unwrap();
        let default = crate::sources::default_data_dir();
        assert!(default.starts_with(home.path()));
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&default)
            .unwrap();
        assert!(!crate::api::auth_gateway::owner_setup_completed(&default).unwrap());
        let mut auth = crate::auth::AuthState::default();
        auth.owner_setup_completed_at = Some(1);
        crate::auth::save_auth_state(dir.path(), &auth, None).unwrap();
        for agents_only in [false, true] {
            let storage =
                elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                    .await
                    .unwrap();
            let audit = Arc::new(AuditLog::new());
            let store = Arc::new(CapabilityStore::new());
            let app = build_router(ServerConfig {
                runtime: Arc::new(crate::runtime::Runtime::with_providers_and_component(
                    Arc::new(storage),
                    vec![],
                    None,
                )),
                session_registry: Arc::new(SessionRegistry::new(audit.clone())),
                capability_manager: Arc::new(CapabilityManager::new(
                    store.clone(),
                    audit.clone(),
                    Arc::new(MetricsManager::new()),
                )),
                capability_store: store,
                pending_store: Arc::new(PendingRequestStore::new(audit.clone())),
                audit_log: Some(audit),
                namespace_store: None,
                provider_registry: None,
                identity_state: None,
                docs_dir: None,
                addr: "127.0.0.1:0".into(),
                capsule_dir: None,
                data_dir: Some(dir.path().into()),
                local_apps_dir: None,
                tls_config: None,
                supervisor: None,
                ready_tx: None,
                attach_secret: Some("test-secret".into()),
                host_helpers: vec![],
                agents_only,
                listener: None,
            })
            .unwrap();
            for principal in [
                "",
                "person:local:unknown",
                "person:other",
                "device:did:x",
                "agent:v2:x",
                "other",
            ] {
                let expected = if principal.is_empty() {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                };
                let body = serde_json::json!({
                    "secret":"test-secret",
                    "scope":"shell",
                    "principal":principal
                });
                let response = app
                    .clone()
                    .oneshot(
                        Request::post("/api/auth/attach")
                            .header("content-type", "application/json")
                            .body(Body::from(body.to_string()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    expected,
                    "agents_only={agents_only} principal={principal}"
                );
            }
        }
    }

    #[tokio::test]
    async fn attach_returns_token_for_valid_secret() {
        let app = test_router("test-secret-123");
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/attach")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        r#"{"secret":"test-secret-123","scope":"client"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json.get("token").and_then(|t| t.as_str()).is_some());
        assert_eq!(json["session_type"], "capsule");
    }

    #[tokio::test]
    async fn attach_returns_shell_session_for_shell_scope() {
        let app = test_router("secret");
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/attach")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"secret":"secret","scope":"shell"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["session_type"], "shell");
    }

    #[tokio::test]
    async fn a_program_that_only_checks_the_secret_gets_no_session() {
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let app = Router::new()
            .route("/api/auth/attach", post(attach))
            .with_state(AttachState {
                data_dir: None,
                session_registry: sessions.clone(),
                secret: "secret".into(),
                shells: AttachShells::default(),
            });
        for (secret, status) in [("secret", StatusCode::OK), ("wrong", StatusCode::FORBIDDEN)] {
            let body = serde_json::json!({ "secret": secret, "scope": "check" });
            let request = Request::post("/api/auth/attach")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let answer = app.clone().oneshot(request).await.unwrap();
            assert_eq!(answer.status(), status);
            assert_eq!(sessions.session_count().await, 0);
        }
    }

    #[tokio::test]
    async fn attach_rejects_wrong_secret() {
        let app = test_router("correct-secret");
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/attach")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"secret":"wrong-secret","scope":"client"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    /// Verify that the attach route works when merged with other routers
    /// that have auth middleware. This catches the routing bug where
    /// auth middleware intercepts the public attach endpoint.
    #[tokio::test]
    async fn attach_route_not_intercepted_by_auth_middleware() {
        use crate::api::middleware::{auth_middleware, ApiState};
        use axum::middleware as axum_middleware;

        let registry = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));

        let attach_state = AttachState {
            data_dir: None,
            session_registry: registry.clone(),
            secret: "the-secret".to_string(),
            shells: AttachShells::default(),
        };
        let attach_routes = Router::new()
            .route("/api/auth/attach", post(attach))
            .with_state(attach_state);

        let api_state = ApiState {
            session_registry: registry,
        };
        let auth_routes = Router::new()
            .route("/api/session", axum::routing::get(|| async { "ok" }))
            .layer(axum_middleware::from_fn_with_state(
                api_state,
                auth_middleware,
            ));

        let app = Router::new().merge(attach_routes).merge(auth_routes);

        // Attach should work without Authorization header
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/attach")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"secret":"the-secret","scope":"client"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "attach endpoint should not require Authorization header"
        );
    }
}
