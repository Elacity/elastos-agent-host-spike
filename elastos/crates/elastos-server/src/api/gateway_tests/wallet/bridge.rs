use super::super::*;
use gateway_wallet_bridge::{router, Endpoint, Listener, STORE};

#[path = "../../../../../../../capsules/chain-provider/src/protocol.rs"]
mod chain_provider_protocol;
mod protocol_surface;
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
    let dir = data.join("wallet-bridge-tls/cert");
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
    let dir = d.join("wallet-bridge-tls/cert");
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
#[derive(Default)]
struct Reads {
    mined_hash: std::sync::Mutex<Option<String>>,
    count: AtomicUsize,
    seen: std::sync::Mutex<Vec<Value>>,
    started: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}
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
        chain_provider_protocol::decode_request_frame(&r.to_string())
            .unwrap_or_else(|err| panic!("chain-provider rejected bridge read {r}: {err:?}"));
        if r["op"] == "transaction"
            && self
                .mined_hash
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|h| r["hash"] == h)
        {
            return Ok(
                json!({"status":"ok","data":{"network":r["network"],"hash":r["hash"],
                "transaction":{"hash":r["hash"],"from":MOCK_MANAGED_EVM_ADDRESS}}}),
            );
        }
        if r["op"] == "prepare_transaction" {
            return MockChainProvider.send_raw(r).await;
        }
        self.seen.lock().unwrap().push(r.clone());
        self.count.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r["network"], "esc-mainnet");
        let op = r["op"].as_str().unwrap();
        if op == "broadcast_transaction" {
            self.started.notify_one();
            self.resume.notified().await;
            return MockChainProvider.send_raw(r).await;
        }
        if op == "code" && r["address"] == "invalid" {
            return Ok(
                json!({"status":"error","code":"invalid_address","message":"Invalid address"}),
            );
        }
        if op == "balance" && r["block"] == "pending" {
            self.started.notify_one();
            self.resume.notified().await;
        }
        let field = match op {
            "block_by_number" => {
                assert_eq!(r["full"], false);
                assert!(matches!(
                    r["block"].as_str(),
                    Some("latest" | "safe" | "finalized")
                ));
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
        let reads = Arc::new(Reads::default());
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
    async fn home_post(&self, path: &str, v: Value) -> Response {
        self.home_post_from(HOST, "http://127.0.0.1:61180", path, v)
            .await
    }
    async fn home_post_from(
        &self,
        host: &'static str,
        origin: &'static str,
        path: &str,
        v: Value,
    ) -> Response {
        self.home
            .clone()
            .oneshot(
                test_browser_request(host, origin)
                    .method("POST")
                    .uri(path)
                    .header("x-elastos-home-token", &self.token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(v.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
    async fn control(&self, v: Value) -> Option<Value> {
        let r = self
            .home_post("/api/apps/home/wallet-connector/bridge", v)
            .await;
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
    async fn denial(&self, v: Value) -> String {
        let response = self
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
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let text = String::from_utf8(
            axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!text.contains("http"), "{text}");
        assert!(!text.contains('/'), "{text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        let code = value["code"].as_str().unwrap().to_string();
        assert_eq!(value, json!({"code": code}));
        code
    }
    async fn offer(&self, chain: &str) {
        let who = self.who.clone();
        self.state
            .browser_internet
            .bridge
            .lock()
            .await
            .offer(who, "tx".into(), chain, None);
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
    fn store(&self, bytes: &[u8]) -> u64 {
        let d = &self.state.data_dir;
        let root = &self.who.root;
        let uri = format!("{}/{STORE}", root.localhost_root());
        let path = rooted_localhost_fs_path(d, &uri).unwrap();
        crate::auth::write_protected_principal_root_object_resolved(d, root, &uri, &path, bytes)
            .unwrap();
        fs::metadata(path).unwrap().len()
    }
    async fn register(&self) -> String {
        self.offer("0x14").await;
        let url = self.add().await.unwrap();
        assert_eq!(self.read(&url, "eth_chainId").await, Some(json!("0x14")));
        assert!(self.finish(true).await);
        url
    }
    async fn rpc_reply(&self, path: &str, origin: &str, host: &str, v: Value) -> Option<Value> {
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
        Some(v)
    }
    async fn post(&self, path: &str, origin: &str, host: &str, v: Value) -> Option<Value> {
        let reply = self.rpc_reply(path, origin, host, v).await?;
        assert!(reply.get("error").is_none());
        Some(reply.get("result").expect("JSON-RPC result").clone())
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
    assert_eq!(f.reads.count.load(Ordering::SeqCst), 0);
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
    assert_eq!(f.reads.count.load(Ordering::SeqCst), 13);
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
    let ca = fs::read_to_string(dir.path().join("wallet-bridge-tls/cert/ca.pem")).unwrap();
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
    let ca =
        CertificateDer::from_pem_file(dir.path().join("wallet-bridge-tls/cert/ca.pem")).unwrap();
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
    // A loopback client can start a TLS record and then stop writing.
    let (mut stalled, server) = duplex(65536);
    stalled.write_all(&[0x16]).await.unwrap();
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let result = listener.clone().select(peer, server, home.clone()).await;
    assert_eq!(result.err().unwrap().kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(start.elapsed().as_secs(), 5);
    tokio::time::resume();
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
    fs::remove_file(dir.path().join("wallet-bridge-tls/cert/leaf.key")).unwrap();
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
}

#[tokio::test]
async fn wallet_bridge_unprotected_home_unlinks_after_metamask_transaction() {
    for pin in [None, Some(PIN)] {
        handoff_then_unlink(pin).await;
    }
}

async fn handoff_then_unlink(pin: Option<&'static str>) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let owner = passkey_authority(d);
    exercise(d, owner, pin, "unlink").await;
}

async fn poll_purchase(state: &GatewayState, owner: &TestPasskeyAuthority) {
    use super::super::listing_object::*;
    let app = MARKETPLACE_CAPSULE_ID;
    let token = projection_launch_token_for_authority_context(&state.data_dir, app, owner);
    let buyer = runtime_wallet_authority_for_app_token(&state.data_dir, app, &token);
    let request = runtime_custody_purchase_transaction_request(
        &owner.principal_id,
        &RuntimeCustodyCreatorAccount {
            account_id: "linked".into(),
            address: MOCK_MANAGED_EVM_ADDRESS.into(),
            external_signer: true,
            connector_id: Some(WALLET_METAMASK_CAPSULE_ID.into()),
        },
        &crate::protected_content_market::RuntimeMarketItem {
            chain_namespace: "eip155:20".into(),
            network: "esc-mainnet".into(),
            ..listing_market_item()
        },
        &serde_json::from_value(default_listing_offers()[1].clone()).unwrap(),
        &RuntimePurchaseBinding::Market {
            asset_uri: "elastos://market/item",
            attempt_id: "0123456789abcdef0123456789abcdef",
        },
        &ResolvedProtectedContentPurchaseStep {
            stage: "buy".into(),
            to: LISTING_MARKET_CONTRACT.into(),
            value: LISTING_NATIVE_PRICE.into(),
            data: LISTING_MARKET_BUY_DATA.into(),
        },
    )
    .unwrap();
    assert!(matches!(
        complete_runtime_custody_purchase_stage(state, &buyer, &request)
            .await
            .unwrap(),
        RuntimeCustodyPurchaseStageOutcome::AwaitingApproval
    ));
}

async fn exercise(d: &FsPath, owner: TestPasskeyAuthority, pin: Option<&'static str>, case: &str) {
    let launch = |app| projection_launch_token_for_authority_context(d, app, &owner);
    let wallet = launch(WALLET_CAPSULE_ID);
    let address = MOCK_MANAGED_EVM_ADDRESS;
    let account = json!({"account_id":"linked","principal_id":owner.principal_id,
        "proof_binding_id":owner.proof_binding_id,"chain_namespace":"eip155:20","address":address,
        "proof_type":"siwe","connector_id":WALLET_METAMASK_CAPSULE_ID,"linked_at":now_ts()});
    let provider = Arc::new(MockWalletProvider {
        accounts: TokioMutex::new(vec![account]),
        ..Default::default()
    });
    let added = matches!(case, "forwarded" | "failed_add" | "finish");
    let mut url = String::new();
    if pin.is_some() && !added && !matches!(case, "unlink" | "overlap" | "cause") {
        url = Fixture::new(d, &owner).await.register().await;
    }
    let f = Fixture::new(d, &owner).await;
    let state = &f.state;
    let install = async |g: &Fixture| {
        let registry = g.state.provider_registry.as_ref().unwrap();
        let result = registry.register_sub_provider("wallet", provider.clone());
        result.await.unwrap();
    };
    install(&f).await;
    let ep = Endpoint(
        if case == "wrong_origin" {
            "http://localhost:61180".into()
        } else {
            endpoint().0
        },
        pin,
    );
    let app = gateway_router_with_api_url(state.clone(), ep.0.clone()).layer(Extension(ep));
    let post = async |path: &str, token: &str, origin, body: Value| {
        let req = test_browser_request(HOST, origin)
            .method("POST")
            .uri(path)
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let r = app.clone().oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), 65536).await.unwrap())
            .unwrap()
    };
    let tx =
        json!({"from":address, "to":format!("0x{}", "22".repeat(20)), "value":"0x1", "data":"0x"});
    let browser = launch(BROWSER_CAPSULE_ID);
    let request_tx = async || {
        post(
            "/api/apps/browser/wallet/request-transaction",
            &browser,
            "null",
            json!({
                "method":"eth_sendTransaction", "params":[tx], "account_id":"linked",
                "chain_namespace":"eip155:20", "address":address,
                "page_url":"https://shop.example/", "origin":"https://shop.example"
            }),
        )
        .await
    };
    if case == "purchase_poll" {
        poll_purchase(state, &owner).await;
    } else {
        request_tx().await;
    }
    let approval = provider.approvals.lock().await[0].clone();
    let id = approval["request_id"].as_str().unwrap();
    let home = async |id: &str, action: &str, body| {
        let path = format!("/api/apps/home/wallet-connector/approvals/{id}/{action}");
        post(&path, &owner.home_token, "http://127.0.0.1:61180", body).await
    };
    let confirm = async |id: &str, approval: &Value| {
        let mut input = json!({"wallet_token":wallet,"payload_hash":approval["payload_hash"]});
        input["review_id"] = home(id, "review", input.clone()).await["review_id"].clone();
        home(id, "confirm", input).await;
    };
    confirm(id, &approval).await;
    let handoff_input = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":launch(WALLET_METAMASK_CAPSULE_ID)
    });
    if case == "overlap" {
        f.offer("0x2105").await;
        let path = format!("/api/apps/home/wallet-connector/approvals/{id}/handoff");
        let r = f.home_post(&path, handoff_input.clone()).await;
        assert_eq!(r.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(r.into_body(), 1024).await.unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("Finish"));
        assert_eq!(provider.approvals.lock().await[0]["status"], "pending");
        f.control(json!({"action":"revoke"})).await.unwrap();
    }
    let handoff_path = format!("/api/apps/home/wallet-connector/approvals/{id}/handoff");
    if case == "wrong_origin" {
        let r = f
            .home_post_from(
                "[::1]:61180",
                "http://[::1]:61180",
                &handoff_path,
                handoff_input.clone(),
            )
            .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(provider.approvals.lock().await[0]["status"], "pending");
        // The original confirmation still works from the IPv4 alias.
    }
    let alias_post = async |path: &str, body| {
        f.home_post_from("localhost:61180", "http://localhost:61180", path, body)
            .await
    };
    let result = if case == "alias" {
        let r = alias_post(&handoff_path, handoff_input.clone()).await;
        assert_eq!(r.status(), StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 8192).await.unwrap()).unwrap()
    } else {
        home(id, "handoff", handoff_input.clone()).await
    };
    assert_eq!(result["handoff"]["transaction"].is_object(), pin.is_none());
    if result["handoff"]["generation"].is_null() {
        assert!(result["handoff"].get("bridge_host").is_none());
    }
    let saved =
        || transaction_effect_store_for_test(state, &owner.principal_id)["effects"][0].clone();
    let mode = saved()["external_dispatch"]["mode"].clone();
    assert_eq!(mode, json!(pin.is_none().then_some("wallet_rpc")));
    if case == "wrong_origin" {
        return;
    }
    if case != "unlink" {
        let signed = mock_sign_eip155_transaction(&approval["payload"]).unwrap();
        let hash = signed_evm_transaction_hash_for_test(&signed);
        let mut connector = handoff_input.clone();
        connector["payload_hash"] = approval["payload_hash"].clone();
        connector["signer"] = approval["address"].clone();
        let complete = async |g: &Fixture, tx: Option<&str>| {
            let mut body = connector.clone();
            body["transaction_hash"] = json!(tx);
            body["declined"] = json!(tx.is_none());
            let path = format!("/api/apps/home/wallet-connector/approvals/{id}/complete");
            g.home_post(&path, body).await.status().is_success()
        };
        if pin.is_none() {
            let auth = runtime_wallet_authority_for_app_token(d, BROWSER_CAPSULE_ID, &browser);
            let effect = saved();
            let effect_id = effect["effect_id"].as_str().unwrap();
            if case == "downgrade" {
                let root = f.who.root.localhost_root();
                let uri = format!("{root}/.AppData/ElastOS/Runtime/transaction-effects.json");
                let path = rooted_localhost_fs_path(d, &uri).unwrap();
                let bytes = crate::auth::read_principal_root_object(
                    d,
                    &owner.principal_id,
                    root,
                    &uri,
                    &path,
                )
                .unwrap();
                let disk: Value = serde_json::from_slice(&bytes).unwrap();
                let row = &disk["effects"][0];
                assert!(row.get("external_dispatch").is_none());
                assert_eq!(
                    row["approval_snapshot"]["external_dispatch"],
                    effect["external_dispatch"]
                );
                return;
            }
            if case == "expired" || case == "declined" {
                use RuntimeTransactionEffectProgress::*;
                let expected = if case == "expired" {
                    let mut rows = provider.approvals.lock().await;
                    rows[0]["status"] = json!("expired");
                    rows[0]["approved_at"] = json!(now_ts());
                    HandoffExpired
                } else {
                    assert!(complete(&f, None).await);
                    InConnector(WALLET_METAMASK_CAPSULE_ID.into())
                };
                assert_eq!(
                    runtime_transaction_effect_progress(state, &auth, effect_id)
                        .await
                        .unwrap(),
                    expected
                );
                return;
            }
            if case == "race" {
                let lock = transaction_effect_lock(d, &owner.principal_id).await;
                let held = lock.lock().await;
                assert!(tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    complete(&f, None)
                )
                .await
                .is_err());
                drop(held);
                let (rejected, sent) = tokio::join!(complete(&f, None), complete(&f, Some(&hash)));
                assert_ne!(rejected, sent);
                assert_eq!(saved()["external_dispatch"]["completed"], sent);
                assert_eq!(
                    provider.approvals.lock().await[0]["status"] == "completed",
                    sent
                );
                return;
            }
            // Stop after recording the hash, before the wallet receives it.
            let actor = WALLET_METAMASK_CAPSULE_ID;
            let wallet = runtime_wallet_authority_for_app_token(
                d,
                actor,
                connector["connector_token"].as_str().unwrap(),
            );
            let mut body = connector.clone();
            body["transaction_hash"] = json!(hash);
            let input = serde_json::from_value(body).unwrap();
            drop(
                complete_dispatch(state, &wallet, id, &endpoint().0, &input)
                    .await
                    .unwrap(),
            );
            drop(app);
            let fresh = Fixture::new(d, &owner).await;
            install(&fresh).await;
            assert!(!complete(&fresh, None).await);
            assert!(!complete(&fresh, Some(&format!("0x{}", "ab".repeat(32)))).await);
            let (a, b) = tokio::join!(complete(&fresh, Some(&hash)), complete(&fresh, Some(&hash)));
            assert_ne!(a, b);
            assert!(!complete(&fresh, Some(&hash)).await);
            *fresh.reads.mined_hash.lock().unwrap() = Some(hash.clone());
            let result = complete_runtime_transaction_effect(
                &fresh.state,
                &auth,
                RuntimeTransactionLookup::ApprovalId(id),
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(result.transaction_hash, hash);
            assert_eq!(saved()["receipt"]["transaction"]["hash"], hash);
            return;
        }
        if matches!(
            case,
            "purchase_poll" | "completed" | "browser_duplicate" | "sending_recheck"
        ) {
            let book = state.browser_internet.bridge.lock().await;
            let handoff = book.handoff(&owner.principal_id).unwrap();
            let binding = ExternalBridgeBinding {
                generation_digest: "ab".repeat(32),
                extension_origin: PIN.into(),
                bridge_origin: format!("https://{HOST}"),
            };
            if case == "purchase_poll" {
                // Marketplace polls while Home holds the approved handoff open.
                assert_eq!(provider.approvals.lock().await[0]["status"], "approved");
                poll_purchase(state, &owner).await;
                handoff.release(state, Some(binding)).await.unwrap();
                assert_eq!(saved()["approval_snapshot"], approval);
                assert_eq!(saved()["external_dispatch"]["state"], "released");
                return;
            }
            if case == "browser_duplicate" {
                // A duplicate Browser request returns the live status but
                // keeps the pending snapshot Home binds its consent to.
                assert_eq!(provider.approvals.lock().await[0]["status"], "approved");
                request_tx().await;
                handoff.release(state, Some(binding)).await.unwrap();
                assert_eq!(saved()["approval_snapshot"], approval);
                assert_eq!(saved()["external_dispatch"]["state"], "released");
                return;
            }
            // The chain is already selected. Neither Add nor Finish ran.
            handoff.release(state, Some(binding.clone())).await.unwrap();
            if case == "sending_recheck" {
                // Exercise the send-time check directly, after release.
                provider.approvals.lock().await[0]["status"] = json!("expired");
                assert!(handoff.sending(state, 20, &signed, &binding).await.is_err());
                assert_eq!(saved()["external_dispatch"]["state"], "released");
                return;
            }
            let (network, _) = handoff.sending(state, 20, &signed, &binding).await.unwrap();
            let receipt = json!({"schema":"elastos.chain.broadcast_receipt/v1",
                "network":network,"transaction_hash":hash});
            handoff.forwarded(state, &hash, &receipt).await.unwrap();
            drop(book);
            assert!(complete(&f, Some(&hash)).await);
            assert!(f
                .control(json!({"action":"add","id":id,"error":4902}))
                .await
                .is_none());
            poll_purchase(state, &owner).await;
            let next = provider.approvals.lock().await[1].clone();
            let next_id = next["request_id"].as_str().unwrap();
            assert_ne!(next_id, id);
            confirm(next_id, &next).await;
            let reply = home(next_id, "handoff", handoff_input).await;
            assert_eq!(reply["request_id"], next_id);
            return;
        }
        if case == "cause" {
            let mut body = connector.clone();
            body["transaction_hash"] = json!(hash);
            let path = format!("/api/apps/home/wallet-connector/approvals/{id}/complete");
            let r = f.home_post(&path, body).await;
            assert_eq!(r.status(), StatusCode::CONFLICT);
            let bytes = axum::body::to_bytes(r.into_body(), 1024).await.unwrap();
            assert!(std::str::from_utf8(&bytes).unwrap().contains("transaction"));
            return;
        }
        if added || case == "overlap" {
            if case == "overlap" {
                f.offer("0x2105").await;
            } else {
                let add = f
                    .control(json!({"action":"add","id":id,"error":4902}))
                    .await
                    .unwrap();
                let path = add["rpcUrls"][0]
                    .as_str()
                    .unwrap()
                    .strip_prefix(&format!("https://{HOST}"))
                    .unwrap();
                assert_eq!(f.read(path, "eth_chainId").await, Some(json!("0x14")));
                url = path.into();
                let ok = case != "failed_add";
                let finish = json!({"action":"finish","id":id,"added":ok});
                assert_eq!(f.control(finish).await.is_some(), ok);
                if case == "finish" {
                    assert!(f.read(path, "eth_blockNumber").await.is_some());
                }
            }
        }
        if matches!(case, "finish" | "overlap") {
            let book = state.browser_internet.bridge.lock().await;
            assert_eq!(book.handoff(&owner.principal_id).unwrap().id, id);
            return;
        }
        assert!(!complete(&f, Some(&hash)).await);
        let control =
            |action| json!({"action":action,"id":id,"payload_hash":approval["payload_hash"]});
        let revoke = json!({"action":"revoke"});
        let generation = hex::encode(Sha256::digest(url.rsplit('/').next().unwrap()));
        let mut release = control("release");
        release["mode"] = json!("wallet_rpc");
        let post_raw = async |raw: &str| {
            let rpc = call("eth_sendRawTransaction", json!([raw]));
            f.post(&url, PIN, HOST, rpc).await
        };
        let send = async || post_raw(&signed).await;
        if case == "cancel" {
            f.control(control("cancel")).await.unwrap();
            assert!(!state
                .browser_internet
                .bridge
                .lock()
                .await
                .busy(&owner.principal_id));
        }
        if matches!(case, "cancel" | "failed_add") {
            assert_eq!(provider.approvals.lock().await[0]["status"], "rejected");
            assert!(f.control(release).await.is_none());
            return;
        }
        let internet = d.join("browser-internet.json");
        if case == "wallet" {
            let mut invalid = release.clone();
            invalid["generation"] = json!(generation);
            assert!(f.control(invalid).await.is_none());
            fs::rename(&internet, d.join("off")).unwrap();
            fs::remove_file(d.join("wallet-bridge-tls/cert/leaf.key")).unwrap();
            assert!(f.control(release).await.unwrap()["transaction"].is_object());
            fs::rename(d.join("off"), internet).unwrap();
            assert!(send().await.is_none());
            f.control(revoke).await.unwrap();
            assert!(complete(&f, Some(&hash)).await);
            return;
        }
        if added {
            assert!(f.control(release.clone()).await.is_none());
        } else {
            assert_eq!(result["handoff"]["generation"], generation);
            assert_eq!(result["handoff"]["bridge_host"], HOST);
            assert!(!result.to_string().contains(&url));
            assert!(!result.to_string().contains(url.rsplit('/').next().unwrap()));
        }
        release["mode"] = json!("bridge");
        release["generation"] = json!("00".repeat(32));
        assert!(f.control(release.clone()).await.is_none());
        release["generation"] = json!(generation);
        if case == "alias" {
            assert!(f.control(release.clone()).await.is_none());
            let r = alias_post("/api/apps/home/wallet-connector/bridge", release).await;
            assert_eq!(r.status(), StatusCode::OK);
            let dispatch = &saved()["external_dispatch"];
            assert_eq!(dispatch["home_origin"], "http://localhost:61180");
            assert_eq!(
                dispatch["bridge"]["bridge_origin"],
                format!("https://{HOST}")
            );
            f.reads.resume.notify_one();
            assert_eq!(send().await, Some(json!(hash)));
            assert!(!complete(&f, Some(&hash)).await);
            connector["transaction_hash"] = json!(hash);
            let path = format!("/api/apps/home/wallet-connector/approvals/{id}/complete");
            assert_eq!(alias_post(&path, connector).await.status(), StatusCode::OK);
            return;
        }
        if case == "browser_retry" {
            let retry = async || {
                let response = request_tx().await;
                assert_eq!(response["approval_request"]["request_id"], id);
                assert_eq!(response["approval_request"]["status"], "approved");
                assert_eq!(saved()["approval_snapshot"], approval);
            };
            retry().await;
            assert!(f.control(release).await.unwrap()["transaction"].is_object());
            retry().await;
            f.reads.resume.notify_one();
            assert_eq!(send().await, Some(json!(hash)));
            assert_eq!(f.reads.count.load(Ordering::SeqCst), 1);
            assert!(complete(&f, Some(&hash)).await);
            return;
        }
        drop(app);
        if case == "forwarded" {
            for (file, code) in [
                (d.join("wallet-bridge-tls/cert/leaf.key"), "tls"),
                (internet.clone(), "www"),
            ] {
                fs::rename(&file, d.join("off")).unwrap();
                assert_eq!(f.denial(release.clone()).await, code);
                fs::rename(d.join("off"), file).unwrap();
                assert!(saved()["external_dispatch"].is_null());
            }
        }
        let root = f.who.root.localhost_root();
        let uri = format!("{root}/.AppData/ElastOS/Runtime");
        let dir = rooted_localhost_fs_path(d, &uri).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = |bits| fs::set_permissions(&dir, fs::Permissions::from_mode(bits)).unwrap();
        mode(0o500);
        assert!(f.control(release.clone()).await.is_none());
        mode(0o700);
        assert!(saved()["external_dispatch"].is_null() && send().await.is_none());
        let (one, two) = tokio::join!(f.control(release.clone()), f.control(release));
        assert_ne!(one.is_some(), two.is_some());
        let tx = one.or(two).unwrap();
        assert_eq!(tx["transaction"]["from"], approval["address"]);
        assert_eq!(saved()["external_dispatch"]["state"], "released");
        assert_eq!(saved()["external_dispatch"]["mode"], "bridge");
        assert!(!complete(&f, Some(&hash)).await);
        if matches!(case, "revoked_session" | "revoked_passkey") {
            use crate::auth;
            if case == "revoked_session" {
                auth::revoke_session_grant(d, &owner.session_id, now_ts()).unwrap();
            } else {
                add_second_active_passkey(
                    d,
                    &owner.principal_id,
                    auth::RuntimePrincipalRole::Admin,
                );
                let grant =
                    auth::load_active_session_grant(d, &owner.session_id, now_ts()).unwrap();
                auth::revoke_passkey_binding(d, &owner.proof_binding_id, now_ts()).unwrap();
                // Revoking a passkey also closes its sessions. Isolate the proof check.
                auth::store_session_grant(d, grant).unwrap();
                auth::load_active_session_grant(d, &owner.session_id, now_ts()).unwrap();
            }
            assert_eq!(f.read(&url, "eth_chainId").await, Some(json!("0x14")));
            f.reads.resume.notify_one();
            assert!(send().await.is_none());
            assert_eq!(f.reads.count.load(Ordering::SeqCst), 0);
            assert_eq!(saved()["external_dispatch"]["state"], "released");
            return;
        }
        if case == "cancel_send" {
            let held = provider.approvals.lock().await;
            let cancel = f.control(control("cancel"));
            // The router may yield before Cancel reaches the book. Keep the
            // wallet check paused until Cancel actually retires the handoff.
            let resume = async {
                let book = &state.browser_internet.bridge;
                while book.lock().await.handoff(&owner.principal_id).is_some() {
                    tokio::task::yield_now().await;
                }
                drop(held);
            };
            let (sent, cancelled, ()) = tokio::join!(biased; send(), cancel, resume);
            assert!(cancelled.is_some() && sent.is_none());
            assert_eq!(f.reads.count.load(Ordering::SeqCst), 0);
            return;
        }
        if matches!(case, "decline" | "revoke_race") {
            f.reads.resume.notify_one();
        }
        if case == "decline_first" {
            assert!(complete(&f, None).await && send().await.is_none());
            return;
        }
        if case == "decline" {
            let (ok, sent) = tokio::join!(complete(&f, None), send());
            assert_eq!(ok, sent.is_none());
            assert!(send().await.is_none());
            return;
        }
        if case == "revoke_first" {
            assert!(f.control(revoke).await.is_some() && send().await.is_none());
        } else if case == "revoke_race" {
            let (r, sent) = tokio::join!(f.control(revoke), send());
            assert!(r.is_some() && send().await.is_none());
            assert_eq!(
                saved()["external_dispatch"]["state"] == "forwarded",
                sent.is_some()
            );
            return;
        } else if case != "restart" {
            let other = json!(mock_managed_evm_address(2).unwrap());
            for (key, val) in [
                ("value", json!("0x2")),
                ("gas_price", json!("0x2")),
                ("chain_id", json!(8453)),
                ("from", other),
            ] {
                let mut changed = approval["payload"].clone();
                changed[key] = val;
                let raw = mock_sign_eip155_transaction(&changed).unwrap();
                assert!(post_raw(&raw).await.is_none());
            }
            assert!(post_raw("0x02c0").await.is_none());
            provider.approvals.lock().await[0]["status"] = json!("expired");
            assert!(send().await.is_none());
            provider.approvals.lock().await[0]["status"] = json!("approved");
            fs::rename(&internet, d.join("off")).unwrap();
            assert!(send().await.is_none());
            fs::rename(d.join("off"), internet).unwrap();
            mode(0o500);
            assert!(send().await.is_none());
            mode(0o700);
            assert_eq!(saved()["external_dispatch"]["state"], "released");
            let race = async {
                f.reads.started.notified().await;
                assert_eq!(saved()["external_dispatch"]["state"], "sending");
                assert_eq!(saved()["external_dispatch"]["tx_hash"], hash);
                assert!(!complete(&f, Some(&hash)).await);
                assert!(!complete(&f, None).await);
                assert!(f.control(control("cancel")).await.is_none());
                f.control(revoke).await.unwrap();
                if case == "forwarded" {
                    f.reads.resume.notify_one();
                }
            };
            let sends = async { tokio::join!(send(), send()) };
            if case == "forwarded" {
                let ((a, b), ()) = tokio::join!(sends, race);
                assert_ne!(a.is_some(), b.is_some());
                assert_eq!(a.or(b), Some(json!(hash)));
            } else {
                tokio::select! { _ = sends => panic!("early reply"), () = race => {} }
            }
            assert_eq!(f.reads.count.load(Ordering::SeqCst), 1);
            assert_eq!(saved()["external_dispatch"]["state"], case);
        }
        drop(f);
        let fresh = Fixture::new(d, &owner).await;
        install(&fresh).await;
        let rpc = call("eth_sendRawTransaction", json!([signed]));
        assert!(fresh.post(&url, PIN, HOST, rpc).await.is_none());
        if case != "forwarded" {
            assert!(!complete(&fresh, Some(&hash)).await);
        }
        fresh.register().await;
        let wrong = format!("0x{}", "ab".repeat(32));
        assert!(!complete(&fresh, Some(&wrong)).await);
        assert_eq!(complete(&fresh, Some(&hash)).await, case == "forwarded");
        assert!(!complete(&fresh, Some(&hash)).await);
        return;
    }
    let active = state
        .browser_internet
        .bridge
        .lock()
        .await
        .active(d, &owner.principal_id);
    let step = step_up_token_for_app_context(
        d,
        WALLET_CAPSULE_ID,
        &wallet,
        "wallet.account.delete",
        &json!({"account_id":"linked"}),
    );
    let req = test_browser_request(HOST, "null")
        .method("DELETE")
        .uri("/api/apps/wallet/wallet/accounts/linked")
        .header("x-elastos-home-token", wallet)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"step_up_token":step}).to_string()))
        .unwrap();
    assert_eq!(app.oneshot(req).await.unwrap().status(), StatusCode::OK);
    assert!(provider.accounts.lock().await[0]["revoked_at"].is_number());
    assert_eq!(active, pin.is_some(), "only a configured bridge can offer");
}

