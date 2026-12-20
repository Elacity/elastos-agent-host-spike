//! Signed provider messages over a single, explicitly mapped HTTPS origin.
use super::*;
use crate::crypto::{self, encode_signing_key_did};
use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::SigningKey;
use peer_wire::reply_wait;
use reqwest::StatusCode;
use serde_json::{json, Value};
use web_gateway_policy::{build_pinned_gateway_client, AllowlistEntry};

const REQUEST: &str = "elastos.carrier.web-gateway.request/v1";
const RESPONSE: &str = "elastos.carrier.web-gateway.response/v1";
const TTL: u64 = 60;
const SKEW: u64 = 30;

fn reply_bound(service: &str, op: &str, request: &Value, transfer: &str) -> (bool, usize) {
    let (whole, limit) = peer_wire::reply_bound(service, op, request, transfer == "json");
    (
        whole,
        limit.unwrap_or(CARRIER_PROVIDER_REPLY_MAX_BYTES) as usize,
    )
}

fn reply_wire(limit: usize) -> usize {
    limit.div_ceil(3) * 4 + CARRIER_PEER_ENVELOPE_BYTES as usize
}

fn envelope_limit(domain: &str) -> usize {
    if domain == RESPONSE {
        reply_wire(CARRIER_WHOLE_CONTENT_REPLY_MAX_BYTES as usize)
    } else {
        WIRE
    }
}

// Room for base64 and signed metadata around one peer line.
const WIRE: usize = 2 * CARRIER_PEER_REQUEST_MAX_BYTES as usize;

fn now() -> Result<u64> {
    Ok(std::time::UNIX_EPOCH.elapsed()?.as_secs())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    sender_did: String,
    target_did: String,
    nonce: [u8; 16],
    issued_at: u64,
    expires_at: u64,
    service: String,
    op: String,
    body: String,
}

struct LimitedBody<'a>(&'a mut Vec<u8>, usize);
impl std::io::Write for LimitedBody<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(std::io::Error::other("Reply too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Payload {
    fn open(bytes: &[u8], sender: &str, target: &str) -> Result<(Self, CarrierMessage)> {
        let p = Payload::verify(bytes, REQUEST, sender, target)?;
        let body = Engine::decode(&STANDARD, &p.body)?;
        anyhow::ensure!(
            body.len() as u64 <= CARRIER_PEER_REQUEST_MAX_BYTES,
            "Request too large"
        );
        let msg: CarrierMessage = serde_json::from_slice(&body)?;
        anyhow::ensure!(
            msg.op == "provider_invoke"
                && msg.data["target"] == p.service
                && msg.data["operation"] == p.op,
            "Wrong operation"
        );
        Ok((p, msg))
    }

    fn reply(mut self, key: &SigningKey, data: &Value, answer: &Value) -> Result<Vec<u8>> {
        std::mem::swap(&mut self.sender_did, &mut self.target_did);
        // The reply has its own freshness window, bound to the request nonce.
        self.issued_at = now()?;
        self.expires_at = self.issued_at + TTL;
        let (_, limit) = reply_bound(
            &self.service,
            &self.op,
            &data["request"],
            data["transfer"].as_str().unwrap_or("json"),
        );
        let mut body = Vec::new();
        serde_json::to_writer(LimitedBody(&mut body, limit), answer).context("Reply too large")?;
        self.body = STANDARD.encode(body);
        self.sign(key, RESPONSE)
    }

    fn sign(&self, key: &SigningKey, domain: &str) -> Result<Vec<u8>> {
        let payload = serde_json::to_value(self)?;
        let (signature, signer_did) =
            crypto::domain_separated_sign(key, domain, &serde_json::to_vec(&payload)?);
        let signed = json!({"payload":payload,"signature":signature,"signer_did":signer_did});
        let bytes = serde_json::to_vec(&signed)?;
        anyhow::ensure!(bytes.len() <= envelope_limit(domain), "Message too large");
        Ok(bytes)
    }

    fn verify(bytes: &[u8], domain: &str, sender: &str, target: &str) -> Result<Self> {
        anyhow::ensure!(bytes.len() <= envelope_limit(domain), "Message too large");
        let (mut envelope, _) =
            crypto::verify_signed_json_envelope_against_dids(bytes, domain, &[sender.into()])?;
        let p: Self = serde_json::from_value(envelope["payload"].take())?;
        anyhow::ensure!(
            p.sender_did == sender && p.target_did == target,
            "Wrong message identity"
        );
        let time = now()?;
        anyhow::ensure!(
            p.issued_at <= time.saturating_add(SKEW)
                && time < p.expires_at
                && matches!(p.expires_at.checked_sub(p.issued_at), Some(1..=TTL)),
            "Invalid message lifetime"
        );
        Ok(p)
    }

    async fn answer(&self, response: reqwest::Response, bound: (bool, usize)) -> Result<Value> {
        self.answer_with_budget(response, bound, &CARRIER_REPLY_BUDGET)
            .await
    }

    async fn answer_with_budget(
        &self,
        mut response: reqwest::Response,
        (whole, limit): (bool, usize),
        budget_source: &tokio::sync::Semaphore,
    ) -> Result<Value> {
        anyhow::ensure!(response.status() == StatusCode::OK, "Request refused");
        // Whole files hold the shared content slots. Other replies pay for each received byte.
        let mut budget = budget_source.try_acquire_many(0)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            anyhow::ensure!(
                chunk.len() <= reply_wire(limit) - bytes.len(),
                "Reply too large"
            );
            if !whole {
                budget.merge(
                    budget_source
                        .try_acquire_many(chunk.len() as u32)
                        .context("Reply memory limit reached")?,
                );
            }
            bytes.extend_from_slice(&chunk);
        }
        let p = Self::verify(&bytes, RESPONSE, &self.target_did, &self.sender_did)?;
        anyhow::ensure!(
            p.nonce == self.nonce && p.service == self.service && p.op == self.op,
            "Unrelated reply"
        );
        let body = STANDARD.decode(p.body)?;
        anyhow::ensure!(body.len() <= limit, "Reply too large");
        carrier_provider_invoke_result(serde_json::from_slice(&body)?)
    }
}

