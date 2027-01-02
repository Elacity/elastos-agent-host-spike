//! Generic provider proxy handler
//!
//! POST /api/provider/:scheme/:op
//! Routes arbitrary JSON to any registered provider capsule.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Extension, Json,
};
use serde_json::Value;

use crate::provider_resource::{
    agent_signing_custody_refusal, agents_area_refusal, build_capability_resource,
    ensure_generic_wallet_capability, in_agents_area, provider_operation_action,
};
use crate::resource_bridge::reject_localhost_user_area_path;
use elastos_runtime::capability::{Action, CapabilityManager, ResourceId};
use elastos_runtime::provider::{ProviderError, ProviderRegistry};
use elastos_runtime::session::Session;

/// Shared state for the provider proxy handler
#[derive(Clone)]
pub struct ProviderProxyState {
    pub registry: Arc<ProviderRegistry>,
    pub capability_manager: Option<Arc<CapabilityManager>>,
    /// This Home's data folder. The local-apps refusal is stored for this path.
    pub data_dir: std::path::PathBuf,
}

/// Error code for a session API call to the Runtime-owned IPFS provider.
pub const IPFS_SESSION_PROXY_DENIED: &str = "ipfs_session_proxy_denied";
pub const OBJECT_SESSION_PROXY_DENIED: &str = "object_session_proxy_denied";

pub(crate) fn inspect_name(scheme: String) -> String {
    if scheme.eq_ignore_ascii_case("inspect") {
        "inspect".into()
    } else {
        scheme
    }
}

/// POST /api/provider/:scheme/:op
///
/// Generic proxy — validates capability, forwards JSON to provider, returns response.
/// The `op` from the URL path is merged into the JSON body.
pub async fn provider_proxy(
    State(state): State<ProviderProxyState>,
    Extension(session): Extension<Session>,
    Path((scheme, op)): Path<(String, String)>,
    headers: HeaderMap,
    body: String,
) -> Result<Json<Value>, (StatusCode, String)> {
    let owner_shell = session.is_shell() && !headers.contains_key("X-Elastos-Capsule-Id");
    // The Runtime owns IPFS and reaches the provider through its own registry
    // calls. A session body must not select host paths for that provider. The
    // registry lowercases schemes, so this gate ignores case too.
    if elastos_common::localhost::is_numbered_exit_scheme(&scheme) {
        return Err((StatusCode::FORBIDDEN, "Runtime owns Exit access".into()));
    }
    if scheme.eq_ignore_ascii_case("ipfs") {
        return Err((
            StatusCode::FORBIDDEN,
            format!("{IPFS_SESSION_PROXY_DENIED}: Runtime owns IPFS access"),
        ));
    }
    if scheme.eq_ignore_ascii_case("object") {
        return Err((
            StatusCode::FORBIDDEN,
            format!("{OBJECT_SESSION_PROXY_DENIED}: Runtime owns object storage access"),
        ));
    }
    // This route has no person to send as, so messages stay on the app bridge.
    if scheme.eq_ignore_ascii_case("messaging") || scheme.eq_ignore_ascii_case("connections") {
        return Err((
            StatusCode::FORBIDDEN,
            "only apps reach the apps of other people".into(),
        ));
    }
    // In a process that Home started, an app reads this Home's identity on the
    // app bridge. That process has a key of its own, and this route could only
    // answer with that one.
    if scheme.eq_ignore_ascii_case("did")
        && !owner_shell
        && crate::api::gateway::identity_home_gave().is_some()
    {
        return Err((
            StatusCode::FORBIDDEN,
            "an app reads this Home's identity on the app bridge".into(),
        ));
    }
    // The owner's shell hears the file sentence before the body is parsed.
    // Every other caller meets the grant check first.
    if scheme.eq_ignore_ascii_case("localhost") && owner_shell {
        if let Some(sentence) = crate::local_apps::await_local_apps_decision(&state.data_dir).await
        {
            return Err((StatusCode::SERVICE_UNAVAILABLE, sentence));
        }
    }

    // Build request JSON first (need body for AI resource construction)
    let mut request: Value = if body.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&body)
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("Invalid JSON body: {}", e)))?
    };
    request["op"] = Value::String(op.clone());
    // This route has no principal to stamp a model run binding from; runs go
    // through the gateway or the in-Runtime Bus, which stamp one.
    if scheme.eq_ignore_ascii_case("model") && op != "offers_list" {
        return Err((
            StatusCode::FORBIDDEN,
            "principal_context_required: model runs require a principal-scoped launch context"
                .to_string(),
        ));
    }

    // A launch name is the Runtime's own to answer, in its bridge, for the
    // program of a content launch. No provider serves it, from anyone.
    if scheme == "launch" {
        return Err((
            StatusCode::NOT_FOUND,
            "no content launch binds this name".to_string(),
        ));
    }

    // These three operations carry a Carrier socket address. An app grant
    // cannot name them. A shell session on this process reaches the handler.
    if scheme == "peer" && crate::carrier::is_private_carrier_address_op(&op) {
        return dispatch_private_carrier(&state, &session, &headers, &op, &request).await;
    }

    let scheme = inspect_name(scheme);
    let resource = build_capability_resource(&scheme, &op, &request)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg))?;
    let required_action = provider_operation_action(&scheme, &op).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            format!("Unsupported provider operation action mapping: {scheme}/{op}"),
        )
    })?;
    ensure_generic_wallet_capability(&resource, required_action)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg))?;
    // Agent journals and the signing-key directory, for every session, before
    // any token is looked at: the localhost resource is the rooted path.
    if scheme == "localhost" {
        if let Some((code, message)) = agent_signing_custody_refusal(&resource, &op) {
            return Err((StatusCode::FORBIDDEN, format!("{code}: {message}")));
        }
        if let Some((code, message)) = agents_area_refusal(&resource, &op) {
            return Err((StatusCode::FORBIDDEN, format!("{code}: {message}")));
        }
        // This route reaches the plain localhost provider, without principal-root
        // protection or the revision check, so no Agents path may use it at all.
        if in_agents_area(&resource) {
            return Err((
                StatusCode::FORBIDDEN,
                "principal_context_required: Agent journals are reachable only through the in-Runtime protected storage bridge".to_string(),
            ));
        }
        // No session reaches a user area on this route, the owner's shell
        // included: the plain localhost provider has no principal-root
        // protection. The Agents rule above runs first so its codes stay.
        if let Some(path) = request.get("path").and_then(Value::as_str) {
            reject_localhost_user_area_path(path)
                .map_err(|message| (StatusCode::FORBIDDEN, message))?;
        }
        // Forward the path the rule checked, not the raw text.
        request["path"] = Value::String(resource.clone());
    }
    if scheme == "wallet" {
        request = serde_json::json!({"op": "status"});
    }

    enforce_capability(&state, &session, &headers, &resource, required_action).await?;
    if scheme.eq_ignore_ascii_case("localhost") {
        if elastos_common::localhost::is_closed_to_apps(&resource) {
            return Err((
                StatusCode::FORBIDDEN,
                elastos_common::localhost::CLOSED_FOLDER.into(),
            ));
        }
        if let Some(sentence) = crate::local_apps::await_local_apps_decision(&state.data_dir).await
        {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                crate::local_apps::local_apps_refusal_body(&sentence, owner_shell),
            ));
        }
    }
    attach_localhost_provider_wire_token(&scheme, &op, &headers, &mut request);

    // Forward to provider
    let response = state.registry.send_raw(&scheme, &request).await;

    let response = match response {
        Ok(mut value) => {
            if scheme == "inspect" && owner_shell {
                if let Some(sentence) = crate::local_apps::local_apps_refusal(&state.data_dir) {
                    crate::inspect_provider::reveal_localhost_file_name(&mut value, &sentence);
                }
            }
            value
        }
        Err(e) => {
            if scheme.eq_ignore_ascii_case("localhost") {
                if let ProviderError::Provider(ref message) = e {
                    if let Some(sentence) =
                        crate::local_apps::sentence_from_local_apps_provider_error(message)
                    {
                        return Err((
                            StatusCode::SERVICE_UNAVAILABLE,
                            crate::local_apps::local_apps_refusal_body(sentence, owner_shell),
                        ));
                    }
                }
            }
            return Ok(Json(serde_json::json!({
                "status": "error",
                "code": "provider_error",
                "message": e.to_string(),
            })));
        }
    };

    Ok(Json(response))
}

async fn dispatch_private_carrier(
    state: &ProviderProxyState,
    session: &Session,
    headers: &HeaderMap,
    op: &str,
    request: &Value,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !session.is_shell()
        || headers.contains_key("X-Elastos-Capsule-Id")
        || headers.contains_key("X-Capability-Token")
    {
        return Err((
            StatusCode::FORBIDDEN,
            "Carrier address operations stay on the private handler".to_string(),
        ));
    }
    let forwarded = private_carrier_forward_body(op, request)?;
    let response = match state.registry.send_raw("peer", &forwarded).await {
        Ok(value) => value,
        Err(err) => serde_json::json!({
            "status": "error",
            "code": "provider_error",
            "message": err.to_string(),
        }),
    };
    Ok(Json(response))
}

