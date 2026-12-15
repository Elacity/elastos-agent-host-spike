use super::super::*;
use gateway_wallet_bridge::{router, Endpoint, Listener, STORE};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    sync::atomic::{AtomicUsize, Ordering},
};

const HOST: &str = "127.0.0.1:61180";
const PIN: &str = "chrome-extension://fixture";
fn endpoint() -> Endpoint {
    Endpoint(format!("http://{HOST}"), Some(PIN))
}
fn cert(data: &FsPath, host: &str, expired: bool) -> String {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = params.self_signed(&key).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec![host.to_string()]).unwrap();
    if expired {
        params.not_after = rcgen::date_time_ymd(2001, 1, 1);
    }
    let leaf = params.signed_by(&leaf_key, &ca, &key).unwrap();
    let dir = data.join("wallet-bridge-tls");
    for (name, pem) in [
        ("leaf.pem", leaf.pem()),
        ("leaf.key", leaf_key.serialize_pem()),
        ("ca.pem", ca.pem()),
    ] {
        crate::auth::atomic_write(&dir.join(name), pem.as_bytes()).unwrap();
    }
    ca.pem()
}
#[test]
fn verified_leaf_only() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let tls = || endpoint().tls(d);
    assert!(tls().is_err());
    cert(d, "localhost", false);
    assert!(tls().is_err());
    cert(d, "127.0.0.1", true);
    assert!(tls().is_err());
    let ca = cert(d, "127.0.0.1", false);
    assert!(tls().is_ok());
    let dir = d.join("wallet-bridge-tls");
    use std::os::unix::fs::PermissionsExt;
    let leaf_key = dir.join("leaf.key");
    fs::set_permissions(&leaf_key, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(tls().is_err());
    fs::set_permissions(&leaf_key, fs::Permissions::from_mode(0o600)).unwrap();
    let key = fs::read(&leaf_key).unwrap();
    let other = cert(d, "127.0.0.1", false);
    fs::write(dir.join("ca.pem"), ca).unwrap();
    assert!(tls().is_err());
    fs::write(dir.join("ca.pem"), other).unwrap();
    fs::write(dir.join("leaf.key"), key).unwrap();
    assert!(tls().is_err());
    assert!(!dir.join("ca.key").exists());
}
struct Reads(AtomicUsize);
#[async_trait::async_trait]
impl Provider for Reads {
    fn name(&self) -> &'static str {
        "bridge-fixture"
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["elastos"]
    }
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        unreachable!()
    }
    async fn send_raw(&self, r: &Value) -> Result<Value, ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r["network"], "esc-mainnet");
        let op = r["op"].as_str().unwrap();
        let field = match op {
            "block_by_number" => {
                assert_eq!(r["full"], false);
                assert_eq!(r["block"], "latest");
                "result"
            }
            "max_priority_fee_per_gas" | "contract_call" => "result",
            "block_number" => "block_number_hex",
            "balance" => "balance_hex",
            "fee_history" => "history",
            "transaction_count" => "nonce",
            "estimate_gas" => "gas_limit",
            "gas_price" | "code" | "transaction" | "receipt" | "logs" => op,
            _ => panic!("unexpected operation"),
        };
        Ok(json!({"status":"ok","data":{(field):op}}))
    }
}

