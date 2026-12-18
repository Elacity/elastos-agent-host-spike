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
    let peer = peer.merge(home_key_router(data_dir.to_owned()));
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

/// Shell route for this process's Home key. The caller supplies no path.
#[cfg(unix)]
pub(crate) fn home_key_router(data_dir: std::path::PathBuf) -> Router {
    Router::new()
        .route("/api/security/:action", post(home_security))
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .with_state(data_dir)
}

#[cfg(unix)]
async fn home_security(
    State(dir): State<std::path::PathBuf>,
    axum::extract::Path(action): axum::extract::Path<String>,
    body: String,
) -> Result<Json<bool>, (StatusCode, String)> {
    let phrase = zeroize::Zeroizing::new(body);
    tokio::task::spawn_blocking(move || home_security_command(dir, action, phrase))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Home could not finish the security command.".to_string(),
            )
        })?
        .map(Json)
}

#[cfg(unix)]
fn home_security_command(
    dir: std::path::PathBuf,
    action: String,
    phrase: zeroize::Zeroizing<String>,
) -> Result<bool, (StatusCode, String)> {
    use crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED;
    use crate::HomeKeyVault;
    match action.as_str() {
        "status" if phrase.is_empty() => {}
        "lock" if phrase.is_empty() => {
            if !archive_passphrase_required(&dir)? {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Set a passphrase with `elastos security wrap-keys` before locking Home."
                        .into(),
                ));
            }
            HomeKeyVault::lock(&dir);
        }
        "unlock" => {
            if let Err(error) = HomeKeyVault::unlock_home(&dir, phrase) {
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
                "Unknown security command".to_string(),
            ));
        }
    }
    crate::auth::reads::archive_key_state(&dir)
        .map(|state| !state.locked)
        .map_err(security_command_error)
}

#[cfg(unix)]
fn archive_passphrase_required(dir: &std::path::Path) -> Result<bool, (StatusCode, String)> {
    crate::auth::reads::archive_requires_passphrase(dir).map_err(security_command_error)
}

