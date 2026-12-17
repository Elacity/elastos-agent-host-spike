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
}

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

    pub fn forget(&self, token: &str) {
        let Ok(mut set) = self.inner.lock() else {
            return;
        };
        set.frame.retain(|(kept, _)| kept != token);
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
    /// Requested scope: "shell" or "client" (default: "client").
    #[serde(default = "default_scope")]
    pub scope: String,
    /// The principal a frame shell is bound to. Empty for every other attach.
    ///
    /// The device owns the session. Human principals require Home sign-in.
    #[serde(default)]
    pub principal: String,
    /// Gateway carries the signed Home credential only for a frame shell.
    pub home_token: Option<String>,
}

fn default_scope() -> String {
    "client".into()
}

#[derive(serde::Serialize)]
pub struct AttachResponse {
    pub token: String,
    pub session_type: String,
}

fn principal_allowed(state: &AttachState, body: &AttachRequest) -> bool {
    use crate::api::gateway;
    let principal = body.principal.as_str();
    if principal.is_empty() {
        return body.home_token.is_none();
    }
    let Some(dir) = state.data_dir.as_deref() else {
        return false;
    };
    if principal.trim() != principal {
        return false;
    }
    if let Some(token) = &body.home_token {
        return body.scope == "shell"
            && gateway::verify_frame_principal(dir, token, principal).is_ok();
    }
    // Keep local diagnostics separate from Home sign-in.
    crate::auth::reads::verify_ready(&gateway::home_launch_auth_data_dir(dir)).is_ok_and(|auth| {
        if auth.owner_setup_completed() && principal.starts_with("person:") {
            return false;
        }
        !auth.state().principals.iter().any(|record| {
            record.kind == crate::auth::PrincipalKind::Human && record.principal_id == principal
        })
    })
}

/// POST /api/auth/attach
///
/// Compares the posted secret with the process secret and returns a session token.
pub async fn attach(
    State(state): State<AttachState>,
    Json(body): Json<AttachRequest>,
) -> impl IntoResponse {
    if body.secret != state.secret {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "invalid attach secret"})),
        )
            .into_response();
    }

    if !principal_allowed(&state, &body) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "Sign in to Home to use this principal."})),
        )
            .into_response();
    }

    let session_type = match body.scope.as_str() {
        "shell" => SessionType::Shell,
        _ => SessionType::Capsule,
    };

    let session = state
        .session_registry
        .create_session(session_type, None)
        .await;
    if session.is_shell() && !body.principal.is_empty() {
        // The dropped shell is a dead session. The next poll is 401 and
        // attaches once more. An ordinary shell is not in this list.
        if let Some(old) = state.shells.note_frame(&session.token, &body.principal) {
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
            for (principal, expected) in [
                ("", StatusCode::OK),
                ("person:local:unknown", StatusCode::FORBIDDEN),
            ] {
                let body = serde_json::json!({"secret":"test-secret", "scope":"shell", "principal":principal});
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
                assert_eq!(response.status(), expected, "agents_only={agents_only}");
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