#[tokio::test]
async fn wallet_bridge_expires_unused_offers() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    f.offer("0x14").await;
    let mut book = f.state.browser_internet.bridge.lock().await;
    assert!(book.active(dir.path(), &owner.principal_id));
    book.expire(&owner.principal_id);
    assert!(!book.active(dir.path(), &owner.principal_id));
}

#[tokio::test]
async fn wallet_bridge_revoke_clears_memory_without_creating_a_store() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let owner = passkey_authority(d);
    let f = Fixture::new(d, &owner).await;
    f.offer("0x14").await;
    assert!(f.control(json!({"action":"revoke"})).await.is_some());
    assert!(!f
        .state
        .browser_internet
        .bridge
        .lock()
        .await
        .active(d, &owner.principal_id));
    let path =
        rooted_localhost_fs_path(d, &format!("{}/{STORE}", f.who.root.localhost_root())).unwrap();
    assert!(!path.parent().unwrap().exists());
}

#[tokio::test]
async fn wallet_bridge_provider_error_is_not_bytecode() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    let reply = f
        .rpc_reply(&url, PIN, HOST, call("eth_getCode", json!(["invalid"])))
        .await
        .unwrap();
    assert_eq!(f.reads.count.load(Ordering::SeqCst), 1);
    assert_eq!(reply["jsonrpc"], "2.0");
    assert!(reply.get("result").is_none());
    assert!(reply["error"]["code"].is_number());
    assert!(reply["error"]["message"].is_string());
}