struct Fixture {
    state: GatewayState,
    home: Router,
    rpc: Router,
    who: HomeLaunchTokenContext,
    token: String,
    reads: Arc<Reads>,
}
impl Fixture {
    async fn new(d: &FsPath, owner: &TestPasskeyAuthority) -> Self {
        let mut state = test_state(d);
        state.browser_internet = granted_browser_internet(d);
        let reads = Arc::new(Reads(AtomicUsize::new(0)));
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("chain", reads.clone())
            .await
            .unwrap();
        state.provider_registry = Some(registry);
        let who = home_launch_token_context_from_parts(
            d,
            &owner.principal_id,
            &owner.session_id,
            Some(&owner.proof_binding_id),
            &owner.grant_id,
        )
        .unwrap();
        let home =
            gateway_router_with_api_url(state.clone(), endpoint().0).layer(Extension(endpoint()));
        Self {
            rpc: router(state.clone(), endpoint()),
            state,
            home,
            who,
            token: owner.home_token.clone(),
            reads,
        }
    }
    async fn control(&self, v: Value) -> Option<Value> {
        let r = self
            .home
            .clone()
            .oneshot(
                test_browser_request(HOST, "http://127.0.0.1:61180")
                    .method("POST")
                    .uri("/api/apps/home/wallet-connector/bridge")
                    .header("x-elastos-home-token", &self.token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(v.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        if !r.status().is_success() {
            assert_eq!(r.status(), StatusCode::CONFLICT);
            return None;
        }
        assert_eq!(r.headers()[CACHE_CONTROL], "no-store");
        Some(
            serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 8192).await.unwrap())
                .unwrap(),
        )
    }
    async fn offer(&self, chain: &str) {
        self.state
            .browser_internet
            .bridge
            .lock()
            .await
            .offer(self.who.clone(), "tx".into(), chain);
    }
    async fn add(&self) -> Option<String> {
        let v = self
            .control(json!({"action":"add","error":4902,"id":"tx"}))
            .await?;
        let url = v["rpcUrls"][0].as_str().unwrap();
        Some(
            url.strip_prefix("https://127.0.0.1:61180")
                .unwrap()
                .to_string(),
        )
    }
    async fn finish(&self, added: bool) -> bool {
        self.control(json!({"action":"finish","id":"tx","added":added}))
            .await
            .is_some()
    }
    async fn post(&self, path: &str, origin: &str, host: &str, v: Value) -> Option<Value> {
        let mut request = Request::post(path).header("host", host);
        if !origin.is_empty() {
            request = request.header("origin", origin)
        }
        let r = self
            .rpc
            .clone()
            .oneshot(request.body(Body::from(v.to_string())).unwrap())
            .await
            .unwrap();
        if !r.status().is_success() {
            return None;
        }
        assert_eq!(r.headers()["access-control-allow-origin"], PIN);
        assert_eq!(r.headers()[CACHE_CONTROL], "no-store");
        let v: Value =
            serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 8192).await.unwrap())
                .unwrap();
        assert_eq!(v["id"], 7);
        Some(v["result"].clone())
    }
    async fn read(&self, path: &str, method: &str) -> Option<Value> {
        self.post(path, PIN, HOST, call(method, json!([]))).await
    }
}

fn call(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params,"id":7})
}
fn setup() -> (tempfile::TempDir, TestPasskeyAuthority) {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_profile(dir.path(), "Bridge");
    cert(dir.path(), "127.0.0.1", false);
    (dir, owner)
}

#[tokio::test]
async fn registration_restart_and_revocation() {
    let (dir, owner) = setup();
    let d = dir.path();
    let f = Fixture::new(d, &owner).await;
    let path =
        rooted_localhost_fs_path(d, &format!("{}/{STORE}", f.who.root.localhost_root())).unwrap();
    assert!(f.add().await.is_none());
    f.offer("0x14").await;
    assert!(f
        .control(json!({"action":"add","error":4001,"id":"tx"}))
        .await
        .is_none());
    assert!(f.add().await.is_none());
    f.offer("0x14").await;
    let failed = f.add().await.unwrap();
    assert!(!f.finish(true).await);
    assert!(!path.exists());
    assert!(f.read(&failed, "eth_chainId").await.is_none());
    f.offer("0x14").await;
    let (a, b) = tokio::join!(f.add(), f.add());
    assert_ne!(a.is_some(), b.is_some());
    let url = a.or(b).unwrap();
    assert!(failed != url);
    assert!(f.read(&url, "eth_blockNumber").await.is_none());
    assert_eq!(f.read(&url, "eth_chainId").await, Some(json!("0x14")));
    assert!(f.read(&url, "net_version").await.is_none());
    assert!(f.finish(true).await);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
        0o700
    );
    drop(f);
    let f = Fixture::new(d, &owner).await;
    assert_eq!(f.read(&url, "net_version").await, Some(json!("20")));
    f.offer("0x14").await;
    assert!(f.add().await.as_deref() == Some(&url));
    assert!(f.read(&url, "eth_blockNumber").await.is_none());
    assert!(!f.finish(false).await);
    assert!(f.read(&url, "eth_blockNumber").await.is_some());
    f.offer("0x14").await;
    assert!(f.add().await.as_deref() == Some(&url));
    let (revoke, _, _) = tokio::join!(
        f.control(json!({"action":"revoke"})),
        f.read(&url, "eth_chainId"),
        f.finish(true)
    );
    assert!(revoke.is_some());
    drop(f);
    let f = Fixture::new(d, &owner).await;
    assert!(f.read(&url, "eth_chainId").await.is_none());
    f.offer("0x14").await;
    let fresh = f.add().await.unwrap();
    assert!(url != fresh);
    assert!(f.read(&fresh, "eth_chainId").await.is_some() && f.finish(true).await);
    fs::write(&path, b"corrupt").unwrap();
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
    fs::remove_file(&path).unwrap();
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
    assert!(f.control(json!({"action":"revoke"})).await.is_some());
    f.offer("0x2105").await;
    let base = f.add().await.unwrap();
    assert_eq!(f.read(&base, "eth_chainId").await, Some(json!("0x2105")));
    assert!(f.finish(true).await);
    assert_eq!(f.read(&base, "net_version").await, Some(json!("8453")));
}

