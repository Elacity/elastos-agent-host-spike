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

// Home can open the same HTTP listener by either name. Extension RPCs
// still use the exact HTTPS address from registration.
pub(super) fn home_alias(origin: &str) -> Option<String> {
    let (host, port) = origin.strip_prefix("http://")?.split_once(':')?;
    let alias = match host {
        "localhost" => "127.0.0.1",
        "127.0.0.1" => "localhost",
        _ => return None,
    };
    Some(format!("http://{alias}:{port}"))
}

impl Endpoint {
    pub(super) fn accepts_home_origin(&self, origin: &str) -> bool {
        origin == self.0 || home_alias(&self.0).as_deref() == Some(origin)
    }

    pub(super) fn bridge_host(&self) -> Option<&str> {
        let host = self.0.strip_prefix("http://")?;
        let (name, port) = host.rsplit_once(':')?;
        port.parse::<u16>().ok()?;
        matches!(name, "127.0.0.1" | "localhost" | "[::1]").then_some(host)
    }

    fn registration(&self, chain: &str) -> anyhow::Result<(String, String)> {
        let pin = self.1.context("profile")?;
        let host = self.bridge_host().context("Home")?;
        let network = match chain {
            "0x14" => "esc",
            "0x2105" => "base",
            _ => anyhow::bail!("chain"),
        };
        let prefix = format!("https://{host}/chain/{network}");
        Ok((format!("{pin} {prefix}"), prefix))
    }
    // A known chain needs the generation and display host, never the private URL.
    pub(super) fn generation(&self, data: &FsPath, owner: &str, chain: &str) -> Option<String> {
        let (key, _) = self.registration(chain).ok()?;
        Some(hex::encode(records(data, owner, None).ok()?.get(&key)?.1))
    }

    pub(super) fn tls(&self, data: &FsPath) -> anyhow::Result<RustlsAcceptor> {
        let url = url::Url::parse(&self.0)?;
        let host = url.host_str().context("host")?;
        ensure!(matches!(host, "127.0.0.1" | "localhost" | "[::1]"));
        let pem = |name: &str| {
            // `cert` keeps an ancestor the file reader does not classify: it
            // only rejects a symlink at the file or its immediate parent.
            let path = data.join("wallet-bridge-tls").join("cert").join(name);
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
        let (stream, service) =
            timeout(Duration::from_secs(5), tls.accept(socket, service)).await??;
        Ok((Box::new(stream), service))
    }
}

pub(super) const STORE: &str = ".AppData/ElastOS/Runtime/wallet-bridge/registrations.json";
// The encrypted owner file maps each extension and URL prefix to one token and generation digest.
type Rows = BTreeMap<String, Secret>;
type Secret = (String, [u8; 32]);

#[derive(Debug)]
enum Deny {
    Tls,
    Www,
    Protection,
    Revoke,
}

impl Deny {
    fn code(&self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Www => "www",
            Self::Protection => "protection",
            Self::Revoke => "revoke",
        }
    }
}