#[tokio::test]
async fn wallet_bridge_slow_read_allows_concurrent_revoke() {
    use tokio::time::{timeout, Duration};
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    let read = f.post(
        &url,
        PIN,
        HOST,
        call(
            "eth_getBalance",
            json!([format!("0x{}", "12".repeat(20)), "pending"]),
        ),
    );
    let revoke = async {
        f.reads.started.notified().await;
        assert!(f.control(json!({"action":"revoke"})).await.is_some());
        assert!(f.read(&url, "eth_chainId").await.is_none());
        f.reads.resume.notify_one();
    };
    let (reply, ()) = timeout(Duration::from_secs(5), async { tokio::join!(read, revoke) })
        .await
        .expect("revoke waited for the provider");
    assert_eq!(reply, Some(json!("balance")));
}

#[tokio::test]
async fn wallet_bridge_body_limit() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    for (len, status) in [
        (262144, StatusCode::OK),
        (262145, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let mut body = call("eth_chainId", json!([])).to_string().into_bytes();
        body.resize(len, b' ');
        let request = Request::post(&url)
            .header("host", HOST)
            .header("origin", PIN)
            .body(Body::from(body))
            .unwrap();
        assert_eq!(
            f.rpc.clone().oneshot(request).await.unwrap().status(),
            status
        );
    }
}