#[tokio::test]
async fn exact_reads_and_zero_upstream_on_refusal() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    f.offer("0x14").await;
    let url = f.add().await.unwrap();
    let id = call("eth_chainId", json!([]));
    for (origin, host) in [
        ("", HOST),
        ("null", HOST),
        ("chrome-extension://other", HOST),
        (PIN, "localhost:61180"),
    ] {
        assert!(f.post(&url, origin, host, id.clone()).await.is_none());
    }
    assert!(f.read(&url, "eth_chainId").await.is_some() && f.finish(true).await);
    for method in [
        "eth_sendRawTransaction",
        "eth_sendTransaction",
        "eth_signTransaction",
        "other",
    ] {
        assert!(f.read(&url, method).await.is_none());
    }
    let mut extra = call("eth_blockNumber", json!([]));
    extra["rpc_url"] = json!("https://example.invalid");
    assert!(f.post(&url, PIN, HOST, extra).await.is_none());
    assert!(f.post(&url, PIN, HOST, json!([id])).await.is_none());
    assert_eq!(f.reads.0.load(Ordering::SeqCst), 0);
    let address = format!("0x{}", "ab".repeat(20));
    let tx = json!({"to":address,"from":address});
    let hash = json!([format!("0x{}", "44".repeat(32))]);
    for (method, args, result) in [
        ("eth_chainId", json!([]), "0x14"),
        ("net_version", json!([]), "20"),
        ("eth_blockNumber", json!([]), "block_number"),
        (
            "eth_getBlockByNumber",
            json!(["latest", false]),
            "block_by_number",
        ),
        ("eth_getCode", json!([address]), "code"),
        (
            "eth_getTransactionCount",
            json!([address]),
            "transaction_count",
        ),
        ("eth_getBalance", json!([address]), "balance"),
        ("eth_estimateGas", json!([tx]), "estimate_gas"),
        ("eth_gasPrice", json!([]), "gas_price"),
        (
            "eth_maxPriorityFeePerGas",
            json!([]),
            "max_priority_fee_per_gas",
        ),
        (
            "eth_feeHistory",
            json!(["0x1", "latest", []]),
            "fee_history",
        ),
        ("eth_call", json!([tx]), "contract_call"),
        ("eth_getTransactionReceipt", hash.clone(), "receipt"),
        ("eth_getTransactionByHash", hash, "transaction"),
        ("eth_getLogs", json!([{}]), "logs"),
    ] {
        assert_eq!(
            f.post(&url, PIN, HOST, call(method, args)).await,
            Some(json!(result)),
            "{method}"
        );
    }
    fs::remove_file(dir.path().join("browser-internet.json")).unwrap();
    for method in ["eth_chainId", "eth_blockNumber"] {
        assert!(f.read(&url, method).await.is_none());
    }
    assert_eq!(f.reads.0.load(Ordering::SeqCst), 13);
}