impl std::fmt::Display for Deny {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for Deny {}

fn protected_write(err: anyhow::Error) -> anyhow::Error {
    if format!("{err:#}").contains("active principal-root protection") {
        Deny::Protection.into()
    } else {
        err
    }
}

fn require_protection(data: &FsPath, owner: &str) -> anyhow::Result<()> {
    let root = auth::ResolvedPrincipalRoot::resolve(data, data, owner)?;
    if auth::load_principal_root_protection(data, owner, root.localhost_root())?.is_none() {
        return Err(Deny::Protection.into());
    }
    Ok(())
}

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
        auth::write_protected_principal_root_object_resolved(data, &root, &uri, &path, &bytes)
            .map_err(protected_write)?;
    } else if parent.try_exists()? {
        let bytes =
            read_bounded(data, owner, local, &uri, &path, 65536).map_err(|_| Deny::Revoke)?;
        let rows: Rows = serde_json::from_slice(&bytes).map_err(|_| Deny::Revoke)?;
        for (token, digest) in rows.values() {
            if token.len() != 43 || !bool::from(digest.ct_eq(&Sha256::digest(token))) {
                return Err(Deny::Revoke.into());
            }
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
    handoff: Option<Arc<PendingHandoff>>,
    generation: Option<String>,
    armed: Option<ExternalBridgeBinding>,
}
#[derive(Default)]
pub(super) struct Book(BTreeMap<String, Attempt>);
impl Book {
    fn armed(&self, digest: &str) -> Option<Arc<PendingHandoff>> {
        let a = self
            .0
            .values()
            .find(|a| a.armed.is_some() && a.generation.as_deref() == Some(digest))?;
        a.handoff.clone()
    }
    pub(super) fn handoff(&self, owner: &str) -> Option<&PendingHandoff> {
        self.0.get(owner)?.handoff.as_deref()
    }
    pub(super) fn busy(&mut self, owner: &str) -> bool {
        self.prune();
        self.0.contains_key(owner)
    }
    pub(super) fn offer(
        &mut self,
        context: HomeLaunchTokenContext,
        id: String,
        chain: &str,
        handoff: Option<PendingHandoff>,
    ) -> bool {
        if self.busy(context.principal_id()) {
            return false;
        }
        let owner = context.principal_id().into();
        let attempt = Attempt {
            context,
            id,
            chain: chain.into(),
            expires: now_ts() + 120,
            pending: None,
            validated: false,
            generation: handoff
                .as_ref()
                .and_then(|h| h.handoff["generation"].as_str().map(str::to_owned)),
            handoff: handoff.map(Arc::new),
            armed: None,
        };
        self.0.insert(owner, attempt);
        true
    }
    #[cfg(all(test, unix))]
    pub(super) fn expire(&mut self, owner: &str) {
        self.0.get_mut(owner).unwrap().expires = 0;
    }
    fn prune(&mut self) {
        let now = now_ts();
        self.0.retain(|_, a| a.expires > now);
    }
    pub(super) fn close(&mut self, owner: &str, id: &str) {
        if self.handoff(owner).is_some_and(|h| h.id == id) {
            self.0.remove(owner);
        }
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
    Release(Release),
    Cancel { id: String, payload_hash: String },
    Revoke,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    id: String,
    payload_hash: String,
    mode: ExternalDispatchMode,
    generation: Option<String>,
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
    let mut rejection = None;
    let result: anyhow::Result<Value> = async {
        let origin = single_header(&headers, "origin").context("origin")?;
        ensure!(ep.accepts_home_origin(origin));
        let owner = context.principal_id();
        book.prune();
        let transaction = |id: &str, hash: &str| -> anyhow::Result<_> {
            let a = book.0.get(owner).context("handoff")?;
            let h = a.handoff.as_ref().context("transaction")?;
            ensure!(a.context == context && a.id == id);
            ensure!(h.origin == origin && h.payload_hash == hash);
            Ok(h.clone())
        };
        let (id, finish, valid) = match action {
            Control::Revoke => {
                book.revoke(data, owner)?;
                return Ok(json!({}));
            }
            Control::Cancel { id, payload_hash } => {
                rejection = Some(transaction(&id, &payload_hash)?);
                return Ok(json!({}));
            }
            Control::Release(r) => {
                let h = transaction(&r.id, &r.payload_hash)?;
                let a = &book.0[owner];
                ensure!(a.armed.is_none() && a.pending.is_none());
                let binding = if r.mode == ExternalDispatchMode::Bridge {
                    let digest = r.generation.context("generation")?;
                    ensure!(ep.generation(data, owner, &a.chain).as_ref() == Some(&digest));
                    ensure!(a.generation.as_ref() == Some(&digest));
                    ensure!(book.armed(&digest).is_none());
                    ep.tls(data).map_err(|_| Deny::Tls)?;
                    bridge_internet(&state).await.map_err(|_| Deny::Www)?;
                    Some(ExternalBridgeBinding {
                        generation_digest: digest,
                        extension_origin: ep.1.context("profile")?.into(),
                        bridge_origin: ep.0.replacen("http://", "https://", 1),
                    })
                } else {
                    ensure!(!a.validated && r.generation.is_none());
                    None
                };
                let expires = h.release(&state, binding.clone()).await?;
                let reply = json!({"transaction":h.handoff["transaction"]});
                if binding.is_some() {
                    let a = book.0.get_mut(owner).unwrap();
                    a.expires = expires;
                    a.armed = binding;
                } else {
                    book.0.remove(owner);
                }
                return Ok(reply);
            }
            Control::Add { id, error } => (id, false, error == 4902),
            Control::Finish { id, added } => (id, true, added),
        };
        let a = book.0.get(owner).context("handoff")?;
        ensure!(
            a.context == context
                && a.id == id
                && a.pending.is_some() == finish
                && (finish || !a.validated)
                && a.armed.is_none()
        );
        let mut a = book.0.remove(owner).unwrap();
        rejection = a.handoff.clone();
        ensure!(valid);
        let (key, prefix) = ep.registration(&a.chain)?;
        ep.tls(data).map_err(|_| Deny::Tls)?;
        bridge_internet(&state).await.map_err(|_| Deny::Www)?;
        let mut rows = records(data, owner, None)?;
        let live = rows.get(&key);
        if let Some((expected, pending)) = a.pending.take() {
            ensure!(a.validated && expected == key);
            let generation = hex::encode(pending.1);
            if let Some((_, digest)) = live {
                ensure!(bool::from(digest.ct_eq(&pending.1)));
            } else {
                rows.insert(key, pending);
                records(data, owner, Some(&rows))?;
            }
            rejection = None;
            if a.handoff.is_some() {
                a.generation = Some(generation.clone());
                book.0.insert(owner.into(), a);
                return Ok(json!({"generation":generation}));
            }
            return Ok(json!({}));
        }
        require_protection(data, owner)?;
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
        let mut descriptor = wallet_connector_evm_chains()[usize::from(a.chain == "0x2105")].take();
        descriptor["rpcUrls"] = json!([format!("{prefix}/{}", row.0)]);
        rejection = None;
        a.pending = Some((key, row));
        book.0.insert(owner.into(), a);
        Ok(descriptor)
    }
    .await;
    if let Some(h) = rejection {
        book.close(context.principal_id(), &h.id);
        drop(book);
        let reason = Some("Declined by wallet".into());
        let input = WalletApprovalRejectRequest { reason };
        let actor = WALLET_METAMASK_CAPSULE_ID;
        let reject =
            reject_wallet_approval_request(&state, &context, &h.wallet, &h.id, input, actor);
        if !reject.await.status().is_success() {
            return Err(StatusCode::CONFLICT);
        }
    }
    match result {
        Ok(reply) => Ok(([(CACHE_CONTROL, "no-store")], Json(reply)).into_response()),
        Err(err) => match err.downcast_ref::<Deny>() {
            Some(deny) => Ok((
                StatusCode::CONFLICT,
                [(CACHE_CONTROL, "no-store")],
                Json(json!({"code": deny.code()})),
            )
                .into_response()),
            None => Err(StatusCode::CONFLICT),
        },
    }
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
        ("eth_sendRawTransaction", [Value::String(raw)]) => {
            broadcast(&state, &key, digest.into(), chain, raw)
                .await
                .map_err(|_| denied)?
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

async fn broadcast(
    state: &GatewayState,
    key: &str,
    digest: [u8; 32],
    chain: u64,
    raw: &str,
) -> anyhow::Result<Value> {
    let bridge = &state.browser_internet.bridge;
    let generation = hex::encode(digest);
    let h = bridge.lock().await.armed(&generation).context("Unarmed")?;
    h.check(state).await?;
    // Only the durable Sending writer consumes the handoff. Drop both locks before broadcast.
    let (network, hash, fence) = {
        let mut book = bridge.lock().await;
        book.prune();
        let context = h.wallet.verified_context();
        let owner = context.principal_id();
        let a = book.0.get(owner).context("Cancelled")?;
        ensure!(a.handoff.as_ref().is_some_and(|live| Arc::ptr_eq(live, &h)));
        let binding = a.armed.as_ref().context("Unarmed")?;
        let origin = format!("{} {}", binding.extension_origin, binding.bridge_origin);
        ensure!(key.starts_with(&format!("{origin}/chain/")));
        let rows = records(&state.data_dir, owner, None)?;
        ensure!(rows.get(key).is_some_and(|row| row.1 == digest));
        let fence = bridge_internet(state).await?;
        // The bridge registration can outlive the session that released this transaction.
        let data = home_launch_auth_data_dir(&state.data_dir);
        let grant = auth::load_active_session_grant(&data, context.session_id(), now_ts())?;
        ensure!(
            grant.principal_id == owner
                && grant.grant_id == context.grant_id()
                && Some(grant.proof_binding_id.as_str()) == context.proof_binding_id()
        );
        let signer = auth::load_principal_for_proof_binding(&data, &grant.proof_binding_id)?;
        ensure!(signer.principal_id == owner);
        auth::ensure_proof_binding_not_revoked(&signer)?;
        let (network, hash) = h.sending(state, chain, raw, binding).await?;
        book.0.remove(owner);
        (network, hash, fence)
    };
    let request = json!({"op":"broadcast_transaction","network":network,"signed_transaction":raw});
    let send = fence.scope(wallet_chain_provider_data(state, request));
    let result = timeout(Duration::from_secs(20), send).await?;
    let receipt = result.ok().context("Broadcast")?;
    h.forwarded(state, &hash, &receipt).await?;
    Ok(json!(hash))
}

// Only named fields cross to the typed provider. The listener supplies the network.
fn chain_request(
    chain: u64,
    method: &str,
    p: &[Value],
) -> Option<(BrowserProviderResourceCall, &'static str)> {
    let network = browser_chain_namespace_network(&format!("eip155:{chain}"))?;
    let (op, field, mut args) = match method {
        "eth_blockNumber" if p.is_empty() => ("block_number", "block_number_hex", json!({})),
        "eth_gasPrice" if p.is_empty() => ("gas_price", "gas_price", json!({})),
        "eth_maxPriorityFeePerGas" if p.is_empty() => {
            ("max_priority_fee_per_gas", "result", json!({}))
        }
        "eth_getBlockByNumber" => block_by_number(p)?,
        "eth_feeHistory" => fee_history(p)?,
        "eth_getLogs" if p.len() == 1 => ("logs", "logs", json!({"filter": p[0]})),
        "eth_getTransactionByHash" => hash_read(p, "transaction", "transaction")?,
        "eth_getTransactionReceipt" => hash_read(p, "receipt", "receipt")?,
        "eth_getBalance" => address_read(p, "balance", "balance_hex")?,
        "eth_getCode" => address_read(p, "code", "code")?,
        "eth_getTransactionCount" => address_read(p, "transaction_count", "nonce")?,
        "eth_estimateGas" => estimate_gas(p)?,
        "eth_call" => contract_call(p)?,
        _ => return None,
    };
    args["network"] = json!(network);
    let uri = format!("elastos://chain/{network}/{op}");
    let call = browser_provider_resource_call("chain", op, uri, args).ok()?;
    Some((call, field))
}

fn hex_quantity(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => {
            let raw = value.strip_prefix("0x")?;
            if raw.is_empty() || !raw.chars().all(|ch| ch.is_ascii_hexdigit()) {
                return None;
            }
            Some(value.clone())
        }
        Value::Number(value) => value.as_u64().map(|value| format!("0x{value:x}")),
        _ => None,
    }
}

fn tx_text<'a>(tx: &'a Value, key: &str, null_is_absent: bool) -> Option<Option<&'a str>> {
    match tx.get(key) {
        None => Some(None),
        Some(Value::Null) if null_is_absent => Some(None),
        Some(Value::String(text)) => Some(Some(text)),
        Some(_) => None,
    }
}

fn call_payload(tx: &Value) -> Option<Option<String>> {
    let data = tx_text(tx, "data", false)?;
    let input = tx_text(tx, "input", false)?;
    match (data, input) {
        (Some(data), Some(input)) if data != input => None,
        (Some(data), _) => Some(Some(data.to_string())),
        (None, Some(input)) => Some(Some(input.to_string())),
        (None, None) => Some(None),
    }
}

fn block_by_number(p: &[Value]) -> Option<(&'static str, &'static str, Value)> {
    if p.len() != 2 {
        return None;
    }
    let block = p[0].as_str()?;
    let full = p[1].as_bool()?;
    Some((
        "block_by_number",
        "result",
        json!({"block": block, "full": full}),
    ))
}

fn fee_history(p: &[Value]) -> Option<(&'static str, &'static str, Value)> {
    if p.is_empty() || p.len() > 3 {
        return None;
    }
    let block_count = hex_quantity(&p[0])?;
    let newest_block = match p.get(1) {
        None => "latest",
        Some(Value::String(text)) => text.as_str(),
        Some(_) => return None,
    };
    let reward_percentiles = match p.get(2) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| value.as_f64().filter(|item| item.is_finite()))
            .collect::<Option<Vec<_>>>()?,
        Some(_) => return None,
    };
    Some((
        "fee_history",
        "history",
        json!({
            "block_count": block_count,
            "newest_block": newest_block,
            "reward_percentiles": reward_percentiles,
        }),
    ))
}