#[test]
fn wallet_bridge_pem_limit() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut pem = cert(d, "127.0.0.1", false).into_bytes();
    let path = d.join("wallet-bridge-tls/cert/ca.pem");
    pem.resize(65536, b'\n');
    fs::write(&path, &pem).unwrap();
    assert!(endpoint().tls(d).is_ok());
    pem.push(b'\n');
    fs::write(&path, pem).unwrap();
    assert!(endpoint().tls(d).is_err());
}

#[tokio::test]
async fn wallet_bridge_store_limit() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let mut rows = b"{}".to_vec();
    assert!(f.store(&rows) < 65536);
    f.offer("0x14").await;
    assert!(f.add().await.is_some());
    // Whitespace keeps the decrypted registration map valid.
    rows.resize(65536, b' ');
    assert!(f.store(&rows) > 65536);
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
}

#[tokio::test]
async fn wallet_bridge_registration_limit_allows_reuse() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let mut rows = json!({});
    for i in 0..31u8 {
        let token = data_encoding::BASE64URL_NOPAD.encode(&[i; 32]);
        let digest: [u8; 32] = Sha256::digest(&token).into();
        rows[format!("{PIN} https://localhost:{}/chain/esc", 60000 + u16::from(i))] =
            json!([token, digest]);
    }
    assert!(f.store(&serde_json::to_vec(&rows).unwrap()) < 65536);
    let url = f.register().await;
    f.offer("0x2105").await;
    assert!(f.add().await.is_none());
    f.offer("0x14").await;
    assert_eq!(f.add().await, Some(url));
}