pub(crate) struct WebGatewayClient {
    key: SigningKey,
    pub(super) routes: HashMap<String, Arc<AllowlistEntry>>,
    #[cfg(test)]
    ca: Option<String>,
}

impl WebGatewayClient {
    pub(super) fn load(dir: &Path, key: &SigningKey) -> Result<Option<Arc<Self>>> {
        let mut routes = HashMap::new();
        for entry in web_gateway_policy::load_from_data_dir(dir)? {
            let entry = Arc::new(entry);
            for peer in &entry.peer_dids {
                let old = routes.insert(peer.clone(), entry.clone());
                anyhow::ensure!(old.is_none(), "A peer has more than one gateway.");
            }
        }
        routes.remove(&encode_signing_key_did(key));
        let gateway = Self {
            key: key.clone(),
            routes,
            #[cfg(test)]
            ca: std::fs::read_to_string(dir.join("gateway-test-ca.pem")).ok(),
        };
        Ok((!gateway.routes.is_empty()).then(|| Arc::new(gateway)))
    }

    pub(super) async fn post(
        &self,
        entry: &AllowlistEntry,
        peer: String,
        wait: Option<Duration>,
        invocation: &ProviderInvocation,
        request: Value,
    ) -> Result<Value> {
        // The caller may cancel earlier, including during slot admission or DNS.
        let call = self.exchange(entry, peer, invocation, request);
        match wait {
            Some(wait) => tokio::time::timeout(wait, call).await?,
            None => call.await,
        }
    }