#[cfg(unix)]
fn security_command_error(error: anyhow::Error) -> (StatusCode, String) {
    tracing::warn!(%error, "Home archive status failed");
    (StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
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

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn home_security_reports_the_unlock_error() {
        use axum::body::Body;
        use axum::http::header::AUTHORIZATION;
        use axum::http::Request;
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let (app, _client, shell) = super::test_security_router(dir.path()).await;
        let response = app
            .oneshot(
                Request::post("/api/security/unlock")
                    .header(AUTHORIZATION, format!("Bearer {shell}"))
                    .body(Body::from("short"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = axum::body::to_bytes(response.into_body(), 512)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            text.contains("12"),
            "unlock hid the passphrase error: {text}"
        );
    }

    #[cfg(all(unix, not(feature = "passphrase-unlock")))]
    #[tokio::test]
    async fn home_security_reports_disabled_passphrase_unlock() {
        use axum::body::Body;
        use axum::http::header::AUTHORIZATION;
        use axum::http::Request;
        use elastos_runtime::session::SessionType;
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let app = gateway_local_control_router(
            dir.path(),
            Arc::new(ProviderRegistry::new()),
            sessions,
            "test".into(),
        );
        let response = app
            .oneshot(
                Request::post("/api/security/unlock")
                    .header(AUTHORIZATION, format!("Bearer {}", shell.token))
                    .body(Body::from("test Home passphrase"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let body = axum::body::to_bytes(response.into_body(), 512)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            text.contains("passphrase-unlock"),
            "disabled unlock hid its cause: {text}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn first_run_lock_requires_wrap_keys() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        for wrapped in [false, true] {
            if wrapped {
                crate::HomeKeyVault::ensure_first_run(dir).unwrap();
            }
            let (_, reason) =
                home_security_command(dir.to_owned(), "lock".into(), Default::default())
                    .unwrap_err();
            assert!(reason.contains("elastos security wrap-keys"));
        }
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_reports_mixed_home_key_holders() {
        let home = tempfile::tempdir().unwrap();
        let result = crate::runtime_control::apply_home_security(
            home.path(),
            &[true, false],
            "status",
            async |open, op| {
                assert_eq!(op, "status");
                Ok(*open)
            },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("mixed"));
    }

    #[cfg(unix)]
    #[test]
    fn status_says_locked_when_plaintext_sits_beside_first_run() {
        use std::io::Write;

        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        crate::HomeKeyVault::ensure_first_run(dir).unwrap();
        crate::HomeKeyVault::lock(dir);
        let plain = crate::auth::auth_state_path(dir)
            .unwrap()
            .parent()
            .unwrap()
            .join("recovery-archive.key");
        crate::auth_state_files::open_new_secret_file(&plain)
            .unwrap()
            .write_all(&[9; 32])
            .unwrap();
        let open =
            home_security_command(dir.to_owned(), "status".into(), Default::default()).unwrap();
        assert!(
            !open,
            "status claimed the Home was unlocked while a plaintext archive key remains"
        );
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn wrong_passphrase_on_an_open_home_does_not_lock_holders() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        elastos_identity::load_or_create_did(dir)?;
        crate::HomeKeyVault::unlock_for_test(dir)?;
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        assert!(crate::auth::reads::archive_requires_passphrase(dir)?);
        let mut locked = Vec::new();
        let error = crate::runtime_control::apply_home_security(
            dir,
            &["gateway", "runtime"],
            "unlock",
            async |holder, op| match op {
                "unlock" => anyhow::bail!("wrong passphrase"),
                "lock" => {
                    locked.push(*holder);
                    crate::HomeKeyVault::lock(dir);
                    Ok(false)
                }
                _ => Ok(true),
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("wrong passphrase"), "{error}");
        assert!(
            !error.to_string().contains("Could not confirm the lock"),
            "{error}"
        );
        assert!(
            locked.is_empty(),
            "a wrong passphrase locked holders: {locked:?}"
        );
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unlock_failure_before_conversion_skips_false_lock_rollback() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        crate::HomeKeyVault::ensure_first_run(dir)?;
        let mut lock_calls = 0usize;
        let error = crate::runtime_control::apply_home_security(
            dir,
            &["holder"],
            "unlock",
            async |_holder, op| match op {
                "unlock" => anyhow::bail!("fixture unlock refusal"),
                "lock" => {
                    lock_calls += 1;
                    Ok(false)
                }
                _ => Ok(true),
            },
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("fixture unlock refusal"),
            "{error}"
        );
        assert!(
            !error.to_string().contains("Could not confirm the lock"),
            "{error}"
        );
        assert_eq!(lock_calls, 0);
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn failed_second_unlock_locks_every_holder_not_only_converted() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        crate::HomeKeyVault::ensure_first_run(dir)?;
        // Both holders already hold an open first-run vault before wrap-keys.
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        let mut lock_targets = Vec::new();
        let error = crate::runtime_control::apply_home_security(
            dir,
            &["gateway", "runtime"],
            "unlock",
            async |holder, op| {
                if *holder == "runtime" {
                    return match op {
                        "lock" => {
                            lock_targets.push(*holder);
                            Ok(false)
                        }
                        _ => anyhow::bail!("fixture refusal"),
                    };
                }
                match op {
                    "unlock" => home_security_command(
                        dir.to_owned(),
                        op.into(),
                        zeroize::Zeroizing::new("test Home passphrase".into()),
                    )
                    .map_err(|(_, text)| anyhow::anyhow!(text)),
                    "lock" => {
                        lock_targets.push(*holder);
                        home_security_command(dir.to_owned(), op.into(), Default::default())
                            .map_err(|(_, text)| anyhow::anyhow!(text))
                    }
                    _ => Ok(true),
                }
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("fixture refusal"), "{error}");
        assert_eq!(
            lock_targets,
            ["gateway", "runtime"],
            "rollback must lock every holder, including ones already open"
        );
        assert!(crate::auth::reads::archive_requires_passphrase(dir)?);
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn failed_second_unlock_locks_converted_first_run_gateway() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        crate::HomeKeyVault::ensure_first_run(dir)?;
        crate::HomeKeyVault::lock(dir);
        let error = crate::runtime_control::apply_home_security(
            dir,
            &["gateway", "runtime"],
            "unlock",
            async |holder, op| {
                if *holder == "runtime" {
                    return match op {
                        "status" => Ok(!crate::auth::reads::archive_requires_passphrase(dir)?),
                        "lock" => Ok(false),
                        _ => anyhow::bail!("fixture refusal"),
                    };
                }
                let phrase = if op == "unlock" {
                    "test Home passphrase"
                } else {
                    ""
                };
                home_security_command(
                    dir.to_owned(),
                    op.into(),
                    zeroize::Zeroizing::new(phrase.into()),
                )
                .map_err(|(_, text)| anyhow::anyhow!(text))
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("fixture refusal"), "{error}");
        assert!(crate::auth::reads::archive_requires_passphrase(dir)?);
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    const MANAGED_RUNTIME_TEST: &str =
        "api::gateway_local_control::tests::installed_home_cli_unlock_lets_the_managed_runtime_read";

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn installed_home_cli_unlock_lets_the_managed_runtime_read() {
        if std::env::var_os("ELASTOS_HOME_KEY_ROLE").is_some() {
            serve_installed_home_holder().await.unwrap();
            return;
        }
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let principal = "person:local:managed-runtime";
        crate::auth::store_test_principal_root_protection(dir, principal);
        let uri = format!(
            "{}/Documents/test.txt",
            crate::auth::principal_localhost_root(principal)
        );
        let wrote = crate::library::test_object_request(
            dir,
            &serde_json::json!({
                "principal_id": principal,
                "op": "write",
                "uri": uri,
                "data": "dGVzdA=="
            }),
        );
        assert_eq!(wrote["status"], "ok", "{wrote}");
        crate::HomeKeyVault::lock(dir);
        assert!(!crate::HomeKeyVault::is_unlocked(dir));

        let gateway_log = dir.join("gateway.log");
        let runtime_log = dir.join("runtime.log");
        let gateway = KillChild(spawn_holder("gateway", dir, &gateway_log));
        let runtime = KillChild(spawn_holder("runtime", dir, &runtime_log));
        wait_file(&dir.join("gateway.ready"), &gateway_log).await;
        wait_file(&dir.join("runtime.ready"), &runtime_log).await;
        let gateway_coords = read_coords(&crate::runtime_control::gateway_runtime_coord_path(dir));
        let runtime_coords = read_coords(&crate::runtime_control::runtime_coord_path(dir));
        wait_health(&gateway_coords.api_url, &gateway_log).await;
        wait_health(&runtime_coords.api_url, &runtime_log).await;

        let locked = read_through_runtime(dir, principal, &uri).await;
        assert_eq!(locked["code"], "home_locked", "{locked}");
        let opened = crate::runtime_control::gateway_security(
            dir,
            "unlock",
            zeroize::Zeroizing::new("test Home passphrase".to_string()),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}\n{}", holder_logs(dir)));
        assert!(opened, "CLI reported the Home locked after unlock");
        let read = read_through_runtime(dir, principal, &uri).await;
        assert_eq!(read["data"]["data"], "dGVzdA==", "{read}");
        let locked_again = crate::runtime_control::gateway_security(
            dir,
            "lock",
            zeroize::Zeroizing::new(String::new()),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}\n{}", holder_logs(dir)));
        assert!(!locked_again, "CLI reported the Home unlocked after lock");
        let closed = read_through_runtime(dir, principal, &uri).await;
        assert_eq!(closed["code"], "home_locked", "{closed}");
        drop(gateway);
        drop(runtime);
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    fn spawn_holder(role: &str, dir: &Path, log_path: &Path) -> std::process::Child {
        use std::process::Stdio;
        let log = std::fs::File::create(log_path).unwrap();
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", MANAGED_RUNTIME_TEST, "--nocapture"])
            .env("ELASTOS_HOME_KEY_ROLE", role)
            .env("ELASTOS_HOME_KEY_DIR", dir)
            .env("ELASTOS_HOME_KEY_READY", dir.join(format!("{role}.ready")))
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    struct KillChild(std::process::Child);

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    impl Drop for KillChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn wait_file(path: &Path, log_path: &Path) {
        let start = std::time::Instant::now();
        while !path.is_file() {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(15),
                "holder did not publish {}\n{}",
                path.display(),
                std::fs::read_to_string(log_path).unwrap_or_default()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn wait_health(url: &str, log_path: &Path) {
        let client = reqwest::Client::new();
        let start = std::time::Instant::now();
        loop {
            if client
                .get(format!("{url}/api/health"))
                .send()
                .await
                .ok()
                .is_some_and(|response| response.status().is_success())
            {
                return;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(15),
                "health never answered at {url}\n{}",
                std::fs::read_to_string(log_path).unwrap_or_default()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    fn read_coords(path: &Path) -> crate::runtime_control::RuntimeCoords {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    fn holder_logs(dir: &Path) -> String {
        format!(
            "gateway:\n{}\nruntime:\n{}",
            std::fs::read_to_string(dir.join("gateway.log")).unwrap_or_default(),
            std::fs::read_to_string(dir.join("runtime.log")).unwrap_or_default()
        )
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn read_through_runtime(dir: &Path, principal: &str, uri: &str) -> serde_json::Value {
        let coords = read_coords(&crate::runtime_control::runtime_coord_path(dir));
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
            .error_for_status()
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let token = attach["token"].as_str().unwrap();
        let response = client
            .post(format!("{}/api/object/read", coords.api_url))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "principal_id": principal,
                "op": "read",
                "uri": uri
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        response
            .json()
            .await
            .unwrap_or(serde_json::json!({"http_status": status.as_u16()}))
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn serve_installed_home_holder() -> anyhow::Result<()> {
        let role = std::env::var("ELASTOS_HOME_KEY_ROLE")?;
        let dir = std::path::PathBuf::from(std::env::var("ELASTOS_HOME_KEY_DIR")?);
        let ready = std::path::PathBuf::from(std::env::var("ELASTOS_HOME_KEY_READY")?);
        if role == "gateway" {
            let _control =
                start_gateway_local_control(&dir, Arc::new(ProviderRegistry::new())).await?;
            std::fs::write(&ready, b"gateway")?;
            std::future::pending::<()>().await;
            return Ok(());
        }
        anyhow::ensure!(role == "runtime", "unknown holder role {role}");
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret)
            .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
        let attach_secret = hex::encode(secret);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let app = operator_holder_router(dir.clone(), sessions, attach_secret.clone());
        let coords = crate::runtime_control::RuntimeCoords {
            api_url: format!("http://{address}"),
            attach_secret,
            pid: std::process::id(),
            runtime_kind: crate::runtime_control::RUNTIME_KIND_OPERATOR.to_string(),
            binary_sha256: crate::runtime_control::sha256_file(&std::env::current_exe()?)?,
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: crate::update_controller::child::process_start(std::process::id())
                .unwrap_or_default(),
            home_url: String::new(),
        };
        crate::runtime_control::write_runtime_coords(
            &crate::runtime_control::runtime_coord_path(&dir),
            &coords,
        )?;
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                eprintln!("operator holder stopped: {error}");
            }
        });
        std::fs::write(&ready, b"runtime")?;
        std::future::pending::<()>().await;
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    fn operator_holder_router(
        dir: std::path::PathBuf,
        sessions: Arc<SessionRegistry>,
        secret: String,
    ) -> Router {
        gateway_local_control_router(
            &dir,
            Arc::new(ProviderRegistry::new()),
            sessions.clone(),
            secret,
        )
        .merge(
            Router::new()
                .route("/api/object/read", post(runtime_archive_read))
                .layer(axum::extract::DefaultBodyLimit::max(4096))
                .layer(axum_middleware::from_fn(middleware::shell_only_middleware))
                .layer(axum_middleware::from_fn_with_state(
                    middleware::ApiState {
                        session_registry: sessions,
                    },
                    middleware::auth_middleware,
                ))
                .with_state(dir),
        )
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    async fn runtime_archive_read(
        State(dir): State<std::path::PathBuf>,
        body: String,
    ) -> Result<Json<serde_json::Value>, StatusCode> {
        let request = serde_json::from_str(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
        Ok(Json(crate::library::test_object_request(&dir, &request)))
    }
}
