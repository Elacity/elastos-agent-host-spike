use super::super::*;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

const INTERNET: &str = "/api/apps/wallet-walletconnect/internet";
const STORAGE: &str = "/api/apps/wallet-walletconnect/storage";
const RELAY: &str =
    "wss://relay.walletconnect.org/?projectId=test_walletconnect_project&auth=fixture";

#[path = "phone_wallet.rs"]
mod phone_wallet;
#[path = "walletconnect_real_relay.rs"]
mod real_relay;

async fn persistent_internet(data: &std::path::Path) -> Arc<BrowserInternetService> {
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    let store = Arc::new(
        CapabilityStore::with_persistence(data.join("capability_store"))
            .await
            .unwrap(),
    );
    let manager = Arc::new(
        CapabilityManager::load_or_generate(
            data,
            store,
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
        .unwrap(),
    );
    Arc::new(BrowserInternetService::new(Some(manager)))
}

/// The relay service of a test under the name of the real one.
fn relay_certificate() -> (Arc<rustls::ClientConfig>, tokio_rustls::TlsAcceptor) {
    let cert = rcgen::generate_simple_self_signed(vec!["relay.walletconnect.org".into()]).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
    )
    .unwrap();
    (
        Arc::new(client),
        tokio_rustls::TlsAcceptor::from(Arc::new(server)),
    )
}

struct Exit {
    path: PathBuf,
    calls: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl Provider for Exit {
    fn name(&self) -> &'static str {
        "walletconnect-fixture-exit"
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["exit"]
    }
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw fixture".into()))
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        if request["op"] == "close_stream" {
            assert_eq!(request["stream_id"], "stream:wc-fixture");
            assert!(request["principal_id"].as_str().is_some());
            return Ok(json!({"status":"ok"}));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request["target"], "tls://relay.walletconnect.org:443");
        assert!(request["principal_id"].as_str().is_some());
        Ok(json!({"status":"ok", "data": {
            "schema":"elastos.exit.stream-session/v1", "target":request["target"],
            "stream_id":"stream:wc-fixture", "principal_id":request["principal_id"], "byte_transport":"adapter_ipc",
            "relay_ipc":{"schema":"elastos.exit.relay-ipc/v1","kind":"unix_socket","path":self.path}
        }}))
    }
}

struct Fixture {
    data: Arc<tempfile::TempDir>,
    state: GatewayState,
    app: Router,
    connector: String,
    inbox: String,
    home: String,
    system: String,
    addr: String,
    calls: Arc<AtomicUsize>,
    pings: Arc<AtomicUsize>,
    pause_tls: Arc<AtomicBool>,
    handshake: Arc<tokio::sync::Notify>,
    resume: Arc<tokio::sync::Notify>,
    gateway: tokio::task::JoinHandle<()>,
    relay: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.gateway.abort();
        self.relay.abort();
    }
}
impl Fixture {
    async fn new() -> Self {
        let data = tempfile::Builder::new()
            .prefix("wc-")
            .tempdir_in(if cfg!(target_os = "macos") {
                "/private/tmp"
            } else {
                "/tmp"
            })
            .unwrap();
        Self::with_data(data).await
    }
    async fn with_data(data: tempfile::TempDir) -> Self {
        let data = Arc::new(data);
        let owner = passkey_authority(data.path());
        seed_walletconnect_connector_config(data.path());
        let connector = projection_launch_token_for_authority_context(
            data.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            &owner,
        );
        let inbox = app_token_for_authority(data.path(), INBOX_CAPSULE_ID, &owner);
        let mut state = test_state(data.path());
        state.browser_internet = persistent_internet(data.path()).await;
        let (client, acceptor) = relay_certificate();
        *state.walletconnect.tls.lock().unwrap() = Some(client);
        let path = data.path().join("relay.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let pings = Arc::new(AtomicUsize::new(0));
        let observed = pings.clone();
        let pause_tls = Arc::new(AtomicBool::new(false));
        let handshake = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let pause = pause_tls.clone();
        let entered = handshake.clone();
        let proceed = resume.clone();
        let relay = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    connection = listener.accept() => {
                        let (mut connection, _) = connection.unwrap();
                        let acceptor = acceptor.clone(); let pings = observed.clone();
                        let pause = pause.clone(); let entered = entered.clone(); let proceed = proceed.clone();
                        connections.spawn(async move {
                            let mut line = Vec::new();
                            loop {
                                let Ok(byte) = connection.read_u8().await else { return; };
                                if byte == b'\n' { break; }
                                line.push(byte); assert!(line.len() < 16384);
                            }
                            let open: Value = serde_json::from_slice(&line).unwrap();
                            assert_eq!(open["schema"], "elastos.exit.relay-open/v1");
                            assert_eq!(open["target"], "tls://relay.walletconnect.org:443");
                            if pause.load(Ordering::SeqCst) { entered.notify_one(); proceed.notified().await; }
                            let Ok(tls) = acceptor.accept(connection).await else { return; };
                            let Ok(mut socket) = tokio_tungstenite::accept_async(tls).await else { return; };
                            while let Some(Ok(frame)) = socket.next().await {
                                match frame {
                                    Message::Text(_) => { let sent = socket.send(frame).await; if sent.is_err() { break; } }
                                    Message::Ping(_) => { pings.fetch_add(1, Ordering::SeqCst); if socket.flush().await.is_err() { break; } }
                                    Message::Close(_) => break,
                                    _ => {}
                                }
                            }
                        });
                    }
                    result = connections.join_next(), if !connections.is_empty() => { result.unwrap().unwrap(); }
                }
            }
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider(
                "exit",
                Arc::new(Exit {
                    path,
                    calls: calls.clone(),
                }),
            )
            .await
            .unwrap();
        state.provider_registry = Some(registry);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let app = gateway_router_with_api_url(state.clone(), format!("http://{addr}"));
        let served = app.clone();
        let gateway = tokio::spawn(async move {
            axum::serve(
                listener,
                served.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            data,
            state,
            app,
            connector,
            inbox,
            home: owner.home_token,
            system: owner.system_token,
            addr,
            calls,
            pings,
            pause_tls,
            handshake,
            resume,
            gateway,
            relay,
        }
    }
    async fn route(&self, token: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.route_as(&self.home, token, path, body).await
    }
    async fn route_as(
        &self,
        _home: &str,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        // Home's own page starts a sign-in; every other caller here is an opaque frame.
        let origin = if path.starts_with("/api/auth/wallet") {
            format!("http://{}", self.addr)
        } else {
            "null".into()
        };
        let revision = require_carried_home_launch_token(
            self.data.path(),
            token,
            &[WALLET_WALLETCONNECT_CAPSULE_ID],
        )
        .ok()
        .and_then(|launch| {
            gateway_walletconnect::storage_revision(self.data.path(), launch.context.principal_id())
                .ok()
        })
        .unwrap_or_else(|| "\"0\"".into());
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .header(HOST, self.addr.as_str())
                    .header("origin", origin)
                    .uri(path)
                    .method(if body.is_some() { "POST" } else { "GET" })
                    .header("x-elastos-home-token", token)
                    .header("if-match", revision)
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&bytes)})),
        )
    }
    async fn allow(&self) {
        let (status, pending) = self
            .route(&self.connector, INTERNET, Some(json!({"action":"request"})))
            .await;
        assert_eq!(status, StatusCode::OK, "{pending}");
        self.answer(&pending, false).await;
    }
    async fn answer(&self, record: &Value, off: bool) {
        let operation = if off {
            gateway_walletconnect::REVOKE
        } else {
            gateway_walletconnect::GRANT
        };
        let token = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
            self.data.path(),
            &self.inbox,
            INBOX_CAPSULE_ID,
            operation,
            &record["request"],
        )
        .unwrap();
        let (status, value) = self.route(&self.inbox, "/api/apps/inbox/actions", Some(json!({
            "action_id":format!("walletconnect-internet-{}:{}", if off {"turn-off"} else {"allow"}, record["request"]["id"].as_str().unwrap()),
            "step_up_token":token,
        }))).await;
        assert_eq!(status, StatusCode::OK, "{value}");
    }
    async fn connect(
        &self,
        token: &str,
        relay: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        let (_, admission) = self
            .route(
                token,
                "/api/apps/wallet-walletconnect/relay-admission",
                Some(json!({})),
            )
            .await;
        let ticket = admission["token"].as_str().unwrap_or("refused");
        self.connect_ticket(ticket, relay).await
    }
    async fn connect_ticket(
        &self,
        ticket: &str,
        relay: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        let mut request = format!("ws://{}/api/apps/wallet-walletconnect/relay", self.addr)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("origin", "null".parse().unwrap());
        let (mut socket, _) = connect_async(request).await.unwrap();
        socket
            .send(Message::Text(
                json!({"token":ticket,"relay":relay}).to_string(),
            ))
            .await
            .unwrap();
        socket
    }
    async fn ready(
        &self,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        let mut socket = self.connect(&self.connector, RELAY).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            Message::Text("{\"ready\":true}".into())
        );
        socket
    }
    async fn wait_for_heartbeat(&self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while self.pings.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "WalletConnect relay heartbeat did not start"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// The same as for Browser: a yes with the passkey that nobody could sign counts later.
#[tokio::test]
async fn walletconnect_keeps_a_yes_that_nobody_could_sign() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    seed_walletconnect_connector_config(dir.path());
    let connector = projection_launch_token_for_authority_context(
        dir.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &owner,
    );
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let signer = crate::saved_permission::SignerThatLeaves::here([6; 32]);
    let mut state = test_state(dir.path());
    let manager = Some(Arc::new(signer.manager()));
    state.browser_internet = Arc::new(BrowserInternetService::new(manager));
    let app = gateway_router(state);
    let route = gateway_browser_route_tests::internet_route;
    let ask = Some(json!({"action":"request"}));
    let (_, pending) = route(&app, &connector, INTERNET, ask).await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::GRANT,
        &pending["request"],
    )
    .unwrap();
    let id = pending["request"]["id"].as_str().unwrap();
    let yes = json!({
        "action_id": format!("walletconnect-internet-allow:{id}"),
        "step_up_token": step,
    });
    for when in ["away", "leaves after the look", "here"] {
        let away = when != "here";
        match when {
            "leaves after the look" => signer.leaves_after_a_look(),
            _ => signer.leaves(away),
        }
        let (status, answer) =
            route(&app, &inbox, "/api/apps/inbox/actions", Some(yes.clone())).await;
        assert_eq!(status == StatusCode::OK, !away, "{when}: {status} {answer}");
        let (_, now) = route(&app, &connector, INTERNET, None).await;
        assert_eq!(now["status"] == "granted", !away, "{when}: {now}");
    }
}