    async fn exchange(
        &self,
        entry: &AllowlistEntry,
        peer: String,
        invocation: &ProviderInvocation,
        request: Value,
    ) -> Result<Value> {
        // Use only the configured pins, address and port, even for a direct call.
        let entry = self
            .routes
            .get(&peer)
            .filter(|approved| approved.origin == entry.origin)
            .context("Destination is not approved")?;
        let bound = reply_bound(
            &invocation.target,
            &invocation.op,
            &request,
            invocation.transfer.as_str(),
        );
        let body = carrier_provider_invoke_line(invocation, request)?;
        // Acquire the per-peer slot before the global content slot, as on Iroh.
        let _slots = if bound.0 {
            let key = did_to_public_key(&peer).context("Invalid recipient")?;
            Some(acquire_content_reply_slots(*key.as_bytes()).await?)
        } else {
            None
        };
        #[cfg(test)]
        let ca = self.ca.as_deref();
        #[cfg(not(test))]
        let ca = None;
        let client = build_pinned_gateway_client(entry, ca).await?;
        let mut nonce = [0; 16];
        getrandom::getrandom(&mut nonce)
            .map_err(|_| anyhow::anyhow!("Cannot create message ID"))?;
        let issued_at = now()?;
        let payload = Payload {
            sender_did: encode_signing_key_did(&self.key),
            target_did: peer,
            nonce,
            issued_at,
            expires_at: issued_at + TTL,
            service: invocation.target.clone(),
            op: invocation.op.clone(),
            body: STANDARD.encode(body),
        };
        // DNS precedes POST. Connect has 5 s inside the 360 s provider or 3600 s model
        // wait. An explicit shorter caller deadline cancels the entire exchange.
        let deadline = reply_wait(&invocation.target);
        let response = client
            .post(entry.origin.clone())
            .header("content-type", "application/json")
            .timeout(deadline)
            .body(payload.sign(&self.key, REQUEST)?)
            .send()
            .await?;
        payload.answer(response, bound).await
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Recent(HashMap<String, u64>);

impl Recent {
    fn claim(&mut self, p: &Payload) -> Result<()> {
        let time = now()?;
        anyhow::ensure!(time < p.expires_at, "Invalid message lifetime");
        self.0.retain(|_, end| *end > time);
        anyhow::ensure!(self.0.len() < 4096, "Message history full");
        let key = format!("{}:{}", p.sender_did, hex::encode(p.nonce));
        anyhow::ensure!(!self.0.contains_key(&key), "Repeated message");
        self.0.insert(key, p.expires_at);
        Ok(())
    }

    fn lock_error(error: std::io::Error) -> anyhow::Error {
        let cause = if error.kind() == std::io::ErrorKind::WouldBlock {
            "History busy"
        } else {
            "Cannot lock message history"
        };
        anyhow::Error::new(error).context(cause)
    }

    fn file_options() -> std::fs::OpenOptions {
        let mut options = std::fs::File::options();
        options.truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            // A pipe must not stall the worker before the descriptor type check.
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        options
    }

    // Hold only the history lock, on a blocking worker. A stable lock file
    // serializes the read and atomic replacement even across receiver restarts.
    fn persist(dir: &Path, p: &Payload) -> Result<()> {
        let lock = Self::file_options()
            .write(true)
            .create(true)
            .open(dir.join(".gateway-history.lock"))
            .context("Cannot open message history lock")?;
        anyhow::ensure!(
            lock.metadata()?.is_file(),
            "Message history lock requires a regular file"
        );
        // The state guard is released first. Wait up to 2 s for the last
        // writer, then recheck expiry under the lock before saving the nonce.
        let _lock = crate::host_lock::FileLock::exclusive_within(lock, Duration::from_secs(2))
            .map_err(Self::lock_error)?;
        let path = dir.join("gateway-history.json");
        let mut recent = match Self::file_options().read(true).open(&path) {
            Ok(file) => {
                use std::io::Read as _;
                anyhow::ensure!(
                    file.metadata()?.is_file(),
                    "Message history requires a regular file"
                );
                let mut data = Vec::new();
                file.take(1_048_577).read_to_end(&mut data)?;
                anyhow::ensure!(data.len() <= 1_048_576, "Message history too large");
                serde_json::from_slice::<Self>(&data).context("Invalid message history")?
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(err).context("Cannot open message history"),
        };
        recent.claim(p)?;
        crate::auth::atomic_write(&path, &serde_json::to_vec(&recent)?)
    }
}

#[derive(Clone)]
pub struct Receiver {
    pub(super) handler: FileHandler,
    pub(super) gateway: Option<Arc<WebGatewayClient>>,
}

impl Receiver {
    fn check_sender(gateway: Option<&WebGatewayClient>, sender: &str) -> Result<()> {
        anyhow::ensure!(
            gateway.is_some_and(|web| web.routes.contains_key(sender)),
            "Sender is not approved"
        );
        Ok(())
    }

    /// Check the expected sender against this Home's routes before opening the message.
    pub async fn receive(&self, sender: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        let h = &self.handler;
        Self::check_sender(self.gateway.as_deref(), sender)?;
        let (key, inbox) = {
            let state = h.gossip_state.lock().await;
            anyhow::ensure!(!state.closed, "Device unavailable");
            let key = state.signing_key.clone().context("Device unavailable")?;
            (key, state.did_messages.clone())
        };
        let (mut p, msg) = Payload::open(bytes, sender, &encode_signing_key_did(&key))?;
        let registry = h.provider_registry.as_ref().and_then(Weak::upgrade);
        let registry = registry.context("Service unavailable")?;
        let source = did_to_public_key(sender).context("Invalid sender")?;
        let mut transport = CarrierTransportObservation::checked_sender_runtime_did(sender.into())?;
        transport.did_messages = Some(inbox);
        let dir = h.data_dir.clone();
        p.body.clear();
        // Claim before dispatch. A provider error may follow an effect, so
        // retrying the same signed request would risk a second delivery.
        let p = tokio::task::spawn_blocking(move || {
            Recent::persist(&dir, &p)?;
            Ok::<_, anyhow::Error>(p)
        })
        .await??;
        let call = GossipState::invoke_peer_provider(
            &h.gossip_state,
            registry,
            &h.data_dir,
            source,
            &msg.data,
            &transport,
        );
        let answer = tokio::time::timeout(reply_wait(&p.service), call).await??;
        p.reply(&key, &msg.data, &answer)
    }
}

// The configured gateway forwards HTTPS POST / to this Home's loopback port.
// Only devices mapped by this Home can submit a signed request.
pub(super) struct Listener {
    handle: axum_server::Handle<std::net::SocketAddr>,
    task: tokio::task::JoinHandle<()>,
}

pub(super) struct Prepared {
    server: axum_server::Server<std::net::SocketAddr, axum_server::tls_rustls::RustlsAcceptor>,
    client: Arc<WebGatewayClient>,
}

// An isolated test can keep its ephemeral port reserved from configuration
// through startup. Only the task starting that node can use its socket.
#[cfg(all(test, unix))]
tokio::task_local! {
    static TEST_SOCKET: std::net::TcpListener;
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.handle.shutdown();
    }
}

impl Listener {
    pub(super) async fn stop(mut self) {
        self.handle.shutdown();
        let _ = (&mut self.task).await;
    }

    pub(super) fn binding(
        dir: &Path,
        client: Option<&Arc<WebGatewayClient>>,
    ) -> Result<Option<(u16, Arc<WebGatewayClient>)>> {
        let config = crate::config_file::read(dir)?;
        let Some(port) = config
            .get("carrier")
            .and_then(|c| c.get("web_gateway_port"))
        else {
            return Ok(None);
        };
        let port = port
            .as_integer()
            .and_then(|p| u16::try_from(p).ok())
            .filter(|port| *port != 0)
            .context("Invalid gateway port")?;
        let client = client
            .context("Configure a peer before enabling delivery")?
            .clone();
        Ok(Some((port, client)))
    }

    pub(super) async fn prepare(
        dir: &Path,
        binding: Option<(u16, Arc<WebGatewayClient>)>,
    ) -> Result<Option<Prepared>> {
        let Some((port, client)) = binding else {
            return Ok(None);
        };
        let bind = || std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port));
        #[cfg(all(test, unix))]
        let bind = || {
            TEST_SOCKET
                .try_with(|socket| {
                    assert_eq!(socket.local_addr()?.port(), port);
                    socket.try_clone()
                })
                .unwrap_or_else(|_| bind())
        };
        let socket = bind().context("Cannot bind delivery port")?;
        socket.set_nonblocking(true)?;
        let tls =
            elastos_tls::load_or_create_tls_config(dir, crate::tls_provider::process_provider())
                .await
                .context("Cannot prepare delivery certificate")?;
        let server = axum_server::from_tcp_rustls(socket, tls)?;
        Ok(Some(Prepared { server, client }))
    }
}

impl Prepared {
    pub(super) fn start(self, receiver: Receiver) -> Listener {
        let app = gateway_router(self.client, move |sender, bytes| async move {
            receiver.receive(&sender, &bytes).await
        });
        let handle = axum_server::Handle::new();
        let server = self.server.handle(handle.clone());
        let task = tokio::spawn(async move {
            if server.serve(app.into_make_service()).await.is_err() {
                warn!("Device delivery stopped");
            }
        });
        Listener { handle, task }
    }
}