fn private_carrier_forward_body(op: &str, request: &Value) -> Result<Value, (StatusCode, String)> {
    let rejected = || {
        (
            StatusCode::BAD_REQUEST,
            "private Carrier request is not accepted".to_string(),
        )
    };
    let Some(object) = request.as_object() else {
        return Err(rejected());
    };
    let mut forwarded = serde_json::Map::new();
    forwarded.insert("op".to_string(), Value::String(op.to_string()));
    match op {
        "get_ticket" => {
            for (key, value) in object {
                if key == "op" {
                    continue;
                }
                if key == "exported" && value.as_bool() == Some(true) {
                    forwarded.insert("exported".to_string(), Value::Bool(true));
                    continue;
                }
                // The ticket `elastos chat` shares beyond this host (#336).
                if key == "shared" && value.as_bool() == Some(true) {
                    forwarded.insert("shared".to_string(), Value::Bool(true));
                    continue;
                }
                return Err(rejected());
            }
        }
        "connect" | "remember_peer" => {
            let mut ticket = None;
            for (key, value) in object {
                if key == "op" {
                    continue;
                }
                if key != "ticket" || ticket.is_some() {
                    return Err(rejected());
                }
                let Some(text) = value.as_str() else {
                    return Err(rejected());
                };
                let text = text.trim();
                if text.is_empty() || text.len() > crate::carrier::PRIVATE_CARRIER_TICKET_MAX_BYTES
                {
                    return Err(rejected());
                }
                ticket = Some(text.to_string());
            }
            let Some(ticket) = ticket else {
                return Err(rejected());
            };
            forwarded.insert("ticket".to_string(), Value::String(ticket));
        }
        _ => return Err(rejected()),
    }
    Ok(Value::Object(forwarded))
}

fn attach_localhost_provider_wire_token(
    scheme: &str,
    op: &str,
    headers: &HeaderMap,
    request: &mut Value,
) {
    if scheme != "localhost"
        || !matches!(
            op,
            "read" | "write" | "list" | "delete" | "stat" | "mkdir" | "exists"
        )
        || request.get("token").is_some()
    {
        return;
    }
    let Some(token) = headers
        .get("X-Capability-Token")
        .and_then(|value| value.to_str().ok())
        .filter(|token| !token.is_empty())
    else {
        return;
    };
    if let Some(object) = request.as_object_mut() {
        object.insert("token".to_string(), Value::String(token.to_string()));
    }
}

/// Validate that the session has permission for this provider operation.
async fn enforce_capability(
    state: &ProviderProxyState,
    session: &Session,
    headers: &HeaderMap,
    resource: &str,
    required_action: Action,
) -> Result<(), (StatusCode, String)> {
    let bridge_capsule_id = headers
        .get("X-Elastos-Capsule-Id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty());
    let token_b64 = headers
        .get("X-Capability-Token")
        .and_then(|v| v.to_str().ok());

    // Existing app tokens cannot turn Runtime-owned networking into app authority.
    let canonical_resource = elastos_common::localhost::canonicalize_resource_uri(resource);
    if (canonical_resource.starts_with("localhost://exit/")
        || canonical_resource.starts_with("localhost://net/"))
        && (!session.is_shell() || headers.contains_key("X-Elastos-Capsule-Id"))
    {
        return Err((
            StatusCode::FORBIDDEN,
            "Runtime owns Exit and Net access".to_string(),
        ));
    }

    // Shell sessions keep orchestrator privilege for direct Read calls.
    // Content, availability and network writes require an explicit capability token.
    if session.is_shell() && bridge_capsule_id.is_none() && token_b64.is_none() {
        if shell_write_requires_token(resource, required_action) {
            return Err((
                StatusCode::FORBIDDEN,
                "Missing X-Capability-Token header".to_string(),
            ));
        }
        return Ok(());
    }

    let cap_mgr = match state.capability_manager {
        Some(ref mgr) => mgr,
        None => {
            return Err((
                StatusCode::FORBIDDEN,
                "Capability manager not configured — access denied (no ambient authority)"
                    .to_string(),
            ));
        }
    };

    let token_b64 = token_b64.ok_or_else(|| {
        (
            StatusCode::FORBIDDEN,
            "Missing X-Capability-Token header".to_string(),
        )
    })?;

    let token = crate::app_grant_id::grant_behind(token_b64).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            format!("Invalid capability token: {}", e),
        )
    })?;

    let resource_id = ResourceId::new(resource);

    // The token must grant this operation's required right.
    cap_mgr
        .validate(
            &token,
            session.id.as_str(),
            required_action,
            &resource_id,
            None,
        )
        .await
        .map_err(|e| (StatusCode::FORBIDDEN, format!("Capability denied: {}", e)))
}