#[tokio::test]
async fn walletconnect_connector_reuses_one_consent_request() {
    let f = Fixture::new().await;
    let (status, first) = f
        .route(&f.connector, INTERNET, Some(json!({"action":"request"})))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, second) = f
        .route(&f.connector, INTERNET, Some(json!({"action":"request"})))
        .await;
    assert_eq!(first["request"]["id"], second["request"]["id"]);
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn n5_permission_entry_all_states_producer() {
    let f = Fixture::new().await;
    f.allow().await;
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for (status, expired, cleanup, kind, action) in [
        (
            "requested",
            false,
            false,
            "walletconnect_internet_request",
            Some("allow"),
        ),
        (
            "granted",
            false,
            false,
            "walletconnect_internet_decision",
            Some("turn-off"),
        ),
        (
            "refused",
            false,
            false,
            "walletconnect_internet_decision",
            None,
        ),
        (
            "revoked",
            false,
            false,
            "walletconnect_internet_decision",
            None,
        ),
        (
            "requested",
            true,
            false,
            "walletconnect_internet_decision",
            None,
        ),
        (
            "revoked",
            false,
            true,
            "walletconnect_internet_decision",
            Some("turn-off"),
        ),
    ] {
        let mut consent = original.clone();
        consent["status"] = json!(status);
        consent["cleanup_pending"] = json!(cleanup);
        consent["at"] = json!(if expired {
            now_ts().saturating_sub(1801)
        } else {
            now_ts()
        });
        std::fs::write(&path, serde_json::to_vec(&consent).unwrap()).unwrap();
        let (http, summary) = f.route(&f.inbox, "/api/apps/inbox/summary", None).await;
        assert_eq!(http, StatusCode::OK);
        let entry = summary["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == "walletconnect-internet:permission")
            .unwrap();
        assert_eq!(entry["kind"], kind);
        if let Some(verb) = action {
            assert_eq!(
                entry["action_ref"]["action_id"],
                format!(
                    "walletconnect-internet-{verb}:{}",
                    consent["id"].as_str().unwrap()
                )
            );
        } else {
            assert!(entry["action_ref"].is_null());
        }
    }
}

#[tokio::test]
async fn n5_inbox_action_by_kind_and_409_routes() {
    let f = Fixture::new().await;
    let (_, pending) = f
        .route(&f.connector, INTERNET, Some(json!({"action":"request"})))
        .await;
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    let before = std::fs::read(&path).unwrap();
    let current_action = format!(
        "walletconnect-internet-allow:{}",
        pending["request"]["id"].as_str().unwrap()
    );
    let mut old_question = pending["request"].clone();
    old_question["id"] = json!("consent:previous");
    let stale_proof = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        f.data.path(),
        &f.inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::GRANT,
        &old_question,
    )
    .unwrap();
    let expired_proof = gateway_passkey_step_up::issue_passkey_step_up_token_at_for_test(
        f.data.path(),
        &f.inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::GRANT,
        &pending["request"],
        now_ts().saturating_sub(181),
    )
    .unwrap();
    for (action_id, proof) in [
        (
            "walletconnect-internet-allow:stale".to_string(),
            "invalid-proof".to_string(),
        ),
        (current_action.clone(), stale_proof),
        (current_action.clone(), expired_proof),
    ] {
        let (status, body) = f
            .route(
                &f.inbox,
                "/api/apps/inbox/actions",
                Some(json!({"action_id":action_id, "step_up_token":proof})),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({"schema":"elastos.home.wallet-connector.effect.error/v1","code":"conflict"})
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    let other_launch = app_token_for_authority(
        f.data.path(),
        INBOX_CAPSULE_ID,
        &passkey_authority(f.data.path()),
    );
    let foreign_proof = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        f.data.path(),
        &other_launch,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::GRANT,
        &pending["request"],
    )
    .unwrap();
    let (status, _) = f
        .route(
            &f.inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":current_action, "step_up_token":foreign_proof})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a valid signature from another launch is an authority refusal, not stale intent"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    for proof in ["", "invalid-proof"] {
        let (status, _) = f
            .route(
                &f.inbox,
                "/api/apps/inbox/actions",
                Some(json!({"action_id":current_action, "step_up_token":proof})),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "missing or malformed proof keeps its authority refusal"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[tokio::test]
async fn n5_allow_after_refusal_off_expiry_routes() {
    let f = Fixture::new().await;
    f.allow().await;
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for status in ["refused", "revoked", "requested"] {
        let mut consent = original.clone();
        consent["status"] = json!(status);
        if status == "requested" {
            consent["at"] = json!(now_ts().saturating_sub(1801));
        }
        std::fs::write(&path, serde_json::to_vec(&consent).unwrap()).unwrap();
        let (http, pending) = f
            .route(&f.inbox, INTERNET, Some(json!({"action":"request"})))
            .await;
        assert_eq!(http, StatusCode::OK);
        assert_eq!(pending["status"], "requested");
        assert_ne!(pending["request"]["id"], original["id"]);
        f.answer(&pending, false).await;
        assert_eq!(
            f.route(&f.inbox, INTERNET, None).await.1["status"],
            "granted"
        );
    }
}

#[tokio::test]
async fn n5_guest_request_creates_no_question() {
    let f = Fixture::new().await;
    let guest = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("consent-guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "consent-guest-credential",
    );
    let token = projection_launch_token_for_authority_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &guest,
    );
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    assert!(!path.exists());
    let (status, plain) = f
        .route(&token, INTERNET, Some(json!({"action":"request"})))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(plain["text"], "Ask an admin of this Home to open WalletConnect, choose Connect wallet, then allow web access in Inbox.");
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .header(HOST, f.addr.as_str())
                .header("origin", "null")
                .uri(INTERNET)
                .method("POST")
                .header("x-elastos-home-token", token)
                .header("accept", "application/json")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"action":"request"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    let body = axum::body::to_bytes(response.into_body(), 2048)
        .await
        .unwrap();
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], "walletconnect_admin_required");
    assert_eq!(error["message"], plain["text"]);
    assert!(!path.exists(), "guest request creates no owner question");
    let (first, second) = tokio::join!(
        f.route(&f.connector, INTERNET, Some(json!({"action":"request"}))),
        f.route(&f.inbox, INTERNET, Some(json!({"action":"request"}))),
    );
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);
    assert_eq!(
        first.1["request"]["id"], second.1["request"]["id"],
        "concurrent owner windows share one question"
    );
}

#[tokio::test]
async fn n5_cleanup_blocks_allow_until_complete_routes() {
    let f = Fixture::new().await;
    f.allow().await;
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    let mut consent: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    consent["status"] = json!("revoked");
    consent["cleanup_pending"] = json!(true);
    let bytes = serde_json::to_vec(&consent).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert_ne!(
        f.route(&f.inbox, INTERNET, Some(json!({"action":"request"})))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "failed recovery keeps the cleanup state"
    );
    let action = format!(
        "walletconnect-internet-turn-off:{}",
        consent["id"].as_str().unwrap()
    );
    assert_eq!(
        f.route(
            &f.inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":action}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        f.route(&f.inbox, INTERNET, Some(json!({"action":"request"})))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn walletconnect_admitted_frames_do_not_reread_sdk_but_new_admissions_verify_it() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut socket = f.ready().await;
    let sdk = f.data.path().join(WALLETCONNECT_SDK_PATH);
    std::fs::rename(&sdk, sdk.with_extension("held")).unwrap();
    socket
        .send(Message::Text("admitted-frame".into()))
        .await
        .unwrap();
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        Message::Text("admitted-frame".into())
    );
    let (status, _) = f
        .route(
            &f.connector,
            "/api/apps/wallet-walletconnect/relay-admission",
            Some(json!({})),
        )
        .await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn walletconnect_admission_quota_preserves_other_principals() {
    let f = Fixture::new().await;
    f.allow().await;
    let path = "/api/apps/wallet-walletconnect/relay-admission";
    for _ in 0..8 {
        assert_eq!(
            f.route(&f.connector, path, Some(json!({}))).await.0,
            StatusCode::OK
        );
    }
    assert_ne!(
        f.route(&f.connector, path, Some(json!({}))).await.0,
        StatusCode::OK
    );
    let other = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("quota-other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "quota-other-credential",
    );
    let connector = projection_launch_token_for_authority_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &other,
    );
    assert_eq!(
        f.route_as(&other.home_token, &connector, path, Some(json!({})))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn walletconnect_websocket_upgrade_requires_opaque_origin_and_first_frame_admission() {
    let f = Fixture::new().await;
    for origin in [
        None,
        Some("http://localhost"),
        Some("https://other.example"),
    ] {
        let mut request = format!("ws://{}/api/apps/wallet-walletconnect/relay", f.addr)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        let result = connect_async(request).await;
        assert!(
            matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(ref response)) if response.status() == StatusCode::FORBIDDEN)
        );
    }
    // This matches the opaque browser API: null Origin, no custom auth header,
    // and a refused first-frame ticket. Upgrading grants no Exit access.
    let mut socket = f.connect_ticket("refused", RELAY).await;
    assert!(matches!(
        socket.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn walletconnect_refused_remote_exit_closes_its_reservation() {
    struct RemoteExit(Arc<tokio::sync::Notify>);
    #[async_trait::async_trait]
    impl Provider for RemoteExit {
        fn name(&self) -> &'static str {
            "reserved-remote-exit"
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["exit"]
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw fixture".into()))
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            if request["op"] == "close_stream" {
                assert_eq!(request["stream_id"], "stream:remote-reservation");
                assert!(request["principal_id"].as_str().is_some());
                self.0.notify_one();
                return Ok(json!({"status":"ok"}));
            }
            assert_eq!(request["op"], "open_stream");
            Ok(json!({"status":"ok","data":{
                "schema":"elastos.exit.stream-session/v1", "target":request["target"],
                "principal_id":request["principal_id"],"stream_id":"stream:remote-reservation",
                "byte_transport":"carrier_stream"
            }}))
        }
    }
    let f = Fixture::new().await;
    let closed = Arc::new(tokio::sync::Notify::new());
    let registry = f.state.provider_registry.as_ref().unwrap();
    registry.unregister_sub_provider("exit").await.unwrap();
    registry
        .register_sub_provider("exit", Arc::new(RemoteExit(closed.clone())))
        .await
        .unwrap();
    f.allow().await;
    let mut socket = f.connect(&f.connector, RELAY).await;
    assert!(matches!(
        socket.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .expect("refused remote reservation was closed");
}

#[tokio::test]
async fn walletconnect_webkit_fetch_metadata_upgrades_only_the_exact_ticketed_socket() {
    let f = Fixture::new().await;
    f.allow().await;
    for dest in ["websocket", "empty", "document", "iframe", "script"] {
        for origin in ["null", "https://other.example"] {
            let mut request = format!("ws://{}/api/apps/wallet-walletconnect/relay", f.addr)
                .into_client_request()
                .unwrap();
            for (name, value) in [
                ("origin", origin),
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "websocket"),
                ("sec-fetch-dest", dest),
            ] {
                request.headers_mut().insert(name, value.parse().unwrap());
            }
            let result = connect_async(request).await;
            if origin == "null" && matches!(dest, "websocket" | "empty") {
                let (mut socket, response) = result.expect("WebKit connection upgrades");
                assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
                let (status, admission) = f
                    .route(
                        &f.connector,
                        "/api/apps/wallet-walletconnect/relay-admission",
                        Some(json!({})),
                    )
                    .await;
                assert_eq!(status, StatusCode::OK);
                let ticket = admission["token"].as_str().unwrap();
                gateway_walletconnect::expire_admissions_for_test(&f.state).await;
                assert!(gateway_walletconnect::admission_pending_for_test(&f.state, ticket).await);
                socket
                    .send(Message::Text(
                        json!({"token":ticket,"relay":RELAY}).to_string(),
                    ))
                    .await
                    .unwrap();
                assert!(matches!(
                    socket.next().await,
                    Some(Ok(Message::Close(_))) | None
                ));
                assert!(
                    !gateway_walletconnect::admission_pending_for_test(&f.state, ticket).await,
                    "the real RelayHello reached and consumed its expired single-use ticket"
                );
                assert_eq!(f.calls.load(Ordering::SeqCst), 0);
            } else {
                assert!(
                    matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(ref response)) if response.status() == StatusCode::FORBIDDEN),
                    "resource/origin boundary: {dest} {origin}"
                );
            }
        }
    }
    let client = reqwest::Client::new();
    for (method, path, mode, upgrade) in [
        (
            "GET",
            "/api/apps/wallet-walletconnect/relay",
            "navigate",
            "websocket",
        ),
        (
            "POST",
            "/api/apps/wallet-walletconnect/relay",
            "websocket",
            "websocket",
        ),
        (
            "GET",
            "/api/apps/wallet-walletconnect/relay",
            "websocket",
            "h2c",
        ),
        (
            "GET",
            "/api/apps/wallet-walletconnect/storage",
            "websocket",
            "websocket",
        ),
        (
            "GET",
            "/api/apps/wallet-walletconnect/relay/extra",
            "websocket",
            "websocket",
        ),
    ] {
        let response = client
            .request(
                method.parse::<reqwest::Method>().unwrap(),
                format!("http://{}{path}", f.addr),
            )
            .header("origin", "null")
            .header("sec-fetch-site", "cross-site")
            .header("sec-fetch-mode", mode)
            .header("sec-fetch-dest", "websocket")
            .header("upgrade", upgrade)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{method} {path} {mode} {upgrade}"
        );
    }
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn walletconnect_real_relay_requires_consent_allowlist_and_connector() {
    let f = Fixture::new().await;
    let mut denied = f.connect(&f.connector, RELAY).await;
    assert!(matches!(
        denied.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    f.allow().await;
    for (token, url) in [
        (&f.inbox, RELAY),
        (
            &f.connector,
            "wss://evil.example/?projectId=test_walletconnect_project",
        ),
        (
            &f.connector,
            "wss://relay.walletconnect.org:444/?projectId=test_walletconnect_project",
        ),
        (
            &f.connector,
            "wss://relay.walletconnect.org/?projectId=another-project",
        ),
    ] {
        let mut denied = f.connect(token, url).await;
        assert!(matches!(
            denied.next().await,
            Some(Ok(Message::Close(_))) | None
        ));
    }
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    let mut socket = f.ready().await;
    socket
        .send(Message::Text("encrypted-payload".into()))
        .await
        .unwrap();
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        Message::Text("encrypted-payload".into())
    );
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
    let (_, granted) = f.route(&f.inbox, INTERNET, None).await;
    // Missing step-up cannot stop an existing grant.
    let (status, _) = f.route(&f.inbox, "/api/apps/inbox/actions", Some(json!({"action_id":format!("walletconnect-internet-turn-off:{}", granted["request"]["id"].as_str().unwrap())}))).await;
    assert_ne!(status, StatusCode::OK);
    f.answer(&granted, true).await;
    assert!(matches!(
        socket.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    let mut refused = f.connect(&f.connector, RELAY).await;
    assert!(matches!(
        refused.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn walletconnect_storage_is_principal_scoped_and_survives_service_restart() {
    let mut f = Fixture::new().await;
    f.allow().await;
    let (status, _) = f
        .route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"session","value":{"expiry":123,"secret":"fixture-only"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = f.route(&f.inbox, STORAGE, None).await;
    assert_ne!(status, StatusCode::OK);
    let other = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("other-wc"),
        crate::auth::RuntimePrincipalRole::Admin,
        "other-wc-credential",
    );
    assert_ne!(
        other.principal_id,
        runtime_wallet_authority_for_app_token(
            f.data.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            &f.connector
        )
        .home_launch_context()
        .principal_id()
    );
    let token = projection_launch_token_for_authority_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &other,
    );
    let (status, values) = f.route_as(&other.home_token, &token, STORAGE, None).await;
    assert_eq!(status, StatusCode::OK, "{values}");
    assert_eq!(values, json!({}));
    f.state.walletconnect = Default::default();
    f.app = gateway_router_with_api_url(f.state.clone(), format!("http://{}", f.addr));
    let (_, values) = f.route(&f.connector, STORAGE, None).await;
    assert_eq!(values["session"]["secret"], "fixture-only");
    let (status, _) = f
        .route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"too-large", "value":"x".repeat(1024 * 1024)})),
        )
        .await;
    assert_ne!(status, StatusCode::OK);
    let (_, values) = f.route(&f.connector, STORAGE, None).await;
    assert!(values.get("too-large").is_none());
}

#[tokio::test]
async fn walletconnect_relay_enforces_quota_and_tls_authentication() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut first = f.ready().await;
    let mut second = f.ready().await;
    let mut third = f.connect(&f.connector, RELAY).await;
    assert!(matches!(
        third.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 2);
    let (_, granted) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&granted, true).await;
    assert!(matches!(
        first.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert!(matches!(
        second.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    // Restoring access with an empty root store refuses the fake certificate.
    *f.state.walletconnect.tls.lock().unwrap() = Some(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth(),
    ));
    f.allow().await;
    let mut refused = f.connect(&f.connector, RELAY).await;
    assert!(matches!(
        refused.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(
        f.calls.load(Ordering::SeqCst),
        3,
        "TLS refusal happens after Exit admission"
    );
}

#[tokio::test]
async fn walletconnect_relay_heartbeats_and_expires_idle_connection() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut socket = f.ready().await;
    // Pause only after the real TCP/TLS handshakes. Pongs keep heartbeat alive,
    // while only application data extends the separate idle deadline.
    // Keep this runtime runnable so paused time advances only when the test
    // asks it to. Wait for a real upstream pong between every clock step.
    let clock_guard = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    tokio::time::pause();
    let mut pongs = f.state.walletconnect.pongs.load(Ordering::Relaxed);
    for _ in 0..19 {
        tokio::time::advance(Duration::from_secs(15)).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while f.state.walletconnect.pongs.load(Ordering::Relaxed) <= pongs {
            assert!(
                std::time::Instant::now() < deadline,
                "upstream pong was not processed"
            );
            tokio::task::yield_now().await;
        }
        pongs = f.state.walletconnect.pongs.load(Ordering::Relaxed);
    }
    // Last pong was at 285 s, within its 45 s limit. Only the 300 s idle
    // deadline can close this connection at the next tick.
    tokio::time::advance(Duration::from_secs(15)).await;
    tokio::time::resume();
    clock_guard.abort();
    assert!(f.pings.load(Ordering::SeqCst) > 0);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
}

#[tokio::test]
async fn walletconnect_reconnects_after_runtime_service_restart_with_saved_principal_state() {
    let mut f = Fixture::new().await;
    f.allow().await;
    let (status, _) = f
        .route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"pairing", "value":{"topic":"fixture-topic"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let mut first = f.ready().await;
    first.close(None).await.unwrap();
    f.gateway.abort();
    let _ = (&mut f.gateway).await;
    let tls = f.state.walletconnect.tls.lock().unwrap().clone();
    f.state.walletconnect = Default::default();
    f.state.browser_internet = persistent_internet(f.data.path()).await;
    *f.state.walletconnect.tls.lock().unwrap() = tls;
    let listener = TcpListener::bind(&f.addr).await.unwrap();
    f.app = gateway_router_with_api_url(f.state.clone(), format!("http://{}", f.addr));
    let app = f.app.clone();
    f.gateway = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let (_, stored) = f.route(&f.connector, STORAGE, None).await;
    assert_eq!(stored["pairing"]["topic"], "fixture-topic");
    let mut restored = f.ready().await;
    restored
        .send(Message::Text("restored-session-request".into()))
        .await
        .unwrap();
    assert_eq!(
        restored.next().await.unwrap().unwrap(),
        Message::Text("restored-session-request".into())
    );
    assert_eq!(f.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn walletconnect_refuses_malformed_writes_and_home_authority() {
    let f = Fixture::new().await;
    f.allow().await;
    let (status, _) = f
        .route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"control","value":"valid"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "consent and launch reach the storage write path"
    );
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"control","value":null}))
        )
        .await
        .0,
        StatusCode::OK
    );
    for (body, reason) in [
        (
            json!({"key":"session","value":"x","unknown":true}),
            "request body is invalid",
        ),
        (
            json!({"key":"session","value":"x".repeat(2 * 1024 * 1024)}),
            "request body is invalid",
        ),
        (
            json!({"key":"","value":"x"}),
            "Invalid WalletConnect storage key",
        ),
        (
            json!({"key":"session","value":"x".repeat(1024 * 1024)}),
            "session storage quota exceeded",
        ),
    ] {
        let (status, error) = f.route(&f.connector, STORAGE, Some(body)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(error["text"].as_str().unwrap().contains(reason), "{error}");
    }
    let (_, stored) = f.route(&f.connector, STORAGE, None).await;
    assert_eq!(stored, json!({}));
    for (method, path) in [
        (reqwest::Method::GET, STORAGE),
        (
            reqwest::Method::POST,
            "/api/apps/wallet-walletconnect/relay-admission",
        ),
        (
            reqwest::Method::GET,
            "/api/apps/wallet-walletconnect/wallet/config",
        ),
    ] {
        let response = reqwest::Client::new()
            .request(method, format!("http://{}{path}", f.addr))
            .header("origin", format!("http://{}", f.addr))
            .header("x-elastos-home-token", &f.home)
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "Home's valid origin reaches the connector authority guard: {path}"
        );
    }
    assert_eq!(
        capsule_route(&f, &f.connector, STORAGE, None).await,
        StatusCode::OK
    );
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn walletconnect_admissions_expire_and_can_be_used_once() {
    let f = Fixture::new().await;
    f.allow().await;
    let (_, admission) = f
        .route(
            &f.connector,
            "/api/apps/wallet-walletconnect/relay-admission",
            Some(json!({})),
        )
        .await;
    let token = admission["token"].as_str().unwrap();
    let mut socket = f.connect_ticket(token, RELAY).await;
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        Message::Text("{\"ready\":true}".into())
    );
    let mut replay = f.connect_ticket(token, RELAY).await;
    assert!(matches!(
        replay.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    let (_, admission) = f
        .route(
            &f.connector,
            "/api/apps/wallet-walletconnect/relay-admission",
            Some(json!({})),
        )
        .await;
    gateway_walletconnect::expire_admissions_for_test(&f.state).await;
    let mut expired = f
        .connect_ticket(admission["token"].as_str().unwrap(), RELAY)
        .await;
    assert!(matches!(
        expired.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn walletconnect_turn_off_cancels_a_tls_handshake_and_can_reconnect() {
    let f = Fixture::new().await;
    f.allow().await;
    f.pause_tls.store(true, Ordering::SeqCst);
    let mut socket = f.connect(&f.connector, RELAY).await;
    tokio::time::timeout(Duration::from_secs(5), f.handshake.notified())
        .await
        .unwrap();
    let (_, granted) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&granted, true).await;
    assert!(matches!(
        socket.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    f.pause_tls.store(false, Ordering::SeqCst);
    f.resume.notify_one();
    f.allow().await;
    let _restored = f.ready().await;
    assert_eq!(f.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn walletconnect_revoked_owner_cannot_send_another_relay_frame() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut socket = f.ready().await;
    let owner = crate::auth::list_passkey_principals(f.data.path())
        .unwrap()
        .into_iter()
        .find(crate::auth::is_admin)
        .unwrap();
    crate::auth::revoke_passkey_binding(f.data.path(), &owner.proof_binding_id, now_ts()).unwrap();
    socket
        .send(Message::Text("refused-after-owner-revoke".into()))
        .await
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
}

// Real frontdoor and app routes, carrying only the capsule launch token.
async fn capsule_route(f: &Fixture, token: &str, path: &str, body: Option<Value>) -> StatusCode {
    let origin = if token == f.home {
        format!("http://{}", f.addr)
    } else {
        "null".into()
    };
    f.app
        .clone()
        .oneshot(
            Request::builder()
                .header(HOST, &f.addr)
                .header("origin", origin)
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .uri(path)
                .method(if body.is_some() { "POST" } else { "GET" })
                .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn walletconnect_capsule_owns_storage_and_admission() {
    let f = Fixture::new().await;
    f.allow().await;
    let context = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context();
    // The connector's launch is a Home projection, so its expired twin is
    // one too: the fork's grant binding will not sign a direct WalletConnect
    // launch, because the passkey grant does not name that app.
    let expired = gateway_home_token::issue_expired_home_projection_token_with_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &context,
    )
    .unwrap();
    for (path, body) in [
        (STORAGE, None),
        (STORAGE, Some(json!({"key":"positive","value":true}))),
        (
            "/api/apps/wallet-walletconnect/relay-admission",
            Some(json!({})),
        ),
    ] {
        for token in [&f.home, &f.inbox, &expired] {
            assert_ne!(
                capsule_route(&f, token, path, body.clone()).await,
                StatusCode::OK,
                "{path}: invalid caller"
            );
        }
        assert_eq!(
            capsule_route(&f, &f.connector, path, body).await,
            StatusCode::OK,
            "{path}: capsule owns its resource"
        );
    }
    crate::auth::revoke_session_grant(f.data.path(), &context.session_id, now_ts()).unwrap();
    for (path, body) in [
        (STORAGE, None),
        (STORAGE, Some(json!({"key":"replay","value":true}))),
        (
            "/api/apps/wallet-walletconnect/relay-admission",
            Some(json!({})),
        ),
    ] {
        assert_ne!(
            capsule_route(&f, &f.connector, path, body).await,
            StatusCode::OK,
            "{path}: replay after session revocation"
        );
    }
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn walletconnect_delete_storage_checks_selected_launch_before_cleanup_and_allows_revision_retry(
) {
    let f = Fixture::new().await;
    f.allow().await;
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"pairing","value":"keep"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let context = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context();
    let wrong = issue_home_projection_launch_token_with_context(
        f.data.path(),
        WALLET_CAPSULE_ID,
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &context,
    )
    .unwrap();
    for token in [&f.home, &f.inbox, &wrong] {
        let origin = if token == &f.home {
            format!("http://{}", f.addr)
        } else {
            "null".into()
        };
        let response = f
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .header(HOST, &f.addr)
                    .header("origin", origin)
                    .header("x-elastos-home-token", token)
                    .uri(STORAGE)
                    .method("DELETE")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        if token == &wrong {
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(String::from_utf8_lossy(&bytes).contains("own proof-bound capsule launch"));
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        assert_eq!(
            f.route(&f.connector, STORAGE, None).await.1["pairing"],
            "keep"
        );
    }
    for _ in 0..2 {
        let response = f
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .header(HOST, &f.addr)
                    .header("origin", "null")
                    .header("x-elastos-home-token", &f.connector)
                    .header("if-match", "\"stale\"")
                    .uri(STORAGE)
                    .method("DELETE")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(f.route(&f.connector, STORAGE, None).await.1, json!({}));
}

#[tokio::test]
async fn walletconnect_opaque_relay_redeems_once_and_rechecks_launch() {
    let f = Fixture::new().await;
    f.allow().await;
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .header(HOST, &f.addr)
                .header("origin", "null")
                .header("x-elastos-home-token", &f.connector)
                .uri("/api/apps/wallet-walletconnect/relay-admission")
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let ticket: Value = serde_json::from_slice(&bytes).unwrap();
    let mut request = format!("ws://{}/api/apps/wallet-walletconnect/relay", f.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", "null".parse().unwrap());
    let (mut socket, _) = connect_async(request.clone()).await.unwrap();
    let hello = json!({"token":ticket["token"], "relay":RELAY}).to_string();
    socket.send(Message::Text(hello.clone())).await.unwrap();
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        Message::Text("{\"ready\":true}".into())
    );
    let (mut replay, _) = connect_async(request).await.unwrap();
    replay.send(Message::Text(hello)).await.unwrap();
    assert!(matches!(
        replay.next().await,
        Some(Ok(Message::Close(_))) | None
    ));
    let context = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context();
    crate::auth::revoke_session_grant(f.data.path(), &context.session_id, now_ts()).unwrap();
    // The heartbeat must close an idle socket whose launch lost its live session.
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn walletconnect_relay_closes_after_sign_out() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut socket = f.ready().await;
    f.wait_for_heartbeat().await;
    let signed_out = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header(HOST, f.addr.as_str())
                .header("origin", format!("http://{}", f.addr))
                .header("sec-fetch-site", "same-origin")
                .header("referer", format!("http://{}/home/", f.addr))
                .header("x-elastos-home-token", &f.home)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::OK);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
}

async fn second_session_connector(f: &Fixture) -> (String, String) {
    let owner = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    );
    let other_context = HomeLaunchTokenContext::resolved(
        crate::auth::ResolvedPrincipalRoot::resolve(
            f.data.path(),
            &crate::api::gateway::home_launch_auth_data_dir(f.data.path()),
            owner.home_launch_context().principal_id(),
        )
        .unwrap(),
        format!("auth:{}", uuid_like_token()),
        owner
            .home_launch_context()
            .proof_binding_id()
            .map(ToString::to_string),
        format!("grant:{}", uuid_like_token()),
    );
    crate::auth::store_session_grant(
        f.data.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: other_context.grant_id.clone(),
            session_id: other_context.session_id.clone(),
            principal_did: None,
            principal_id: owner.home_launch_context().principal_id().to_string(),
            proof_binding_id: owner
                .home_launch_context()
                .proof_binding_id()
                .unwrap()
                .to_string(),
            issued_at: crate::auth::now_ts(),
            expires_at: crate::auth::now_ts() + 3600,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        },
    )
    .unwrap();
    let connector = issue_home_projection_launch_token_with_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &other_context,
    )
    .unwrap();
    (other_context.session_id, connector)
}

async fn ready_connector(
    f: &Fixture,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut socket = f.connect(token, RELAY).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        Message::Text("{\"ready\":true}".into())
    );
    socket
}

#[tokio::test]
async fn walletconnect_relay_sign_out_closes_only_that_session() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut first = f.ready().await;
    let (_other_session, other_connector) = second_session_connector(&f).await;
    let mut second = ready_connector(&f, &other_connector).await;
    f.wait_for_heartbeat().await;
    let signed_out = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header(HOST, f.addr.as_str())
                .header("origin", format!("http://{}", f.addr))
                .header("sec-fetch-site", "same-origin")
                .header("referer", format!("http://{}/home/", f.addr))
                .header("x-elastos-home-token", &f.home)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::OK);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), first.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(3), second.next())
            .await
            .is_err(),
        "sign-out closed another session's WalletConnect relay"
    );
}

#[tokio::test]
async fn walletconnect_relay_session_revoke_closes_only_that_session() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut first = f.ready().await;
    let (_other_session, other_connector) = second_session_connector(&f).await;
    let mut second = ready_connector(&f, &other_connector).await;
    f.wait_for_heartbeat().await;
    let session_id = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context()
    .session_id()
    .to_string();
    let revoked = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/auth/sessions/{session_id}/revoke"))
                .header(HOST, f.addr.as_str())
                .header("origin", format!("http://{}", f.addr))
                .header("sec-fetch-site", "same-origin")
                .header("referer", format!("http://{}/home/", f.addr))
                .header("x-elastos-home-token", &f.home)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::OK);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), first.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(3), second.next())
            .await
            .is_err(),
        "session revoke closed another session's WalletConnect relay"
    );
}

