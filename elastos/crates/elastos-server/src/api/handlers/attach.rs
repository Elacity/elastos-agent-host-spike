use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use subtle::ConstantTimeEq;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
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
    pub session_registry: Arc<SessionRegistry>,
    /// The expected secret (from runtime-coords.json).
    pub secret: String,
    pub shells: AttachShells,
    /// Home authority store, or None when this endpoint serves ordinary attaches only.
    pub data_dir: Option<PathBuf>,
}

#[derive(serde::Deserialize)]
pub struct AttachRequest {
    /// The attach secret from runtime-coords.json.
    pub secret: String,
    /// Requested scope: "shell" or "client" (default: "client").
    #[serde(default = "default_scope")]
    pub scope: String,
    /// Legacy input, ignored. A signed Home launch header binds a frame shell.
    #[serde(default)]
    pub principal: String,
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
    headers: HeaderMap,
    Json(body): Json<AttachRequest>,
) -> impl IntoResponse {
    if !bool::from(
        Sha256::digest(body.secret.as_bytes()).ct_eq(&Sha256::digest(state.secret.as_bytes())),
    ) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "invalid attach secret"})),
        )
            .into_response();
    }

    let frame_principal = if headers.contains_key("x-elastos-home-token") {
        let verified = (|| -> anyhow::Result<_> {
            let dir = state
                .data_dir
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("frame authority is unavailable"))?;
            let token = crate::api::gateway::single_home_launch_token_header(&headers)?
                .ok_or_else(|| anyhow::anyhow!("frame launch context is required"))?;
            crate::api::gateway::require_carried_home_launch_token(
                dir,
                &token,
                &[crate::api::gateway::HOME_CAPSULE_ID],
            )
        })();
        match verified {
            Ok(launch) => Some(launch.context.principal_id().to_string()),
            Err(_) => {
                return (StatusCode::FORBIDDEN, "invalid frame launch context").into_response()
            }
        }
    } else {
        None
    };

    let session_type = match body.scope.as_str() {
        "shell" => SessionType::Shell,
        _ => SessionType::Capsule,
    };

    let session = state
        .session_registry
        .create_session(session_type, None)
        .await;
    if let Some(principal) = frame_principal.filter(|_| session.is_shell()) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::post, Router};
    use elastos_runtime::primitives::audit::AuditLog;
    use tower::ServiceExt;

    fn test_router(secret: &str) -> Router {
        let state = AttachState {
            session_registry: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
            secret: secret.to_string(),
            shells: AttachShells::default(),
            data_dir: None,
        };
        Router::new()
            .route("/api/auth/attach", post(attach))
            .with_state(state)
    }

    #[tokio::test]
    async fn attach_ignores_body_principal() {
        let shells = AttachShells::default();
        let state = AttachState {
            session_registry: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
            secret: "secret".to_string(),
            shells: shells.clone(),
            data_dir: None,
        };
        let app = Router::new()
            .route("/api/auth/attach", post(attach))
            .with_state(state);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/attach")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"secret":"secret","scope":"shell","principal":"someone-else"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            shells.frame_principal(body["token"].as_str().unwrap()),
            None
        );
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

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_attach_requires_a_single_valid_home_context() {
        use crate::api::gateway as home;
        let dir = tempfile::tempdir().unwrap();
        let context =
            home::bind_device_session_grant(dir.path(), &[crate::api::gateway::HOME_CAPSULE_ID])
                .unwrap();
        let token = home::issue_home_launch_token_with_context(
            dir.path(),
            crate::api::gateway::HOME_CAPSULE_ID,
            &context,
        )
        .unwrap();
        let expired = home::issue_expired_home_launch_token_with_context(
            dir.path(),
            crate::api::gateway::HOME_CAPSULE_ID,
            &context,
        )
        .unwrap();
        let shells = AttachShells::default();
        let state = AttachState {
            session_registry: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
            secret: "secret".into(),
            shells: shells.clone(),
            data_dir: Some(dir.path().into()),
        };
        let app = Router::new()
            .route("/api/auth/attach", post(attach))
            .with_state(state);
        for (header, duplicate, expected) in [
            (&token[..], false, StatusCode::OK),
            ("bad", false, StatusCode::FORBIDDEN),
            (&expired[..], false, StatusCode::FORBIDDEN),
            ("", false, StatusCode::FORBIDDEN),
            (&token[..], true, StatusCode::FORBIDDEN),
        ] {
            let mut request = Request::builder()
                .method("POST")
                .uri("/api/auth/attach")
                .header("content-type", "application/json")
                .header("x-elastos-home-token", header);
            if duplicate {
                request = request.header("x-elastos-home-token", header);
            }
            let response = app
                .clone()
                .oneshot(
                    request
                        .body(Body::from(
                            r#"{"secret":"secret","scope":"shell","principal":"body-principal"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            if expected == StatusCode::OK {
                let bytes = axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    shells
                        .frame_principal(body["token"].as_str().unwrap())
                        .as_deref(),
                    Some(context.principal_id())
                );
            }
        }
        for secret in ["", "s", "secret-with-extra-length"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/auth/attach")
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::json!({"secret":secret}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        let response = test_router("secret")
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/attach")
                    .header("content-type", "application/json")
                    .header("x-elastos-home-token", token)
                    .body(Body::from(r#"{"secret":"secret","scope":"shell"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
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
            session_registry: registry.clone(),
            secret: "the-secret".to_string(),
            shells: AttachShells::default(),
            data_dir: None,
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