#[tokio::test]
async fn wallet_bridge_control_requires_configured_home_origin_and_home_token() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    let capsule = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &owner);
    for (host, origin, token, status) in [
        (
            "[::1]:61180",
            "http://[::1]:61180",
            &owner.home_token,
            StatusCode::CONFLICT,
        ),
        (
            "localhost:61181",
            "http://localhost:61181",
            &owner.home_token,
            StatusCode::FORBIDDEN,
        ),
        (HOST, "null", &capsule, StatusCode::FORBIDDEN),
    ] {
        let request = test_browser_request(host, origin)
            .method("POST")
            .uri("/api/apps/home/wallet-connector/bridge")
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"action":"revoke"}"#))
            .unwrap();
        assert_eq!(
            f.home.clone().oneshot(request).await.unwrap().status(),
            status
        );
        assert_eq!(f.read(&url, "eth_chainId").await, Some(json!("0x14")));
    }
    assert!(f.control(json!({"action":"revoke"})).await.is_some());
    assert!(f.read(&url, "eth_chainId").await.is_none());
}

#[tokio::test]
async fn wallet_bridge_reads_match_chain_provider_requests() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    let address = format!("0x{}", "ab".repeat(20));
    let started = f.reads.count.load(Ordering::SeqCst);
    let input = "0x1234";
    assert_eq!(
        f.post(
            &url,
            PIN,
            HOST,
            call("eth_call", json!([{"to": address, "input": input}]))
        )
        .await,
        Some(json!("contract_call"))
    );
    let call_request = f.reads.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(call_request["op"], "contract_call");
    assert_eq!(call_request["data"], input);
    assert!(call_request.get("input").is_none());
    for data in [json!(1), json!(null), json!({"data": "0x"})] {
        assert!(
            f.post(
                &url,
                PIN,
                HOST,
                call("eth_call", json!([{"to": address, "data": data}]))
            )
            .await
            .is_none(),
            "{data}"
        );
    }
    assert_eq!(f.reads.count.load(Ordering::SeqCst), started + 1);
    let bare = json!({"to": address});
    assert_eq!(
        f.post(
            &url,
            PIN,
            HOST,
            call("eth_estimateGas", json!([bare, "latest"]))
        )
        .await,
        Some(json!("estimate_gas"))
    );
    let estimate = f.reads.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(estimate["op"], "estimate_gas");
    assert_eq!(estimate["to"], address);
    assert!(estimate.get("from").is_none());
    assert!(estimate.get("block").is_none());
    assert!(f
        .post(
            &url,
            PIN,
            HOST,
            call("eth_estimateGas", json!([bare, "pending"]))
        )
        .await
        .is_none());
    assert_eq!(
        f.post(
            &url,
            PIN,
            HOST,
            call("eth_feeHistory", json!([4, "latest", null]))
        )
        .await,
        Some(json!("fee_history"))
    );
    let history = f.reads.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(history["block_count"], "0x4");
    assert_eq!(history["newest_block"], "latest");
    assert_eq!(history["reward_percentiles"], json!([]));
    for block in ["safe", "finalized"] {
        assert_eq!(
            f.post(
                &url,
                PIN,
                HOST,
                call("eth_getBlockByNumber", json!([block, false]))
            )
            .await,
            Some(json!("block_by_number")),
            "{block}"
        );
        assert_eq!(f.reads.seen.lock().unwrap().last().unwrap()["block"], block);
    }
    for request in f.reads.seen.lock().unwrap().iter() {
        chain_provider_protocol::decode_request_frame(&request.to_string())
            .unwrap_or_else(|err| panic!("chain-provider rejected {request}: {err:?}"));
    }
}