fn gateway_router<F, Fut>(client: Arc<WebGatewayClient>, receive: F) -> axum::Router
where
    F: FnOnce(String, axum::body::Bytes) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Vec<u8>>> + Send + 'static,
{
    #[derive(Deserialize)]
    struct Signer {
        signer_did: String,
    }
    use axum::http::StatusCode as Status;
    let slots = Arc::new(tokio::sync::Semaphore::new(4));
    axum::Router::new().route(
        "/",
        axum::routing::post(move |body: axum::body::Body| async move {
            let _slot = slots.try_acquire().map_err(|_| Status::TOO_MANY_REQUESTS)?;
            let bytes =
                tokio::time::timeout(CARRIER_PEER_LINE_WAIT, axum::body::to_bytes(body, WIRE))
                    .await
                    .map_err(|_| Status::REQUEST_TIMEOUT)?
                    .map_err(|_| Status::PAYLOAD_TOO_LARGE)?;
            let signer: Signer = serde_json::from_slice(&bytes).map_err(|_| Status::BAD_REQUEST)?;
            Receiver::check_sender(Some(&client), &signer.signer_did)
                .map_err(|_| Status::FORBIDDEN)?;
            receive(signer.signer_did, bytes)
                .await
                .map_err(|_| Status::FORBIDDEN)
        }),
    )
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_contract_rejects_modified_replies() -> Result<()> {
    use crate::carrier_contract_tests::ReplyFault;
    let (peer, did) = elastos_identity::derive_did(&[40; 32]);
    let p = delivery("sender", &did);
    let reply = p
        .clone()
        .reply(&peer, &json!({}), &json!({"ok":true,"result":1}))?;
    let bound = (false, 1024);
    let http = |bytes: Vec<u8>| reqwest::Response::from(axum::http::Response::new(bytes));
    assert_eq!(p.answer(http(reply.clone()), bound).await?, 1);
    let changed = ReplyFault::TamperedBody.change(reply.clone());
    let err = p.answer(http(changed), bound).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "Signed envelope signature verification failed"
    );
    let wrong = ReplyFault::WrongSigner.change(reply);
    let (_, signer) = crypto::verify_self_signed_json_envelope(&wrong, RESPONSE)?;
    let err = p.answer(http(wrong), bound).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("Signer DID mismatch: trusted set = [{did:?}], got {signer}")
    );
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_binds_reply_and_rejects_replays() -> Result<()> {
    let home = SigningKey::from_bytes(&[10; 32]);
    let peer = SigningKey::from_bytes(&[11; 32]);
    let issued_at = now()?;
    let mut p = Payload {
        sender_did: encode_signing_key_did(&home),
        target_did: encode_signing_key_did(&peer),
        issued_at,
        expires_at: issued_at + TTL,
        nonce: [0; 16],
        service: "echo".into(),
        op: "send".into(),
        body: STANDARD.encode(r#"{"ok":true,"result":{"a":{"b":"Home: 🔑"}}}"#),
    };
    let mut seen = Recent::default();
    seen.claim(&p)?;
    assert_eq!(seen.claim(&p).unwrap_err().to_string(), "Repeated message");
    for i in 1u128..4096 {
        p.nonce = i.to_be_bytes();
        seen.claim(&p)?;
    }
    p.nonce = [255; 16];
    let full = seen.claim(&p).unwrap_err();
    assert_eq!(full.to_string(), "Message history full");
    let mut reply = p.clone();
    std::mem::swap(&mut reply.sender_did, &mut reply.target_did);
    let http = |status: u16, bytes: Vec<u8>| {
        let response = axum::http::Response::builder().status(status);
        reqwest::Response::from(response.body(bytes).unwrap())
    };
    let bound = (false, CARRIER_PEER_REQUEST_MAX_BYTES as usize);
    let mut valid = reply.sign(&peer, RESPONSE)?;
    let answer = p.answer(http(200, valid.clone()), bound).await?;
    assert_eq!(answer["a"]["b"], "Home: 🔑");
    let mut tampered: Value = serde_json::from_slice(&valid)?;
    tampered["payload"]["body"] = json!(STANDARD.encode(r#"{"ok":true,"result":1}"#));
    let wrong = reply.sign(&home, RESPONSE)?;
    let tamper = serde_json::to_vec(&tampered)?;
    for bytes in [tamper, wrong, reply.sign(&peer, REQUEST)?] {
        assert!(p.answer(http(200, bytes), bound).await.is_err());
    }
    let identity = "Wrong message identity";
    let lifetime = "Invalid message lifetime";
    for (field, value, cause) in [
        ("nonce", json!(vec![0; 16]), "Unrelated reply"),
        ("service", json!("Echo"), "Unrelated reply"),
        ("op", json!("sends"), "Unrelated reply"),
        ("sender_did", json!(p.sender_did), identity),
        ("target_did", json!(p.target_did), identity),
        ("issued_at", json!(issued_at + 40), lifetime),
        ("expires_at", json!(issued_at), lifetime),
        ("expires_at", json!(issued_at + TTL + 1), lifetime),
    ] {
        let mut changed = serde_json::to_value(&reply)?;
        changed[field] = value;
        let altered: Payload = serde_json::from_value(changed)?;
        let response = http(200, altered.sign(&peer, RESPONSE)?);
        let err = p.answer(response, bound).await.unwrap_err();
        assert_eq!(err.to_string(), cause);
    }
    let status = p.answer(http(201, valid.clone()), bound).await.unwrap_err();
    assert_eq!(status.to_string(), "Request refused");
    valid.resize(reply_wire(bound.1) + 1, b' ');
    let large = p.answer(http(200, valid), bound).await.unwrap_err();
    assert_eq!(large.to_string(), "Reply too large");
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_refuses_unapproved_destination() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (home, local) = elastos_identity::derive_did(&[18; 32]);
    let (_, peer) = elastos_identity::derive_did(&[19; 32]);
    std::fs::write(dir.path().join("config.toml"), format!(
        "[[carrier.web_gateway.allowlist]]\norigin='https://localhost'\ngateway_did='{local}'\npeer_dids=['{local}','{peer}']"
    ))?;
    let web_gateway = WebGatewayClient::load(dir.path(), &home)?;
    assert!(!web_gateway.as_ref().unwrap().routes.contains_key(&local));
    let mut invoker = CarrierProviderInvoker::new();
    let web = web_gateway.as_ref().unwrap();
    let mut absent = (*web.routes[&peer]).clone();
    absent.origin = "https://absent.example/".parse()?;
    let invocation = ProviderInvocation {
        source: "runtime".into(),
        target: DID_MESSAGE_TARGET.into(),
        op: "deliver".into(),
        request: json!({}),
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Local,
    };
    let err = web
        .post(&absent, peer.clone(), None, &invocation, json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Destination is not approved");
    let held =
        acquire_content_reply_peer_slot(*did_to_public_key(&peer).unwrap().as_bytes()).await?;
    let fetch = ProviderInvocation {
        target: "content".into(),
        op: "fetch".into(),
        ..invocation
    };
    let wait = Some(Duration::from_millis(20));
    let call = web.post(&web.routes[&peer], peer.clone(), wait, &fetch, json!({}));
    let cancelled = tokio::time::timeout(Duration::from_secs(2), call)
        .await?
        .unwrap_err();
    assert!(cancelled.is::<tokio::time::error::Elapsed>());
    drop(held);
    invoker.web_gateway = web_gateway;
    let registry = ProviderRegistry::new();
    registry.set_carrier_invoker(Arc::new(invoker)).await;
    let err = send_did_message(&registry, &peer, b"x").await.unwrap_err();
    assert!(matches!(err, ProviderError::Unavailable(s) if s == "service_provider_unreachable"));
    Ok(())
}

#[cfg(test)]
fn delivery(sender: &str, target: &str) -> Payload {
    let issued_at = now().unwrap();
    Payload {
        sender_did: sender.into(), target_did: target.into(), nonce: [1; 16],
        issued_at, expires_at: issued_at + TTL,
        service: DID_MESSAGE_TARGET.into(), op: "deliver".into(),
        body: STANDARD.encode(json!({"op":"provider_invoke","target":DID_MESSAGE_TARGET,
            "operation":"deliver","source":"runtime","transfer":"json",
            "request":{"op":"deliver","body":"eA==","_runtime_invocation":{
                "schema":"elastos.provider.invocation/v1","source":"runtime","target":DID_MESSAGE_TARGET,
                "op":"deliver","capability":"provider:runtime->did-message:deliver",
                "transfer":"json","transport":"carrier-provider-plane","carrier":null}}}).to_string()),
    }
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_skew() -> Result<()> {
    let (_, local) = elastos_identity::derive_did(&[13; 32]);
    let (key, peer) = elastos_identity::derive_did(&[14; 32]);
    let mut p = delivery(&peer, &local);
    p.issued_at += 30;
    p.expires_at += 30;
    Payload::verify(&p.sign(&key, REQUEST)?, REQUEST, &peer, &local)?;
    for delta in [0, 1] {
        p.expires_at = p.issued_at - delta;
        let err = Payload::verify(&p.sign(&key, REQUEST)?, REQUEST, &peer, &local)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Invalid message lifetime");
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_long_reply() -> Result<()> {
    let (_, local) = elastos_identity::derive_did(&[13; 32]);
    let (key, peer) = elastos_identity::derive_did(&[14; 32]);
    let mut p = delivery(&peer, &local);
    p.service = "content".into();
    p.op = "fetch".into();
    p.body = STANDARD.encode(json!({"ok":true,"result":"x".repeat(2*1024*1024)}).to_string());
    let http = axum::http::Response::new(p.sign(&key, RESPONSE)?);
    std::mem::swap(&mut p.sender_did, &mut p.target_did);
    let result = p
        .answer(
            http.into(),
            reply_bound(&p.service, &p.op, &json!({}), "json"),
        )
        .await?;
    assert_eq!(result.as_str().unwrap().len(), 2 * 1024 * 1024);
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_restarts_and_stops() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (key, did) = elastos_identity::derive_did(&[15; 32]);
    let (peer, sender) = elastos_identity::derive_did(&[16; 32]);
    let registry = Arc::new(ProviderRegistry::new());
    std::fs::write(dir.path().join("config.toml"), format!(
        "[[carrier.web_gateway.allowlist]]\norigin='https://localhost'\ngateway_did='{did}'\npeer_dids=['{sender}']"
    ))?;
    let start = || {
        start_isolated_carrier_node_with_registry(
            &key,
            &did,
            dir.path().into(),
            Some(Arc::downgrade(&registry)),
        )
    };
    let node = start().await?;
    let receiver = node.web_receiver.clone();
    let mut p = delivery(&sender, &did);
    for field in ["op", "target", "operation"] {
        let mut msg: Value = serde_json::from_slice(&STANDARD.decode(&p.body)?)?;
        msg[field] = json!("other");
        let mut bad = p.clone();
        bad.body = STANDARD.encode(msg.to_string());
        let err = receiver
            .receive(&sender, &bad.sign(&peer, REQUEST)?)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "Wrong operation");
    }
    let bytes = p.sign(&peer, REQUEST)?;
    receiver.receive(&sender, &bytes).await?;
    node.shutdown().await;
    let restarted = start().await?;
    let repeated = restarted.web_receiver.receive(&sender, &bytes).await;
    restarted.shutdown().await;
    assert_eq!(repeated.unwrap_err().to_string(), "Repeated message");
    p.nonce[0] += 1;
    let closed = receiver.receive(&sender, &p.sign(&peer, REQUEST)?).await;
    assert_eq!(closed.unwrap_err().to_string(), "Device unavailable");
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_runtime_https() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (key, did) = elastos_identity::derive_did(&[20; 32]);
    let (peer, sender) = elastos_identity::derive_did(&[21; 32]);
    let socket = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = socket.local_addr()?.port();
    std::fs::write(dir.path().join("config.toml"), format!(
        "[carrier]\nweb_gateway_port={port}\n[[carrier.web_gateway.allowlist]]\norigin='https://localhost:{port}'\ngateway_did='{did}'\npeer_dids=['{sender}']"
    ))?;
    let registry = Arc::new(ProviderRegistry::new());
    let node = TEST_SOCKET
        .scope(
            socket,
            start_isolated_carrier_node_with_registry(
                &key,
                &did,
                dir.path().into(),
                Some(Arc::downgrade(&registry)),
            ),
        )
        .await?;
    let ca = std::fs::read_to_string(dir.path().join("ca.pem")).expect("runtime TLS receiver");
    let client = build_pinned_gateway_client(
        &node.web_gateway.as_ref().unwrap().routes[&sender],
        Some(&ca),
    )
    .await?;
    let post = |bytes| {
        client
            .post(format!("https://127.0.0.1:{port}"))
            .body(bytes)
            .send()
    };
    let p = delivery(&sender, &did);
    let bytes = p.sign(&peer, REQUEST)?;
    let response = post(bytes.clone()).await?;
    p.answer(response, (false, CARRIER_PROVIDER_REPLY_MAX_BYTES as usize))
        .await?;
    assert_eq!(post(bytes).await?.status(), StatusCode::FORBIDDEN);
    let (unlisted, other) = elastos_identity::derive_did(&[22; 32]);
    assert_eq!(
        post(delivery(&other, &did).sign(&unlisted, REQUEST)?)
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(vec![0; WIRE + 1]).await?.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        node.gossip_state
            .lock()
            .await
            .did_messages
            .lock()
            .unwrap()
            .len(),
        1
    );
    let mut second = p.clone();
    second.nonce[0] = 2;
    let mut third = p.clone();
    third.nonce[0] = 3;
    let (left, right) = tokio::join!(
        post(second.sign(&peer, REQUEST)?),
        post(third.sign(&peer, REQUEST)?)
    );
    let bound = (false, CARRIER_PROVIDER_REPLY_MAX_BYTES as usize);
    second.answer(left?, bound).await?;
    third.answer(right?, bound).await?;
    let inbox = node.gossip_state.lock().await.did_messages.clone();
    assert_eq!(inbox.lock().unwrap().len(), 3);
    node.shutdown().await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err());
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn web_gateway_history_reopens() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let p = delivery("sender", "target");
    Recent::persist(dir.path(), &p)?;
    assert_eq!(
        Recent::persist(dir.path(), &p).unwrap_err().to_string(),
        "Repeated message"
    );
    let path = dir.path().join("gateway-history.json");
    let saved = std::fs::read(&path)?;
    let lock = std::fs::File::open(dir.path().join(".gateway-history.lock"))?;
    lock.lock()?;
    assert_eq!(
        Recent::persist(dir.path(), &p).unwrap_err().to_string(),
        "History busy"
    );
    assert_eq!(std::fs::read(&path)?, saved);
    lock.unlock()?;
    for (data, cause) in [
        (vec![b' '; 1_048_577], "Message history too large"),
        (vec![b'{'], "Invalid message history"),
    ] {
        std::fs::write(&path, &data)?;
        assert_eq!(
            Recent::persist(dir.path(), &p).unwrap_err().to_string(),
            cause
        );
        assert_eq!(std::fs::read(&path)?, data);
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_http_admission() -> Result<()> {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt as _;
    let dir = tempfile::tempdir()?;
    assert!(Listener::binding(dir.path(), None)?.is_none());
    for port in ["0", "65536", "-1", "'443'", "443"] {
        std::fs::write(
            dir.path().join("config.toml"),
            format!("[carrier]\nweb_gateway_port={port}"),
        )?;
        let err = Listener::binding(dir.path(), None).err().unwrap();
        assert_eq!(
            err.to_string(),
            if port == "443" {
                "Configure a peer before enabling delivery"
            } else {
                "Invalid gateway port"
            }
        );
    }
    let (key, local) = elastos_identity::derive_did(&[23; 32]);
    let (peer, sender) = elastos_identity::derive_did(&[24; 32]);
    std::fs::write(dir.path().join("config.toml"),format!(
        "[[carrier.web_gateway.allowlist]]\norigin='https://example.org'\ngateway_did='{local}'\npeer_dids=['{sender}']"
    ))?;
    let client = WebGatewayClient::load(dir.path(), &key)?.unwrap();
    Receiver::check_sender(Some(&client), &sender)?;
    for candidate in [
        sender.to_uppercase(),
        sender.replacen("did", "Did", 1),
        format!("{sender}?"),
        format!("{sender}#"),
        String::new(),
        ".".into(),
        "..".into(),
        "::1".into(),
        "peerDids".into(),
        "peers".into(),
    ] {
        assert_eq!(
            Receiver::check_sender(Some(&client), &candidate)
                .unwrap_err()
                .to_string(),
            "Sender is not approved"
        );
    }
    assert_eq!(
        Receiver::check_sender(None, &sender)
            .unwrap_err()
            .to_string(),
        "Sender is not approved"
    );
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let ready = gate.clone();
    let app = gateway_router(client, move |sender, bytes| async move {
        let (_, msg) = Payload::open(&bytes, &sender, &local)?;
        ready.add_permits(1);
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok(serde_json::to_vec(&msg)?)
    });
    let post = |bytes: Vec<u8>| {
        app.clone()
            .oneshot(Request::post("/").body(Body::from(bytes)).unwrap())
    };
    let p = delivery(&sender, &encode_signing_key_did(&key));
    let valid = p.sign(&peer, REQUEST)?;
    assert_eq!(
        post(vec![0; WIRE + 1]).await?.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(post(vec![]).await?.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        post(delivery(&p.target_did, &p.target_did).sign(&key, REQUEST)?)
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let stalled = futures_lite::stream::pending::<std::io::Result<Vec<u8>>>();
    let stalled = Request::post("/").body(Body::from_stream(stalled))?;
    let result =
        tokio::time::timeout(Duration::from_secs(3), app.clone().oneshot(stalled)).await??;
    assert_eq!(result.status(), StatusCode::REQUEST_TIMEOUT);
    let mut calls = tokio::task::JoinSet::new();
    for _ in 0..4 {
        calls.spawn(post(valid.clone()));
    }
    let _ready = tokio::time::timeout(Duration::from_secs(5), gate.acquire_many(4)).await??;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), post(valid))
            .await??
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    calls.shutdown().await;
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_provider_delivery() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (key, local) = elastos_identity::derive_did(&[27; 32]);
    let (peer, sender) = elastos_identity::derive_did(&[28; 32]);
    let mut p = delivery(&sender, &local);
    let bytes = p.sign(&peer, REQUEST)?;
    let (mut accepted, msg) = Payload::open(&bytes, &sender, &local)?;
    for field in ["op", "target", "operation"] {
        let mut bad: Value = serde_json::from_slice(&STANDARD.decode(&p.body)?)?;
        bad[field] = json!("other");
        let body = STANDARD.encode(bad.to_string());
        let signed = Payload { body, ..p.clone() }.sign(&peer, REQUEST)?;
        let err = Payload::open(&signed, &sender, &local).err().unwrap();
        assert_eq!(err.to_string(), "Wrong operation");
    }
    Recent::persist(dir.path(), &accepted)?;
    let mut observation = CarrierTransportObservation::checked_sender_runtime_did(sender)?;
    let inbox = Arc::new(std::sync::Mutex::new(Vec::new()));
    observation.did_messages = Some(inbox.clone());
    let reply = carrier_provider_invoke_registry(
        &Arc::new(ProviderRegistry::new()),
        &msg.data,
        &observation,
        CarrierProviderCaller::Peer {
            data_dir: dir.path(),
            network: None,
        },
        None,
    )
    .await?;
    assert_eq!(inbox.lock().unwrap().len(), 1);
    assert_eq!(
        Recent::persist(dir.path(), &accepted)
            .unwrap_err()
            .to_string(),
        "Repeated message"
    );
    accepted.expires_at = now()? - 1;
    accepted.issued_at = accepted.expires_at - TTL;
    let signed = accepted.reply(&key, &msg.data, &reply)?;
    let http = axum::http::Response::new(signed);
    let result = p
        .answer(
            http.into(),
            reply_bound(&p.service, &p.op, &json!({}), "json"),
        )
        .await?;
    assert_eq!(result["status"], "ok");
    assert_eq!(reply_wait("model").as_secs(), 3600);
    assert_eq!(reply_wait("content"), carrier_provider_response_timeout());
    for transfer in ["json", "stream"] {
        assert_eq!(
            reply_bound("content", "fetch", &json!({}), transfer),
            (true, CARRIER_WHOLE_CONTENT_REPLY_MAX_BYTES as usize)
        );
        assert_eq!(
            reply_bound("content", "fetch", &json!({"whole_max_bytes":42}), transfer),
            (true, whole_content_reply_bound(42) as usize)
        );
    }
    let max = CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES as usize;
    let bounded = json!({"request":{"bounded_read":true}});
    let oversized = json!("a".repeat(max - 1));
    let error = p.clone().reply(&key, &bounded, &oversized).unwrap_err();
    assert_eq!(error.to_string(), "Reply too large");
    let response = axum::http::Response::new(p.clone().reply(&key, &msg.data, &oversized)?);
    let error = p.answer(response.into(), (false, max)).await.unwrap_err();
    assert_eq!(error.to_string(), "Reply too large");
    p.body = STANDARD.encode(vec![0; CARRIER_PEER_REQUEST_MAX_BYTES as usize + 1]);
    let error = Payload::open(&p.sign(&peer, REQUEST)?, &p.sender_did, &local)
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "Request too large");
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_concurrent_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let lock = std::fs::File::create(dir.path().join(".gateway-history.lock"))?;
    lock.lock()?;
    let (peer, sender) = elastos_identity::derive_did(&[25; 32]);
    let (_, local) = elastos_identity::derive_did(&[26; 32]);
    let ready = Arc::new(tokio::sync::Semaphore::new(0));
    let mut calls = tokio::task::JoinSet::new();
    for id in [1, 2] {
        let mut p = delivery(&sender, &local);
        p.nonce[0] = id;
        let (verified, _) = Payload::open(&p.sign(&peer, REQUEST)?, &sender, &local)?;
        let path = dir.path().to_owned();
        let entered = ready.clone();
        calls.spawn_blocking(move || {
            entered.add_permits(1);
            Recent::persist(&path, &verified)
        });
    }
    // Both workers enter while the previous writer still owns the lock.
    // Release after 100 ms, inside their 2 s deadline and the 5 s test wait.
    let _both = tokio::time::timeout(Duration::from_secs(5), ready.acquire_many(2)).await??;
    tokio::time::sleep(Duration::from_millis(100)).await;
    lock.unlock()?;
    for _ in 0..2 {
        calls.join_next().await.unwrap()??;
    }
    let history: Recent =
        serde_json::from_slice(&std::fs::read(dir.path().join("gateway-history.json"))?)?;
    assert_eq!(history.0.len(), 2);
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn web_gateway_history_refuses_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("gateway-history.json");
    let target = dir.path().join("Home: 🔑");
    std::fs::write(&target, b"{}")?;
    std::os::unix::fs::symlink(&target, &path)?;
    let p = delivery("sender", "target");
    let err = Recent::persist(dir.path(), &p).unwrap_err();
    assert_eq!(err.to_string(), "Cannot open message history");
    assert!(path.is_symlink());
    assert_eq!(std::fs::read(&target)?, b"{}");
    std::fs::remove_file(&path)?;
    std::fs::rename(target, &path)?;
    Recent::persist(dir.path(), &p)?;
    assert_eq!(
        Recent::persist(dir.path(), &p).unwrap_err().to_string(),
        "Repeated message"
    );
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn web_gateway_history_requires_regular_files() -> Result<()> {
    use nix::fcntl::{fcntl, FcntlArg};
    let dir = tempfile::tempdir()?;
    let lock = dir.path().join(".gateway-history.lock");
    let path = dir.path().join("gateway-history.json");
    let p = delivery("sender", "target");
    let regular = Recent::file_options()
        .write(true)
        .create_new(true)
        .open(&lock)?;
    assert_ne!(fcntl(&regular, FcntlArg::F_GETFL)? & libc::O_NONBLOCK, 0);
    drop(regular);
    std::fs::remove_file(&lock)?;
    nix::unistd::mkfifo(
        &lock,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )?;
    // Keep a reader present so a write-only open succeeds and exercises the type check.
    let _reader = Recent::file_options().read(true).open(&lock)?;
    let err = Recent::persist(dir.path(), &p).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Message history lock requires a regular file"
    );
    assert!(!path.exists());
    std::fs::rename(lock, &path)?;
    let err = Recent::persist(dir.path(), &p).unwrap_err();
    assert_eq!(err.to_string(), "Message history requires a regular file");
    std::fs::remove_file(&path)?;
    Recent::persist(dir.path(), &p)
}

#[cfg(all(test, unix))]
#[test]
fn web_gateway_private_history_lock() -> Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".gateway-history.lock");
    let p = delivery("sender", "target");
    let failure = Recent::lock_error(std::io::ErrorKind::PermissionDenied.into());
    assert_eq!(failure.to_string(), "Cannot lock message history");
    let target = dir.path().join("other");
    std::fs::write(&target, "keep")?;
    symlink(&target, &path)?;
    let denied = Recent::persist(dir.path(), &p).unwrap_err();
    assert_eq!(denied.to_string(), "Cannot open message history lock");
    assert_eq!(std::fs::read(&target)?, b"keep");
    assert!(!dir.path().join("gateway-history.json").exists());
    std::fs::remove_file(&path)?;
    Recent::persist(dir.path(), &p)?;
    assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_admits_only_mapped_senders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (key, did) = elastos_identity::derive_did(&[33; 32]);
    let (peer, sender) = elastos_identity::derive_did(&[34; 32]);
    let (_, other) = elastos_identity::derive_did(&[35; 32]);
    let registry = Arc::new(ProviderRegistry::new());
    let signed = delivery(&sender, &did).sign(&peer, REQUEST)?;
    for configured in [false, true] {
        if configured {
            std::fs::write(dir.path().join("config.toml"), format!(
                "[[carrier.web_gateway.allowlist]]\norigin='https://localhost'\ngateway_did='{did}'\npeer_dids=['{other}']"
            ))?;
        }
        let node = start_isolated_carrier_node_with_registry(
            &key,
            &did,
            dir.path().into(),
            Some(Arc::downgrade(&registry)),
        )
        .await?;
        let result = node.web_receiver.receive(&sender, &signed).await;
        let inbox = node.gossip_state.lock().await.did_messages.clone();
        node.shutdown().await;
        assert_eq!(result.unwrap_err().to_string(), "Sender is not approved");
        assert!(inbox.lock().unwrap().is_empty());
        assert!(!dir.path().join(".gateway-history.lock").exists());
        assert!(!dir.path().join("gateway-history.json").exists());
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn web_gateway_prepares_before_relay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (key, did) = elastos_identity::derive_did(&[36; 32]);
    let (_, sender) = elastos_identity::derive_did(&[37; 32]);
    // An invalid relay role is a sentinel. Reaching it first violates startup order.
    let socket = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = socket.local_addr()?.port();
    std::fs::write(dir.path().join("config.toml"), format!(
        "carrier_relay_bind_addr='127.0.0.1:0'\n[carrier]\nweb_gateway_port={port}\n[[carrier.web_gateway.allowlist]]\norigin='https://localhost'\ngateway_did='{did}'\npeer_dids=['{sender}']"
    ))?;
    let start = || start_isolated_carrier_node_with_registry(&key, &did, dir.path().into(), None);
    let occupied = start().await.err().unwrap();
    assert_eq!(occupied.to_string(), "Cannot bind delivery port");
    assert_eq!(
        occupied.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::AddrInUse
    );
    assert!(!dir.path().join("ca.pem").exists());
    std::fs::create_dir(dir.path().join("ca.pem"))?;
    std::fs::write(dir.path().join("ca.key"), b"")?;
    let result = TEST_SOCKET.scope(socket, start()).await;
    assert_eq!(
        result.err().unwrap().to_string(),
        "Cannot prepare delivery certificate"
    );
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn web_gateway_reply_budget() -> Result<()> {
    let (key, local) = elastos_identity::derive_did(&[38; 32]);
    let (_, sender) = elastos_identity::derive_did(&[39; 32]);
    let p = delivery(&sender, &local);
    let answer = json!({"ok":true,"result":"Name: 🔑"});
    let signed = p.clone().reply(&key, &json!({}), &answer)?;
    let response = || reqwest::Response::from(axum::http::Response::new(signed.clone()));
    let limit = signed.len();
    let budget = tokio::sync::Semaphore::new(limit - 1);
    let bound = (false, limit);
    let error = p
        .answer_with_budget(response(), bound, &budget)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Reply memory limit reached");
    assert_eq!(budget.available_permits(), limit - 1);
    budget.add_permits(1);
    assert_eq!(
        p.answer_with_budget(response(), bound, &budget).await?,
        answer["result"]
    );
    assert_eq!(budget.available_permits(), limit);
    Ok(())
}
