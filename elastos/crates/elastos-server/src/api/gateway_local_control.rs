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
pub(crate) fn home_security_command(
    dir: std::path::PathBuf,
    action: String,
    phrase: zeroize::Zeroizing<String>,
) -> Result<bool, (StatusCode, String)> {
    use crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED;
    use crate::HomeKeyVault;
    match action.as_str() {
        "status" if phrase.is_empty() => {}
        "lock" if phrase.is_empty() => HomeKeyVault::lock(&dir),
        "unlock" | "wrap-keys" => {
            // Keep the vault's exact passphrase bytes. Drop only the terminal
            // line ending that a CLI or pipe may append.
            let mut raw = phrase.as_str();
            if let Some(stripped) = raw.strip_suffix('\n') {
                raw = stripped;
            }
            if let Some(stripped) = raw.strip_suffix('\r') {
                raw = stripped;
            }
            let phrase = zeroize::Zeroizing::new(raw.to_owned());
            if let Err(error) = HomeKeyVault::unlock_with_kek(&dir, phrase) {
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
    if !HomeKeyVault::is_unlocked(&dir) {
        return Ok(false);
    }
    // Report open only when the archive-key check protected reads use passes:
    // a plaintext key locks Home; a missing or replaced envelope is an error.
    match crate::auth::reads::load_existing_recovery_archive_key(&dir) {
        Ok(_) => Ok(true),
        Err(error) if error.is::<crate::home_key_custody::HomeLockedError>() => Ok(false),
        Err(error) => Err((StatusCode::CONFLICT, error.to_string())),
    }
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
    #[test]
    fn fresh_home_unlock_creates_wrapped_key_without_plaintext() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        assert!(!plain.exists());
        let open = home_security_command(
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
    fn restored_plaintext_makes_status_report_locked() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let run = |action: &str, phrase: &str| {
            let phrase = zeroize::Zeroizing::new(phrase.to_owned());
            home_security_command(dir.to_owned(), action.into(), phrase).unwrap()
        };
        assert!(run("wrap-keys", "twelve chars"));
        assert!(run("status", ""));
        let plain = dir.join("ElastOS/System/Auth/recovery-archive.key");
        crate::auth_state_files::open_new_secret_file(&plain)
            .unwrap()
            .write_all(&[9; 32])
            .unwrap();
        assert!(!run("status", ""));
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn missing_or_replaced_envelope_never_reports_unlocked() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let run = |dir: &std::path::Path, action: &str, phrase: &str| {
            let phrase = zeroize::Zeroizing::new(phrase.to_owned());
            home_security_command(dir.to_owned(), action.into(), phrase)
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
        assert!(crate::auth::load_or_create_recovery_archive_key(dir).is_err());
        let open = home_security_command(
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

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn short_home_passphrase_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        let error = home_security_command(
            dir.to_owned(),
            "unlock".into(),
            zeroize::Zeroizing::new("eleven char".into()),
        )
        .unwrap_err();
        assert_eq!(error.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.1, "use at least 12 characters");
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
            home_security_command(
                dir.to_owned(),
                "unlock".into(),
                zeroize::Zeroizing::new(phrase.to_owned()),
            )
        };
        assert_eq!(unlock(&format!("{spaced}\n")), Ok(true));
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
        for action in ["UNLOCK", "wrap_keys", "unlock/../lock", ""] {
            let error = home_security_command(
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
        let response = client
            .post(format!("{}/api/security/unlock", coords.api_url))
            .header("Authorization", format!("Bearer {}", tokens.shell_token))
            .body("twelve chars")
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        assert!(response.json::<bool>().await.unwrap());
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
}