#[tokio::test]
async fn wallet_bridge_add_refuses_an_unprotected_home() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    cert(dir.path(), "127.0.0.1", false);
    let f = Fixture::new(dir.path(), &owner).await;
    f.offer("0x14").await;
    assert_eq!(
        f.denial(json!({"action":"add","error":4902,"id":"tx"}))
            .await,
        "protection"
    );
    let path = rooted_localhost_fs_path(
        dir.path(),
        &format!("{}/{STORE}", f.who.root.localhost_root()),
    )
    .unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn wallet_bridge_control_names_the_refusal() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    fs::remove_file(dir.path().join("wallet-bridge-tls/cert/leaf.key")).unwrap();
    f.offer("0x14").await;
    assert_eq!(
        f.denial(json!({"action":"add","error":4902,"id":"tx"}))
            .await,
        "tls"
    );
    cert(dir.path(), "127.0.0.1", false);
    fs::write(
        dir.path().join("wallet-bridge-tls/cert/leaf.pem"),
        b"not-a-cert",
    )
    .unwrap();
    f.offer("0x14").await;
    assert_eq!(
        f.denial(json!({"action":"add","error":4902,"id":"tx"}))
            .await,
        "tls"
    );
    cert(dir.path(), "127.0.0.1", false);
    fs::remove_file(dir.path().join("browser-internet.json")).unwrap();
    f.offer("0x14").await;
    assert_eq!(
        f.denial(json!({"action":"add","error":4902,"id":"tx"}))
            .await,
        "www"
    );
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    f.register().await;
    let path = rooted_localhost_fs_path(
        dir.path(),
        &format!("{}/{STORE}", f.who.root.localhost_root()),
    )
    .unwrap();
    fs::write(&path, b"corrupt").unwrap();
    f.offer("0x14").await;
    assert_eq!(
        f.denial(json!({"action":"add","error":4902,"id":"tx"}))
            .await,
        "revoke"
    );
    fs::remove_file(&path).unwrap();
    f.offer("0x14").await;
    assert_eq!(
        f.denial(json!({"action":"add","error":4902,"id":"tx"}))
            .await,
        "revoke"
    );
    assert!(f.control(json!({"action":"revoke"})).await.is_some());
}

#[tokio::test]
async fn wallet_bridge_refuses_a_stored_token_whose_digest_does_not_match() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let token = "A".repeat(43);
    let rows = json!({ "bridge": [token, vec![0u8; 32]] });
    f.store(&serde_json::to_vec(&rows).unwrap());
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
}

