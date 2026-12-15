//! First adds stay in memory until Home and the pinned wallet both confirm the chain.
use super::{
    gateway_browser::*, gateway_browser_internet::bridge_internet,
    gateway_frontdoor::single_header, *,
};
use crate::{auth, object_store::read_protected_principal_root_object_bounded as read_bounded};
use anyhow::{ensure, Context};
use axum::http::{Method, Uri};
use axum_server::{accept::Accept, service::MakeService, tls_rustls::*};
use rustls::client::{danger::ServerCertVerifier, WebPkiServerVerifier};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use serde_json::{json, Value};
use std::{io, net::SocketAddr as Addr};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::{net::TcpStream, time::timeout};

#[derive(Clone)]
pub(super) struct Endpoint(pub String, pub Option<&'static str>);
impl Endpoint {
    pub(super) fn tls(&self, data: &FsPath) -> anyhow::Result<RustlsAcceptor> {
        let url = url::Url::parse(&self.0)?;
        let host = url.host_str().context("host")?;
        ensure!(matches!(host, "127.0.0.1" | "localhost" | "[::1]"));
        let pem = |name: &str| {
            let path = data.join("wallet-bridge-tls").join(name);
            auth::ensure_no_symlink_components(data, &path)?;
            #[cfg(unix)]
            if name == "leaf.key" {
                use std::os::unix::fs::MetadataExt;
                ensure!(path.symlink_metadata()?.mode() & 0o777 == 0o600);
            }
            crate::collaboration_config::read_owner_only_file(&path, 65536, "bridge TLS")
        };
        let provider = crate::tls_provider::process_provider();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(&pem("ca.pem")?)?)?;
        let chain =
            CertificateDer::pem_slice_iter(&pem("leaf.pem")?).collect::<Result<Vec<_>, _>>()?;
        let (leaf, rest) = chain.split_first().context("leaf")?;
        let name = ServerName::try_from(host.trim_matches(['[', ']']))?;
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
            .build()?
            .verify_server_cert(leaf, rest, &name, &[], UnixTime::now())?;
        let key = PrivateKeyDer::from_pem_slice(&pem("leaf.key")?)?;
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        let tls = RustlsConfig::from_config(config.into());
        Ok(RustlsAcceptor::new(tls))
    }
}

#[derive(Clone)]
pub(super) struct Listener(pub Endpoint, pub GatewayState);
pub(super) trait Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Stream for T {}
type Service = axum::middleware::AddExtension<Router, axum::extract::ConnectInfo<Addr>>;
type Accepted = io::Result<(Box<dyn Stream>, Service)>;
impl Accept<TcpStream, Service> for Listener {
    type Stream = Box<dyn Stream>;
    type Service = Service;
    type Future = futures_util::future::BoxFuture<'static, Accepted>;
    fn accept(&self, socket: TcpStream, home: Service) -> Self::Future {
        let listener = self.clone();
        Box::pin(async move { listener.select(socket.peer_addr()?, socket, home).await })
    }
}
impl Listener {
    pub(super) async fn select(self, peer: Addr, io: impl Stream, home: Service) -> Accepted {
        let mut socket = BufReader::new(io);
        let first = timeout(Duration::from_secs(5), socket.fill_buf()).await??;
        if first.first() != Some(&0x16) {
            return Ok((Box::new(socket), home));
        }
        let denied = io::ErrorKind::PermissionDenied;
        if !peer.ip().is_loopback() {
            return Err(denied.into());
        }
        let tls = self.0.tls(&self.1.data_dir).map_err(|_| denied)?;
        let mut app = router(self.1, self.0).into_make_service_with_connect_info::<Addr>();
        let service = MakeService::<_, axum::extract::Request>::make_service(&mut app, peer)
            .await
            .unwrap();
        let (stream, service) = tls.accept(socket, service).await?;
        Ok((Box::new(stream), service))
    }
}