#[tokio::test]
async fn tls_listener_separates_routes() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ep = Endpoint(format!("http://{addr}"), Some(PIN));
    let app =
        gateway_router_with_api_url(f.state.clone(), ep.0.clone()).layer(Extension(ep.clone()));
    let server = axum_server::Server::<std::net::SocketAddr>::from_listener(listener)
        .acceptor(Listener(ep, f.state.clone()))
        .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>());
    let task = tokio::spawn(server);
    let ca = fs::read_to_string(dir.path().join("wallet-bridge-tls/ca.pem")).unwrap();
    let client = crate::tls_provider::reqwest_client_builder_with_ca_pem(&ca)
        .unwrap()
        .no_proxy()
        .build()
        .unwrap();
    let call = |scheme: &str, path: &str| client.post(format!("{scheme}://{addr}{path}")).send();
    assert_eq!(
        call("https", "/home/").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call("https", "/chain/esc/invalid").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert!(!client
        .get(format!("http://{addr}/home/"))
        .send()
        .await
        .unwrap()
        .status()
        .is_server_error());
    assert!(!call("http", "/chain/esc/invalid")
        .await
        .unwrap()
        .status()
        .is_success());
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn tls_handshake_and_routing_in_memory() {
    use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let ca = CertificateDer::from_pem_file(dir.path().join("wallet-bridge-tls/ca.pem")).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca).unwrap();
    let config = crate::tls_provider::reqwest_client_config_for(
        crate::tls_provider::process_provider(),
        roots,
    );
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config));
    let peer = HOST.parse::<std::net::SocketAddr>().unwrap();
    let home = f
        .home
        .clone()
        .into_make_service_with_connect_info::<std::net::SocketAddr>()
        .oneshot(peer)
        .await
        .unwrap();
    let listener = Listener(endpoint(), f.state.clone());
    let (mut client, server) = duplex(65536);
    client.write_all(&[0x16]).await.unwrap();
    assert!(listener
        .clone()
        .select("192.0.2.1:1".parse().unwrap(), server, home.clone())
        .await
        .is_err());
    let (mut client, server) = duplex(65536);
    client.write_all(b"GET").await.unwrap();
    let (mut stream, plain) = listener
        .clone()
        .select(peer, server, home.clone())
        .await
        .unwrap();
    let mut bytes = [0; 3];
    stream.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"GET");
    f.offer("0x14").await;
    let path = f.add().await.unwrap();
    let req = || {
        Request::post(&path)
            .header("host", HOST)
            .header("origin", PIN)
            .body(Body::from(call("eth_chainId", json!([])).to_string()))
            .unwrap()
    };
    assert!(!plain.oneshot(req()).await.unwrap().status().is_success());
    let (client, server) = duplex(65536);
    let (client, accepted) = tokio::join!(
        tls.connect(ServerName::try_from("127.0.0.1").unwrap(), client),
        listener.select(peer, server, home)
    );
    let mut client = client.unwrap();
    let (mut stream, bridge) = accepted.unwrap();
    client.write_all(b"RPC").await.unwrap();
    stream.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"RPC");
    let home_request = Request::get("/home/").body(Body::empty()).unwrap();
    assert_eq!(
        bridge.clone().oneshot(home_request).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        bridge.oneshot(req()).await.unwrap().status(),
        StatusCode::OK
    );
    assert!(f.finish(true).await);
}

#[tokio::test]
async fn interrupted_add_and_unlink_do_not_restore_the_url() {
    let (dir, owner) = setup();
    let d = dir.path();
    let mut f = Fixture::new(d, &owner).await;
    f.offer("0x14").await;
    let first = f.add().await.unwrap();
    assert!(f.read(&first, "eth_chainId").await.is_some());
    drop(f);
    f = Fixture::new(d, &owner).await;
    assert!(f.read(&first, "eth_chainId").await.is_none());
    f.offer("0x14").await;
    let path = f.add().await.unwrap();
    assert!(path != first);
    assert!(f.read(&path, "eth_chainId").await.is_some());
    assert!(f.finish(true).await);
    let token = app_token_for_authority(d, WALLET_CAPSULE_ID, &owner);
    let account = json!({"account_id":"linked","principal_id":owner.principal_id,"proof_binding_id":owner.proof_binding_id,
        "chain_namespace":"eip155:20","address":format!("0x{}","12".repeat(20)),"proof_type":"siwe",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,"linked_at":now_ts()});
    let wallet = MockWalletProvider {
        accounts: TokioMutex::new(vec![account]),
        ..Default::default()
    };
    let mut state = wallet_test_state_with_provider(d, wallet).await;
    state.browser_internet = f.state.browser_internet.clone();
    let step = step_up_token_for_app_context(
        d,
        WALLET_CAPSULE_ID,
        &token,
        "wallet.account.delete",
        &json!({"account_id":"linked"}),
    );
    let req = test_browser_request("localhost:61180", "null")
        .method("DELETE")
        .uri("/api/apps/wallet/wallet/accounts/linked")
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"step_up_token":step}).to_string()))
        .unwrap();
    assert_eq!(
        gateway_router(state).oneshot(req).await.unwrap().status(),
        StatusCode::OK
    );
    assert!(Fixture::new(d, &owner)
        .await
        .read(&path, "eth_chainId")
        .await
        .is_none());
}

#[tokio::test]
async fn no_add_without_listener_certificate_and_supported_pin() {
    let (dir, owner) = setup();
    let mut f = Fixture::new(dir.path(), &owner).await;
    f.offer("0x14").await;
    let default = Endpoint(endpoint().0, None);
    f.home =
        gateway_router_with_api_url(f.state.clone(), default.0.clone()).layer(Extension(default));
    assert!(f.add().await.is_none());
    let f = Fixture::new(dir.path(), &owner).await;
    fs::remove_file(dir.path().join("wallet-bridge-tls/leaf.key")).unwrap();
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
}