#[tokio::test]
async fn wallet_bridge_options_preflight_requires_origin_token_and_www() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    let preflight = |path: &str, origin: Option<&str>| {
        let mut request = Request::builder()
            .method("OPTIONS")
            .uri(path)
            .header("host", HOST);
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        request.body(Body::empty()).unwrap()
    };
    let response = f
        .rpc
        .clone()
        .oneshot(preflight(&url, Some(PIN)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()["access-control-allow-origin"], PIN);
    assert_eq!(response.headers()["access-control-allow-methods"], "POST");
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    for (path, origin) in [
        (url.as_str(), None),
        (url.as_str(), Some("chrome-extension://other")),
        ("/chain/esc/not-the-token", Some(PIN)),
    ] {
        assert_eq!(
            f.rpc
                .clone()
                .oneshot(preflight(path, origin))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN,
            "{path} {origin:?}"
        );
    }
    fs::remove_file(dir.path().join("browser-internet.json")).unwrap();
    assert_eq!(
        f.rpc
            .clone()
            .oneshot(preflight(&url, Some(PIN)))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn wallet_bridge_refuses_query_authority_and_bad_jsonrpc() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let url = f.register().await;
    let body = call("eth_chainId", json!([])).to_string();
    let posted = |uri: String| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("host", HOST)
            .header("origin", PIN)
            .body(Body::from(body.clone()))
            .unwrap()
    };
    for uri in [format!("{url}?x=1"), format!("https://{HOST}{url}")] {
        assert_eq!(
            f.rpc.clone().oneshot(posted(uri)).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let mut bad = call("eth_chainId", json!([]));
    bad["jsonrpc"] = json!("1.0");
    assert!(f.post(&url, PIN, HOST, bad.clone()).await.is_none());
    bad["jsonrpc"] = json!("2.0");
    bad["id"] = json!(null);
    assert!(f.post(&url, PIN, HOST, bad.clone()).await.is_none());
    bad["id"] = json!([7]);
    assert!(f.post(&url, PIN, HOST, bad).await.is_none());
    let response = f
        .rpc
        .clone()
        .oneshot(
            Request::post(&url)
                .header("host", HOST)
                .header("origin", PIN)
                .body(Body::from(
                    json!({"jsonrpc":"2.0","method":"eth_chainId","params":[],"id":"wallet"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["id"], "wallet");
    assert_eq!(value["result"], "0x14");
}

#[test]
fn wallet_bridge_tls_refuses_a_non_loopback_host() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cert(d, "192.0.2.1", false);
    let public = Endpoint("http://192.0.2.1:443".into(), Some(PIN));
    assert!(public.tls(d).is_err());
    cert(d, "127.0.0.1", false);
    assert!(endpoint().tls(d).is_ok());
}

#[test]
fn wallet_bridge_tls_refuses_an_ancestor_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cert(d, "127.0.0.1", false);
    let issued = d.join("wallet-bridge-tls");
    let real = d.join("real-tls");
    fs::rename(&issued, &real).unwrap();
    std::os::unix::fs::symlink(&real, &issued).unwrap();
    assert!(endpoint().tls(d).is_err());
}

#[tokio::test]
async fn wallet_bridge_refuses_a_symlinked_registration_directory() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let path = rooted_localhost_fs_path(
        dir.path(),
        &format!("{}/{STORE}", f.who.root.localhost_root()),
    )
    .unwrap();
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(dir.path().join("missing-wallet-bridge"), parent).unwrap();
    f.offer("0x14").await;
    assert!(f.add().await.is_none());
}

#[tokio::test]
async fn home_dispatch() {
    for case in [
        "cancel",
        "failed_add",
        "wallet",
        "cancel_send",
        "decline_first",
        "decline",
        "revoke_first",
        "revoke_race",
        "restart",
        "sending",
        "forwarded",
    ] {
        let (dir, owner) = setup();
        let run = exercise(dir.path(), owner, Some(PIN), case);
        tokio::time::timeout(Duration::from_secs(30), run)
            .await
            .expect(case);
    }
}

#[tokio::test]
async fn dispatch_refuses_revoked_session() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "revoked_session").await;
}

#[tokio::test]
async fn dispatch_refuses_revoked_passkey() {
    // The first admin grants Browser internet independently of the wallet signer.
    let (dir, _admin) = setup();
    let owner = passkey_authority_with_profile_role_credential(
        dir.path(),
        "Signer",
        crate::auth::RuntimePrincipalRole::Admin,
        "wallet-signer",
    );
    exercise(dir.path(), owner, Some(PIN), "revoked_passkey").await;
}

#[tokio::test]
async fn dispatch_browser_retry_before_release_and_during_signing() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "browser_retry").await;
}

#[tokio::test]
async fn dispatch_pinned_handoff_refuses_other_origin_before_approval() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "wrong_origin").await;
}

#[tokio::test]
async fn dispatch_localhost_alias_keeps_exact_home_and_rpc_origins() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "alias").await;
}

#[tokio::test]
async fn dispatch_purchase_poll_preserves_approved_handoff() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "purchase_poll").await;
}

#[tokio::test]
async fn dispatch_browser_duplicate_preserves_approved_handoff() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "browser_duplicate").await;
}

#[tokio::test]
async fn dispatch_sending_rechecks_live_approval() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "sending_recheck").await;
}

#[tokio::test]
async fn dispatch_completed_retires_add_and_allows_next_transaction() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "completed").await;
}

#[tokio::test]
async fn dispatch_expired() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, None, "expired").await;
}

#[tokio::test]
async fn dispatch_declined() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, None, "declined").await;
}

#[tokio::test]
async fn dispatch_race() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, None, "race").await;
}

#[tokio::test]
async fn dispatch_retry() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, None, "retry").await;
}

#[tokio::test]
async fn dispatch_downgrade() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, None, "downgrade").await;
}

#[tokio::test]
async fn dispatch_finish() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "finish").await;
}

#[tokio::test]
async fn dispatch_overlap() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "overlap").await;
}

#[tokio::test]
async fn dispatch_cause() {
    let (dir, owner) = setup();
    exercise(dir.path(), owner, Some(PIN), "cause").await;
}

/// Posts a gateway step and returns its JSON body, asserting the step
/// succeeded.
async fn post_ok(
    app: &Router,
    path: &str,
    token: &str,
    origin: &'static str,
    body: Value,
) -> Value {
    let req = test_browser_request(HOST, origin)
        .method("POST")
        .uri(path)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK, "{path}");
    serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), 65536).await.unwrap())
        .unwrap()
}

/// Drives the shared MetaMask flow to a confirmed transaction that is waiting
/// for its connector handoff: the Browser asked for a transaction and Home
/// reviewed and confirmed it. Returns the fixture, a gateway router built with
/// `pin`, the wallet provider, the approval row and its request id.
async fn confirmed_metamask_transaction(
    d: &FsPath,
    owner: &TestPasskeyAuthority,
    pin: Option<&'static str>,
) -> (Fixture, Router, Arc<MockWalletProvider>, Value, String) {
    let launch = |app| projection_launch_token_for_authority_context(d, app, owner);
    let wallet = launch(WALLET_CAPSULE_ID);
    let address = MOCK_MANAGED_EVM_ADDRESS;
    let account = json!({"account_id":"linked","principal_id":owner.principal_id,
        "proof_binding_id":owner.proof_binding_id,"chain_namespace":"eip155:20","address":address,
        "proof_type":"siwe","connector_id":WALLET_METAMASK_CAPSULE_ID,"linked_at":now_ts()});
    let provider = Arc::new(MockWalletProvider {
        accounts: TokioMutex::new(vec![account]),
        ..Default::default()
    });
    let f = Fixture::new(d, owner).await;
    f.state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider("wallet", provider.clone())
        .await
        .unwrap();
    let ep = Endpoint(endpoint().0, pin);
    let app = gateway_router_with_api_url(f.state.clone(), ep.0.clone()).layer(Extension(ep));
    let browser = launch(BROWSER_CAPSULE_ID);
    let tx =
        json!({"from":address, "to":format!("0x{}", "22".repeat(20)), "value":"0x1", "data":"0x"});
    post_ok(
        &app,
        "/api/apps/browser/wallet/request-transaction",
        &browser,
        "null",
        json!({
            "method":"eth_sendTransaction", "params":[tx], "account_id":"linked",
            "chain_namespace":"eip155:20", "address":address,
            "page_url":"https://shop.example/", "origin":"https://shop.example"
        }),
    )
    .await;
    let approval = provider.approvals.lock().await[0].clone();
    let id = approval["request_id"].as_str().unwrap().to_string();
    let review_input = json!({"wallet_token":wallet,"payload_hash":approval["payload_hash"]});
    let review = post_ok(
        &app,
        &format!("/api/apps/home/wallet-connector/approvals/{id}/review"),
        &owner.home_token,
        "http://127.0.0.1:61180",
        review_input,
    )
    .await;
    post_ok(
        &app,
        &format!("/api/apps/home/wallet-connector/approvals/{id}/confirm"),
        &owner.home_token,
        "http://127.0.0.1:61180",
        json!({"wallet_token":wallet,"payload_hash":approval["payload_hash"],
            "review_id":review["review_id"].clone()}),
    )
    .await;
    (f, app, provider, approval, id)
}

