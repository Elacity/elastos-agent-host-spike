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
use tokio::sync::oneshot;

use super::{handlers, middleware, routes};

#[derive(Clone)]
struct GatewayPeerControlState {
    registry: Arc<ProviderRegistry>,
}

pub(crate) struct GatewayLocalControl {
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
    _coords: crate::runtime_control::GatewayRuntimeCoordsGuard,
    _browser_operators: Arc<super::gateway::BrowserOperatorService>,
}

#[cfg(test)]
pub(crate) async fn start_gateway_local_control(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
) -> anyhow::Result<GatewayLocalControl> {
    start_gateway_local_control_with_home_url(data_dir, registry, String::new()).await
}

pub(crate) async fn start_gateway_local_control_with_home_url(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    home_url: String,
) -> anyhow::Result<GatewayLocalControl> {
    // Resolve fallible release identity before opening listeners or spawning tasks.
    let binary_sha256 = crate::running_executable::RunningExecutable::current()?.sha256;
    let mut secret = [0u8; 32];
    getrandom::getrandom(&mut secret)
        .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
    let attach_secret = hex::encode(secret);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let session_registry = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let browser_operators =
        super::gateway::register_browser_operator_sessions(data_dir, session_registry.clone());
    let app =
        gateway_local_control_router(data_dir, registry, session_registry, attach_secret.clone());
    let (shutdown, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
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
    });

    let coords = crate::runtime_control::RuntimeCoords {
        api_url: format!("http://{address}"),
        attach_secret,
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
    let coords_guard =
        match crate::runtime_control::publish_gateway_runtime_coords(data_dir, coords) {
            Ok(guard) => guard,
            Err(error) => {
                let _ = shutdown.send(());
                let _ = task.await;
                return Err(error);
            }
        };

    Ok(GatewayLocalControl {
        shutdown: Some(shutdown),
        task: Some(task),
        _coords: coords_guard,
        _browser_operators: browser_operators,
    })
}

impl GatewayLocalControl {
    pub(crate) async fn shutdown(mut self) -> anyhow::Result<()> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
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

fn gateway_local_control_router(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    session_registry: Arc<SessionRegistry>,
    attach_secret: String,
) -> Router {
    let attach = Router::new()
        .route("/api/auth/attach", post(handlers::attach::attach))
        .with_state(handlers::attach::AttachState {
            session_registry: session_registry.clone(),
            secret: attach_secret,
            shells: handlers::attach::AttachShells::default(),
        });
    let community_status =
        routes::community_status_router(Some(registry.clone()), session_registry.clone());
    let peer = Router::new()
        .route("/api/provider/peer/get_ticket", post(peer_get_ticket))
        .with_state(GatewayPeerControlState { registry });
    #[cfg(unix)]
    let peer = peer.merge(
        Router::new()
            .route("/api/security/:action", post(home_security))
            .layer(axum::extract::DefaultBodyLimit::max(4096))
            .with_state(data_dir.to_owned()),
    );
    #[cfg(not(unix))]
    let _ = data_dir;
    let peer = peer
        .layer(axum_middleware::from_fn(middleware::shell_only_middleware))
        .layer(axum_middleware::from_fn_with_state(
            middleware::ApiState { session_registry },
            middleware::auth_middleware,
        ));
    Router::new()
        .route("/api/health", get(routes::health))
        .merge(community_status)
        .merge(attach)
        .merge(peer)
}

// Only the private gateway listener has this shell-authenticated route.
// The gateway owns the Home directory. The caller supplies no path or key.
#[cfg(unix)]
async fn home_security(
    State(dir): State<std::path::PathBuf>,
    axum::extract::Path(action): axum::extract::Path<String>,
    body: String,
) -> Result<Json<bool>, StatusCode> {
    use crate::HomeKeyVault;
    let phrase = zeroize::Zeroizing::new(body);
    tokio::task::spawn_blocking(move || {
        match action.as_str() {
            "status" if phrase.is_empty() => (),
            "lock" if phrase.is_empty() => HomeKeyVault::lock(&dir),
            "unlock" => HomeKeyVault::unlock_home(&dir, phrase)
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?,
            _ => return Err(StatusCode::BAD_REQUEST),
        }
        Ok(Json(HomeKeyVault::is_unlocked(&dir)))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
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

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(super) async fn test_security_router(dir: &Path) -> (Router, String, String) {
    use elastos_runtime::session::SessionType;
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let client = sessions.create_session(SessionType::Capsule, None).await;
    let shell = sessions.create_session(SessionType::Shell, None).await;
    (
        gateway_local_control_router(
            dir,
            Arc::new(ProviderRegistry::new()),
            sessions,
            "test".into(),
        ),
        client.token,
        shell.token,
    )
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    use std::sync::Mutex;

    struct TicketProvider {
        requests: Mutex<Vec<serde_json::Value>>,
        ticket: String,
        node_id: String,
    }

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
        assert!(crate::runtime_control::read_attachable_runtime_coords(
            temp.path(),
            crate::runtime_control::AttachableRuntimeKind::Gateway,
        )
        .await
        .is_none());
        assert!(!coordinate_path.exists());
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
}