#[tokio::test]
async fn walletconnect_relay_passkey_revoke_closes_every_session() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut first = f.ready().await;
    let (_other_session, other_connector) = second_session_connector(&f).await;
    let mut second = ready_connector(&f, &other_connector).await;
    f.wait_for_heartbeat().await;
    let owner = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    );
    let proof_binding_id = owner
        .home_launch_context()
        .proof_binding_id()
        .unwrap()
        .to_string();
    let principal_id = owner.home_launch_context().principal_id().to_string();
    let other = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "walletconnect-relay-remove-other-admin",
    );
    let removal = json!({
        "proof_binding_id": proof_binding_id,
        "account_id": principal_id,
        "remove_account": true,
    });
    let step_up = crate::api::gateway::issue_passkey_step_up_token_for_test(
        f.data.path(),
        &other.system_token,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        "auth.account.remove",
        &removal,
    )
    .unwrap();
    let revoked = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/auth/passkeys/{proof_binding_id}/revoke"))
                .header(HOST, f.addr.as_str())
                .header("origin", "null")
                .header("x-elastos-home-token", &other.system_token)
                .header("x-elastos-step-up-token", step_up)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"remove_account": true, "account_id": principal_id}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = revoked.status();
    let body = axum::body::to_bytes(revoked.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), first.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), second.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
}