fn shell_write_requires_token(resource: &str, required_action: Action) -> bool {
    let canonical = elastos_common::localhost::canonicalize_resource_uri(resource);
    required_action == Action::Write
        && (canonical.starts_with("elastos://content/")
            || canonical.starts_with("elastos://availability/")
            || canonical.starts_with("localhost://exit/")
            || canonical.starts_with("localhost://net/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::HeaderValue;
    use axum::http::{HeaderMap, Request};
    use axum::routing::post;
    use axum::Extension;
    use axum::Router;
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore, TokenConstraints};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    use elastos_runtime::provider::{
        Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
    };
    use elastos_runtime::session::SessionType;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    /// A folder that an app of an older Home could use answers in plain words
    /// on both ways to the localhost helper, and the helper is not asked.
    #[tokio::test]
    async fn a_closed_system_folder_says_that_its_files_are_still_there() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let home = tempfile::tempdir().unwrap();
        let provider = Arc::new(CapturingSchemeProvider::new("localhost"));
        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::replace_builtin(&registry, "localhost", provider.clone())
            .await
            .expect("test provider claim");
        let session = Extension(Session::new(SessionType::Shell, None));
        let sentence = elastos_common::localhost::CLOSED_FOLDER;
        for op in ["read", "write", "list", "delete"] {
            let refused = provider_proxy(
                State(ProviderProxyState {
                    registry: registry.clone(),
                    capability_manager: None,
                    data_dir: home.path().to_path_buf(),
                }),
                session.clone(),
                Path(("localhost".to_string(), op.to_string())),
                HeaderMap::new(),
                r#"{"path":"localhost://ElastOS/Notes/a.txt","content":[]}"#.to_string(),
            )
            .await
            .unwrap_err();
            assert_eq!(refused, (StatusCode::FORBIDDEN, sentence.to_string()));
        }
        let read = crate::api::handlers::storage::read_file(
            State(crate::api::handlers::storage::ProviderStorageState {
                registry,
                capability_manager: None,
                audit_log: None,
                storage_quota_mb: 0,
                data_dir: home.path().to_path_buf(),
            }),
            session,
            HeaderMap::new(),
            Path("ElastOS/Notes/a.txt".to_string()),
        )
        .await
        .unwrap_err();
        assert!(format!("{read:?}").contains(sentence), "{read:?}");
        assert!(provider.requests.lock().await.is_empty());
    }

    #[tokio::test]
    async fn a_localhost_refusal_is_503_when_the_public_tree_is_not_the_home() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let home = tempfile::tempdir().unwrap();
        let public_tree = tempfile::tempdir().unwrap();
        let sentence = "Users/secret.bin is not readable. Make it readable or move it out of the folder, then restart.";
        crate::local_apps::set_local_apps_refusal(home.path(), Some(sentence.to_string()));
        let missed = provider_proxy(
            State(ProviderProxyState {
                registry: Arc::new(ProviderRegistry::new()),
                capability_manager: None,
                data_dir: home.path().to_path_buf(),
            }),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("localhost".to_string(), "read".to_string())),
            HeaderMap::new(),
            String::new(),
        )
        .await;
        match missed {
            Err((status, body)) => {
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(body, sentence);
            }
            Ok(json) => panic!("the home refusal came back as HTTP 200: {json:?}"),
        }

        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(crate::local_apps::RefusingLocalhostProvider::new(
                sentence.to_string(),
            )),
        )
        .await
        .expect("test provider claim");
        let forwarded = provider_proxy(
            State(ProviderProxyState {
                registry,
                capability_manager: None,
                data_dir: public_tree.path().to_path_buf(),
            }),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("localhost".to_string(), "read".to_string())),
            HeaderMap::new(),
            r#"{"path":"MyWebSite/secret.bin"}"#.to_string(),
        )
        .await;
        match forwarded {
            Err((status, body)) => {
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(body, sentence);
            }
            Ok(json) => panic!("a missed home lookup returned HTTP 200: {json:?}"),
        }
    }

    #[tokio::test]
    async fn session_proxy_refuses_object_and_numbered_exit_before_body_parse() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("object"));
        registry
            .register_sub_provider("object", provider.clone())
            .await
            .unwrap();
        for kind in [SessionType::Shell, SessionType::Capsule] {
            let app = Router::new()
                .route("/api/provider/:scheme/:op", post(provider_proxy))
                .layer(Extension(Session::new(kind, None)))
                .with_state(ProviderProxyState {
                    data_dir: std::path::PathBuf::new(),
                    registry: registry.clone(),
                    capability_manager: None,
                });
            for scheme in [
                "exit:01-02",
                "EXIT%3A01-02",
                "messaging",
                "Messaging",
                "connections",
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::post(format!("/api/provider/{scheme}/open_stream"))
                            .body(Body::from("{invalid"))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
            }
            for op in ["read", "write", "list", "delete"] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri(format!("/api/provider/object/{op}"))
                            .body(Body::from("{invalid"))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{op}");
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                assert!(
                    String::from_utf8_lossy(&body).contains(OBJECT_SESSION_PROXY_DENIED),
                    "{op}"
                );
            }
        }
        assert!(provider.requests.lock().await.is_empty());
    }

    #[tokio::test]
    async fn session_proxy_http_refuses_ipfs_destination_operations() {
        let app = Router::new()
            .route("/api/provider/:scheme/:op", post(provider_proxy))
            .layer(Extension(Session::new(SessionType::Shell, None)))
            .with_state(ProviderProxyState {
                data_dir: std::path::PathBuf::new(),
                registry: Arc::new(ProviderRegistry::new()),
                capability_manager: None,
            });
        for op in ["cat_to_path", "download_directory"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/provider/ipfs/{op}"))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"cid":"fixture-cid", "dest":"/tmp/link/../file"})
                                .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{op}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(
                String::from_utf8_lossy(&body).contains(IPFS_SESSION_PROXY_DENIED),
                "{op}"
            );
        }
    }

    #[tokio::test]
    async fn session_proxy_http_refuses_entire_localhost_user_areas() {
        // Every session is refused, the owner's shell too: this route reaches
        // the plain localhost provider, which has no principal-root protection.
        for kind in [SessionType::Shell, SessionType::Capsule] {
            let registry = Arc::new(ProviderRegistry::new());
            let provider = Arc::new(CapturingSchemeProvider::new("localhost"));
            crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
                .await
                .expect("test provider claim");
            let app = Router::new()
                .route("/api/provider/:scheme/:op", post(provider_proxy))
                .layer(Extension(Session::new(kind, None)))
                .with_state(ProviderProxyState {
                    data_dir: std::path::PathBuf::new(),
                    registry,
                    capability_manager: None,
                });
            for path in [
                "Users/self/Documents/a.md",
                "Users/other/Documents/a.md",
                "Users",
                "UsersAI",
                "UsersAI/agent/Documents/a.md",
                " Users/self/Documents/a.md",
                "Users/link/../Documents/a.md",
                "Users/dangling",
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/api/provider/localhost/read")
                            .header("content-type", "application/json")
                            .body(Body::from(serde_json::json!({"path": path}).to_string()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{kind:?} {path}");
            }
            assert!(provider.requests.lock().await.is_empty(), "{kind:?}");
        }
    }

    #[tokio::test]
    async fn session_proxy_refuses_agent_signing_custody_with_operation_not_allowed() {
        for kind in [SessionType::Shell, SessionType::Capsule] {
            let registry = Arc::new(ProviderRegistry::new());
            let provider = Arc::new(CapturingSchemeProvider::new("localhost"));
            crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
                .await
                .expect("test provider claim");
            let app = Router::new()
                .route("/api/provider/:scheme/:op", post(provider_proxy))
                .layer(Extension(Session::new(kind, None)))
                .with_state(ProviderProxyState {
                    data_dir: std::path::PathBuf::new(),
                    registry,
                    capability_manager: None,
                });

            for path in [
                "localhost://UsersAI/agent-root/.AppData/ElastOS/Agent/signing-key.json",
                "UsersAI/agent-root/.appdata/ELASTOS/agent/signing-key.json",
                "localhost://UsersAI/agent-root/./.AppData//ElastOS/Agent",
            ] {
                for op in [
                    "read", "list", "write", "delete", "stat", "mkdir", "exists", "resolve",
                ] {
                    let response = app
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method("POST")
                                .uri(format!("/api/provider/localhost/{op}"))
                                .header("content-type", "application/json")
                                .body(Body::from(
                                    serde_json::json!({"path": path, "data": "x"}).to_string(),
                                ))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(
                        response.status(),
                        StatusCode::FORBIDDEN,
                        "{kind:?} {op} {path}"
                    );
                    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                        .await
                        .unwrap();
                    let text = String::from_utf8_lossy(&body);
                    assert!(
                        text.starts_with("operation_not_allowed:")
                            && text.contains("Runtime protects this agent's signing key"),
                        "{kind:?} {op} {path}: {text}"
                    );
                }
            }

            for ancestor in [
                "localhost://UsersAI/agent-root",
                "localhost://UsersAI/agent-root/.AppData",
                "UsersAI/agent-root/.appdata/ELASTOS",
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/api/provider/localhost/delete")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({"path": ancestor}).to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::FORBIDDEN,
                    "{kind:?} delete {ancestor}"
                );
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let text = String::from_utf8_lossy(&body);
                let expected = "This folder holds an agent's signing key and cannot be deleted";
                assert!(
                    text.starts_with("operation_not_allowed:") && text.contains(expected),
                    "{kind:?} delete {ancestor}: {text}"
                );
            }
            assert!(provider.requests.lock().await.is_empty(), "{kind:?}");
        }
    }

    // These routes have no principal-bound provider entrance for a launched
    // agent. The same-root checks therefore assert closure on this route.
    async fn s5_launched_agent() -> (
        crate::api::routes::tests::ProbeLaunch,
        String,
        String,
        String,
    ) {
        let home = crate::api::routes::tests::ProbeLaunch::new(&["s5-x", "s5-y"]).await;
        let x = home.agents[0].clone();
        let y = home.agents[1].clone();
        let vm_id = home.launched_instance_id(&x).await;
        let x_root = home.root(&x);
        let y_root = home.root(&y);
        let y_file = home
            .data_dir
            .join(y_root.trim_start_matches("localhost://"))
            .join("memory/notes.md");
        std::fs::create_dir_all(y_file.parent().unwrap()).unwrap();
        std::fs::write(y_file, b"Y private bytes").unwrap();
        (home, vm_id, x_root, y_root)
    }

    fn s5_y_file_unchanged(home: &crate::api::routes::tests::ProbeLaunch, y_root: &str) {
        let y_file = home
            .data_dir
            .join(y_root.trim_start_matches("localhost://"))
            .join("memory/notes.md");
        assert_eq!(std::fs::read(y_file).unwrap(), b"Y private bytes");
    }

    async fn s5_proxy_request(
        scheme: &'static str,
        op: &str,
        body: Value,
        vm_id: &str,
        owner: &str,
    ) -> (
        Arc<CapturingSchemeProvider>,
        Result<Json<Value>, (StatusCode, String)>,
    ) {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new(scheme));
        if scheme == "localhost" {
            crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
                .await
                .expect("test provider claim");
        } else {
            registry
                .register_sub_provider(scheme, provider.clone())
                .await
                .unwrap();
        }
        let manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let session = Session::with_owner(
            SessionType::Capsule,
            Some(vm_id.to_owned()),
            owner.to_owned(),
        );
        let resource = build_capability_resource(scheme, op, &body).unwrap();
        let action = provider_operation_action(scheme, op).unwrap();
        let token = manager.grant(
            session.id.as_str(),
            ResourceId::new(resource),
            action,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let result = provider_proxy(
            State(ProviderProxyState {
                data_dir: std::path::PathBuf::new(),
                registry,
                capability_manager: Some(manager),
            }),
            Extension(session),
            Path((scheme.to_owned(), op.to_owned())),
            headers,
            body.to_string(),
        )
        .await;
        (provider, result)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn s5_p5_object_proxy_refuses_x_and_y_objects() {
        if crate::agents::require_build().is_err() {
            return;
        }
        let (home, vm, x_root, y_root) = s5_launched_agent().await;
        let x = home.agents[0].clone();
        let y = home.agents[1].clone();
        for (principal, root) in [(&y, &y_root), (&x, &x_root)] {
            for op in [
                "roots",
                "list",
                "stat",
                "read",
                "download",
                "write",
                "mkdir",
                "rename",
                "move",
                "copy",
                "trash",
                "restore",
                "delete_permanently",
                "empty_trash",
                "status",
                "events",
                "publish",
                "unpublish",
                "repair",
                "share",
                "list_runtime_custody",
                "import_runtime_custody",
                "buy",
                "open_viewer",
                "read_viewer",
                "close_viewer",
            ] {
                let body = serde_json::json!({"principal_id": principal, "uri": format!("{root}/memory/notes.md"), "target_parent_uri": format!("{root}/memory"), "destination_uri": format!("{root}/memory")});
                // The route must refuse before a provider interprets an object body.
                let (provider, result) = s5_proxy_request("object", op, body, &vm, &x).await;
                assert_eq!(
                    result.expect_err(op).0,
                    StatusCode::FORBIDDEN,
                    "P5 {op} {principal}"
                );
                assert!(
                    provider.requests.lock().await.is_empty(),
                    "P5 {op} {principal}"
                );
            }
        }
        assert!(home.pending_store.list_pending().await.is_empty());
        s5_y_file_unchanged(&home, &y_root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn s5_p6_localhost_proxy_refuses_x_and_y_roots() {
        if crate::agents::require_build().is_err() {
            return;
        }
        let (home, vm, x_root, y_root) = s5_launched_agent().await;
        let x = home.agents[0].clone();
        let y_segment = y_root.strip_prefix("localhost://UsersAI/").unwrap();
        let spellings = [
            y_root.clone(),
            format!("{y_root}/memory/notes.md"),
            "localhost://UsersAI".to_owned(),
            "localhost://UsersAI/".to_owned(),
            format!("localhost://UsersAI/./{y_segment}/memory/notes.md"),
            format!("localhost://UsersAI//{y_segment}/memory/notes.md"),
            format!("{x_root}/../{y_segment}/memory/notes.md"),
        ];
        let own_file = format!("{x_root}/memory/notes.md");
        for path in spellings
            .iter()
            .map(String::as_str)
            .chain([x_root.as_str(), own_file.as_str()])
        {
            for op in [
                "read", "list", "write", "delete", "stat", "mkdir", "exists", "resolve",
            ] {
                let body = serde_json::json!({"path": path, "data": "changed"});
                let (provider, result) = s5_proxy_request("localhost", op, body, &vm, &x).await;
                assert_eq!(
                    result.expect_err(op).0,
                    StatusCode::FORBIDDEN,
                    "P6 {op} {path}"
                );
                assert!(provider.requests.lock().await.is_empty(), "P6 {op} {path}");
            }
        }
        assert!(home.pending_store.list_pending().await.is_empty());
        s5_y_file_unchanged(&home, &y_root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn s5_p8_ipfs_proxy_refuses_x_and_y_files() {
        if crate::agents::require_build().is_err() {
            return;
        }
        let (home, vm, x_root, y_root) = s5_launched_agent().await;
        let x = home.agents[0].clone();
        for root in [&y_root, &x_root] {
            let path = home.data_dir.join(root.trim_start_matches("localhost://"));
            for op in ["add_path", "cat_to_path", "download_directory"] {
                let body = serde_json::json!({"path": path, "dest": path, "cid": "fixture"});
                let (provider, result) = s5_proxy_request("ipfs", op, body, &vm, &x).await;
                assert_eq!(
                    result.expect_err(op).0,
                    StatusCode::FORBIDDEN,
                    "P8 {op} {root}"
                );
                assert!(provider.requests.lock().await.is_empty(), "P8 {op} {root}");
            }
        }
        assert!(home.pending_store.list_pending().await.is_empty());
        s5_y_file_unchanged(&home, &y_root);
    }

    #[derive(Default)]
    struct CapturingWalletProvider {
        requests: Mutex<Vec<Value>>,
    }

    struct CapturingSchemeProvider {
        scheme: &'static str,
        requests: Mutex<Vec<Value>>,
    }

    impl CapturingSchemeProvider {
        fn new(scheme: &'static str) -> Self {
            Self {
                scheme,
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl Provider for CapturingWalletProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "capturing Wallet provider only supports raw status".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["wallet"]
        }

        fn name(&self) -> &'static str {
            "capturing-wallet"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({
                "status": "ok",
                "data": {
                    "provider": "wallet-provider",
                    "version": "0.2.0"
                }
            }))
        }
    }

    #[async_trait::async_trait]
    impl Provider for CapturingSchemeProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "capturing scheme provider only supports raw requests".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec![self.scheme]
        }

        fn name(&self) -> &'static str {
            "capturing-scheme"
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({ "status": "ok" }))
        }
    }

    async fn proxy_as_shell(
        scheme: &'static str,
        op: &str,
        headers: HeaderMap,
        body: &str,
    ) -> (
        Arc<CapturingSchemeProvider>,
        Result<Json<Value>, (StatusCode, String)>,
    ) {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new(scheme));
        if scheme == "localhost" {
            // localhost is a full provider, not a reserved sub-provider name.
            crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
                .await
                .expect("test provider claim");
        } else {
            registry
                .register_sub_provider(scheme, provider.clone())
                .await
                .unwrap();
        }
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: None,
        };
        let result = provider_proxy(
            State(state),
            Extension(Session::new(SessionType::Shell, None)),
            Path((scheme.to_string(), op.to_string())),
            headers,
            body.to_string(),
        )
        .await;
        (provider, result)
    }

    #[tokio::test]
    async fn shell_session_reaches_private_carrier_handler_and_a_client_does_not() {
        let (provider, result) = proxy_as_shell("peer", "get_ticket", HeaderMap::new(), "{}").await;
        let body = result.expect("shell reaches the private handler");
        assert_eq!(body.0["status"], "ok");
        assert_eq!(
            provider.requests.lock().await.clone(),
            vec![serde_json::json!({"op": "get_ticket"})]
        );

        let (provider, result) =
            proxy_as_shell("peer", "get_ticket", HeaderMap::new(), r#"{"shared":true}"#).await;
        assert!(result.is_ok());
        assert_eq!(
            provider.requests.lock().await.clone(),
            vec![serde_json::json!({"op": "get_ticket", "shared": true})]
        );
        let (_, result) = proxy_as_shell(
            "peer",
            "get_ticket",
            HeaderMap::new(),
            r#"{"shared":"yes"}"#,
        )
        .await;
        assert_eq!(
            result.expect_err("only shared: true is accepted").1,
            "private Carrier request is not accepted"
        );

        let (provider, result) =
            proxy_as_shell("peer", "connect", HeaderMap::new(), r#"{"ticket":"abc"}"#).await;
        assert!(result.is_ok());
        assert_eq!(
            provider.requests.lock().await.clone(),
            vec![serde_json::json!({"op": "connect", "ticket": "abc"})]
        );

        let mut headers = HeaderMap::new();
        headers.insert("X-Capability-Token", HeaderValue::from_static("app-grant"));
        let (provider, result) = proxy_as_shell("peer", "get_ticket", headers, "{}").await;
        let message = result.expect_err("a capability token is an app grant").1;
        assert_eq!(
            message,
            "Carrier address operations stay on the private handler"
        );
        assert!(!message.contains("app-grant"));
        assert!(provider.requests.lock().await.is_empty());

        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("peer"));
        registry
            .register_sub_provider("peer", provider.clone())
            .await
            .unwrap();
        let refused = provider_proxy(
            State(ProviderProxyState {
                data_dir: std::path::PathBuf::new(),
                registry,
                capability_manager: None,
            }),
            Extension(Session::new(SessionType::Capsule, None)),
            Path(("peer".to_string(), "get_ticket".to_string())),
            HeaderMap::new(),
            "{}".to_string(),
        )
        .await
        .expect_err("a capsule session is not the private handler");
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        assert!(!refused.1.contains("get_ticket"));
        assert!(provider.requests.lock().await.is_empty());

        let (provider, result) = proxy_as_shell(
            "peer",
            "remember_peer",
            HeaderMap::new(),
            r#"{"ticket":"abc","exported":true}"#,
        )
        .await;
        let message = result
            .expect_err("extra fields stay off the private handler")
            .1;
        assert_eq!(message, "private Carrier request is not accepted");
        assert!(!message.contains("abc"));
        assert!(provider.requests.lock().await.is_empty());
    }

    /// The provider proxy is the route every attached caller uses to reach the
    /// localhost provider. The Agents rule runs for every session, even the
    /// shell with no token, and nothing refused reaches the provider.
    #[tokio::test]
    async fn the_provider_proxy_applies_the_agents_rule_for_every_session() {
        let journal = "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal";
        for (op, path, refused) in [
            ("delete", journal, "operation_not_allowed"),
            ("mkdir", journal, "operation_not_allowed"),
            (
                "list",
                "localhost://Users/self/.AppData/Agents/agent-host",
                "operation_not_allowed",
            ),
            ("stat", journal, "operation_not_allowed"),
            ("exists", journal, "operation_not_allowed"),
            (
                "delete",
                "Users/self/.appdata/AGENTS/agent-host",
                "operation_not_allowed",
            ),
            (
                "write",
                "localhost://Users/self/.AppData/Agent\u{17f}/agent-host/tasks/demo/journal",
                "invalid_localhost_path",
            ),
            (
                "read",
                "localhost://Users/self/./.AppData/Agents/agent-host/tasks/demo/journal",
                "invalid_localhost_path",
            ),
        ] {
            let body = serde_json::json!({ "path": path }).to_string();
            let (provider, result) = proxy_as_shell("localhost", op, HeaderMap::new(), &body).await;
            let (status, message) = result.expect_err(op);
            assert_eq!(status, StatusCode::FORBIDDEN, "{op} {path}");
            assert!(message.starts_with(refused), "{op} {path}: {message}");
            assert!(provider.requests.lock().await.is_empty(), "{op} {path}");
        }
        // This route reaches the plain localhost provider, so even the exact
        // journal read or write is refused here, with any trailing whitespace.
        for (op, path) in [
            ("read", journal.to_string()),
            ("write", journal.to_string()),
            ("write", format!("{journal} ")),
            (
                "write",
                "Users/self/.AppData/Agents/agent-host/tasks/demo/journal\u{a0}".to_string(),
            ),
        ] {
            let body = serde_json::json!({ "path": path }).to_string();
            let (provider, result) = proxy_as_shell("localhost", op, HeaderMap::new(), &body).await;
            let (status, message) = result.expect_err(op);
            assert_eq!(status, StatusCode::FORBIDDEN, "{op} {path:?}");
            assert!(
                message.starts_with("principal_context_required"),
                "{op} {path:?}: {message}"
            );
            assert!(provider.requests.lock().await.is_empty(), "{op} {path:?}");
        }
        // Outside the Agents area and the user areas the request still
        // reaches the provider, with the path the rule checked (rooted,
        // trimmed), not the raw text. A user-area path is refused on this
        // route for every session (`session_proxy_http_refuses_entire_localhost_user_areas`).
        let body = serde_json::json!({ "path": " MyWebSite/Documents/old.txt " }).to_string();
        let (provider, result) =
            proxy_as_shell("localhost", "delete", HeaderMap::new(), &body).await;
        assert!(result.is_ok());
        let requests = provider.requests.lock().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]["path"],
            "localhost://MyWebSite/Documents/old.txt"
        );
    }

    #[tokio::test]
    async fn session_proxy_http_refuses_ipfs_operations() {
        let app = Router::new()
            .route("/api/provider/:scheme/:op", post(provider_proxy))
            .layer(Extension(Session::new(SessionType::Shell, None)))
            .with_state(ProviderProxyState {
                data_dir: std::path::PathBuf::new(),
                registry: Arc::new(ProviderRegistry::new()),
                capability_manager: None,
            });
        for op in ["cat_to_path", "download_directory"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/provider/ipfs/{op}"))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"cid":"fixture-cid", "dest":"/fixture/dest"})
                                .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{op}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(
                String::from_utf8_lossy(&body).contains(IPFS_SESSION_PROXY_DENIED),
                "{op}"
            );
        }
    }

    #[tokio::test]
    async fn provider_proxy_refuses_user_area_roots_before_dispatch() {
        for area in ["Users", "UsersAI"] {
            for suffix in ["", "/", "/.", "/./", "//.", "/./.", "/x/..", "/self/.."] {
                for op in ["list", "delete"] {
                    let path = format!("localhost://{area}{suffix}");
                    let (provider, result) = proxy_as_shell(
                        "localhost",
                        op,
                        HeaderMap::new(),
                        &serde_json::json!({"path": path, "recursive": true}).to_string(),
                    )
                    .await;
                    let error = result.expect_err(&path);
                    assert_eq!(error.0, StatusCode::FORBIDDEN, "{path}");
                    assert_eq!(
                        error.1,
                        if suffix.ends_with("/..") {
                            "localhost paths cannot contain .."
                        } else {
                            "Capsules cannot access a localhost user area root"
                        },
                        "{path}"
                    );
                    assert!(provider.requests.lock().await.is_empty(), "{path}");
                }
            }
        }
        for path in ["UsersAI/.", "Users/."] {
            let (provider, result) = proxy_as_shell(
                "localhost",
                "list",
                HeaderMap::new(),
                &serde_json::json!({"path": path}).to_string(),
            )
            .await;
            assert_eq!(result.expect_err(path).0, StatusCode::FORBIDDEN, "{path}");
            assert!(provider.requests.lock().await.is_empty(), "{path}");
        }
    }

    /// A process that Home started has a key of its own. No app reaches the
    /// identity service there on this route, whatever it was granted: not one
    /// that is attached itself, and not one whose request the bridge passes
    /// on. Where no identity was given, the same requests are served, so the
    /// grants and the operations here are good ones.
    #[cfg(unix)]
    #[tokio::test]
    async fn ns1_an_app_never_reaches_the_key_of_a_process_home_started() {
        if !crate::binaries::run_isolated(
            "api::handlers::provider::tests::ns1_an_app_never_reaches_the_key_of_a_process_home_started",
        ) {
            return;
        }
        async fn ask(
            kind: SessionType,
            passed_on: bool,
            granted: Option<&str>,
            scheme: &str,
            op: &str,
        ) -> (usize, Result<Json<Value>, (StatusCode, String)>) {
            let registry = Arc::new(ProviderRegistry::new());
            let provider = Arc::new(CapturingSchemeProvider::new("did"));
            registry
                .register_sub_provider("did", provider.clone())
                .await
                .unwrap();
            let manager = Arc::new(CapabilityManager::new(
                Arc::new(CapabilityStore::new()),
                Arc::new(AuditLog::new()),
                Arc::new(MetricsManager::new()),
            ));
            let session = Session::new(kind, None);
            let mut headers = HeaderMap::new();
            if passed_on {
                headers.insert("X-Elastos-Capsule-Id", HeaderValue::from_static("an-app"));
            }
            if let Some(pattern) = granted {
                let token = manager.grant(
                    session.id.as_str(),
                    ResourceId::new(pattern),
                    provider_operation_action("did", op).unwrap(),
                    TokenConstraints::default(),
                    None,
                );
                headers.insert(
                    "X-Capability-Token",
                    HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap())
                        .unwrap(),
                );
            }
            let answer = provider_proxy(
                State(ProviderProxyState {
                    data_dir: std::path::PathBuf::new(),
                    registry,
                    capability_manager: Some(manager),
                }),
                Extension(session),
                Path((scheme.to_owned(), op.to_owned())),
                headers,
                "{}".to_owned(),
            )
            .await;
            let reached = provider.requests.lock().await.len();
            (reached, answer)
        }
        // The list of `did_resource`. A name that is not there fails below,
        // where the operations are served.
        const EVERY_OPERATION: [&str; 8] = [
            "get_did",
            "resolve",
            "sign_chat_message",
            "verify",
            "verify_did_recovery",
            "get_nickname",
            "set_nickname",
            "get_persona_did",
        ];
        let env = crate::api::gateway::HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV;
        for started_by_home in [false, true] {
            match started_by_home {
                true => std::env::set_var(env, "did:key:home"),
                false => std::env::remove_var(env),
            }
            for op in EVERY_OPERATION {
                for granted in ["localhost://did/*", "elastos://did/*"] {
                    for (kind, passed_on) in
                        [(SessionType::Capsule, false), (SessionType::Shell, true)]
                    {
                        let what = format!("{kind:?} {op} {granted} {started_by_home}");
                        if !started_by_home {
                            let (reached, answer) =
                                ask(kind, passed_on, Some(granted), "did", op).await;
                            assert!(answer.is_ok(), "{what}: {answer:?}");
                            assert_eq!(reached, 1, "{what}");
                            continue;
                        }
                        for scheme in ["did", "diD", "dId", "dID", "Did", "DiD", "DId", "DID"] {
                            let (reached, answer) =
                                ask(kind, passed_on, Some(granted), scheme, op).await;
                            assert_eq!(
                                answer.unwrap_err(),
                                (
                                    StatusCode::FORBIDDEN,
                                    "an app reads this Home's identity on the app bridge".into()
                                ),
                                "{what} {scheme}"
                            );
                            assert_eq!(reached, 0, "{what} {scheme}");
                        }
                    }
                }
            }
        }
        // The owner's shell is not an app: it still meets only its own rules.
        let (_, answer) = ask(SessionType::Shell, false, None, "did", "get_did").await;
        assert!(
            !format!("{answer:?}").contains("on the app bridge"),
            "{answer:?}"
        );
    }

    /// The same refusal on the route as the program serves it, sign-in check
    /// included.
    #[cfg(unix)]
    #[tokio::test]
    async fn ns1_the_served_route_keeps_an_app_from_the_key_of_a_process_home_started() {
        if !crate::binaries::run_isolated(
            "api::handlers::provider::tests::ns1_the_served_route_keeps_an_app_from_the_key_of_a_process_home_started",
        ) {
            return;
        }
        use axum::http::header::AUTHORIZATION;
        let home = tempfile::tempdir().unwrap();
        let storage =
            elastos_storage::providers::LocalFSProvider::new(home.path().join("storage")).await;
        let runtime = crate::runtime::Runtime::with_providers_and_component(
            Arc::new(storage.unwrap()),
            Vec::new(),
            None,
        );
        let audit = Arc::new(AuditLog::new());
        let sessions = Arc::new(elastos_runtime::session::SessionRegistry::new(
            audit.clone(),
        ));
        let app_session = sessions.create_session(SessionType::Capsule, None).await;
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let store = Arc::new(CapabilityStore::new());
        let manager = Arc::new(CapabilityManager::new(
            store.clone(),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("did"));
        registry
            .register_sub_provider("did", provider.clone())
            .await
            .unwrap();
        let router = crate::api::server::build_router(crate::api::server::ServerConfig {
            runtime: Arc::new(runtime),
            session_registry: sessions,
            capability_manager: manager.clone(),
            capability_store: store,
            pending_store: Arc::new(
                elastos_runtime::capability::pending::PendingRequestStore::new(audit),
            ),
            namespace_store: None,
            provider_registry: Some(registry),
            audit_log: None,
            identity_state: None,
            docs_dir: None,
            addr: "127.0.0.1:0".into(),
            capsule_dir: None,
            local_apps_dir: None,
            data_dir: None,
            tls_config: None,
            supervisor: None,
            ready_tx: None,
            attach_secret: None,
            host_helpers: Vec::new(),
            agents_only: false,
            listener: None,
        })
        .unwrap();
        let env = crate::api::gateway::HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV;
        std::env::remove_var(env);
        for (given, status, reached) in
            [(false, StatusCode::OK, 2), (true, StatusCode::FORBIDDEN, 2)]
        {
            if given {
                std::env::set_var(env, "did:key:home");
            }
            for (session, passed_on) in [(&app_session, false), (&shell, true)] {
                let token = manager.grant(
                    session.id.as_str(),
                    ResourceId::new("localhost://did/*"),
                    Action::Execute,
                    TokenConstraints::default(),
                    None,
                );
                let mut request = Request::builder()
                    .method("POST")
                    .uri("/api/provider/did/sign_chat_message")
                    .header(AUTHORIZATION, format!("Bearer {}", session.token))
                    .header(
                        "X-Capability-Token",
                        crate::app_grant_id::id_for_app(&token).unwrap(),
                    );
                if passed_on {
                    request = request.header("X-Elastos-Capsule-Id", "an-app");
                }
                let answer = router
                    .clone()
                    .oneshot(request.body(Body::from("{}")).unwrap())
                    .await
                    .unwrap();
                assert_eq!(answer.status(), status, "{given} {passed_on}");
                let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
                    .await
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&body).contains("on the app bridge"),
                    given,
                    "{passed_on}"
                );
            }
            assert_eq!(provider.requests.lock().await.len(), reached, "{given}");
        }
    }

    #[tokio::test]
    async fn ns1_both_service_names_keep_exit_and_net_owner_only() {
        let state = ProviderProxyState {
            data_dir: Default::default(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: None,
        };
        let shell = Session::new(SessionType::Shell, None);
        let app = Session::new(SessionType::Capsule, None);
        let headers = HeaderMap::new();
        for name in ["exit/open_stream", "net/stream"] {
            for scheme in ["localhost", "elastos"] {
                let uri = format!("{scheme}://{name}");
                for (session, cause) in [
                    (&app, "Runtime owns Exit and Net access"),
                    (&shell, "Missing X-Capability-Token header"),
                ] {
                    let result =
                        enforce_capability(&state, session, &headers, &uri, Action::Write).await;
                    assert_eq!(result, Err((StatusCode::FORBIDDEN, cause.into())));
                }
            }
        }
    }

    #[tokio::test]
    async fn review559_network_writes_require_owner_tokens_and_reject_app_tokens() {
        for (scheme, op) in [
            ("exit", "http_fetch"),
            ("exit", "open_stream"),
            ("net", "http"),
            ("net", "connect"),
            ("net", "stream"),
        ] {
            let (provider, result) = proxy_as_shell(scheme, op, HeaderMap::new(), "{}").await;
            assert_eq!(
                result
                    .expect_err("shell network writes need explicit authority")
                    .0,
                StatusCode::FORBIDDEN
            );
            assert!(provider.requests.lock().await.is_empty());
        }
    }

    #[tokio::test]
    async fn review559_existing_network_tokens_are_owner_only() {
        for (scheme, operation) in [
            ("exit", "http_fetch"),
            ("exit", "open_stream"),
            ("net", "http"),
            ("net", "connect"),
            ("net", "resolve"),
            ("net", "stream"),
        ] {
            for (kind, bridge, allowed) in [
                (SessionType::Capsule, None, false),
                (SessionType::Shell, Some("app"), false),
                (SessionType::Shell, Some(""), false),
                (SessionType::Shell, None, true),
            ] {
                let manager = Arc::new(CapabilityManager::new(
                    Arc::new(CapabilityStore::new()),
                    Arc::new(AuditLog::new()),
                    Arc::new(MetricsManager::new()),
                ));
                let registry = Arc::new(ProviderRegistry::new());
                let provider = Arc::new(CapturingSchemeProvider::new(scheme));
                registry
                    .register_sub_provider(scheme, provider.clone())
                    .await
                    .unwrap();
                let state = ProviderProxyState {
                    data_dir: std::path::PathBuf::new(),
                    registry,
                    capability_manager: Some(manager.clone()),
                };
                let session = Session::new(kind, None);
                let resource = ResourceId::new(
                    build_capability_resource(scheme, operation, &serde_json::json!({})).unwrap(),
                );
                let action = provider_operation_action(scheme, operation).unwrap();
                let token = manager.grant(
                    session.id.as_str(),
                    resource.clone(),
                    action,
                    TokenConstraints::default(),
                    None,
                );
                manager
                    .validate(&token, session.id.as_str(), action, &resource, None)
                    .await
                    .unwrap();
                let mut headers = HeaderMap::new();
                headers.insert(
                    "X-Capability-Token",
                    HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap())
                        .unwrap(),
                );
                if let Some(id) = bridge {
                    headers.insert("X-Elastos-Capsule-Id", HeaderValue::from_str(id).unwrap());
                }
                let result = provider_proxy(
                    State(state),
                    Extension(session),
                    Path((scheme.into(), operation.into())),
                    headers,
                    "{}".into(),
                )
                .await;
                assert_eq!(
                    result.is_ok(),
                    allowed,
                    "{scheme}/{operation} bridge={bridge:?}"
                );
                if !allowed {
                    assert_eq!(result.unwrap_err().0, StatusCode::FORBIDDEN);
                }
                assert_eq!(provider.requests.lock().await.len(), usize::from(allowed));
            }
        }
    }

    #[tokio::test]
    async fn shell_bearer_cannot_reach_ipfs_provider() {
        // The registry lowercases schemes, so every spelling of the scheme must
        // reach the same refusal before dispatch.
        for scheme in ["ipfs", "IPFS", "Ipfs"] {
            for op in ["add_path", "cat_to_path"] {
                let body = serde_json::json!({
                    "path": "/UsersAI/agent-root/Documents/a.md",
                    "dest": "/UsersAI/agent-root/Documents/a.md"
                })
                .to_string();
                let (provider, result) = proxy_as_shell(scheme, op, HeaderMap::new(), &body).await;
                let label = format!("{scheme}/{op}");
                let err = result.expect_err(&label);
                assert_eq!(err.0, StatusCode::FORBIDDEN, "{label}");
                assert!(
                    err.1.contains(IPFS_SESSION_PROXY_DENIED),
                    "{label}: {}",
                    err.1
                );
                assert!(provider.requests.lock().await.is_empty(), "{label}");
            }
        }
    }

    #[tokio::test]
    async fn capsule_ipfs_token_cannot_reach_session_proxy() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("ipfs"));
        registry
            .register_sub_provider("ipfs", provider.clone())
            .await
            .unwrap();
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let session = Session::new(SessionType::Capsule, None);
        let token = capability_manager.grant(
            session.id.as_str(),
            ResourceId::new("elastos://ipfs/add_path"),
            Action::Write,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: Some(capability_manager),
        };

        let err = provider_proxy(
            State(state),
            Extension(session),
            Path(("ipfs".to_string(), "add_path".to_string())),
            headers,
            serde_json::json!({"path": "/UsersAI/agent-root/Documents/a.md"}).to_string(),
        )
        .await
        .expect_err("capsule IPFS token must not reach the provider");

        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(err.1.contains(IPFS_SESSION_PROXY_DENIED), "{}", err.1);
        assert!(provider.requests.lock().await.is_empty());
    }

    #[tokio::test]
    async fn runtime_internal_ipfs_calls_still_work() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("ipfs"));
        registry
            .register_sub_provider("ipfs", provider.clone())
            .await
            .unwrap();
        let request = serde_json::json!({
            "op": "add_path",
            "path": "/UsersAI/agent-root/Documents/a.md"
        });

        let response = registry
            .send_raw("ipfs", &request)
            .await
            .expect("Runtime keeps its direct IPFS provider calls");

        assert_eq!(response["status"], "ok");
        assert_eq!(*provider.requests.lock().await, vec![request]);
    }

    #[test]
    fn localhost_provider_proxy_attaches_validated_header_token_to_wire_body() {
        let mut headers = HeaderMap::new();
        headers.insert("X-Capability-Token", HeaderValue::from_static("cap-token"));
        let mut request = serde_json::json!({
            "op": "read",
            "path": "localhost://Local/SharedByLocalUsersAndBots/Home/sessions/a/snapshot.json"
        });

        attach_localhost_provider_wire_token("localhost", "read", &headers, &mut request);

        assert_eq!(
            request.get("token").and_then(|value| value.as_str()),
            Some("cap-token")
        );
    }

    #[test]
    fn provider_proxy_does_not_attach_header_token_to_other_providers() {
        let mut headers = HeaderMap::new();
        headers.insert("X-Capability-Token", HeaderValue::from_static("cap-token"));
        let mut request = serde_json::json!({
            "op": "status"
        });

        attach_localhost_provider_wire_token("chain", "status", &headers, &mut request);

        assert!(request.get("token").is_none());
    }

    /// A launch name is refused by this route at once, to read or to write,
    /// before it would be handed to the registry. (The registry takes no
    /// provider under `launch` either: it is not a name it reserves.)
    #[tokio::test]
    async fn the_provider_proxy_refuses_a_launch_name() {
        for (op, body) in [
            (
                "read",
                r#"{"path":"elastos://launch/content/images/01.png"}"#,
            ),
            (
                "write",
                r#"{"path":"elastos://launch/output/playlist.json","content":"x"}"#,
            ),
        ] {
            let state = ProviderProxyState {
                data_dir: std::path::PathBuf::new(),
                registry: Arc::new(ProviderRegistry::new()),
                capability_manager: None,
            };
            let refused = provider_proxy(
                State(state),
                Extension(Session::new(SessionType::Shell, None)),
                Path(("launch".to_string(), op.to_string())),
                HeaderMap::new(),
                body.to_string(),
            )
            .await
            .map(|_| ())
            .unwrap_err();
            assert_eq!(refused.0, StatusCode::NOT_FOUND, "{op}");
            assert_eq!(refused.1, "no content launch binds this name", "{op}");
        }
    }

    #[tokio::test]
    async fn test_provider_proxy_returns_structured_provider_error() {
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: None,
        };
        let session = Session::new(SessionType::Shell, None);

        let response = provider_proxy(
            State(state),
            Extension(session),
            Path(("chain".to_string(), "networks".to_string())),
            HeaderMap::new(),
            "{}".to_string(),
        )
        .await
        .expect("provider proxy should return structured JSON");

        let body = response.0;
        assert_eq!(body.get("status").and_then(|v| v.as_str()), Some("error"));
        assert_eq!(
            body.get("code").and_then(|v| v.as_str()),
            Some("provider_error")
        );
        assert!(body
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .contains("no provider for scheme: chain"));
    }

    #[tokio::test]
    async fn generic_http_wallet_status_is_bounded_and_non_principal_specific() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingWalletProvider::default());
        registry
            .register_sub_provider("wallet", provider.clone())
            .await
            .unwrap();
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: None,
        };

        let response = provider_proxy(
            State(state),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("wallet".to_string(), "status".to_string())),
            HeaderMap::new(),
            serde_json::json!({
                "principal_id": "caller-selected-principal",
                "token": "caller-selected-token",
                "request": {
                    "op": "wallet_contract"
                }
            })
            .to_string(),
        )
        .await
        .expect("read-only Wallet status should remain available");

        assert_eq!(response.0["status"], "ok");
        assert_eq!(
            *provider.requests.lock().await,
            vec![serde_json::json!({"op": "status"})]
        );
    }

    #[tokio::test]
    async fn generic_http_wallet_operations_fail_before_provider_invocation() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingWalletProvider::default());
        registry
            .register_sub_provider("wallet", provider.clone())
            .await
            .unwrap();
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: None,
        };

        for operation in [
            "wallet_contract",
            "challenge",
            "accounts",
            "request_signature",
            "export_managed_secret",
            "approval_requests",
            "broadcast_transaction",
        ] {
            let error = provider_proxy(
                State(state.clone()),
                Extension(Session::new(SessionType::Shell, None)),
                Path(("wallet".to_string(), operation.to_string())),
                HeaderMap::new(),
                serde_json::json!({
                    "principal_id": "caller-selected-principal",
                    "token": "caller-selected-token"
                })
                .to_string(),
            )
            .await
            .expect_err("generic Wallet authority must fail closed");

            assert_eq!(error.0, StatusCode::BAD_REQUEST, "{operation}");
        }

        assert!(
            provider.requests.lock().await.is_empty(),
            "rejected generic Wallet operations must not reach ProviderRegistry"
        );
    }

    #[tokio::test]
    async fn provider_proxy_validates_capsule_bridge_token_even_for_shell_bearer() {
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: Some(capability_manager.clone()),
        };
        let session = Session::new(SessionType::Shell, None);
        let resource = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let token = capability_manager.grant(
            session.id.as_str(),
            ResourceId::new(resource),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Elastos-Capsule-Id",
            HeaderValue::from_static("component-test"),
        );
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );

        enforce_capability(&state, &session, &headers, resource, Action::Read)
            .await
            .expect("bridge token should validate against authenticated session");

        assert!(audit_log.recent_events(10).iter().any(|event| matches!(
            event,
            elastos_runtime::primitives::audit::AuditEvent::CapabilityUse {
                capsule_id,
                success: true,
                ..
            } if capsule_id == session.id.as_str()
        )));
    }

    #[tokio::test]
    async fn provider_proxy_rejects_token_bound_only_to_claimed_capsule_id() {
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: Some(capability_manager.clone()),
        };
        let session = Session::new(SessionType::Shell, None);
        let resource = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let token = capability_manager.grant(
            "component-test",
            ResourceId::new(resource),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Elastos-Capsule-Id",
            HeaderValue::from_static("component-test"),
        );
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );

        let err = enforce_capability(&state, &session, &headers, resource, Action::Read)
            .await
            .expect_err("capsule metadata must not replace authenticated authority");

        assert_eq!(err.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn provider_proxy_rejects_wrong_action_bridge_token_before_dispatch() {
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: Some(capability_manager.clone()),
        };
        let session = Session::new(SessionType::Shell, None);
        let resource = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let token = capability_manager.grant(
            session.id.as_str(),
            ResourceId::new(resource),
            Action::Write,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Elastos-Capsule-Id",
            HeaderValue::from_static("component-test"),
        );
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );

        let err = enforce_capability(&state, &session, &headers, resource, Action::Read)
            .await
            .expect_err("write token must not authorize read operation");

        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(err.1.contains("Capability denied"));
    }

    #[tokio::test]
    async fn shell_bearer_without_token_cannot_publish_or_unpublish_content() {
        for op in ["publish", "unpublish"] {
            let (provider, result) = proxy_as_shell("content", op, HeaderMap::new(), "{}").await;
            let err = result.expect_err(op);
            assert_eq!(err.0, StatusCode::FORBIDDEN, "{op}");
            assert!(provider.requests.lock().await.is_empty(), "{op}");
        }
    }

    #[tokio::test]
    async fn shell_bearer_without_token_cannot_ensure_availability() {
        let (provider, result) =
            proxy_as_shell("availability", "ensure", HeaderMap::new(), "{}").await;
        let err = result.expect_err("availability ensure");
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(provider.requests.lock().await.is_empty());
    }

    #[tokio::test]
    async fn content_unpin_and_import_object_stay_unsupported() {
        for op in ["unpin", "import_object"] {
            let (provider, result) = proxy_as_shell("content", op, HeaderMap::new(), "{}").await;
            let err = result.expect_err(op);
            assert_eq!(err.0, StatusCode::BAD_REQUEST, "{op}");
            assert!(provider.requests.lock().await.is_empty(), "{op}");
        }
    }

    #[tokio::test]
    async fn content_fetch_with_fetch_token_still_dispatches() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("content"));
        registry
            .register_sub_provider("content", provider.clone())
            .await
            .unwrap();
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let session = Session::new(SessionType::Shell, None);
        let token = capability_manager.grant(
            session.id.as_str(),
            ResourceId::new("elastos://content/fetch"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: Some(capability_manager),
        };

        let response = provider_proxy(
            State(state),
            Extension(session),
            Path(("content".to_string(), "fetch".to_string())),
            headers,
            "{}".to_string(),
        )
        .await
        .expect("fetch-scoped token still authorizes content fetch");

        assert_eq!(response.0["status"], "ok");
        assert_eq!(
            *provider.requests.lock().await,
            vec![serde_json::json!({ "op": "fetch" })]
        );
    }

    #[tokio::test]
    async fn model_grant_does_not_authorize_content_publish() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("content"));
        registry
            .register_sub_provider("content", provider.clone())
            .await
            .unwrap();
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let session = Session::new(SessionType::Shell, None);
        let token = capability_manager.grant(
            session.id.as_str(),
            ResourceId::new("elastos://model/offers_list"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: Some(capability_manager),
        };

        let err = provider_proxy(
            State(state),
            Extension(session),
            Path(("content".to_string(), "publish".to_string())),
            headers,
            "{}".to_string(),
        )
        .await
        .expect_err("model grant must not satisfy content publish");

        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(provider.requests.lock().await.is_empty());
    }

    /// This route has no principal, so it refuses every model run operation
    /// before the provider, whatever binding the body names.
    #[tokio::test]
    async fn provider_proxy_refuses_model_runs_without_a_principal() {
        let run = format!("run:sha256:{}", "a".repeat(64));
        let body = serde_json::json!({"run_id": run, "request_id": "model-v1:1:n",
            "offer_id": "m", "operation": "text.generate", "input": {},
            "runtime_binding": {"principal_id": "person:local:alice"}})
        .to_string();
        for op in ["runs_create", "runs_get", "runs_events", "runs_cancel"] {
            let (provider, result) = proxy_as_shell("model", op, HeaderMap::new(), &body).await;
            let (status, message) = result.expect_err(op);
            assert_eq!(status, StatusCode::FORBIDDEN, "{op}");
            assert!(
                message.starts_with("principal_context_required"),
                "{message}"
            );
            assert!(provider.requests.lock().await.is_empty(), "{op}");
        }
        let (provider, result) =
            proxy_as_shell("model", "offers_list", HeaderMap::new(), "{}").await;
        let Json(reply) = result.expect("offers_list still dispatches");
        assert_eq!(reply["status"], "ok", "{reply}");
        assert_eq!(provider.requests.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn model_session_authority_check_ignores_scheme_case() {
        for scheme in ["model", "Model", "MODEL", "mOdEl"] {
            for op in ["runs_create", "runs_get", "runs_events", "runs_cancel"] {
                let (provider, result) = proxy_as_shell(scheme, op, HeaderMap::new(), "{}").await;
                let (status, message) = result.expect_err(op);
                assert_eq!(status, StatusCode::FORBIDDEN, "{scheme}/{op}: {message}");
                assert!(
                    message.starts_with("principal_context_required"),
                    "{message}"
                );
                assert!(provider.requests.lock().await.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn content_status_without_token_still_dispatches() {
        let (provider, result) = proxy_as_shell("content", "status", HeaderMap::new(), "{}").await;
        let response = result.expect("shell Read still has ambient content status");
        assert_eq!(response.0["status"], "ok");
        assert_eq!(
            *provider.requests.lock().await,
            vec![serde_json::json!({ "op": "status" })]
        );
    }

    #[tokio::test]
    async fn content_publish_with_write_token_still_dispatches() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(CapturingSchemeProvider::new("content"));
        registry
            .register_sub_provider("content", provider.clone())
            .await
            .unwrap();
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let session = Session::new(SessionType::Shell, None);
        let token = capability_manager.grant(
            session.id.as_str(),
            ResourceId::new("elastos://content/publish"),
            Action::Write,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry,
            capability_manager: Some(capability_manager),
        };

        let response = provider_proxy(
            State(state),
            Extension(session),
            Path(("content".to_string(), "publish".to_string())),
            headers,
            "{}".to_string(),
        )
        .await
        .expect("write token still authorizes content publish");

        assert_eq!(response.0["status"], "ok");
        assert_eq!(
            *provider.requests.lock().await,
            vec![serde_json::json!({ "op": "publish" })]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn localhost_proxy_returns_the_migration_sentence_before_json_parse() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let sentence = "Users/note.bin is not readable. Make it readable or move it out of the folder, then restart.";
        crate::local_apps::set_local_apps_refusal_for_test(Some(sentence.to_string()));
        let state = ProviderProxyState {
            data_dir: std::path::PathBuf::new(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: None,
        };
        let session = Session::new(SessionType::Shell, None);
        let err = provider_proxy(
            State(state.clone()),
            Extension(session.clone()),
            Path(("LocalHost".to_string(), "read".to_string())),
            HeaderMap::new(),
            "{".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.1, sentence);
        let err = provider_proxy(
            State(state),
            Extension(session),
            Path(("ipfs".to_string(), "read".to_string())),
            HeaderMap::new(),
            "{}".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(err.1.contains(IPFS_SESSION_PROXY_DENIED));
    }

    struct MarkedContent;

    #[async_trait::async_trait]
    impl Provider for MarkedContent {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("unused".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["content"]
        }

        fn name(&self) -> &'static str {
            "marked-content"
        }

        async fn send_raw(
            &self,
            _: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            Err(ProviderError::Provider(
                crate::local_apps::marked_local_apps_refusal(
                    "Users/secret.bin is not readable. Make it readable, then restart.",
                ),
            ))
        }
    }

    #[tokio::test]
    async fn a_private_file_name_on_the_provider_is_only_for_the_owner_shell() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let home = tempfile::tempdir().unwrap();
        let sentence = "Users/secret.bin is not readable. Make it readable, then restart.";
        crate::local_apps::set_local_apps_refusal(home.path(), Some(sentence.to_string()));
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ));
        let state = ProviderProxyState {
            data_dir: home.path().to_path_buf(),
            registry: Arc::new(ProviderRegistry::new()),
            capability_manager: Some(capability_manager.clone()),
        };
        let body = r#"{"path":"MyWebSite/index.html"}"#;

        let err = provider_proxy(
            State(state.clone()),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("localhost".to_string(), "read".to_string())),
            HeaderMap::new(),
            "{".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.1, sentence);

        let capsule = Session::new(SessionType::Capsule, None);
        let err = provider_proxy(
            State(state.clone()),
            Extension(capsule.clone()),
            Path(("localhost".to_string(), "read".to_string())),
            HeaderMap::new(),
            body.to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(err.1.contains("Missing X-Capability-Token"), "{}", err.1);
        assert!(!err.1.contains("secret.bin"), "{}", err.1);
        assert_ne!(err.1, "Local apps are off.");
        let bad = provider_proxy(
            State(state.clone()),
            Extension(capsule.clone()),
            Path(("localhost".to_string(), "read".to_string())),
            HeaderMap::new(),
            "{".to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(bad.0, StatusCode::BAD_REQUEST);
        assert!(bad.1.contains("Invalid JSON"), "{}", bad.1);
        assert!(!bad.1.contains("secret.bin"), "{}", bad.1);

        let mut guest = HeaderMap::new();
        guest.insert("X-Elastos-Capsule-Id", "guest-app".parse().unwrap());
        let err = provider_proxy(
            State(state.clone()),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("localhost".to_string(), "read".to_string())),
            guest,
            body.to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        assert!(err.1.contains("Missing X-Capability-Token"), "{}", err.1);
        assert!(!err.1.contains("secret.bin"), "{}", err.1);

        let token = capability_manager.grant(
            capsule.id.as_str(),
            ResourceId::new("localhost://MyWebSite/index.html"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let err = provider_proxy(
            State(state.clone()),
            Extension(capsule),
            Path(("localhost".to_string(), "read".to_string())),
            headers,
            body.to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.1, "Local apps are off.");

        let guest_session = Session::new(SessionType::Shell, None);
        let guest_token = capability_manager.grant(
            guest_session.id.as_str(),
            ResourceId::new("localhost://MyWebSite/index.html"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert("X-Elastos-Capsule-Id", "guest-app".parse().unwrap());
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&guest_token).unwrap()).unwrap(),
        );
        let err = provider_proxy(
            State(state.clone()),
            Extension(guest_session),
            Path(("localhost".to_string(), "read".to_string())),
            headers,
            body.to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.1, "Local apps are off.");

        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(crate::local_apps::RefusingLocalhostProvider::new(
                sentence.to_string(),
            )),
        )
        .await
        .expect("test provider claim");
        let source: Arc<dyn crate::inspect_provider::InspectSource> =
            Arc::new(crate::inspect_provider::RegistryInspectSource::new(
                Arc::downgrade(&registry),
                home.path().to_path_buf(),
            ));
        let inspect: Arc<dyn Provider> =
            Arc::new(crate::inspect_provider::InspectProvider::with_registry(
                source,
                Arc::downgrade(&registry),
            ));
        crate::provider_claims::replace_builtin(&registry, "test", inspect.clone())
            .await
            .expect("test provider claim");
        registry
            .register_sub_provider("inspect", inspect)
            .await
            .unwrap();
        let inspect_state = ProviderProxyState {
            data_dir: home.path().to_path_buf(),
            registry,
            capability_manager: Some(capability_manager.clone()),
        };
        let owner = provider_proxy(
            State(inspect_state.clone()),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("inspect".to_string(), "capsules".to_string())),
            HeaderMap::new(),
            "{}".to_string(),
        )
        .await
        .expect("the owner shell reads inspect");
        let owner_text = owner.0.to_string();
        assert!(owner_text.contains("secret.bin"), "{owner_text}");
        let mixed = provider_proxy(
            State(inspect_state.clone()),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("Inspect".to_string(), "capsules".to_string())),
            HeaderMap::new(),
            "{}".to_string(),
        )
        .await
        .expect("Inspect matches inspect");
        assert!(mixed.0.to_string().contains("secret.bin"), "{mixed:?}");
        let capsule = Session::new(SessionType::Capsule, None);
        let token = capability_manager.grant(
            capsule.id.as_str(),
            ResourceId::new("elastos://inspect/capsules"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&token).unwrap()).unwrap(),
        );
        let capsule_body = provider_proxy(
            State(inspect_state.clone()),
            Extension(capsule),
            Path(("inspect".to_string(), "capsules".to_string())),
            headers,
            "{}".to_string(),
        )
        .await
        .expect("a capsule reads inspect");
        let capsule_text = capsule_body.0.to_string();
        assert!(
            capsule_text.contains("Local apps are off."),
            "{capsule_text}"
        );
        assert!(!capsule_text.contains("secret.bin"), "{capsule_text}");
        let guest_session = Session::new(SessionType::Shell, None);
        let guest_token = capability_manager.grant(
            guest_session.id.as_str(),
            ResourceId::new("elastos://inspect/capsules"),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert("X-Elastos-Capsule-Id", "guest-app".parse().unwrap());
        headers.insert(
            "X-Capability-Token",
            HeaderValue::from_str(&crate::app_grant_id::id_for_app(&guest_token).unwrap()).unwrap(),
        );
        let guest_body = provider_proxy(
            State(inspect_state),
            Extension(guest_session),
            Path(("inspect".to_string(), "capsules".to_string())),
            headers,
            "{}".to_string(),
        )
        .await
        .expect("a guest shell reads inspect");
        let guest_text = guest_body.0.to_string();
        assert!(guest_text.contains("Local apps are off."), "{guest_text}");
        assert!(!guest_text.contains("secret.bin"), "{guest_text}");

        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("content", Arc::new(MarkedContent))
            .await
            .unwrap();
        let forwarded = provider_proxy(
            State(ProviderProxyState {
                data_dir: state.data_dir.clone(),
                registry,
                capability_manager: state.capability_manager.clone(),
            }),
            Extension(Session::new(SessionType::Shell, None)),
            Path(("content".to_string(), "fetch".to_string())),
            HeaderMap::new(),
            "{}".to_string(),
        )
        .await
        .expect("a content error keeps its JSON shape");
        assert_eq!(forwarded.0["code"], "provider_error");
        assert!(forwarded.0["message"]
            .as_str()
            .unwrap()
            .contains(crate::local_apps::LOCAL_APPS_REFUSAL_MARK));
    }
}
