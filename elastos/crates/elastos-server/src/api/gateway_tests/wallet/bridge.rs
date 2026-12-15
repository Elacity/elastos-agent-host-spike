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
const LOCAL_NAMES: &[&str] = &["localhost", "127.0.0.1"];
const PIN: &str = "chrome-extension://fixture";
fn endpoint() -> Endpoint {
    Endpoint(format!("http://{HOST}"), Some(PIN))
}
fn cert(data: &FsPath, names: &[&str], expired: bool) -> String {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = params.self_signed(&key).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let mut params =
        CertificateParams::new(names.iter().copied().map(String::from).collect::<Vec<_>>())
            .unwrap();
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
    let dns = Endpoint("http://localhost:61180".into(), Some(PIN));
    for name in LOCAL_NAMES {
        cert(d, &[*name], false);
        assert!(tls().is_err());
        assert!(dns.tls(d).is_err());
    }
    cert(d, LOCAL_NAMES, true);
    assert!(tls().is_err());
    let ca = cert(d, LOCAL_NAMES, false);
    assert!(tls().is_ok());
    let dir = d.join("wallet-bridge-tls/cert");
    use std::os::unix::fs::PermissionsExt;
    let leaf_key = dir.join("leaf.key");
    fs::set_permissions(&leaf_key, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(tls().is_err());
    fs::set_permissions(&leaf_key, fs::Permissions::from_mode(0o600)).unwrap();
    let key = fs::read(&leaf_key).unwrap();
    let other = cert(d, LOCAL_NAMES, false);
    fs::write(dir.join("ca.pem"), ca).unwrap();
    assert!(tls().is_err());
    fs::write(dir.join("ca.pem"), other).unwrap();
    fs::write(dir.join("leaf.key"), key).unwrap();
    assert!(tls().is_err());
    assert!(!dir.join("ca.key").exists());
}
#[derive(Default)]
struct Reads {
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
        self.seen.lock().unwrap().push(r.clone());
        self.count.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r["network"], "esc-mainnet");
        let op = r["op"].as_str().unwrap();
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
    cert(dir.path(), LOCAL_NAMES, false);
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

async fn serve_home(
    f: &Fixture,
    bind: &str,
) -> (
    String,
    reqwest::Client,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let listener = TcpListener::bind((bind, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let host = format!("{bind}:{}", addr.port());
    let ep = Endpoint(
        gateway_server::trusted_gateway_api_url(&host).unwrap(),
        Some(PIN),
    );
    let app =
        gateway_router_with_api_url(f.state.clone(), ep.0.clone()).layer(Extension(ep.clone()));
    let server = axum_server::Server::<std::net::SocketAddr>::from_listener(listener)
        .acceptor(Listener(ep, f.state.clone()))
        .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>());
    let task = tokio::spawn(server);
    let ca = fs::read_to_string(f.state.data_dir.join("wallet-bridge-tls/cert/ca.pem")).unwrap();
    let client = crate::tls_provider::reqwest_client_builder_with_ca_pem(&ca)
        .unwrap()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    (host, client, task)
}

#[tokio::test]
async fn tls_listener_closes_stalled_handshake() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let (host, _client, task) = serve_home(&f, "127.0.0.1").await;
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    let start = tokio::time::Instant::now();
    socket.write_all(&[0x16]).await.unwrap();
    // Allow one second for scheduling around the five-second handshake deadline.
    let closed = tokio::time::timeout(Duration::from_secs(6), socket.read_u8()).await;
    task.abort();
    let _ = task.await;
    assert_eq!(
        closed.expect("handshake still open").unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    assert!(start.elapsed() >= Duration::from_secs(5));
}

#[tokio::test]
async fn localhost_home_registers_and_reads_over_tls() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let (host, client, task) = serve_home(&f, "localhost").await;
    let control = |authority: &str, body: Value| {
        client
            .post(format!(
                "http://{host}/api/apps/home/wallet-connector/bridge"
            ))
            .header("host", authority)
            .header("origin", format!("http://{authority}"))
            .header("sec-fetch-site", "same-origin")
            .header("x-elastos-home-token", &owner.home_token)
            .json(&body)
            .send()
    };
    f.offer("0x14").await;
    let add = control(&host, json!({"action":"add","id":"tx","error":4902}))
        .await
        .unwrap();
    assert_eq!(add.status(), StatusCode::OK);
    let descriptor: Value = add.json().await.unwrap();
    let url = descriptor["rpcUrls"][0].as_str().unwrap();
    assert!(url.starts_with(&format!("https://{host}/chain/esc/")));
    let read = |method| {
        client
            .post(url)
            .header("origin", PIN)
            .json(&call(method, json!([])))
            .send()
    };
    let chain: Value = read("eth_chainId").await.unwrap().json().await.unwrap();
    assert_eq!(chain["result"], "0x14");
    // The same listener may be IPv6. Send the IPv4 Home authority over this connection.
    let ipv4 = host.replace("localhost", "127.0.0.1");
    let finish = control(&ipv4, json!({"action":"finish","id":"tx","added":true}))
        .await
        .unwrap();
    assert_eq!(finish.status(), StatusCode::OK);
    let block: Value = read("eth_blockNumber").await.unwrap().json().await.unwrap();
    assert_eq!(block["result"], "block_number");
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn tls_listener_separates_routes() {
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let (addr, client, task) = serve_home(&f, "127.0.0.1").await;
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

#[tokio::test(start_paused = true)]
async fn stalled_handshake_drops_the_stream_at_five_seconds() {
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
    let (dir, owner) = setup();
    let f = Fixture::new(dir.path(), &owner).await;
    let peer = HOST.parse::<std::net::SocketAddr>().unwrap();
    let home = f
        .home
        .into_make_service_with_connect_info::<std::net::SocketAddr>()
        .oneshot(peer)
        .await
        .unwrap();
    let (mut client, server) = duplex(64);
    client.write_all(&[0x16]).await.unwrap();
    let start = tokio::time::Instant::now();
    let result = Listener(endpoint(), f.state)
        .select(peer, server, home)
        .await;
    assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::TimedOut));
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn tls_handshake_and_routing_in_memory() {
    for host in [HOST, "localhost:61180"] {
        check_home_bridge(host).await;
    }
}

async fn check_home_bridge(host: &str) {
    use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
    let (dir, owner) = setup();
    let mut f = Fixture::new(dir.path(), &owner).await;
    let ep = Endpoint(
        gateway_server::trusted_gateway_api_url(host).unwrap(),
        Some(PIN),
    );
    f.home =
        gateway_router_with_api_url(f.state.clone(), ep.0.clone()).layer(Extension(ep.clone()));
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
    let listener = Listener(ep, f.state.clone());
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
    let add = f
        .control(json!({"action":"add","id":"tx","error":4902}))
        .await
        .unwrap();
    let path = add["rpcUrls"][0]
        .as_str()
        .unwrap()
        .strip_prefix(&format!("https://{host}"))
        .unwrap();
    let req = |method| {
        Request::post(path)
            .header("host", host)
            .header("origin", PIN)
            .body(Body::from(call(method, json!([])).to_string()))
            .unwrap()
    };
    assert!(!plain
        .oneshot(req("eth_chainId"))
        .await
        .unwrap()
        .status()
        .is_success());
    let (client, server) = duplex(65536);
    let (client, accepted) = tokio::join!(
        tls.connect(
            ServerName::try_from(host.split_once(':').unwrap().0)
                .unwrap()
                .to_owned(),
            client
        ),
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
        bridge
            .clone()
            .oneshot(req("eth_chainId"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert!(f.finish(true).await);
    let block = bridge.oneshot(req("eth_blockNumber")).await.unwrap();
    assert_eq!(block.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(block.into_body(), 8192).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["result"],
        "block_number"
    );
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
    let launch = |app| projection_launch_token_for_authority_context(d, app, &owner);
    let wallet = launch(WALLET_CAPSULE_ID);
    let address = format!("0x{}", "11".repeat(20));
    let account = json!({"account_id":"linked","principal_id":owner.principal_id,
        "proof_binding_id":owner.proof_binding_id,"chain_namespace":"eip155:20","address":address,
        "proof_type":"siwe","connector_id":WALLET_METAMASK_CAPSULE_ID,"linked_at":now_ts()});
    let provider = Arc::new(MockWalletProvider {
        accounts: TokioMutex::new(vec![account]),
        ..Default::default()
    });
    let state = wallet_chain_test_state_with_shared_wallet_provider(d, provider.clone()).await;
    let ep = Endpoint(endpoint().0, pin);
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
    post(
        "/api/apps/browser/wallet/request-transaction",
        &launch(BROWSER_CAPSULE_ID),
        "null",
        json!({
            "method":"eth_sendTransaction", "params":[tx], "account_id":"linked",
            "chain_namespace":"eip155:20", "address":address,
            "page_url":"https://shop.example/", "origin":"https://shop.example"
        }),
    )
    .await;
    let approval = provider.approvals.lock().await[0].clone();
    let id = approval["request_id"].as_str().unwrap();
    let home = async |action: &str, body| {
        let path = format!("/api/apps/home/wallet-connector/approvals/{id}/{action}");
        post(&path, &owner.home_token, "http://127.0.0.1:61180", body).await
    };
    let mut input = json!({"wallet_token":wallet,"payload_hash":approval["payload_hash"]});
    input["review_id"] = home("review", input.clone()).await["review_id"].clone();
    home("confirm", input).await;
    let connector = json!({
        "schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":WALLET_METAMASK_CAPSULE_ID,
        "connector_token":launch(WALLET_METAMASK_CAPSULE_ID)
    });
    let result = home("handoff", connector).await;
    assert!(result["handoff"]["transaction"].is_object());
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
    let mut pem = cert(d, LOCAL_NAMES, false).into_bytes();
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
        (
            "localhost:61180",
            "http://localhost:61180",
            &owner.home_token,
            StatusCode::OK,
        ),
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
        let expected = (status != StatusCode::OK).then(|| json!("0x14"));
        assert_eq!(f.read(&url, "eth_chainId").await, expected);
    }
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
    cert(dir.path(), LOCAL_NAMES, false);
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
    cert(dir.path(), LOCAL_NAMES, false);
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
    cert(dir.path(), LOCAL_NAMES, false);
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
    cert(d, &["localhost", "127.0.0.1", "192.0.2.1"], false);
    let public = Endpoint("http://192.0.2.1:443".into(), Some(PIN));
    assert!(public.tls(d).is_err());
    cert(d, LOCAL_NAMES, false);
    assert!(endpoint().tls(d).is_ok());
}

#[test]
fn wallet_bridge_tls_refuses_an_ancestor_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cert(d, LOCAL_NAMES, false);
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