#[tokio::test]
async fn walletconnect_relay_closes_after_session_revoke() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut socket = f.ready().await;
    f.wait_for_heartbeat().await;
    let session_id = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context()
    .session_id()
    .to_string();
    let revoked = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/auth/sessions/{session_id}/revoke"))
                .header(HOST, f.addr.as_str())
                .header("origin", format!("http://{}", f.addr))
                .header("sec-fetch-site", "same-origin")
                .header("referer", format!("http://{}/home/", f.addr))
                .header("x-elastos-home-token", &f.home)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::OK);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
}

#[tokio::test]
async fn walletconnect_relay_closes_after_passkey_revoke() {
    let f = Fixture::new().await;
    f.allow().await;
    let other = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "walletconnect-relay-revoke-other",
    );
    let other_connector = projection_launch_token_for_authority_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &other,
    );
    let mut socket = f.connect(&other_connector, RELAY).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        Message::Text("{\"ready\":true}".into())
    );
    f.wait_for_heartbeat().await;
    let removal = json!({
        "proof_binding_id": other.proof_binding_id,
        "account_id": other.principal_id,
        "remove_account": true,
    });
    let step_up = crate::api::gateway::issue_passkey_step_up_token_for_test(
        f.data.path(),
        &f.system,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        "auth.account.remove",
        &removal,
    )
    .unwrap();
    let revoked = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/auth/passkeys/{}/revoke",
                    other.proof_binding_id
                ))
                .header(HOST, f.addr.as_str())
                .header("origin", "null")
                .header("x-elastos-home-token", &f.system)
                .header("x-elastos-step-up-token", step_up)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"remove_account": true, "account_id": other.principal_id}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = revoked.status();
    let body = axum::body::to_bytes(revoked.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
}