fn hash_read(
    p: &[Value],
    op: &'static str,
    field: &'static str,
) -> Option<(&'static str, &'static str, Value)> {
    if p.len() != 1 {
        return None;
    }
    Some((op, field, json!({"hash": p[0].as_str()?})))
}

fn address_read(
    p: &[Value],
    op: &'static str,
    field: &'static str,
) -> Option<(&'static str, &'static str, Value)> {
    if p.is_empty() || p.len() > 2 {
        return None;
    }
    let mut args = json!({"address": p[0].as_str()?});
    if let Some(block) = p.get(1) {
        args["block"] = json!(block.as_str()?);
    }
    Some((op, field, args))
}

fn estimate_gas(p: &[Value]) -> Option<(&'static str, &'static str, Value)> {
    if p.is_empty() || p.len() > 2 {
        return None;
    }
    // The provider estimates at latest and has no block field. Any other tag
    // would be dropped, so it is refused here.
    if let Some(block) = p.get(1) {
        if block.as_str() != Some("latest") {
            return None;
        }
    }
    let tx = &p[0];
    let mut args = json!({"to": tx.get("to")?.as_str()?});
    if let Some(from) = tx_text(tx, "from", true)? {
        args["from"] = json!(from);
    }
    if let Some(value) = tx_text(tx, "value", true)? {
        args["value"] = json!(value);
    }
    if let Some(data) = call_payload(tx)? {
        args["data"] = json!(data);
    }
    Some(("estimate_gas", "gas_limit", args))
}

fn contract_call(p: &[Value]) -> Option<(&'static str, &'static str, Value)> {
    if p.is_empty() || p.len() > 2 {
        return None;
    }
    let tx = &p[0];
    let data = call_payload(tx)?.unwrap_or_else(|| "0x".to_string());
    let mut args = json!({"to": tx.get("to")?.as_str()?, "data": data});
    if let Some(block) = p.get(1) {
        args["block"] = json!(block.as_str()?);
    }
    Some(("contract_call", "result", args))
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