pub(super) const STORE: &str = ".AppData/ElastOS/Runtime/wallet-bridge/registrations.json";
// The encrypted owner file maps each extension and URL prefix to one token and generation digest.
type Rows = BTreeMap<String, Secret>;
type Secret = (String, [u8; 32]);
// Empty means revoked. A missing file in an existing directory requires explicit revocation.
fn records(data: &FsPath, owner: &str, replace: Option<&Rows>) -> anyhow::Result<Rows> {
    let root = auth::ResolvedPrincipalRoot::resolve(data, data, owner)?;
    let local = root.localhost_root();
    let uri = format!("{local}/{STORE}");
    let path = rooted_localhost_fs_path(data, &uri).context("path")?;
    auth::ensure_no_symlink_components(data, &path)?;
    let parent = path.parent().context("registration directory")?;
    if let Some(rows) = replace {
        // Revoking an in-memory offer has no persistent state to clear.
        if rows.is_empty() && !parent.try_exists()? {
            return Ok(Rows::new());
        }
        let bytes = serde_json::to_vec(rows)?;
        auth::write_protected_principal_root_object_resolved(data, &root, &uri, &path, &bytes)?;
    } else if parent.try_exists()? {
        let bytes = read_bounded(data, owner, local, &uri, &path, 65536)?;
        let rows: Rows = serde_json::from_slice(&bytes)?;
        for (token, digest) in rows.values() {
            ensure!(token.len() == 43 && bool::from(digest.ct_eq(&Sha256::digest(token))));
        }
        return Ok(rows);
    }
    Ok(Rows::new())
}