#[tokio::test]
async fn walletconnect_caps_unadmitted_opaque_sockets_and_recovers() {
    let f = Fixture::new().await;
    let mut sockets = Vec::new();
    for _ in 0..16 {
        let mut request = format!("ws://{}/api/apps/wallet-walletconnect/relay", f.addr)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("origin", "null".parse().unwrap());
        sockets.push(connect_async(request).await.unwrap().0);
    }
    let mut request = format!("ws://{}/api/apps/wallet-walletconnect/relay", f.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", "null".parse().unwrap());
    assert!(
        matches!(connect_async(request.clone()).await, Err(tokio_tungstenite::tungstenite::Error::Http(ref r)) if r.status() == StatusCode::TOO_MANY_REQUESTS)
    );
    for socket in &mut sockets {
        socket.close(None).await.unwrap();
    }
    // A place is free when the gateway has seen the other end close.
    let (mut recovered, _) = timeout_on_a_still_clock(Duration::from_millis(100), async {
        loop {
            match connect_async(request.clone()).await {
                Err(tokio_tungstenite::tungstenite::Error::Http(r))
                    if r.status() == StatusCode::TOO_MANY_REQUESTS => {}
                connected => break connected.unwrap(),
            }
        }
    })
    .await
    .expect("the closed sockets still hold every place");
    recovered.close(None).await.unwrap();
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn walletconnect_disconnect_and_turn_off_clear_sessions_and_refuse_late_writes() {
    let f = Fixture::new().await;
    f.allow().await;
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"session","value":"fixture"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .header(HOST, &f.addr)
                .header("origin", "null")
                .header("x-elastos-home-token", &f.connector)
                .method("DELETE")
                .uri(STORAGE)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(f.route(&f.connector, STORAGE, None).await.1, json!({}));
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"session","value":"fixture"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, grant) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&grant, true).await;
    assert_eq!(f.route(&f.connector, STORAGE, None).await.1, json!({}));
    assert_ne!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"late","value":"refused"}))
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn walletconnect_cleanup_refuses_linked_parent_and_preserves_other_files() {
    let f = Fixture::new().await;
    f.allow().await;
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"session","value":"fixture"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let data = f.data.path();
    let sessions = data.join("ElastOS/SystemServices/WalletConnect/sessions");
    let other = tempfile::tempdir().unwrap();
    let principal =
        runtime_wallet_authority_for_app_token(data, WALLET_WALLETCONNECT_CAPSULE_ID, &f.connector)
            .home_launch_context()
            .principal_id()
            .to_string();
    let name = format!("{}.json", hex::encode(Sha256::digest(principal.as_bytes())));
    std::fs::write(other.path().join(&name), "preserve").unwrap();
    std::fs::rename(&sessions, sessions.with_extension("held")).unwrap();
    std::os::unix::fs::symlink(other.path(), &sessions).unwrap();
    assert!(gateway_walletconnect::clear_principal_storage(data, &principal).is_err());
    assert_eq!(
        std::fs::read_to_string(other.path().join(name)).unwrap(),
        "preserve"
    );
}