#[tokio::test]
async fn dispatch_handoff_conflicts_when_the_release_cannot_persist() {
    let (dir, owner) = setup();
    let d = dir.path();
    let (f, app, provider, _approval, id) = confirmed_metamask_transaction(d, &owner, None).await;
    let handoff_input = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":projection_launch_token_for_authority_context(
            d, WALLET_METAMASK_CAPSULE_ID, &owner)
    });
    let store_path = rooted_localhost_fs_path(
        d,
        &format!(
            "{}/.AppData/ElastOS/Runtime/transaction-effects.json",
            f.who.root.localhost_root()
        ),
    )
    .unwrap();
    assert!(store_path.is_file());
    let runtime_dir = store_path.parent().unwrap().to_path_buf();
    use std::os::unix::fs::PermissionsExt;
    // The handoff must refuse, leaving no dispatched transaction and the
    // approval still open, when the effect store cannot record the release.
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let path = format!("/api/apps/home/wallet-connector/approvals/{id}/handoff");
    let req = test_browser_request(HOST, "http://127.0.0.1:61180")
        .method("POST")
        .uri(&path)
        .header("x-elastos-home-token", &owner.home_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(handoff_input.to_string()))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(r.into_body(), 1024).await.unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    assert!(text.contains("could not release"), "{text}");
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        transaction_effect_store_for_test(&f.state, &owner.principal_id)["effects"][0]
            .get("external_dispatch")
            .is_none()
    );
    assert_eq!(provider.approvals.lock().await[0]["status"], "approved");
}

#[tokio::test]
async fn dispatch_sending_and_forwarded_refuse_mismatched_bridge_inputs() {
    // A wallet_rpc release carries no bridge binding, so a bridge send on it
    // must refuse without touching the released dispatch.
    let (dir, owner) = setup();
    let d = dir.path();
    let (f, app, _provider, approval, id) = confirmed_metamask_transaction(d, &owner, None).await;
    let state = &f.state;
    let connector_token =
        projection_launch_token_for_authority_context(d, WALLET_METAMASK_CAPSULE_ID, &owner);
    let handoff_input = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":connector_token
    });
    let path = format!("/api/apps/home/wallet-connector/approvals/{id}/handoff");
    let result = post_ok(
        &app,
        &path,
        &owner.home_token,
        "http://127.0.0.1:61180",
        handoff_input,
    )
    .await;
    assert!(result["handoff"]["transaction"].is_object());
    let signed = mock_sign_eip155_transaction(&approval["payload"]).unwrap();
    let binding = ExternalBridgeBinding {
        generation_digest: "ab".repeat(32),
        extension_origin: PIN.into(),
        bridge_origin: format!("https://{HOST}"),
    };
    let wallet =
        runtime_wallet_authority_for_app_token(d, WALLET_METAMASK_CAPSULE_ID, &connector_token);
    let handoff = PendingHandoff {
        wallet,
        id: id.clone(),
        payload_hash: approval["payload_hash"].as_str().unwrap().to_string(),
        handoff: result["handoff"].clone(),
        origin: "http://127.0.0.1:61180".into(),
    };
    assert!(handoff.sending(state, 20, &signed, &binding).await.is_err());
    assert_eq!(
        transaction_effect_store_for_test(state, &owner.principal_id)["effects"][0]
            ["external_dispatch"]["state"],
        "released"
    );
    // A bridge release refuses a send for the wrong chain or the wrong
    // binding, a forward for a hash it never sent or a receipt that does not
    // match the transaction, and accepts only the matching inputs.
    let (dir, owner) = setup();
    let d = dir.path();
    let (f, app, _provider, approval, id) =
        confirmed_metamask_transaction(d, &owner, Some(PIN)).await;
    let state = &f.state;
    let connector_token =
        projection_launch_token_for_authority_context(d, WALLET_METAMASK_CAPSULE_ID, &owner);
    let handoff_input = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":connector_token
    });
    let path = format!("/api/apps/home/wallet-connector/approvals/{id}/handoff");
    let result = post_ok(
        &app,
        &path,
        &owner.home_token,
        "http://127.0.0.1:61180",
        handoff_input,
    )
    .await;
    assert!(result["handoff"]["transaction"].is_null());
    let signed = mock_sign_eip155_transaction(&approval["payload"]).unwrap();
    let hash = signed_evm_transaction_hash_for_test(&signed);
    let binding = ExternalBridgeBinding {
        generation_digest: "ab".repeat(32),
        extension_origin: PIN.into(),
        bridge_origin: format!("https://{HOST}"),
    };
    let book = state.browser_internet.bridge.lock().await;
    let h = book.handoff(&owner.principal_id).unwrap();
    h.release(state, Some(binding.clone())).await.unwrap();
    assert!(h.sending(state, 2105, &signed, &binding).await.is_err());
    let other = ExternalBridgeBinding {
        generation_digest: "cd".repeat(32),
        ..binding.clone()
    };
    assert!(h.sending(state, 20, &signed, &other).await.is_err());
    let (network, sent) = h.sending(state, 20, &signed, &binding).await.unwrap();
    assert_eq!(sent, hash);
    let wrong = format!("0x{}", "ab".repeat(32));
    let wrong_receipt = json!({"schema":"elastos.chain.broadcast_receipt/v1",
        "network":network,"transaction_hash":wrong});
    assert!(h.forwarded(state, &wrong, &wrong_receipt).await.is_err());
    assert!(h.forwarded(state, &hash, &wrong_receipt).await.is_err());
    let receipt = json!({"schema":"elastos.chain.broadcast_receipt/v1",
        "network":network,"transaction_hash":hash});
    h.forwarded(state, &hash, &receipt).await.unwrap();
}

#[tokio::test]
async fn dispatch_complete_refuses_a_foreign_home_origin() {
    let (dir, owner) = setup();
    let d = dir.path();
    let (_f, app, _provider, approval, id) = confirmed_metamask_transaction(d, &owner, None).await;
    let connector_token =
        projection_launch_token_for_authority_context(d, WALLET_METAMASK_CAPSULE_ID, &owner);
    let handoff_input = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":connector_token
    });
    let path = format!("/api/apps/home/wallet-connector/approvals/{id}/handoff");
    let result = post_ok(
        &app,
        &path,
        &owner.home_token,
        "http://127.0.0.1:61180",
        handoff_input,
    )
    .await;
    assert!(result["handoff"]["transaction"].is_object());
    let signed = mock_sign_eip155_transaction(&approval["payload"]).unwrap();
    let hash = signed_evm_transaction_hash_for_test(&signed);
    let body = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":connector_token,
        "payload_hash":approval["payload_hash"],
        "signer":approval["address"],
        "transaction_hash":hash
    });
    let path = format!("/api/apps/home/wallet-connector/approvals/{id}/complete");
    // The handoff was released from the 127.0.0.1 Home origin; the same
    // request addressed to localhost binds a different origin and must
    // conflict instead of completing.
    let wrong = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(&path)
        .header("x-elastos-home-token", &owner.home_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let r = app.clone().oneshot(wrong).await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    // The approval is still open, so the correctly addressed request completes.
    let right = test_browser_request(HOST, "http://127.0.0.1:61180")
        .method("POST")
        .uri(&path)
        .header("x-elastos-home-token", &owner.home_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let r = app.clone().oneshot(right).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}