struct Attempt {
    context: HomeLaunchTokenContext,
    id: String,
    expires: u64,
    chain: String,
    pending: Option<(String, Secret)>,
    validated: bool,
}
#[derive(Default)]
pub(super) struct Book(BTreeMap<String, Attempt>);
impl Book {
    pub(super) fn offer(&mut self, context: HomeLaunchTokenContext, id: String, chain: &str) {
        let owner = context.principal_id().into();
        let attempt = Attempt {
            context,
            id,
            chain: chain.into(),
            expires: now_ts() + 120,
            pending: None,
            validated: false,
        };
        self.0.insert(owner, attempt);
    }
    #[cfg(test)]
    pub(super) fn expire(&mut self, owner: &str) {
        self.0.get_mut(owner).unwrap().expires = 0;
    }
    fn prune(&mut self) {
        let now = now_ts();
        self.0.retain(|_, a| a.expires > now);
    }
    pub(super) fn active(&mut self, data: &FsPath, owner: &str) -> bool {
        self.prune();
        self.0.contains_key(owner) || !records(data, owner, None).is_ok_and(|rows| rows.is_empty())
    }
    pub(super) fn revoke(&mut self, data: &FsPath, owner: &str) -> anyhow::Result<()> {
        self.0.remove(owner);
        records(data, owner, Some(&Rows::new()))?;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Control {
    Add { id: String, error: i32 },
    Finish { id: String, added: bool },
    Revoke,
}
pub(super) async fn control(
    State(state): State<GatewayState>,
    Extension(ep): Extension<Endpoint>,
    headers: HeaderMap,
    Json(action): Json<Control>,
) -> Result<Response, StatusCode> {
    let data = &state.data_dir;
    let home = require_home_runtime_wallet_authority(data, &headers);
    let authority = home.map_err(|_| StatusCode::FORBIDDEN)?;
    let context = authority.home_launch_context();
    let mut book = state.browser_internet.bridge.lock().await;
    let result: anyhow::Result<Value> = async {
        ensure!(single_header(&headers, "origin") == Some(ep.0.as_str()));
        let owner = context.principal_id();
        book.prune();
        let (id, finish, valid) = match action {
            Control::Revoke => {
                book.revoke(data, owner)?;
                return Ok(json!({}));
            }
            Control::Add { id, error } => (id, false, error == 4902),
            Control::Finish { id, added } => (id, true, added),
        };
        let a = book.0.get(owner).context("handoff")?;
        ensure!(a.context == context && a.id == id && a.pending.is_some() == finish);
        let mut a = book.0.remove(owner).unwrap();
        ensure!(valid);
        let pin = ep.1.context("profile")?;
        ep.tls(data)?;
        bridge_internet(&state).await?;
        let mut rows = records(data, owner, None)?;
        ensure!(matches!(a.chain.as_str(), "0x14" | "0x2105"));
        let mut descriptor = wallet_connector_evm_chains()[usize::from(a.chain == "0x2105")].take();
        let network = if a.chain == "0x14" { "esc" } else { "base" };
        let host = ep.0.strip_prefix("http://").context("Home")?;
        let prefix = format!("https://{host}/chain/{network}");
        let key = format!("{pin} {prefix}");
        let live = rows.get(&key);
        if let Some((expected, pending)) = a.pending {
            ensure!(a.validated && expected == key);
            if let Some((_, digest)) = live {
                ensure!(bool::from(digest.ct_eq(&pending.1)));
            } else {
                rows.insert(key, pending);
                records(data, owner, Some(&rows))?;
            }
            return Ok(json!({}));
        }
        let row = if let Some(row) = live {
            row.clone()
        } else {
            ensure!(rows.len() < 32);
            let mut random = [0; 32];
            getrandom::getrandom(&mut random)?;
            let token = data_encoding::BASE64URL_NOPAD.encode(&random);
            let digest = Sha256::digest(&token).into();
            (token, digest)
        };
        descriptor["rpcUrls"] = json!([format!("{prefix}/{}", row.0)]);
        a.pending = Some((key, row));
        book.0.insert(owner.into(), a);
        Ok(descriptor)
    }
    .await;
    let reply = result.map_err(|_| StatusCode::CONFLICT)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(reply)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpc {
    jsonrpc: String,
    id: Value,
    method: String,
    #[serde(default)]
    params: Vec<Value>,
}
pub(super) fn router(state: GatewayState, ep: Endpoint) -> Router {
    Router::new()
        .route("/chain/:network/:token", post(rpc).options(rpc))
        .layer(DefaultBodyLimit::max(262144))
        .with_state((state, ep))
}
async fn rpc(
    State((state, ep)): State<(GatewayState, Endpoint)>,
    uri: Uri,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let denied = StatusCode::FORBIDDEN;
    let pin = ep.1.ok_or(denied)?;
    let host = ep.0.strip_prefix("http://").ok_or(denied)?;
    if single_header(&headers, "origin") != Some(pin)
        || single_header(&headers, "host") != Some(host)
        || uri.query().is_some()
        || uri.authority().is_some()
        || method == Method::POST && body.trim_ascii_start().first() != Some(&b'{')
    {
        return Err(denied);
    }
    let (path, token) = uri.path().rsplit_once('/').ok_or(denied)?;
    // Only the two prefixes issued by control can match a pending or live key.
    let chain = if path == "/chain/esc" { 20 } else { 8453 };
    let digest = Sha256::digest(token);
    let mut book = state.browser_internet.bridge.lock().await;
    book.prune();
    let key = format!("{pin} https://{host}{path}");
    let matches = |(_, hash): &Secret| bool::from(hash.ct_eq(&digest));
    let current = |a: &&mut Attempt| matches!(&a.pending, Some((k,s)) if k == &key && matches(s));
    // Only pending validation needs a mutable attempt during the consent check.
    let pending = match tokio::sync::MutexGuard::try_map(book, |b| b.0.values_mut().find(current)) {
        Ok(attempt) => Some(attempt),
        Err(_book) => {
            let owners = auth::active_passkey_principals(&state.data_dir).map_err(|_| denied)?;
            let mut live = owners
                .iter()
                .filter_map(|p| records(&state.data_dir, &p.principal_id, None).ok());
            if !live.any(|rows| rows.get(&key).is_some_and(matches)) {
                return Err(denied);
            }
            None
        }
    };
    let cors = [
        ("access-control-allow-origin", pin),
        ("access-control-allow-methods", "POST"),
        ("access-control-allow-headers", "content-type"),
        ("cache-control", "no-store"),
    ];
    let fence = bridge_internet(&state).await.map_err(|_| denied)?;
    if method == Method::OPTIONS {
        return Ok((cors, StatusCode::NO_CONTENT.into_response()).into_response());
    }
    let r: Rpc = serde_json::from_slice(&body).map_err(|_| denied)?;
    if r.jsonrpc != "2.0"
        || !(r.id.is_number() || r.id.is_string())
        || pending.is_some() && r.method != "eth_chainId"
    {
        return Err(denied);
    }
    let result = match (r.method.as_str(), r.params.as_slice()) {
        ("eth_chainId", []) => {
            if let Some(mut a) = pending {
                a.validated = true;
            }
            json!(format!("0x{chain:x}"))
        }
        ("net_version", []) => json!(chain.to_string()),
        _ => {
            let (call, field) = chain_request(chain, &r.method, &r.params).ok_or(denied)?;
            let read = fence.scope(read_chain(&state, call, field));
            let Ok(Some(value)) = timeout(Duration::from_secs(20), read).await else {
                let error = json!({"code":-32000,"message":"Chain read failed"});
                let reply = json!({"jsonrpc":"2.0","id":r.id,"error":error});
                return Ok((cors, Json(reply)).into_response());
            };
            value
        }
    };
    let reply = json!({"jsonrpc":"2.0","id":r.id,"result":result});
    Ok((cors, Json(reply)).into_response())
}

// Only named fields cross to the typed provider. The listener supplies the network.
fn chain_request(
    chain: u64,
    method: &str,
    p: &[Value],
) -> Option<(BrowserProviderResourceCall, &'static str)> {
    let network = browser_chain_namespace_network(&format!("eip155:{chain}"))?;
    let history = "block_count newest_block reward_percentiles";
    let (op, field, names) = match method {
        "eth_blockNumber" => ("block_number", "block_number_hex", ""),
        "eth_getBlockByNumber" => ("block_by_number", "result", "block full"),
        "eth_maxPriorityFeePerGas" => ("max_priority_fee_per_gas", "result", ""),
        "eth_gasPrice" => ("gas_price", "gas_price", ""),
        "eth_feeHistory" => ("fee_history", "history", history),
        "eth_getLogs" => ("logs", "logs", "filter"),
        "eth_getTransactionByHash" => ("transaction", "transaction", "hash"),
        "eth_getTransactionReceipt" => ("receipt", "receipt", "hash"),
        "eth_getBalance" => ("balance", "balance_hex", "address block"),
        "eth_getCode" => ("code", "code", "address block"),
        "eth_getTransactionCount" => ("transaction_count", "nonce", "address block"),
        "eth_estimateGas" => ("estimate_gas", "gas_limit", "tx"),
        "eth_call" => ("contract_call", "result", "tx block"),
        _ => return None,
    };
    let mut args = json!({});
    let mut fields = names.split_whitespace();
    for v in p {
        match fields.next()? {
            "tx" if op == "estimate_gas" => {
                args = json!({"to":v["to"],"from":v["from"],"value":v["value"],"data":v["data"]})
            }
            "tx" => args = json!({"to":v["to"],"data":v["data"].as_str().unwrap_or("0x")}),
            key => args[key] = v.clone(),
        }
    }
    if !matches!(fields.next(), None | Some("block" | "reward_percentiles")) {
        return None;
    }
    args["network"] = json!(network);
    let uri = format!("elastos://chain/{network}/{op}");
    let call = browser_provider_resource_call("chain", op, uri, args).ok()?;
    Some((call, field))
}

async fn read_chain(
    state: &GatewayState,
    call: BrowserProviderResourceCall,
    field: &str,
) -> Option<Value> {
    let reply = browser_provider_resource_response(state, call).await.ok()?;
    if reply["status"] != "ok" || provider_response_error_message(&reply).is_some() {
        return None;
    }
    provider_response_data(&reply)?.get(field).cloned()
}