#[tokio::test]
async fn walletconnect_guest_uses_an_existing_owner_grant_without_another_approval() {
    let f = Fixture::new().await;
    let guest = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("wc-guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "wc-guest-credential",
    );
    let token = projection_launch_token_for_authority_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &guest,
    );
    assert_ne!(
        f.route(&token, INTERNET, Some(json!({"action":"request"})))
            .await
            .0,
        StatusCode::OK
    );
    f.allow().await;
    let (_, before) = f.route(&f.inbox, INTERNET, None).await;
    let (status, after) = f
        .route(&token, INTERNET, Some(json!({"action":"request"})))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["request"]["id"], after["request"]["id"]);
    assert_eq!(
        f.route(
            &token,
            STORAGE,
            Some(json!({"key":"session","value":"guest"}))
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn walletconnect_cleanup_fences_old_storage_and_admission_and_removes_crash_temps() {
    let f = Fixture::new().await;
    f.allow().await;
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"session","value":"fixture"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let principal = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context()
    .principal_id()
    .to_string();
    let directory = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/sessions");
    let name = format!("{}.json", hex::encode(Sha256::digest(principal.as_bytes())));
    std::fs::write(
        directory.join(format!(".{name}.0123456789abcdef.tmp")),
        "fixture-crash-keys",
    )
    .unwrap();
    std::fs::write(directory.join("operator-note.txt"), "preserve").unwrap();
    let (_, grant) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&grant, true).await;
    assert!(!directory.join(&name).exists());
    assert!(!directory
        .join(format!(".{name}.0123456789abcdef.tmp"))
        .exists());
    assert_eq!(
        std::fs::read_to_string(directory.join("operator-note.txt")).unwrap(),
        "preserve"
    );
    f.allow().await;
    for (path, body) in [
        (STORAGE, json!({"key":"late","value":"old-sdk"})),
        ("/api/apps/wallet-walletconnect/relay-admission", json!({})),
    ] {
        let response = f
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .header(HOST, &f.addr)
                    .header("origin", "null")
                    .header("x-elastos-home-token", &f.connector)
                    .header("if-match", "\"0\"")
                    .header(CONTENT_TYPE, "application/json")
                    .uri(path)
                    .method("POST")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::OK, "stale SDK {path}");
    }
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"new","value":"fresh-sdk"}))
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn walletconnect_turn_off_keeps_cleanup_retry_in_its_inbox_entry() {
    let f = Fixture::new().await;
    f.allow().await;
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"session","value":"fixture"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, grant) = f.route(&f.inbox, INTERNET, None).await;
    let sessions = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/sessions");
    let held = sessions.with_extension("held");
    std::fs::rename(&sessions, &held).unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), &sessions).unwrap();
    let token = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        f.data.path(),
        &f.inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::REVOKE,
        &grant["request"],
    )
    .unwrap();
    let action = format!(
        "walletconnect-internet-turn-off:{}",
        grant["request"]["id"].as_str().unwrap()
    );
    assert_ne!(
        f.route(
            &f.inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":action,"step_up_token":token}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let context = runtime_wallet_authority_for_app_token(f.data.path(), INBOX_CAPSULE_ID, &f.inbox)
        .home_launch_context();
    assert!(gateway_walletconnect::notification(&f.state, &context)
        .await
        .unwrap()
        .action_ref
        .is_some());
    std::fs::rename(&sessions, sessions.with_extension("refused-link")).unwrap();
    std::fs::rename(&held, &sessions).unwrap();
    assert_eq!(
        f.route(
            &f.inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":action}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(gateway_walletconnect::notification(&f.state, &context)
        .await
        .unwrap()
        .action_ref
        .is_none());
}

#[tokio::test]
async fn walletconnect_stale_revision_returns_conflict_through_real_routes() {
    let f = Fixture::new().await;
    f.allow().await;
    let mut statuses = Vec::new();
    for (path, method, body) in [
        (STORAGE, "GET", ""),
        (STORAGE, "POST", r#"{"key":"late","value":"old-sdk"}"#),
        (
            "/api/apps/wallet-walletconnect/relay-admission",
            "POST",
            "{}",
        ),
    ] {
        let response = f
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .header(HOST, &f.addr)
                    .header("origin", "null")
                    .header("x-elastos-home-token", &f.connector)
                    .header("if-match", "\"stale\"")
                    .header(CONTENT_TYPE, "application/json")
                    .uri(path)
                    .method(method)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        statuses.push((method, path, response.status()));
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        assert_eq!(
            body.as_ref(),
            b"WalletConnect session changed. Close this window and open WalletConnect again."
        );
    }
    assert!(
        statuses
            .iter()
            .all(|(_, _, status)| *status == StatusCode::CONFLICT),
        "stale revisions must return 409: {statuses:?}"
    );
    assert_eq!(f.route(&f.connector, STORAGE, None).await.1, json!({}));
    assert_eq!(
        f.route(
            &f.connector,
            STORAGE,
            Some(json!({"key":"fresh","value":"current-sdk"}))
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn walletconnect_invalid_launch_precedes_stale_revision() {
    let f = Fixture::new().await;
    f.allow().await;
    let context = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context();
    // The connector's launch is a Home projection, so its expired twin is
    // one too: the fork's grant binding will not sign a direct WalletConnect
    // launch, because the passkey grant does not name that app.
    let expired = gateway_home_token::issue_expired_home_projection_token_with_context(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &context,
    )
    .unwrap();
    for token in [&f.home, &f.inbox, &expired] {
        for (path, method, body) in [
            (STORAGE, "GET", ""),
            (STORAGE, "POST", r#"{"key":"invalid","value":true}"#),
            (
                "/api/apps/wallet-walletconnect/relay-admission",
                "POST",
                "{}",
            ),
        ] {
            let response = f
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .header(HOST, &f.addr)
                        .header("origin", "null")
                        .header("x-elastos-home-token", token)
                        .header("if-match", "\"stale\"")
                        .header(CONTENT_TYPE, "application/json")
                        .uri(path)
                        .method(method)
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
}

#[tokio::test]
async fn walletconnect_revision_recheck_under_storage_lock_returns_conflict() {
    let f = Fixture::new().await;
    f.allow().await;
    let context = runtime_wallet_authority_for_app_token(
        f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &f.connector,
    )
    .home_launch_context();
    let revision =
        gateway_walletconnect::storage_revision(f.data.path(), context.principal_id()).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(HOST, f.addr.parse().unwrap());
    headers.insert("origin", "null".parse().unwrap());
    headers.insert("x-elastos-home-token", f.connector.parse().unwrap());
    headers.insert("if-match", revision.parse().unwrap());
    let guard = gateway_walletconnect::hold_storage_lock_for_test(&f.state).await;
    let mut request = Box::pin(gateway_walletconnect::storage(
        State(f.state.clone()),
        axum::http::Method::POST,
        headers,
        Ok(Json(
            serde_json::from_value(json!({"key":"late","value":"old-sdk"})).unwrap(),
        )),
    ));
    // The handler has exactly one await before its locked recheck. Poll it to
    // that mutex, then change the revision without a clock or scheduling race.
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(request.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    gateway_walletconnect::clear_principal_storage(f.data.path(), context.principal_id()).unwrap();
    drop(guard);
    let response = request.await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    assert_eq!(f.route(&f.connector, STORAGE, None).await.1, json!({}));
}

async fn begin_walletconnect_signin() -> (Fixture, Value) {
    let wallet = crate::auth::wallet_signin::tests::fixture();
    crate::auth::wallet_signin::tests::enabled_relay(&wallet);
    let f = Fixture::with_data(wallet.data).await;
    f.allow().await;
    let input = json!({"connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":"11".repeat(32),"allow_temporary_internet":true});
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/wallet/signin/begin")
                .method("POST")
                .header(HOST, f.addr.as_str())
                .header("origin", format!("http://{}", f.addr))
                .header(CONTENT_TYPE, "application/json")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:49152".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::from(input.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let attempt: Value = serde_json::from_slice(&bytes).unwrap();
    (f, attempt)
}

#[tokio::test]
async fn walletconnect_attempt_config_returns_only_chain_metadata() {
    let (f, attempt) = begin_walletconnect_signin().await;
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/apps/wallet-walletconnect/wallet/config")
                .header(HOST, f.addr.as_str())
                .header("origin", "null")
                .header(
                    "x-elastos-wallet-attempt",
                    attempt["attempt_token"].as_str().unwrap(),
                )
                .header(
                    "x-elastos-wallet-instance",
                    attempt["instance_id"].as_str().unwrap(),
                )
                .header("if-match", "\"0\"")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let config: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        config,
        json!({
            "schema": "elastos.wallet.connector.config/v1",
            "connector_id": WALLET_WALLETCONNECT_CAPSULE_ID,
            "label": "WalletConnect",
            "evm_chains": super::connectors::expected_chain_metadata(),
            "instance_id": attempt["instance_id"],
            "expires_at": attempt["expires_at"].as_u64().unwrap(),
            "walletconnect": super::connectors::expected_walletconnect_sdk()
        })
    );
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn walletconnect_one_grant_turn_off_closes_real_signin_relay() {
    let (f, attempt) = begin_walletconnect_signin().await;
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/wallet-walletconnect/relay-admission")
                .method("POST")
                .header(HOST, f.addr.as_str())
                .header("origin", "null")
                .header(
                    "x-elastos-wallet-attempt",
                    attempt["attempt_token"].as_str().unwrap(),
                )
                .header(
                    "x-elastos-wallet-instance",
                    attempt["instance_id"].as_str().unwrap(),
                )
                .header("if-match", "\"0\"")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let admission: Value = serde_json::from_slice(&bytes).unwrap();
    let mut socket = f
        .connect_ticket(admission["token"].as_str().unwrap(), RELAY)
        .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        Message::Text("{\"ready\":true}".into())
    );
    let (_, grant) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&grant, true).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}

const SAVED_KEY: &str = r#"{"key":"session","value":"fixture"}"#;

/// A Home whose owner allowed WalletConnect before the update, as 2.0.2 saved it.
async fn saved_walletconnect_permission(name: &str) -> (Fixture, PathBuf) {
    use crate::saved_permission::fixture;
    let data = tempfile::Builder::new()
        .prefix("wc-")
        .tempdir_in(if cfg!(target_os = "macos") {
            "/private/tmp"
        } else {
            "/tmp"
        })
        .unwrap();
    fixture::write_signing_key(data.path());
    let f = Fixture::with_data(data).await;
    let owner = crate::auth::list_passkey_principals(f.data.path())
        .unwrap()
        .remove(0);
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        json!({"status":"granted","id":"answered-before-the-update","at":1_700_000_000,
            "principal":owner.principal_id,"proof":owner.proof_binding_id,
            "capability":fixture::saved(name),"cleanup_pending":false})
        .to_string(),
    )
    .unwrap();
    (f, path)
}

impl Fixture {
    /// The connector saves its session. It needs the owner's permission.
    async fn saves_a_session(&self) -> (StatusCode, Value) {
        self.route(
            &self.connector,
            STORAGE,
            Some(serde_json::from_str(SAVED_KEY).unwrap()),
        )
        .await
    }

    async fn inbox_entry(&self) -> Value {
        let (_, summary) = self
            .route(&self.inbox, "/api/apps/inbox/summary", None)
            .await;
        let entries = summary["notifications"]["entries"].as_array().unwrap();
        entries
            .iter()
            .find(|entry| entry["id"] == "walletconnect-internet:permission")
            .unwrap()
            .clone()
    }

    /// What Inbox says about the saved permission. The owner can turn it off there.
    async fn inbox_says(&self) -> String {
        let entry = self.inbox_entry().await;
        assert_eq!(
            entry["action_ref"]["action_id"],
            "walletconnect-internet-turn-off:answered-before-the-update"
        );
        entry["body"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn walletconnect_goes_on_with_the_permission_given_before_the_update() {
    use elastos_runtime::capability::CapabilityToken;
    let (f, path) = saved_walletconnect_permission("walletconnect").await;
    let old: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // Someone signs in with a wallet: nobody has opened Wallet before that.
    gateway_walletconnect::preflight(&f.state, true, None, None, None)
        .await
        .unwrap();
    let after = std::fs::read(&path).unwrap();
    assert_eq!(
        f.saves_a_session().await,
        (StatusCode::OK, json!({"session":"fixture"}))
    );
    assert_eq!(std::fs::read(&path).unwrap(), after, "saved once");

    let mut record: Value = serde_json::from_slice(&after).unwrap();
    let token = CapabilityToken::from_base64(record["capability"].as_str().unwrap()).unwrap();
    assert_eq!(token.version(), CapabilityToken::CURRENT_VERSION);
    assert_eq!(token.capsule(), old["principal"]);
    record["capability"] = old["capability"].clone();
    assert_eq!(record, old, "only the token changes");

    // The owner can still turn it off, and then it stays off.
    let (_, grant) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&grant, true).await;
    assert_eq!(
        f.saves_a_session().await,
        (
            StatusCode::FORBIDDEN,
            json!({"error":"walletconnect_internet_off"})
        )
    );
    let record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(record["status"], "revoked");
}

/// The owner allowed WalletConnect while the clock was an hour ahead, and the clock is right again.
#[tokio::test]
async fn walletconnect_goes_on_with_a_permission_from_ahead_of_the_clock() {
    let (f, path) = saved_walletconnect_permission("walletconnect").await;
    let ahead = crate::saved_permission::fixture::from_an_hour_ahead("walletconnect");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["capability"] = json!(ahead.to_base64().unwrap());
    std::fs::write(&path, record.to_string()).unwrap();
    assert_eq!(
        f.inbox_says().await,
        "WalletConnect can use the web for wallet connections and sign-in."
    );
    assert_eq!(
        f.saves_a_session().await,
        (StatusCode::OK, json!({"session":"fixture"}))
    );
    let after = std::fs::read(&path).unwrap();
    assert_eq!(f.saves_a_session().await.0, StatusCode::OK);
    assert_eq!(std::fs::read(&path).unwrap(), after, "saved once");
    // Turned off, it stays off, and the first token has ended.
    let (_, grant) = f.route(&f.inbox, INTERNET, None).await;
    f.answer(&grant, true).await;
    assert_eq!(f.saves_a_session().await.0, StatusCode::FORBIDDEN);
    let manager = f.state.browser_internet.capability_manager().unwrap();
    assert!(!manager.can_still_validate(&ahead).await);
}

#[tokio::test]
async fn walletconnect_permission_waits_while_an_update_can_go_back() {
    let (f, path) = saved_walletconnect_permission("walletconnect").await;
    let before = std::fs::read(&path).unwrap();
    let update = crate::saved_permission::fixture::update_in_progress(f.data.path());
    assert_eq!(f.saves_a_session().await.0, StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    drop(update);
    assert_eq!(f.saves_a_session().await.0, StatusCode::OK);
    assert_ne!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn walletconnect_says_that_it_continues_when_the_update_finishes() {
    const WAITS: &str = "WalletConnect continues when the update finishes.";
    const WORKS: &str = "WalletConnect can use the web for wallet connections and sign-in.";
    let (f, _) = saved_walletconnect_permission("walletconnect").await;
    let begin = json!({"action":"add","connector":"wallet-walletconnect","address":"",
        "chain_id":20,"browser_secret":"11".repeat(32)});
    let refused = |code: &str| (StatusCode::FORBIDDEN, json!({ "error": code }));

    let update = crate::saved_permission::fixture::update_in_progress(f.data.path());
    let waits = refused("walletconnect_update_finishing");
    for path in [
        "/api/auth/wallet/signin/begin",
        "/api/auth/wallet-methods/begin",
    ] {
        let answer = f.route(&f.home, path, Some(begin.clone())).await;
        assert_eq!(answer, waits, "{path}");
    }
    assert_eq!(f.saves_a_session().await, waits);
    let (_, permission) = f.route(&f.connector, INTERNET, None).await;
    assert_eq!(permission["status"], "granted");
    assert_eq!(permission["update_finishing"], true);
    assert_eq!(f.inbox_says().await, WAITS);

    // Only a permission that Home will renew waits. Another one is off, as before.
    let (other, _) = saved_walletconnect_permission("browser").await;
    let other_update = crate::saved_permission::fixture::update_in_progress(other.data.path());
    assert_eq!(
        other.saves_a_session().await,
        refused("walletconnect_internet_off")
    );
    drop(other_update);

    drop(update);
    let (_, permission) = f.route(&f.connector, INTERNET, None).await;
    assert_eq!(permission["update_finishing"], false);
    assert_eq!(f.inbox_says().await, WORKS);
    assert_eq!(f.saves_a_session().await.0, StatusCode::OK);
    assert_eq!(f.inbox_says().await, WORKS);
}

#[tokio::test]
async fn walletconnect_does_not_renew_a_permission_that_fails_a_check() {
    use crate::saved_permission::fixture;
    for case in ["revoked", "epoch", "resource", "person", "owner"] {
        let (f, path) = saved_walletconnect_permission(match case {
            "resource" => "browser",
            "person" => "presence_always",
            _ => "walletconnect",
        })
        .await;
        let before = std::fs::read(&path).unwrap();
        let manager = f.state.browser_internet.capability_manager().unwrap();
        match case {
            "revoked" => manager
                .revoke(*fixture::token("walletconnect").id(), "test")
                .await
                .unwrap(),
            "epoch" => drop(manager.revoke_all("test").unwrap()),
            "owner" => {
                let mut auth = crate::auth::load_auth_state(f.data.path()).unwrap();
                for person in &mut auth.principals {
                    person.role = crate::auth::RuntimePrincipalRole::Guest;
                }
                crate::auth::save_auth_state(f.data.path(), &auth, None).unwrap();
            }
            _ => {}
        }
        assert_eq!(f.saves_a_session().await.0, StatusCode::FORBIDDEN, "{case}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");

        // It does not wait for an update either, and the words say so.
        let off = json!({"error":"walletconnect_internet_off"});
        let update = fixture::update_in_progress(f.data.path());
        assert_eq!(f.saves_a_session().await.1, off, "{case}");
        let (_, permission) = f.route(&f.connector, INTERNET, None).await;
        assert_eq!(permission["status"], "granted", "{case}");
        assert_eq!(permission["update_finishing"], false, "{case}");
        // Inbox shows this entry to an admin, and the "owner" case has none.
        if case != "owner" {
            let says = f.inbox_says().await;
            assert_eq!(says, "WalletConnect is off on this Home.", "{case}");
        }
        drop(update);
        assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");
    }
}

#[tokio::test]
async fn walletconnect_asks_again_when_the_owner_who_allowed_it_is_gone() {
    use crate::auth::RuntimePrincipalRole::{Admin, Guest};
    for case in ["passkey", "owner"] {
        let mut f = Fixture::new().await;
        let data = f.data.clone();
        let data = data.path();
        let path = data.join("ElastOS/SystemServices/WalletConnect/internet.json");
        f.allow().await;
        let mut open = f.ready().await;
        let before = std::fs::read(&path).unwrap();
        let first = serde_json::from_slice::<Value>(&before).unwrap();
        let ask = json!({"action":"request"});

        // Another owner asks while the permission is good: it stays.
        let other = passkey_authority_with_name_role_credential(data, None, Admin, "another-owner");
        let old_window = std::mem::replace(
            &mut f.connector,
            projection_launch_token_for_authority_context(
                data,
                WALLET_WALLETCONNECT_CAPSULE_ID,
                &other,
            ),
        );
        f.inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &other);
        let (_, good) = f.route(&f.connector, INTERNET, Some(ask.clone())).await;
        assert_eq!(good["status"], "granted", "{case}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");
        // It also stays when Home cannot check it.
        let mut state = f.state.clone();
        state.browser_internet = Arc::new(BrowserInternetService::new(None));
        let unchecked = gateway_router_with_api_url(state, format!("http://{}", f.addr));
        let app = std::mem::replace(&mut f.app, unchecked);
        let (_, kept) = f.route(&f.connector, INTERNET, Some(ask.clone())).await;
        assert_eq!(kept["status"], "granted", "{case}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");
        f.app = app;

        let proof = first["proof"].as_str().unwrap();
        if case == "passkey" {
            crate::auth::revoke_passkey_binding(data, proof, now_ts()).unwrap();
        } else {
            let mut auth = crate::auth::load_auth_state(data).unwrap();
            let person = auth
                .principals
                .iter_mut()
                .find(|person| person.proof_binding_id == proof)
                .unwrap();
            person.role = Guest;
            crate::auth::save_auth_state(data, &auth, None).unwrap();
        }

        // An update that can still go back leaves the saved answer alone.
        let update = crate::saved_permission::fixture::update_in_progress(data);
        f.route(&f.connector, INTERNET, Some(ask.clone())).await;
        assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");
        drop(update);

        // It is off, and Inbox has nothing to turn off. Its Allow button asks the question.
        let (_, off) = f.route(&f.connector, INTERNET, None).await;
        assert_eq!(off["status"], "off", "{case}");
        let entry = f.inbox_entry().await;
        assert_eq!(
            entry["body"], "WalletConnect is off on this Home.",
            "{case}"
        );
        assert_eq!(entry["kind"], "walletconnect_internet_decision", "{case}");
        assert!(entry["action_ref"].is_null(), "{case}: {entry}");

        // Only an owner can ask.
        let refused = f.route(&old_window, INTERNET, Some(ask.clone())).await;
        assert_ne!(refused.0, StatusCode::OK, "{case}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");

        let (status, pending) = f.route(&f.connector, INTERNET, Some(ask)).await;
        assert_eq!(status, StatusCode::OK, "{case}: {pending}");
        assert_eq!(pending["status"], "requested", "{case}");
        let id = pending["request"]["id"].as_str().unwrap();
        assert_ne!(first["id"], id, "{case}");
        let allow = format!("walletconnect-internet-allow:{id}");
        let entry = f.inbox_entry().await;
        assert_eq!(entry["action_ref"]["action_id"], allow, "{case}");
        // The old connection is closed, and nothing opens before the answer.
        let ended = tokio::time::timeout(Duration::from_secs(5), open.next()).await;
        assert!(matches!(ended, Ok(Some(Ok(Message::Close(_))) | None)));
        assert_eq!(f.saves_a_session().await.0, StatusCode::FORBIDDEN, "{case}");

        f.answer(&pending, false).await;
        let record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(record["proof"], other.proof_binding_id, "{case}");
        assert_eq!(f.saves_a_session().await.0, StatusCode::OK, "{case}");
        let _again = f.ready().await;
    }
}
