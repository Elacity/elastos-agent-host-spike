//! Runtime-owned hosted effects for the confined model provider on macOS and Linux.
//! The provider names an offer and effect; Runtime selects the destination,
//! checks current owner authority, and adds the stored credential.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elastos_runtime::provider::ProviderBridge;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

use super::model_provider_config::{
    load_hosted_validate_fixtures, load_model_provider_operator_offers, read_hosted_egress_grants,
    read_hosted_job_bindings, read_hosted_secret, write_hosted_egress_grants,
    write_hosted_job_bindings,
};
use super::model_provider_egress_decision::{
    self, chat_url_for_offer, configuration_id_with_fixture_ca, configuration_identity,
    offer_run_matches, ActiveDecision, ConnectionScope, EgressScope,
};

#[derive(Clone, Copy)]
pub(crate) enum ValidationEndpoint {
    OpenRouterKey,
    OpenRouterModels,
    VeniceAccess,
    VeniceModels,
}

impl ValidationEndpoint {
    fn grant_binding(self) -> (&'static str, &'static str) {
        match self {
            // Same effect as Venice's key check: the connection policy already
            // names validate_access, so approved connections stay approved.
            Self::OpenRouterKey => ("validation:openrouter", "validate_access"),
            Self::OpenRouterModels => ("validation:openrouter", "validate_models"),
            Self::VeniceAccess => ("validation:venice", "validate_access"),
            Self::VeniceModels => ("validation:venice", "validate_models"),
        }
    }

    fn provider(self) -> &'static str {
        match self {
            Self::OpenRouterKey | Self::OpenRouterModels => "OpenRouter",
            Self::VeniceAccess | Self::VeniceModels => "Venice",
        }
    }
}

const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 68;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_TIMEOUT: Duration = Duration::from_secs(3605);
const MAX_JOB_BINDINGS: usize = 4096;
const MAX_GRANTS: usize = 1024;
const MAX_JOB_BINDINGS_BYTES: usize = 4 * 1024 * 1024;
const JOB_BINDING_LIFETIME_MS: u64 = 2 * 60 * 60 * 1000;
const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/key";
const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models?output_modalities=all";
const OPENROUTER_CHAT_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
const OPENROUTER_DECISIONS_URL: &str = "https://openrouter.ai/api/alpha/decisions";
const VENICE_ACCESS_URL: &str = "https://api.venice.ai/api/v1/api_keys/rate_limits";
const VENICE_MODELS_URL: &str = "https://api.venice.ai/api/v1/models?type=text";
const VENICE_CHAT_URL: &str = "https://api.venice.ai/api/v1/chat/completions";

#[derive(Clone, Copy, PartialEq, Eq)]
enum DestinationClass {
    Fixture,
    Public,
}
type JobCreateKey = (String, String, String);
static JOB_CREATES: OnceLock<Mutex<HashSet<JobCreateKey>>> = OnceLock::new();
static EGRESS_GRANTS: OnceLock<Mutex<()>> = OnceLock::new();
use super::hosted_egress_admission::admission_gate;
#[cfg(test)]
use super::hosted_egress_admission::begin_hosted_end;
use super::hosted_limits::{spend, SpendRefusal};
use crate::carrier_www as www;

struct JobCreateReservation(JobCreateKey);

impl Drop for JobCreateReservation {
    fn drop(&mut self) {
        job_creates().remove(&self.0);
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JobBindingsFile {
    schema: String,
    bindings: Vec<JobBinding>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JobBinding {
    offer_id: String,
    run_id: String,
    request_id: String,
    // None means create may have reached upstream, but Runtime has no result.
    // Keep that state across restart so an identical request cannot dispatch twice.
    #[serde(default)]
    job_id: Option<String>,
    backend_id: String,
    recorded_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GrantFile {
    schema: String,
    grants: Vec<EgressGrant>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EgressGrant {
    decision_id: String,
    offer_id: String,
    effect: String,
    method: String,
    url: String,
    configuration_id: String,
    recipient: String,
    payer: String,
    owner_proof_binding_id: String,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    expires_at_ms: u64,
    active: bool,
}

#[derive(Debug, Clone)]
struct EffectRequest {
    offer_id: String,
    effect: String,
    run_id: String,
    request_id: String,
    job_id: Option<String>,
    method: reqwest::Method,
    body: Vec<u8>,
}

struct Destination {
    url: Url,
    grant_url: String,
    credential: Option<String>,
    job_backend_id: Option<String>,
    provider: String,
    configuration_id: String,
    fixture_ca_pem: Option<String>,
}

#[cfg(test)]
pub(crate) async fn fetch_validation(
    data_dir: &Path,
    endpoint: ValidationEndpoint,
    api_key: &str,
    owner_proof_binding_id: &str,
) -> anyhow::Result<(reqwest::StatusCode, Vec<u8>)> {
    tokio::time::timeout(
        Duration::from_secs(20),
        fetch_validation_inner(data_dir, endpoint, api_key, owner_proof_binding_id, None),
    )
    .await?
}

#[cfg(not(test))]
pub(crate) async fn fetch_validation_for_connection(
    data_dir: &Path,
    endpoint: ValidationEndpoint,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: &str,
) -> anyhow::Result<(reqwest::StatusCode, Vec<u8>)> {
    tokio::time::timeout(
        Duration::from_secs(20),
        fetch_validation_inner(
            data_dir,
            endpoint,
            api_key,
            owner_proof_binding_id,
            Some(connection_id),
        ),
    )
    .await?
}

async fn fetch_validation_inner(
    data_dir: &Path,
    endpoint: ValidationEndpoint,
    api_key: &str,
    owner_proof_binding_id: &str,
    connection_id: Option<&str>,
) -> anyhow::Result<(reqwest::StatusCode, Vec<u8>)> {
    if api_key.trim().is_empty() || api_key.len() > 8192 {
        anyhow::bail!("hosted validation key unavailable");
    }
    let fixtures = load_hosted_validate_fixtures(data_dir)?;
    let raw = match endpoint {
        ValidationEndpoint::OpenRouterKey => match fixtures.as_ref() {
            Some(value) => value
                .openrouter_key_url
                .as_ref()
                .map(|url| url.as_str())
                .ok_or_else(|| anyhow::anyhow!("hosted validation destination unavailable"))?,
            None => OPENROUTER_KEY_URL,
        },
        ValidationEndpoint::OpenRouterModels => fixtures
            .as_ref()
            .map(|value| value.openrouter_models_url.as_str())
            .unwrap_or(OPENROUTER_MODELS_URL),
        ValidationEndpoint::VeniceAccess => fixtures
            .as_ref()
            .map(|value| value.venice_rate_limits_url.as_str())
            .unwrap_or(VENICE_ACCESS_URL),
        ValidationEndpoint::VeniceModels => fixtures
            .as_ref()
            .map(|value| value.venice_models_url.as_str())
            .unwrap_or(VENICE_MODELS_URL),
    };
    let url = Url::parse(raw)?;
    let fixture_ca_pem = if url.scheme() == "https" && url.host_str() == Some("127.0.0.1") {
        fixtures
            .as_ref()
            .and_then(|value| value.loopback_ca_pem.clone())
    } else {
        None
    };
    let destination = Destination {
        url,
        grant_url: raw.to_string(),
        credential: Some(api_key.to_string()),
        job_backend_id: None,
        provider: endpoint.provider().to_string(),
        configuration_id: configuration_id_with_fixture_ca(
            hex::encode(Sha256::digest(serde_json::to_vec(&(
                raw,
                api_key,
                endpoint.grant_binding(),
            ))?)),
            fixture_ca_pem.as_deref(),
        ),
        fixture_ca_pem,
    };
    anyhow::ensure!(
        fixture_destination_allowed(data_dir, &destination.url, &destination.grant_url)?
            || public_validation_destination_allowed(endpoint, &destination),
        "hosted validation destination unavailable"
    );
    www::check_allowed(data_dir, &destination.url)?;
    let (validation_offer_id, effect) = endpoint.grant_binding();
    let offer_id = connection_id.unwrap_or(validation_offer_id);
    let scope = egress_scope(offer_id, effect, "GET", &destination)?;
    if active_decision(data_dir, &scope, &destination, Some(owner_proof_binding_id)).is_err() {
        let _decision = model_provider_egress_decision::transition_gate(data_dir)
            .lock_owned()
            .await;
        www::check_allowed(data_dir, &destination.url)?;
        request_decision(data_dir, &scope, &destination, Some(owner_proof_binding_id))?;
        anyhow::bail!("hosted egress requires an Inbox decision");
    }
    create_grant_after_decision(
        data_dir,
        offer_id,
        effect,
        "GET",
        &destination,
        Some(owner_proof_binding_id),
        None,
    )?;
    let gate = admission_gate(data_dir, offer_id);
    let admission = gate.lock.read().await;
    let url = &destination.url;
    let cancelled = www::cancelled(data_dir, url, gate.changed.subscribe());
    tokio::pin!(cancelled);
    let admitted = || {
        anyhow::ensure!(
            gate.ending.load(Ordering::Acquire) == 0,
            "hosted access is ending"
        );
        current_grant_for(
            data_dir,
            offer_id,
            effect,
            "GET",
            &destination,
            Some(owner_proof_binding_id),
            None,
        )
    };
    let resolve = pinned_client(
        data_dir,
        &destination.url,
        &destination.grant_url,
        destination.fixture_ca_pem.as_deref(),
    );
    let client = www::client(data_dir, url, admitted, resolve, &mut cancelled).await?;
    let send = client
        .get(destination.url.clone())
        .bearer_auth(api_key)
        .send();
    #[cfg(test)]
    let send = tests::send_or_fixture(send);
    tokio::pin!(send);
    let mut monitor = tokio::time::interval(Duration::from_millis(250));
    let mut response = loop {
        tokio::select! {
            biased;
            error = &mut cancelled => return Err(error),
            result = &mut send => break result?,
            _ = monitor.tick() => current_grant_for(
                data_dir, offer_id, effect, "GET", &destination,
                Some(owner_proof_binding_id), None,
            )?,
        }
    };
    drop(admission);
    if response.status().is_redirection() {
        anyhow::bail!("hosted validation redirect denied");
    }
    let status = response.status();
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            error = &mut cancelled => return Err(error),
            result = response.chunk() => result?,
            _ = monitor.tick() => {
                current_grant_for(
                    data_dir, offer_id, effect, "GET", &destination,
                    Some(owner_proof_binding_id), None,
                )?;
                continue;
            }
        };
        let Some(chunk) = chunk else { break };
        current_grant_for(
            data_dir,
            offer_id,
            effect,
            "GET",
            &destination,
            Some(owner_proof_binding_id),
            None,
        )?;
        www::check_allowed(data_dir, url)?;
        if bytes.len().saturating_add(chunk.len()) > MAX_BODY {
            anyhow::bail!("hosted validation response too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    current_grant_for(
        data_dir,
        offer_id,
        effect,
        "GET",
        &destination,
        Some(owner_proof_binding_id),
        None,
    )?;
    www::check_allowed(data_dir, url)?;
    Ok((status, bytes))
}

// The accept loop owns this record. A saved path alone cannot tell System
// whether the listener and the confined child are still there.
struct LiveBroker {
    bridge: Arc<ProviderBridge>,
    identity: (u32, u64),
    socket: PathBuf,
    file_id: (u64, u64),
    paid: PaidRuns,
}

/// What System can say about the way out for online models.
enum Broker {
    Live(std::sync::Weak<LiveBroker>),
    /// This computer gives the model provider no closed box, so it never started.
    NoBox,
}

static BROKERS: LazyLock<Mutex<HashMap<PathBuf, Broker>>> = LazyLock::new(Mutex::default);

fn set_broker(home: &Path, broker: Broker) {
    let key = crate::auth_state_files::home_key(home);
    let mut brokers = BROKERS.lock().unwrap_or_else(|e| e.into_inner());
    brokers.retain(|_, broker| !matches!(broker, Broker::Live(live) if live.strong_count() == 0));
    brokers.insert(key, broker);
}

/// Why no online model can be used on this Home now, or `Ok`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BrokerMissing {
    NoBox,
    NotRunning,
}

pub(super) fn broker_state(home: &Path) -> Result<(), BrokerMissing> {
    let key = crate::auth_state_files::home_key(home);
    let brokers = BROKERS.lock().unwrap_or_else(|e| e.into_inner());
    let broker = match brokers.get(&key) {
        Some(Broker::NoBox) => return Err(BrokerMissing::NoBox),
        Some(Broker::Live(broker)) => broker.upgrade(),
        None => None,
    };
    drop(brokers);
    let ready = broker.is_some_and(|broker| {
        broker.bridge.confined_model_identity() == Some(broker.identity)
            && std::fs::symlink_metadata(&broker.socket).is_ok_and(|file| {
                file.file_type().is_socket() && (file.dev(), file.ino()) == broker.file_id
            })
    });
    ready.then_some(()).ok_or(BrokerMissing::NotRunning)
}

/// Runtime refused to start the model provider. `reason` is that refusal. Only
/// a computer without what the box is made of is remembered as one: then the
/// answer is `true`, and another start would be refused as well.
pub fn provider_refused(home: &Path, reason: &str) -> bool {
    let no_box = [
        "linux confinement refused",
        "landlock install refused",
        "seccomp install refused",
        "confinement unavailable on this OS",
        "this operating system has no confinement",
        "the child is not confined",
    ];
    let refused = no_box.iter().any(|part| reason.contains(part));
    if refused {
        set_broker(home, Broker::NoBox);
    }
    refused
}

/// Runs whose one paid request Home has sent. The provider sends each run once.
/// A second request for the same run would be paid twice, so it is refused.
#[derive(Default)]
struct PaidRuns(Mutex<HashSet<JobCreateKey>>);

impl PaidRuns {
    fn first(&self, request: &EffectRequest, live: impl Fn(&JobCreateKey) -> bool) -> bool {
        let mut runs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        runs.retain(live);
        runs.insert((
            request.offer_id.clone(),
            request.run_id.clone(),
            request.request_id.clone(),
        ))
    }
}

pub fn start(
    listener: UnixListener,
    bridge: Arc<ProviderBridge>,
    data_dir: PathBuf,
) -> io::Result<()> {
    let identity = bridge
        .confined_model_identity()
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "model identity changed"))?;
    let socket = listener
        .local_addr()?
        .as_pathname()
        .ok_or_else(|| io::Error::other("hosted socket unavailable"))?
        .to_owned();
    let file = std::fs::symlink_metadata(&socket)?;
    let broker = Arc::new(LiveBroker {
        bridge,
        identity,
        socket,
        file_id: (file.dev(), file.ino()),
        paid: PaidRuns::default(),
    });
    set_broker(&data_dir, Broker::Live(Arc::downgrade(&broker)));
    tokio::spawn(async move {
        let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut monitor = tokio::time::interval(Duration::from_secs(1));
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                    let broker = broker.clone();
                    let data_dir = data_dir.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        let _ = tokio::time::timeout(
                            STREAM_TIMEOUT,
                            handle(stream, &broker.bridge, identity, &broker.paid, &data_dir),
                        ).await;
                    });
                }
                _ = monitor.tick() => {
                    if broker.bridge.confined_model_identity() != Some(identity) {
                        break;
                    }
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        drop(broker);
    });
    Ok(())
}

fn model_client_matches(peer: u32, identity: (u32, u64), current: Option<(u32, u64)>) -> bool {
    peer == connection_opener(identity.0) && current == Some(identity)
}

/// The process that opens the model provider's connections. The Linux box lets
/// the provider open none, so there Runtime does it and hands each one over.
fn connection_opener(provider: u32) -> u32 {
    if cfg!(target_os = "linux") {
        std::process::id()
    } else {
        provider
    }
}

async fn handle(
    mut stream: UnixStream,
    bridge: &ProviderBridge,
    identity: (u32, u64),
    paid: &PaidRuns,
    data_dir: &Path,
) -> io::Result<()> {
    if !model_client_matches(
        peer_pid(&stream)?,
        identity,
        bridge.confined_model_identity(),
    ) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrong model client",
        ));
    }
    let request = match tokio::time::timeout(REQUEST_TIMEOUT, read_request(&mut stream)).await {
        Ok(Ok(request)) => request,
        _ => return deny(&mut stream).await,
    };
    let destination = match resolve_effect(data_dir, &request) {
        Ok(destination) => destination,
        Err(_) => return deny(&mut stream).await,
    };
    if !bridge.confined_model_effect_matches(
        &request.offer_id,
        &request.run_id,
        &request.request_id,
        &request.effect,
        &request.body,
    ) {
        return deny(&mut stream).await;
    }
    if !fixture_destination_allowed(data_dir, &destination.url, &destination.grant_url)
        .unwrap_or(false)
        && !public_effect_destination_allowed(&request, &destination)
    {
        return deny(&mut stream).await;
    }
    let run_still_ours = || {
        bridge.confined_model_identity() == Some(identity)
            && bridge.confined_model_run_matches(
                &request.offer_id,
                &request.run_id,
                &request.request_id,
            )
    };
    let effect = handle_effect(
        stream,
        data_dir,
        &request,
        &destination,
        run_still_ours,
        async |stream| {
            let live =
                |run: &JobCreateKey| bridge.confined_model_run_matches(&run.0, &run.1, &run.2);
            if let Err(state) = admit_cost(data_dir, &request, paid, live) {
                return deny_access(stream, state).await;
            }
            forward(stream, data_dir, &request, &destination, run_still_ours).await
        },
    );
    // The provider ends a run at its own limit. This one holds outside its box.
    tokio::time::timeout(effect_time_limit(data_dir, &request.offer_id), effect)
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

/// Whether Home may pay for this request: the first one of its run, and within
/// what the owner allows this connection in a day. A job is created once by its
/// own record.
fn admit_cost(
    data_dir: &Path,
    request: &EffectRequest,
    paid: &PaidRuns,
    live: impl Fn(&JobCreateKey) -> bool,
) -> Result<(), Option<&'static str>> {
    match request.effect.as_str() {
        "text" | "responses" | "decisions" if !paid.first(request, &live) => return Err(None),
        "text" | "responses" | "decisions" | "job_create" => {}
        _ => return Ok(()),
    }
    spend(data_dir, &request.offer_id).map_err(|refusal| match refusal {
        SpendRefusal::UsedUp => Some("limit"),
        SpendRefusal::Unreadable => None,
    })
}

/// How long one request of this offer may take, with room for its last bytes.
fn effect_time_limit(data_dir: &Path, offer_id: &str) -> Duration {
    let offers = load_model_provider_operator_offers(data_dir).unwrap_or_default();
    offers
        .iter()
        .find(|offer| offer["id"] == offer_id)
        .and_then(|offer| offer["policy"]["runtime_ms_limit"].as_u64())
        .map_or(STREAM_TIMEOUT, |limit| {
            STREAM_TIMEOUT.min(Duration::from_millis(limit) + Duration::from_secs(5))
        })
}

/// Apply the Inbox and stream checks to an authenticated effect.
async fn handle_effect(
    mut stream: UnixStream,
    data_dir: &Path,
    request: &EffectRequest,
    destination: &Destination,
    run_still_ours: impl Fn() -> bool,
    outbound: impl AsyncFnOnce(&mut UnixStream) -> io::Result<()>,
) -> io::Result<()> {
    let scope = match egress_scope(
        &request.offer_id,
        &request.effect,
        request.method.as_str(),
        destination,
    ) {
        Ok(scope) => scope,
        Err(_) => return deny(&mut stream).await,
    };
    let allowed = || www::check_allowed(data_dir, &destination.url).is_ok();
    if !allowed() {
        return deny_access(&mut stream, Some("www")).await;
    }
    if active_decision(data_dir, &scope, destination, None).is_err() {
        let _decision = model_provider_egress_decision::transition_gate(data_dir)
            .lock_owned()
            .await;
        if !allowed() {
            return deny_access(&mut stream, Some("www")).await;
        }
        let prior = refusal_state(data_dir, &scope, destination).ok().flatten();
        let requested = request_decision(data_dir, &scope, destination, None);
        let state = if prior == Some("ended") && requested.is_ok() {
            Some("ended")
        } else if requested.is_ok() {
            Some("pending")
        } else if prior == Some("denied") {
            Some("denied")
        } else {
            None
        };
        return deny_access(&mut stream, state).await;
    }
    let _grant = RequestGrant::hold(data_dir, request, destination);
    if create_grant_after_decision(
        data_dir,
        &request.offer_id,
        &request.effect,
        request.method.as_str(),
        destination,
        None,
        Some((&request.run_id, &request.request_id)),
    )
    .is_err()
        || current_grant(data_dir, request, destination).is_err()
    {
        return deny(&mut stream).await;
    }
    let result = drive_forward(outbound(&mut stream), run_still_ours, || {
        allowed() && current_grant(data_dir, request, destination).is_ok()
    })
    .await;
    if result.is_err() {
        let _ = stream.shutdown().await;
    }
    result
}

/// Runs one admitted hosted request until it finishes or loses authority.
/// When the grant ends, `forward` gets a short grace to write the End line
/// itself; then it is dropped with the upstream response and any pending
/// write, even when the provider has stopped reading. A cut chunk gets no
/// End line appended.
async fn drive_forward(
    outbound: impl Future<Output = io::Result<()>>,
    run_still_ours: impl Fn() -> bool,
    still_granted: impl Fn() -> bool,
) -> io::Result<()> {
    tokio::pin!(outbound);
    let mut monitor = tokio::time::interval(AUTHORITY_CHECK_INTERVAL);
    loop {
        tokio::select! {
            result = &mut outbound => return result,
            _ = monitor.tick() => {
                if !run_still_ours() {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "hosted authority ended"));
                }
                if !still_granted() {
                    return match tokio::time::timeout(ENDED_REQUEST_GRACE, outbound.as_mut()).await {
                        Ok(result) => result,
                        Err(_) => Err(io::Error::new(io::ErrorKind::PermissionDenied, "hosted access ended")),
                    };
                }
            }
        }
    }
}

async fn read_request(stream: &mut UnixStream) -> io::Result<EffectRequest> {
    let mut header = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while !header.ends_with(b"\r\n\r\n") {
        if header.len() >= MAX_HEADERS {
            return Err(invalid_request());
        }
        stream.read_exact(&mut byte).await?;
        header.push(byte[0]);
    }
    let header = std::str::from_utf8(&header).map_err(|_| invalid_request())?;
    let mut lines = header.split("\r\n");
    let method = match lines.next() {
        Some("POST /v1/hosted-effect HTTP/1.1") => reqwest::Method::POST,
        Some("GET /v1/hosted-effect HTTP/1.1") => reqwest::Method::GET,
        _ => return Err(invalid_request()),
    };
    let mut fields = BTreeMap::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').ok_or_else(invalid_request)?;
        let name = name.to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "host"
                | "accept"
                | "accept-encoding"
                | "user-agent"
                | "content-type"
                | "content-length"
                | "x-elastos-offer-id"
                | "x-elastos-effect"
                | "x-elastos-run-id"
                | "x-elastos-request-id"
                | "x-elastos-job-id"
        ) || fields.insert(name, value.trim().to_string()).is_some()
        {
            return Err(invalid_request());
        }
    }
    if fields.get("host").map(String::as_str) != Some("runtime.invalid") {
        return Err(invalid_request());
    }
    let length = fields
        .get("content-length")
        .map(|value| value.parse::<usize>().map_err(|_| invalid_request()))
        .transpose()?
        .unwrap_or(0);
    if length > MAX_BODY || (method == reqwest::Method::GET && length != 0) {
        return Err(invalid_request());
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    let field = |name: &str| -> io::Result<String> {
        let value = fields.get(name).ok_or_else(invalid_request)?;
        if value.is_empty()
            || value.len() > 256
            || !value.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(invalid_request());
        }
        Ok(value.clone())
    };
    let effect = field("x-elastos-effect")?;
    if !matches!(
        effect.as_str(),
        "text" | "responses" | "decisions" | "job_create" | "job_status" | "job_cancel"
    ) || (method == reqwest::Method::GET) != (effect == "job_status")
    {
        return Err(invalid_request());
    }
    if method == reqwest::Method::POST
        && serde_json::from_slice::<serde_json::Value>(&body).is_err()
    {
        return Err(invalid_request());
    }
    let job_id = fields.get("x-elastos-job-id").cloned();
    if effect == "job_status" && !job_id.as_deref().is_some_and(valid_job_id) {
        return Err(invalid_request());
    }
    Ok(EffectRequest {
        offer_id: field("x-elastos-offer-id")?,
        effect,
        run_id: field("x-elastos-run-id")?,
        request_id: field("x-elastos-request-id")?,
        job_id,
        method,
        body,
    })
}

fn resolve_effect(data_dir: &Path, request: &EffectRequest) -> anyhow::Result<Destination> {
    elastos_model_contract::validate_run_id(&request.run_id)
        .map_err(|_| anyhow::anyhow!("invalid hosted run binding"))?;
    let offers = load_model_provider_operator_offers(data_dir)?;
    let offer = offers
        .iter()
        .find(|offer| offer["id"] == request.offer_id && offer["enabled"] != false)
        .ok_or_else(|| anyhow::anyhow!("hosted offer unavailable"))?;
    let adapter = &offer["adapter"];
    let fixtures = load_hosted_validate_fixtures(data_dir)?;
    let (raw_url, credential, job_backend_id) = match request.effect.as_str() {
        "text" | "responses" | "decisions" => {
            let kind = adapter["kind"].as_str().unwrap_or_default();
            if !offer_run_matches(request.effect.as_str(), kind) {
                anyhow::bail!("hosted effect differs from offer");
            }
            let body: serde_json::Value = serde_json::from_slice(&request.body)?;
            if body["model"] != adapter["model"] {
                anyhow::bail!("hosted model differs from offer");
            }
            if request.effect == "text" || request.effect == "responses" {
                let limit = offer["policy"]["inline_output_bytes_limit"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("hosted output policy unavailable"))?;
                let field = if request.effect == "text" {
                    "max_tokens"
                } else {
                    "max_output_tokens"
                };
                if body[field].as_u64() != Some((limit / 4).max(1)) {
                    anyhow::bail!("hosted output cap differs from offer");
                }
            }
            let url = chat_url_for_offer(adapter, fixtures.as_ref())?;
            (url, read_hosted_secret(data_dir, &request.offer_id)?, None)
        }
        "job_create" | "job_status" | "job_cancel" => {
            if !offer_run_matches(
                request.effect.as_str(),
                adapter["kind"].as_str().unwrap_or_default(),
            ) {
                anyhow::bail!("job effect differs from offer");
            }
            if request.effect == "job_create" {
                let body: serde_json::Value = serde_json::from_slice(&request.body)?;
                if body["offer_id"] != request.offer_id || body["request_id"] != request.request_id
                {
                    anyhow::bail!("job request binding differs from offer");
                }
            }
            let field = match request.effect.as_str() {
                "job_create" => "create_url",
                "job_status" => "status_url",
                _ => "cancel_url",
            };
            let url = adapter[field]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("job URL unavailable"))?
                .to_string();
            let credential = super::model_provider_config::job_bearer(data_dir, offer)?;
            let routes = ["create_url", "status_url", "cancel_url"]
                .map(|field| adapter[field].as_str())
                .into_iter()
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| anyhow::anyhow!("job routes unavailable"))?;
            // A credential rotation can select a different upstream account
            // even when all three URLs stay the same.
            let backend_id = hex::encode(Sha256::digest(serde_json::to_vec(&(
                routes,
                credential.as_deref(),
            ))?));
            (url, credential, Some(backend_id))
        }
        _ => anyhow::bail!("effect unavailable"),
    };
    let grant_url = raw_url.clone();
    let mut url = Url::parse(&raw_url)?;
    if matches!(request.effect.as_str(), "job_status" | "job_cancel")
        && url.query_pairs().any(|(key, _)| key == "job_id")
    {
        anyhow::bail!("job URL contains a fixed job id");
    }
    if request.effect == "job_status" {
        let job_id = request
            .job_id
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("job id unavailable"))?;
        url.query_pairs_mut().append_pair("job_id", job_id);
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        anyhow::bail!("hosted URL contains forbidden authority");
    }
    let provider = adapter["hosted"]["backend_provider_label"]
        .as_str()
        .filter(|label| !label.is_empty())
        .unwrap_or("Hosted model")
        .to_string();
    let fixture_ca_pem = if url.scheme() == "https" && url.host_str() == Some("127.0.0.1") {
        fixtures
            .as_ref()
            .and_then(|value| value.loopback_ca_pem.clone())
    } else {
        None
    };
    let configuration_id = configuration_identity(
        adapter,
        credential.as_deref(),
        &url,
        fixture_ca_pem.as_deref(),
    )?;
    Ok(Destination {
        url,
        grant_url,
        credential,
        job_backend_id,
        provider,
        configuration_id,
        fixture_ca_pem,
    })
}

fn current_grant(
    data_dir: &Path,
    request: &EffectRequest,
    destination: &Destination,
) -> anyhow::Result<()> {
    current_grant_for(
        data_dir,
        &request.offer_id,
        &request.effect,
        request.method.as_str(),
        destination,
        None,
        Some((&request.run_id, &request.request_id)),
    )?;
    if request.request_id.is_empty() || request.request_id.len() > 256 {
        anyhow::bail!("invalid hosted request binding");
    }
    Ok(())
}

fn egress_scope(
    offer_id: &str,
    effect: &str,
    method: &str,
    destination: &Destination,
) -> anyhow::Result<EgressScope> {
    let purpose = match effect {
        "validate_models" => "Load hosted model choices",
        "validate_access" => "Check hosted key access",
        "text" | "responses" => "Send an Assistant prompt",
        "decisions" => "Ask Jev for advice",
        "job_create" => "Create a hosted job",
        "job_status" => "Read a hosted job status",
        "job_cancel" => "Cancel a hosted job",
        _ => anyhow::bail!("hosted effect unavailable"),
    };
    Ok(EgressScope {
        offer_id: offer_id.to_string(),
        effect: effect.to_string(),
        method: method.to_string(),
        url: destination.grant_url.clone(),
        origin: destination.url.origin().ascii_serialization(),
        recipient: destination
            .url
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("hosted recipient unavailable"))?
            .to_string(),
        payer: "this Home".into(),
        provider: destination.provider.clone(),
        purpose: purpose.into(),
        configuration_id: destination.configuration_id.clone(),
    })
}

fn connection_scope(
    scope: &EgressScope,
    destination: &Destination,
) -> anyhow::Result<ConnectionScope> {
    let credential = destination
        .credential
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("hosted connection key unavailable"))?;
    let revision = model_provider_egress_decision::connection_revision(
        scope.provider.as_str(),
        scope.origin.as_str(),
        credential,
        destination.fixture_ca_pem.as_deref(),
    )?;
    Ok(ConnectionScope {
        version: 1,
        offer_id: scope.offer_id.clone(),
        provider: scope.provider.clone(),
        origin: scope.origin.clone(),
        revision,
    })
}

pub(crate) fn saved_connection_state(
    data_dir: &Path,
    offer_id: &str,
) -> anyhow::Result<&'static str> {
    if !super::model_provider_config::offer_uses_connection_authority(data_dir, offer_id)? {
        return model_provider_egress_decision::offer_state(data_dir, offer_id);
    }
    let (scope, connection) =
        model_provider_egress_decision::broker_text_connection(data_dir, offer_id)
            .ok_or_else(|| anyhow::anyhow!("hosted connection unavailable"))?;
    model_provider_egress_decision::connection_state(data_dir, &scope, &connection)
}

fn uses_connection_authority(
    data_dir: &Path,
    offer_id: &str,
    effect: &str,
) -> anyhow::Result<bool> {
    if !offer_id.starts_with("model:hosted-") {
        return Ok(false);
    }
    if matches!(effect, "validate_models" | "validate_access") {
        return Ok(true);
    }
    super::model_provider_config::offer_uses_connection_authority(data_dir, offer_id)
}

fn active_decision(
    data_dir: &Path,
    scope: &EgressScope,
    destination: &Destination,
    proof: Option<&str>,
) -> anyhow::Result<ActiveDecision> {
    if uses_connection_authority(data_dir, &scope.offer_id, &scope.effect)? {
        model_provider_egress_decision::active_connection(
            data_dir,
            scope,
            &connection_scope(scope, destination)?,
            proof,
        )
    } else {
        model_provider_egress_decision::active(data_dir, scope, proof)
    }
}

fn request_decision(
    data_dir: &Path,
    scope: &EgressScope,
    destination: &Destination,
    proof: Option<&str>,
) -> anyhow::Result<String> {
    if uses_connection_authority(data_dir, &scope.offer_id, &scope.effect)? {
        model_provider_egress_decision::request_connection(
            data_dir,
            scope,
            &connection_scope(scope, destination)?,
            proof,
        )
    } else {
        model_provider_egress_decision::request(data_dir, scope, proof)
    }
}

fn refusal_state(
    data_dir: &Path,
    scope: &EgressScope,
    destination: &Destination,
) -> anyhow::Result<Option<&'static str>> {
    let connection = uses_connection_authority(data_dir, &scope.offer_id, &scope.effect)?
        .then(|| connection_scope(scope, destination))
        .transpose()?;
    model_provider_egress_decision::refusal_state(data_dir, scope, connection.as_ref())
}

fn grant_file(data_dir: &Path) -> anyhow::Result<GrantFile> {
    let Some(bytes) = read_hosted_egress_grants(data_dir)? else {
        return Ok(GrantFile {
            schema: "elastos.model.egress-grants/v2".into(),
            grants: Vec::new(),
        });
    };
    let file: GrantFile = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        file.schema == "elastos.model.egress-grants/v2" && file.grants.len() <= MAX_GRANTS,
        "invalid hosted egress grants"
    );
    Ok(file)
}

fn create_grant_after_decision(
    data_dir: &Path,
    offer_id: &str,
    effect: &str,
    method: &str,
    destination: &Destination,
    current_admin_proof: Option<&str>,
    run_binding: Option<(&str, &str)>,
) -> anyhow::Result<()> {
    let scope = egress_scope(offer_id, effect, method, destination)?;
    let decision = active_decision(data_dir, &scope, destination, current_admin_proof)?;
    let _guard = EGRESS_GRANTS
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut file = grant_file(data_dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let approved = model_provider_egress_decision::approved_ids(data_dir)?;
    file.grants.retain(|grant| {
        grant.active && grant.expires_at_ms > now && approved.contains(&grant.decision_id)
    });
    if file.grants.iter().any(|grant| {
        grant.active
            && grant.decision_id == decision.id
            && grant.configuration_id == destination.configuration_id
            && grant.offer_id == offer_id
            && grant.effect == effect
            && grant.method == method
            && grant.url == destination.grant_url
            && grant.run_id.as_deref() == run_binding.map(|binding| binding.0)
            && grant.request_id.as_deref() == run_binding.map(|binding| binding.1)
    }) {
        return Ok(());
    }
    anyhow::ensure!(file.grants.len() < MAX_GRANTS, "hosted egress grants full");
    file.grants.push(EgressGrant {
        decision_id: decision.id,
        offer_id: offer_id.into(),
        effect: effect.into(),
        method: method.into(),
        url: destination.grant_url.clone(),
        configuration_id: destination.configuration_id.clone(),
        recipient: scope.recipient,
        payer: scope.payer,
        owner_proof_binding_id: decision.owner_proof_binding_id,
        run_id: run_binding.map(|binding| binding.0.to_string()),
        request_id: run_binding.map(|binding| binding.1.to_string()),
        expires_at_ms: decision.expires_at_ms,
        active: true,
    });
    write_hosted_egress_grants(data_dir, &serde_json::to_vec(&file)?)
}

/// One hosted request's use of its run-bound grant. Requests that share the
/// same grant (same route, run and request) count up; the grant is removed
/// when the last of them finishes.
#[derive(Clone, PartialEq, Eq, Hash)]
struct RequestGrantKey {
    data_dir: PathBuf,
    offer_id: String,
    effect: String,
    method: String,
    url: String,
    run_id: String,
    request_id: String,
}

static REQUEST_GRANT_USERS: LazyLock<Mutex<HashMap<RequestGrantKey, usize>>> =
    LazyLock::new(Default::default);

fn release_request_grant(key: &RequestGrantKey) -> anyhow::Result<()> {
    let _guard = EGRESS_GRANTS
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut file = grant_file(&key.data_dir)?;
    let before = file.grants.len();
    file.grants.retain(|grant| {
        !(grant.offer_id == key.offer_id
            && grant.effect == key.effect
            && grant.method == key.method
            && grant.url == key.url
            && grant.run_id.as_deref() == Some(key.run_id.as_str())
            && grant.request_id.as_deref() == Some(key.request_id.as_str()))
    });
    if file.grants.len() == before {
        return Ok(());
    }
    write_hosted_egress_grants(&key.data_dir, &serde_json::to_vec(&file)?)
}

/// Releases a request's grant on every exit path, including cancellation.
struct RequestGrant {
    key: RequestGrantKey,
}

impl RequestGrant {
    fn hold(data_dir: &Path, request: &EffectRequest, destination: &Destination) -> Self {
        let key = RequestGrantKey {
            data_dir: data_dir.to_path_buf(),
            offer_id: request.offer_id.clone(),
            effect: request.effect.clone(),
            method: request.method.as_str().to_string(),
            url: destination.grant_url.clone(),
            run_id: request.run_id.clone(),
            request_id: request.request_id.clone(),
        };
        *REQUEST_GRANT_USERS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(key.clone())
            .or_default() += 1;
        Self { key }
    }
}

impl Drop for RequestGrant {
    fn drop(&mut self) {
        // Held across the file write so a request starting now waits and
        // then creates its grant afresh.
        let mut users = REQUEST_GRANT_USERS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(count) = users.get_mut(&self.key) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            users.remove(&self.key);
            let _ = release_request_grant(&self.key);
        }
    }
}

fn current_grant_for(
    data_dir: &Path,
    offer_id: &str,
    effect: &str,
    method: &str,
    destination: &Destination,
    current_admin_proof: Option<&str>,
    run_binding: Option<(&str, &str)>,
) -> anyhow::Result<()> {
    let scope = egress_scope(offer_id, effect, method, destination)?;
    let decision = active_decision(data_dir, &scope, destination, current_admin_proof)?;
    let file = grant_file(data_dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let host = destination
        .url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("host unavailable"))?;
    let grant = file
        .grants
        .iter()
        .find(|grant| {
            grant.active
                && grant.decision_id == decision.id
                && grant.offer_id == offer_id
                && grant.effect == effect
                && grant.method == method
                && grant.url == destination.grant_url
                && grant.configuration_id == destination.configuration_id
                && grant.recipient == host
                && grant.payer == "this Home"
                && grant.owner_proof_binding_id == decision.owner_proof_binding_id
                && current_admin_proof.is_none_or(|proof| grant.owner_proof_binding_id == proof)
                && match run_binding {
                    Some((run_id, request_id)) => {
                        grant.run_id.as_deref() == Some(run_id)
                            && grant.request_id.as_deref() == Some(request_id)
                    }
                    None => grant.run_id.is_none() && grant.request_id.is_none(),
                }
                && grant.expires_at_ms > now
        })
        .ok_or_else(|| anyhow::anyhow!("hosted egress grant unavailable"))?;
    let principal =
        crate::auth::load_principal_for_proof_binding(data_dir, &grant.owner_proof_binding_id)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        crate::auth::is_admin(&principal) && principal.proof_binding.passkey.is_some(),
        "hosted egress owner unavailable"
    );
    Ok(())
}

mod jobs;
use jobs::*;

// One request per connection. Drain trailing bytes until EOF or a read error.
// Tokio waits for fresh readiness on WouldBlock.
async fn disconnected(stream: &mut UnixStream) {
    while let Ok(1..) = stream.read(&mut [0; 1024]).await {}
}

async fn forward(
    stream: &mut UnixStream,
    data_dir: &Path,
    request: &EffectRequest,
    destination: &Destination,
    run_authorized: impl Fn() -> bool,
) -> io::Result<()> {
    let backend_id = destination.job_backend_id.as_deref().unwrap_or_default();
    let _create_reservation = if request.effect == "job_create" {
        if backend_id.is_empty()
            || !run_authorized()
            || current_grant(data_dir, request, destination).is_err()
        {
            return deny(stream).await;
        }
        match recorded_job_create(data_dir, request, backend_id) {
            Ok(Some(job_id)) => return write_job_replay(stream, &job_id).await,
            Ok(None) => {}
            Err(_) => return deny(stream).await,
        }
        match reserve_job_create(data_dir, request) {
            Ok(reservation) => Some(reservation),
            Err(_) => return deny(stream).await,
        }
    } else {
        None
    };
    let url = &destination.url;
    let gate = admission_gate(data_dir, &request.offer_id);
    // Wait for an active End before the first access check.
    let admission = gate.lock.read().await;
    let cancelled = www::cancelled(data_dir, url, gate.changed.subscribe());
    tokio::pin!(cancelled);
    let authorized = || {
        anyhow::ensure!(gate.ending.load(Ordering::Acquire) == 0 && run_authorized());
        current_grant(data_dir, request, destination)?;
        if matches!(request.effect.as_str(), "job_status" | "job_cancel") {
            current_job_binding(data_dir, request, backend_id)?;
        }
        Ok(())
    };
    let resolve = async {
        drop(admission);
        let client = pinned_client(
            data_dir,
            url,
            &destination.grant_url,
            destination.fixture_ca_pem.as_deref(),
        )
        .await?;
        // End can drain during DNS. Recheck authority under the send lock.
        Ok((client, gate.lock.read().await))
    };
    let (client, admission) =
        match www::client(data_dir, url, authorized, resolve, &mut cancelled).await {
            Ok(pair) => pair,
            Err(error) => {
                let state = error.is::<www::CarrierWwwUnavailable>().then_some("www");
                return deny_access(stream, state).await;
            }
        };
    let mut outbound = client.request(request.method.clone(), url.clone());
    if let Some(credential) = destination.credential.as_deref() {
        outbound = outbound.bearer_auth(credential);
    }
    if request.method == reqwest::Method::POST {
        // Forward the same JSON meaning that Runtime checked. Duplicate keys
        // in the provider's raw body must not select a different upstream ID.
        let body: serde_json::Value = match serde_json::from_slice(&request.body) {
            Ok(body) => body,
            Err(_) => {
                drop(admission);
                return deny(stream).await;
            }
        };
        outbound = outbound
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&body).map_err(io::Error::other)?);
    }
    if request.effect == "job_create"
        && mark_job_create_attempt(data_dir, request, backend_id).is_err()
    {
        drop(admission);
        return deny(stream).await;
    }
    let sent = {
        let send = outbound.send();
        #[cfg(test)]
        let send = tests::send_or_fixture(send);
        tokio::pin!(send);
        let mut check = tokio::time::interval(AUTHORITY_CHECK_INTERVAL);
        loop {
            tokio::select! {
                biased;
                _ = disconnected(stream) => return Err(invalid_request()),
                error = &mut cancelled => {
                    if error.is::<www::CarrierWwwUnavailable>() {
                        drop(admission);
                        return deny_access(stream, Some("www")).await;
                    }
                    break None;
                }
                result = &mut send => break Some(result),
                _ = check.tick() => {
                    if !run_authorized() || current_grant(data_dir, request, destination).is_err() {
                        break None;
                    }
                }
            }
        }
    };
    drop(admission);
    let mut response = match sent {
        Some(Ok(response)) if !response.status().is_redirection() => response,
        ended => {
            // Without a connection nothing was sent. Any other end is unknown and stays recorded.
            if request.effect == "job_create" && matches!(&ended, Some(Err(e)) if e.is_connect()) {
                let _ = forget_job_create_attempt(data_dir, request);
            }
            return unavailable(stream).await;
        }
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            value
                .bytes()
                .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        })
        .unwrap_or("application/json")
        .to_string();
    if request.effect == "job_create" && status.is_success() {
        let mut body = Vec::new();
        let mut monitor = tokio::time::interval(Duration::from_millis(250));
        loop {
            let chunk = tokio::select! {
                biased;
                _ = disconnected(stream) => return Err(invalid_request()),
                error = &mut cancelled => {
                    if error.is::<www::CarrierWwwUnavailable>() {
                        return deny_access(stream, Some("www")).await;
                    }
                    return unavailable(stream).await;
                }
                _ = monitor.tick() => {
                    if !run_authorized() || current_grant(data_dir, request, destination).is_err() {
                        return unavailable(stream).await;
                    }
                    continue;
                }
                chunk = response.chunk() => chunk.map_err(io::Error::other)?,
            };
            let Some(chunk) = chunk else { break };
            if www::check_allowed(data_dir, url).is_err() {
                return deny_access(stream, Some("www")).await;
            }
            if body.len().saturating_add(chunk.len()) > MAX_BODY
                || !run_authorized()
                || current_grant(data_dir, request, destination).is_err()
            {
                return unavailable(stream).await;
            }
            body.extend_from_slice(&chunk);
        }
        if www::check_allowed(data_dir, url).is_err() {
            return deny_access(stream, Some("www")).await;
        }
        if !run_authorized()
            || current_grant(data_dir, request, destination).is_err()
            || record_job_create(data_dir, request, backend_id, &body).is_err()
        {
            return unavailable(stream).await;
        }
        write_response_head(stream, status, &content_type).await?;
        stream
            .write_all(format!("{:X}\r\n", body.len()).as_bytes())
            .await?;
        stream.write_all(&body).await?;
        stream.write_all(b"\r\n0\r\n\r\n").await?;
        return Ok(());
    }
    write_response_head(stream, status, &content_type).await?;
    // A streamed reply is forwarded in whole lines, so when hosted access ends
    // mid-reply Runtime can say so in-band on a line of its own before closing.
    // Only Runtime may write that line: upstream copies of it are dropped.
    let event_stream = content_type.starts_with("text/event-stream");
    let mut held = Vec::new();
    let mut total = 0usize;
    let mut tick = tokio::time::interval(AUTHORITY_CHECK_INTERVAL);
    let still_granted = || {
        www::check_allowed(data_dir, url)?;
        current_grant(data_dir, request, destination)
    };
    loop {
        let chunk = tokio::select! {
            biased;
            _ = disconnected(stream) => return Err(invalid_request()),
            error = &mut cancelled => {
                drop(response);
                return end_stream_for_lost_access(stream, event_stream, error).await;
            }
            _ = tick.tick() => {
                if let Err(error) = still_granted() {
                    return end_stream_for_lost_access(stream, event_stream, error).await;
                }
                continue;
            }
            chunk = response.chunk() => chunk.map_err(io::Error::other)?,
        };
        // EOF can flush a partial line and complete the response.
        if let Err(error) = still_granted() {
            return end_stream_for_lost_access(stream, event_stream, error).await;
        }
        let Some(chunk) = chunk else { break };
        total = total.saturating_add(chunk.len());
        if total > MAX_BODY {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "hosted stream ended",
            ));
        }
        let ready = if event_stream {
            held.extend_from_slice(&chunk);
            match held.iter().rposition(|byte| *byte == b'\n') {
                Some(end) => without_reserved_lines(held.drain(..=end).as_slice()),
                None => continue,
            }
        } else {
            chunk.to_vec()
        };
        write_chunk(stream, &ready).await?;
    }
    if !held.is_empty() {
        let rest = if event_stream {
            without_reserved_lines(&held)
        } else {
            held
        };
        write_chunk(stream, &rest).await?;
    }
    stream.write_all(b"0\r\n\r\n").await?;
    Ok(())
}

/// How often an admitted hosted request re-checks its authority.
const AUTHORITY_CHECK_INTERVAL: Duration = Duration::from_millis(250);

/// How long a request whose access ended may take to write the End line
/// before Runtime drops it, even when the provider has stopped reading.
const ENDED_REQUEST_GRACE: Duration = Duration::from_secs(1);

/// Runtime distinguishes an Inbox End from a Carrier www refusal.
const HOSTED_ACCESS_ENDED_LINE: &[u8] = b": elastos-hosted-access ended\n\n";
const WWW_UNAVAILABLE_LINE: &[u8] = b": elastos-hosted-access carrier_www_unavailable\n\n";

/// Runtime's reserved SSE comment prefix inside a forwarded reply.
const RESERVED_COMMENT_PREFIX: &[u8] = b": elastos-hosted-access";

/// Drops upstream SSE lines that would impersonate Runtime's End line.
/// Comment lines carry no model data, so nothing the provider reads is lost.
fn without_reserved_lines(lines: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(lines.len());
    for line in lines.split_inclusive(|byte| *byte == b'\n') {
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        if !content.starts_with(RESERVED_COMMENT_PREFIX) {
            kept.extend_from_slice(line);
        }
    }
    kept
}

/// Writes one chunk. An empty chunk would end the chunked body, so it is skipped.
async fn write_chunk(stream: &mut UnixStream, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    stream
        .write_all(format!("{:X}\r\n", bytes.len()).as_bytes())
        .await?;
    stream.write_all(bytes).await?;
    stream.write_all(b"\r\n").await
}

async fn end_stream_for_lost_access(
    stream: &mut UnixStream,
    event_stream: bool,
    error: anyhow::Error,
) -> io::Result<()> {
    if event_stream {
        let line = if error.is::<www::CarrierWwwUnavailable>() {
            WWW_UNAVAILABLE_LINE
        } else {
            HOSTED_ACCESS_ENDED_LINE
        };
        write_chunk(stream, line).await?;
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "hosted access ended",
    ))
}

async fn write_job_replay(stream: &mut UnixStream, job_id: &str) -> io::Result<()> {
    let body = serde_json::json!({"job_id": job_id}).to_string();
    write_response_head(stream, reqwest::StatusCode::OK, "application/json").await?;
    stream
        .write_all(format!("{:X}\r\n{body}\r\n0\r\n\r\n", body.len()).as_bytes())
        .await
}

async fn write_response_head(
    stream: &mut UnixStream,
    status: reqwest::StatusCode,
    content_type: &str,
) -> io::Result<()> {
    stream.write_all(format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        status.as_u16(), status.canonical_reason().unwrap_or("Response"), content_type,
    ).as_bytes()).await
}

#[cfg(test)]
tokio::task_local! { static LOOKUP_SPY: fn() -> std::task::Poll<()>; }

async fn pinned_client(
    data_dir: &Path,
    url: &Url,
    grant_url: &str,
    ca_pem: Option<&str>,
) -> io::Result<reqwest::Client> {
    let class =
        if fixture_destination_allowed(data_dir, url, grant_url).map_err(io::Error::other)? {
            DestinationClass::Fixture
        } else if public_destination_allowed(url, grant_url) && ca_pem.is_none() {
            DestinationClass::Public
        } else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "hosted destination unavailable",
            ));
        };
    let host = url.host_str().ok_or_else(invalid_request)?;
    let port = url.port_or_known_default().ok_or_else(invalid_request)?;
    #[cfg(test)]
    if let Ok(spy) = LOOKUP_SPY.try_with(|spy| *spy) {
        std::future::poll_fn(|_| spy()).await;
    }
    let addresses: Vec<SocketAddr> = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await??
    .collect();
    if !approved_destination_addresses(class, &addresses) {
        return Err(invalid_request());
    }
    let builder = if class == DestinationClass::Fixture && url.scheme() == "https" {
        let pem = ca_pem.ok_or_else(invalid_request)?;
        crate::tls_provider::reqwest_client_builder_with_ca_pem(pem)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid fixture CA"))?
    } else {
        crate::tls_provider::reqwest_client_builder()
    };
    builder
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .connect_timeout(Duration::from_secs(5))
        .timeout(STREAM_TIMEOUT)
        .build()
        .map_err(io::Error::other)
}

fn approved_destination_addresses(class: DestinationClass, addresses: &[SocketAddr]) -> bool {
    match class {
        DestinationClass::Fixture => approved_fixture_addresses(addresses),
        DestinationClass::Public => {
            !addresses.is_empty() && addresses.iter().all(|address| public_ip(address.ip()))
        }
    }
}

fn approved_fixture_addresses(addresses: &[SocketAddr]) -> bool {
    !addresses.is_empty()
        && addresses
            .iter()
            .all(|addr| addr.ip() == IpAddr::from([127, 0, 0, 1]))
}

fn public_destination_allowed(url: &Url, grant_url: &str) -> bool {
    url.as_str() == grant_url
        && matches!(
            grant_url,
            OPENROUTER_KEY_URL
                | OPENROUTER_MODELS_URL
                | OPENROUTER_CHAT_URL
                | OPENROUTER_DECISIONS_URL
                | VENICE_ACCESS_URL
                | VENICE_MODELS_URL
                | VENICE_CHAT_URL
        )
}

fn public_validation_destination_allowed(
    endpoint: ValidationEndpoint,
    destination: &Destination,
) -> bool {
    let expected = match endpoint {
        ValidationEndpoint::OpenRouterKey => OPENROUTER_KEY_URL,
        ValidationEndpoint::OpenRouterModels => OPENROUTER_MODELS_URL,
        ValidationEndpoint::VeniceAccess => VENICE_ACCESS_URL,
        ValidationEndpoint::VeniceModels => VENICE_MODELS_URL,
    };
    destination.grant_url == expected
        && public_destination_allowed(&destination.url, &destination.grant_url)
        && destination.fixture_ca_pem.is_none()
}

fn public_effect_destination_allowed(request: &EffectRequest, destination: &Destination) -> bool {
    public_effect_route_allowed(&request.effect, request.method.as_str(), destination)
}

fn public_effect_route_allowed(effect: &str, method: &str, destination: &Destination) -> bool {
    let expected = match (effect, destination.provider.as_str()) {
        ("text", "OpenRouter") => OPENROUTER_CHAT_URL,
        ("text", "Venice") => VENICE_CHAT_URL,
        ("decisions", "OpenRouter") => OPENROUTER_DECISIONS_URL,
        _ => return false,
    };
    method == "POST"
        && destination.grant_url == expected
        && public_destination_allowed(&destination.url, &destination.grant_url)
        && destination.fixture_ca_pem.is_none()
}

fn fixture_destination_allowed(
    data_dir: &Path,
    url: &Url,
    grant_url: &str,
) -> anyhow::Result<bool> {
    let fixtures = load_hosted_validate_fixtures(data_dir)?;
    Ok(fixtures.as_ref().is_some_and(|fixtures| {
        [
            Some(fixtures.openrouter_models_url.as_str()),
            fixtures.openrouter_key_url.as_ref().map(|url| url.as_str()),
            Some(fixtures.venice_rate_limits_url.as_str()),
            Some(fixtures.venice_models_url.as_str()),
            fixtures
                .openrouter_chat_url
                .as_ref()
                .map(|url| url.as_str()),
            fixtures.venice_chat_url.as_ref().map(|url| url.as_str()),
        ]
        .into_iter()
        .flatten()
        // Status adds the Runtime-bound job_id after resolving the configured
        // route. The private fixture pins that route, before the added query.
        .any(|pinned| pinned == grant_url)
    }) && matches!(url.scheme(), "http" | "https")
        && (url.host_str() == Some("127.0.0.1")
            || (url.scheme() == "http" && url.host_str() == Some("localhost"))))
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_broadcast()
                || v.is_documentation()
                || v.is_unspecified()
                || o[0] == 0
                || o[0] >= 224
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)))
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            (s[0] & 0xe000) == 0x2000
                && !v.is_multicast()
                && !v.is_unique_local()
                && !v.is_unicast_link_local()
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0x0db8))
        }
    }
}

fn valid_job_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && id.trim() == id && !id.chars().any(char::is_control)
}

#[cfg(target_os = "macos")]
fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    let mut pid: libc::pid_t = 0;
    let mut size = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut size,
        )
    };
    if status != 0 || pid <= 1 || size as usize != std::mem::size_of::<libc::pid_t>() {
        return Err(io::Error::last_os_error());
    }
    Ok(pid as u32)
}

#[cfg(target_os = "linux")]
fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    let mut credentials = std::mem::MaybeUninit::<libc::ucred>::zeroed();
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // The stream owns the descriptor and the buffer holds one complete ucred.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            credentials.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize != size_of::<libc::ucred>() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid peer credentials",
        ));
    }
    // SO_PEERCRED returned the full structure.
    let cred = unsafe { credentials.assume_init() };
    checked_peer_pid(cred.pid, cred.uid)
}

#[cfg(target_os = "linux")]
fn checked_peer_pid(pid: libc::pid_t, uid: libc::uid_t) -> io::Result<u32> {
    if pid <= 1 || uid != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid model peer",
        ));
    }
    Ok(pid as u32)
}

fn invalid_request() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid hosted effect")
}

async fn deny(stream: &mut UnixStream) -> io::Result<()> {
    stream
        .write_all(b"HTTP/1.1 403 Forbidden\r\nX-Elastos-Hosted-Access: refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await
}

async fn deny_access(stream: &mut UnixStream, state: Option<&str>) -> io::Result<()> {
    let response = match state {
        Some("www") => b"HTTP/1.1 403 Forbidden\r\nX-Elastos-Hosted-Access: refused\r\nX-Elastos-Carrier-Refusal: carrier_www_unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice(),
        Some("pending") => b"HTTP/1.1 403 Forbidden\r\nX-Elastos-Hosted-Access: pending\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice(),
        Some("denied") => b"HTTP/1.1 403 Forbidden\r\nX-Elastos-Hosted-Access: denied\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice(),
        Some("ended") => b"HTTP/1.1 403 Forbidden\r\nX-Elastos-Hosted-Access: ended\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice(),
        Some("limit") => b"HTTP/1.1 403 Forbidden\r\nX-Elastos-Hosted-Access: limit\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice(),
        _ => return deny(stream).await,
    };
    stream.write_all(response).await
}

async fn unavailable(stream: &mut UnixStream) -> io::Result<()> {
    stream
        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await
}

#[cfg(test)]
fn probe_authority() -> elastos_common::ProviderAuthority {
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../capsules/model-provider/capsule.json"
    )))
    .unwrap();
    manifest.authority.unwrap()
}

/// A stand-in for the model provider that sends one hosted request per line.
#[cfg(test)]
fn compile_hosted_probe(base: &Path) -> anyhow::Result<PathBuf> {
    let source = base.join("hosted-effect-probe.c");
    std::fs::write(
        &source,
        include_str!("../../tests/fixtures/hosted_effect_probe.c"),
    )?;
    let binary = base.join("hosted-effect-probe");
    let compiler = ["cc", "/usr/bin/clang"][usize::from(cfg!(target_os = "macos"))];
    let status = std::process::Command::new(compiler)
        .args(["-O2", "-Wall", "-Wextra", "-o"])
        .arg(&binary)
        .arg(&source)
        .status()?;
    anyhow::ensure!(status.success(), "hosted-effect probe did not compile");
    Ok(binary)
}

/// Starts that stand-in in its box, as a Home starts the real one: with its
/// sockets in the registry. Nothing serves the hosted listener yet.
#[cfg(test)]
pub(super) async fn spawn_hosted_probe(
    dir: &Arc<tempfile::TempDir>,
    heavy: &crate::test_support::HeavyTestPermit,
    registry: Option<&elastos_runtime::provider::ProviderRegistry>,
) -> (Arc<ProviderBridge>, UnixListener, String) {
    let base = dir.path().canonicalize().unwrap();
    let binary = compile_hosted_probe(&base).unwrap();
    let config = elastos_runtime::provider::bridge::ProviderConfig {
        base_path: base.to_string_lossy().into_owned(),
        extra: serde_json::json!({
            "offers": [],
            "journal_dir": base.join("providers/model-provider/journal"),
            "runtime_provider_authority": probe_authority(),
        }),
        ..Default::default()
    };
    let (bridge, sockets, vacant, config, listener) =
        crate::test_support::on_provider_runtime(ProviderBridge::spawn_confined_model(
            &crate::test_support::fixture_executable(&binary),
            config,
        ))
        .await
        .unwrap();
    let hosted = config.extra["runtime_hosted_socket"].as_str().unwrap();
    let bridge = Arc::new(bridge);
    let settling = bridge.clone();
    heavy.keep_until_released(dir.clone());
    heavy.on_release(async move {
        settling.shutdown().await.expect("test provider cleanup");
    });
    if let Some(registry) = registry {
        registry.set_local_model_sockets(sockets, vacant).await;
        bridge.register_local_model_ownership(registry).await;
        registry.set_hosted_model_socket(hosted.to_owned()).await;
    }
    (bridge, listener, hosted.to_owned())
}

#[cfg(test)]
#[path = "model_provider_egress_tests/hosted_forward.rs"]
pub(crate) mod hosted_forward;

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::api::gateway::gateway_tests::timeout_on_a_still_clock;
    use serde_json::json;

    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    #[test]
    fn retired_operator_setting_requires_inbox_for_saved_routes() {
        const CHILD: &str = "ELASTOS_TEST_RETIRED_HOSTED_OWNER";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "retired_operator_setting_requires_inbox_for_saved_routes",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("ELASTOS_HOSTED_HTTPS_OWNER_DATA_DIR", dir.path())
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "isolated retired-route control failed: {}",
                String::from_utf8_lossy(&result.stdout)
            );
            return;
        }
        let data_dir =
            PathBuf::from(std::env::var_os("ELASTOS_HOSTED_HTTPS_OWNER_DATA_DIR").unwrap());
        let saved = [
            (
                "model:openrouter",
                "text",
                OPENROUTER_CHAT_URL,
                "OpenRouter",
            ),
            ("model:venice", "text", VENICE_CHAT_URL, "Venice"),
            (
                "model:jev",
                "decisions",
                OPENROUTER_DECISIONS_URL,
                "OpenRouter",
            ),
        ];
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            &data_dir,
            saved.iter().map(|(id, effect, url, provider)| json!({
                "id":id, "operation":if *effect == "text" {"text.generate"} else {"decision.evaluate"},
                "enabled":true, "adapter":{
                    "kind":if *effect == "text" {"open_ai_compatible_text"} else {"open_router_decisions"},
                    "api_url":url, "api_key":"fixture-key", "model":"fixture/model",
                    "hosted":{"backend_provider_label":provider}
                }
            })).collect(),
        ).unwrap();
        let offers = load_model_provider_operator_offers(&data_dir).unwrap();
        for (id, effect, method, url, provider) in saved
            .into_iter()
            .map(|(id, effect, url, provider)| (id, effect, "POST", url, provider))
            .chain([
                (
                    "validation:openrouter",
                    "validate_models",
                    "GET",
                    OPENROUTER_MODELS_URL,
                    "OpenRouter",
                ),
                (
                    "validation:venice",
                    "validate_access",
                    "GET",
                    VENICE_ACCESS_URL,
                    "Venice",
                ),
                (
                    "validation:venice",
                    "validate_models",
                    "GET",
                    VENICE_MODELS_URL,
                    "Venice",
                ),
            ])
        {
            let destination = Destination {
                url: Url::parse(url).unwrap(),
                grant_url: url.into(),
                credential: Some("fixture-key".into()),
                job_backend_id: None,
                provider: provider.into(),
                configuration_id: "a".repeat(64),
                fixture_ca_pem: None,
            };
            assert!(
                current_grant_for(&data_dir, id, effect, method, &destination, None, None).is_err(),
                "the retired operator setting must require Inbox for {effect}"
            );
        }
        assert_eq!(
            load_model_provider_operator_offers(&data_dir).unwrap(),
            offers
        );
        assert_eq!(
            offers.len(),
            3,
            "saved connections stay available for owner management"
        );
    }

    fn write_private(path: &Path, bytes: &[u8]) {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true).mode(0o600);
        options.open(path).unwrap().write_all(bytes).unwrap();
    }

    pub(in crate::api) fn admin_proof(dir: &Path) -> String {
        www::set_policy(dir, true, None).unwrap();
        let mut identity = elastos_identity::IdentityManager::new(dir.to_path_buf()).unwrap();
        let secret = crate::auth::random_secret_hex();
        let owner = crate::auth::OwnerAdmission {
            origin: "http://localhost:61971",
            rp_id: "localhost",
            claimant: &secret,
            loopback: true,
        };
        let (_, options) = crate::auth::begin_owner_enrollment(
            dir,
            &mut identity,
            &owner,
            "owner",
            crate::auth::now_ts(),
        )
        .unwrap()
        .unwrap();
        let attestation = crate::auth::owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            owner.rp_id,
            owner.origin,
        );
        crate::auth::complete_owner_enrollment(
            dir,
            &mut identity,
            &owner,
            "owner",
            Some(&attestation),
            None,
            crate::auth::now_ts(),
        )
        .unwrap()
        .unwrap();
        crate::auth::active_passkey_principals(dir)
            .unwrap()
            .into_iter()
            .find(crate::auth::is_admin)
            .unwrap()
            .proof_binding_id
    }

    fn approve_fixture(
        data_dir: &Path,
        offer_id: &str,
        effect: &str,
        method: &str,
        destination: &Destination,
        proof: &str,
        run_binding: Option<(&str, &str)>,
    ) -> String {
        let scope = egress_scope(offer_id, effect, method, destination).unwrap();
        let request_proof = run_binding.is_none().then_some(proof);
        let id = model_provider_egress_decision::request(data_dir, &scope, request_proof).unwrap();
        model_provider_egress_decision::approve(data_dir, &id, proof).unwrap();
        create_grant_after_decision(
            data_dir,
            offer_id,
            effect,
            method,
            destination,
            request_proof,
            run_binding,
        )
        .unwrap();
        id
    }

    fn update_fixture_grant(data_dir: &Path, change: impl FnOnce(&mut serde_json::Value)) {
        let path = data_dir.join("providers/model-provider/egress-grants.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        change(&mut value);
        fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    }

    fn validation_fixture(url: &str, key: &str, endpoint: ValidationEndpoint) -> Destination {
        Destination {
            url: Url::parse(url).unwrap(),
            grant_url: url.into(),
            credential: Some(key.into()),
            job_backend_id: None,
            provider: endpoint.provider().into(),
            configuration_id: hex::encode(Sha256::digest(
                serde_json::to_vec(&(url, key, endpoint.grant_binding())).unwrap(),
            )),
            fixture_ca_pem: None,
        }
    }

    #[test]
    fn expired_authority_moves_to_history_and_a_retry_needs_a_new_decision() {
        use super::super::model_provider_config as config;
        use model_provider_egress_decision as decisions;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        config::seed_model_provider_operator_offers_for_test(home, vec![]).unwrap();
        let proof = admin_proof(home);
        let destination = validation_fixture(
            OPENROUTER_MODELS_URL,
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        let scope = egress_scope(
            "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "validate_models",
            "GET",
            &destination,
        )
        .unwrap();
        let connection = connection_scope(&scope, &destination).unwrap();
        let state = || decisions::connection_state(home, &scope, &connection).unwrap();
        let refusal = || refusal_state(home, &scope, &destination).unwrap();
        let request = || request_decision(home, &scope, &destination, Some(&proof));
        let stored = || {
            serde_json::from_slice::<serde_json::Value>(
                &config::read_hosted_egress_decisions(home).unwrap().unwrap(),
            )
            .unwrap()
        };

        let id = request().unwrap();
        assert_eq!(request().unwrap(), id);
        assert_eq!((state(), refusal()), ("pending", Some("pending")));
        assert!(decisions::approved_ids(home).unwrap().is_empty());
        decisions::approve(home, &id, &proof).unwrap();
        let active = active_decision(home, &scope, &destination, Some(&proof)).unwrap();
        assert_eq!(active.id, id);
        assert_eq!(active.owner_proof_binding_id, proof);
        assert_eq!(active.expires_at_ms, u64::MAX);
        assert_eq!((state(), refusal()), ("approved", None));
        assert_eq!(
            decisions::approved_ids(home).unwrap(),
            HashSet::from([id.clone()])
        );

        let expire = || {
            let mut file = stored();
            file["decisions"][0]["expires_at_ms"] = json!(1);
            config::write_hosted_egress_decisions(home, &serde_json::to_vec(&file).unwrap())
                .unwrap();
            file["decisions"][0].clone()
        };
        let archived = expire();
        assert_eq!((state(), refusal()), ("none", None));
        assert!(decisions::approved_ids(home).unwrap().is_empty());
        assert!(active_decision(home, &scope, &destination, Some(&proof)).is_err());
        let retry = request().unwrap();
        assert_ne!(retry, id);
        let live = stored();
        assert_eq!(live["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(live["decisions"][0]["id"], retry);
        let history = serde_json::to_value(decisions::inbox_history(home).unwrap()).unwrap();
        assert_eq!(history.as_array().unwrap().len(), 2);
        let expired = history
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert_eq!(expired["status"], "expired");
        let name = format!(
            "{:020}-{id}.json",
            archived["requested_at_ms"].as_u64().unwrap()
        );
        config::archive_hosted_egress_decision(
            home,
            &name,
            &serde_json::to_vec(&archived).unwrap(),
        )
        .unwrap();
        assert!(config::archive_hosted_egress_decision(home, &name, b"{}").is_err());
        decisions::deny(home, &retry, &proof).unwrap();
        assert_eq!((state(), refusal()), ("none", Some("denied")));
        assert!(request().is_err());
        expire();
        assert_eq!(refusal(), None);
        assert_ne!(request().unwrap(), retry);
        assert_eq!((state(), refusal()), ("pending", Some("pending")));
        expire();
        assert_eq!((state(), refusal()), ("none", None));
    }

    #[test]
    fn grant_and_job_files_enforce_private_modes_limits_and_schemas() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            home,
            vec![],
        )
        .unwrap();
        let root = home.join("providers/model-provider");
        let grants = root.join("egress-grants.json");
        let jobs = root.join("egress-job-bindings.json");
        assert!(read_hosted_egress_grants(home).unwrap().is_none());
        assert!(read_hosted_job_bindings(home).unwrap().is_none());
        let grant_data = br#"{"schema":"elastos.model.egress-grants/v2","grants":[]}"#;
        let job_data = br#"{"schema":"elastos.model.egress-job-bindings/v1","bindings":[]}"#;
        write_hosted_egress_grants(home, grant_data).unwrap();
        write_hosted_job_bindings(home, job_data).unwrap();
        assert!(write_hosted_egress_grants(home, &vec![0; 1024 * 1024 + 1]).is_err());
        assert!(write_hosted_job_bindings(home, &vec![0; 4 * 1024 * 1024 + 1]).is_err());
        assert_eq!(
            read_hosted_egress_grants(home).unwrap().unwrap(),
            grant_data
        );
        assert_eq!(read_hosted_job_bindings(home).unwrap().unwrap(), job_data);
        assert!(grant_file(home).unwrap().grants.is_empty());
        assert!(job_bindings(home).unwrap().bindings.is_empty());
        fs::write(&grants, br#"{"schema":"other","grants":[]}"#).unwrap();
        fs::write(&jobs, br#"{"schema":"other","bindings":[]}"#).unwrap();
        assert!(grant_file(home).is_err());
        assert!(job_bindings(home).is_err());
        for path in [&grants, &jobs] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(read_hosted_egress_grants(home).is_err());
        assert!(read_hosted_job_bindings(home).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(write_hosted_egress_grants(home, grant_data).is_err());
        assert!(write_hosted_job_bindings(home, job_data).is_err());
    }

    #[test]
    fn fixture_dns_answer_must_stay_on_the_approved_ip() {
        let approved: SocketAddr = "127.0.0.1:50348".parse().unwrap();
        let changed: SocketAddr = "[::1]:50348".parse().unwrap();
        assert!(approved_fixture_addresses(&[approved]));
        assert!(!approved_fixture_addresses(&[]));
        assert!(!approved_fixture_addresses(&[changed]));
        assert!(!approved_fixture_addresses(&[approved, changed]));
    }

    #[test]
    fn fixture_ca_rotation_requires_a_new_exact_decision() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let proof = admin_proof(dir.path());
        let mut destination = validation_fixture(
            "https://127.0.0.1:44321/models",
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        let base = destination.configuration_id.clone();
        destination.configuration_id =
            configuration_id_with_fixture_ca(base.clone(), Some("ca-one"));
        let original = egress_scope(
            "validation:openrouter",
            "validate_models",
            "GET",
            &destination,
        )
        .unwrap();
        let id =
            model_provider_egress_decision::request(dir.path(), &original, Some(&proof)).unwrap();
        model_provider_egress_decision::approve(dir.path(), &id, &proof).unwrap();
        assert!(
            model_provider_egress_decision::active(dir.path(), &original, Some(&proof)).is_ok()
        );
        destination.configuration_id = configuration_id_with_fixture_ca(base, Some("ca-two"));
        let rotated = egress_scope(
            "validation:openrouter",
            "validate_models",
            "GET",
            &destination,
        )
        .unwrap();
        assert!(
            model_provider_egress_decision::active(dir.path(), &rotated, Some(&proof)).is_err()
        );
        assert_ne!(
            model_provider_egress_decision::request(dir.path(), &rotated, Some(&proof)).unwrap(),
            id
        );
    }

    #[test]
    fn owner_inbox_decision_precedes_exact_grant_and_end_stays_closed() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let proof = admin_proof(dir.path());
        let destination = validation_fixture(
            "http://127.0.0.1:9999/models",
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        let scope = egress_scope(
            "validation:openrouter",
            "validate_models",
            "GET",
            &destination,
        )
        .unwrap();
        let id = model_provider_egress_decision::request(dir.path(), &scope, Some(&proof)).unwrap();
        assert!(crate::notifications::load_summary(dir.path())
            .unwrap()
            .entries
            .is_empty());
        let history = model_provider_egress_decision::inbox_history(dir.path()).unwrap();
        assert_eq!(history.len(), 1);
        assert!(create_grant_after_decision(
            dir.path(),
            &scope.offer_id,
            &scope.effect,
            &scope.method,
            &destination,
            Some(&proof),
            None
        )
        .is_err());
        assert!(read_hosted_egress_grants(dir.path()).unwrap().is_none());
        assert!(
            model_provider_egress_decision::approve(dir.path(), "model-egress-stale", &proof)
                .is_err()
        );
        assert!(model_provider_egress_decision::approve(dir.path(), &id, "wrong-proof").is_err());
        // What somebody else asked waits on for them, so it is not over.
        let mut theirs = scope.clone();
        theirs.configuration_id = "c".repeat(64);
        let other = Some("proof:passkey:somebody-else");
        let theirs = model_provider_egress_decision::request(dir.path(), &theirs, other).unwrap();
        let said = model_provider_egress_decision::approve(dir.path(), &theirs, &proof);
        assert_eq!(
            said.unwrap_err().to_string(),
            "This question cannot be answered right now. Look at Inbox again."
        );
        model_provider_egress_decision::deny(dir.path(), &theirs, &proof).unwrap();
        let said = model_provider_egress_decision::approve(dir.path(), &theirs, &proof);
        assert!(said.unwrap_err().to_string().ends_with("no longer pending"));
        model_provider_egress_decision::deny(dir.path(), &id, &proof).unwrap();
        assert!(model_provider_egress_decision::approve(dir.path(), &id, &proof).is_err());
        assert!(model_provider_egress_decision::request(dir.path(), &scope, Some(&proof)).is_err());

        let mut rotated = destination;
        rotated.configuration_id = "b".repeat(64);
        let rotated_scope =
            egress_scope("validation:openrouter", "validate_models", "GET", &rotated).unwrap();
        let approved_id =
            model_provider_egress_decision::request(dir.path(), &rotated_scope, Some(&proof))
                .unwrap();
        model_provider_egress_decision::approve(dir.path(), &approved_id, &proof).unwrap();
        create_grant_after_decision(
            dir.path(),
            &rotated_scope.offer_id,
            &rotated_scope.effect,
            &rotated_scope.method,
            &rotated,
            Some(&proof),
            None,
        )
        .unwrap();
        current_grant_for(
            dir.path(),
            &rotated_scope.offer_id,
            &rotated_scope.effect,
            &rotated_scope.method,
            &rotated,
            Some(&proof),
            None,
        )
        .unwrap();
        assert!(current_grant_for(
            dir.path(),
            &scope.offer_id,
            &scope.effect,
            &scope.method,
            &validation_fixture(
                "http://127.0.0.1:9999/models",
                "fixture-key",
                ValidationEndpoint::OpenRouterModels
            ),
            Some(&proof),
            None
        )
        .is_err());
        model_provider_egress_decision::end_offer(dir.path(), "validation:openrouter").unwrap();
        assert!(current_grant_for(
            dir.path(),
            &rotated_scope.offer_id,
            &rotated_scope.effect,
            &rotated_scope.method,
            &rotated,
            Some(&proof),
            None
        )
        .is_err());
        assert!(model_provider_egress_decision::approve(dir.path(), &approved_id, &proof).is_err());
        assert!(
            model_provider_egress_decision::request(dir.path(), &rotated_scope, Some(&proof))
                .is_err()
        );
    }

    // One staged connection authorizes only its approved origin and revision.
    #[test]
    fn sec1_same_origin_effect_scopes_need_connection_authority() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let proof = admin_proof(dir.path());
        let validation = validation_fixture(
            "https://127.0.0.1:9999/models",
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        let text = Destination {
            url: Url::parse("https://127.0.0.1:9999/chat").unwrap(),
            grant_url: "https://127.0.0.1:9999/chat".into(),
            credential: Some("fixture-key".into()),
            job_backend_id: None,
            provider: validation.provider.clone(),
            configuration_id: validation.configuration_id.clone(),
            fixture_ca_pem: None,
        };
        let offer_id = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let validation_scope =
            egress_scope(offer_id, "validate_models", "GET", &validation).unwrap();
        let text_scope = egress_scope(offer_id, "text", "POST", &text).unwrap();
        let connection = connection_scope(&validation_scope, &validation).unwrap();
        let id = model_provider_egress_decision::request_connection(
            dir.path(),
            &validation_scope,
            &connection,
            Some(&proof),
        )
        .unwrap();
        let retried = model_provider_egress_decision::request_connection(
            dir.path(),
            &validation_scope,
            &connection,
            Some(&proof),
        )
        .unwrap();
        assert_eq!(retried, id);
        model_provider_egress_decision::approve(dir.path(), &id, &proof).unwrap();
        assert!(
            model_provider_egress_decision::active_connection(
                dir.path(),
                &text_scope,
                &connection_scope(&text_scope, &text).unwrap(),
                Some(&proof),
            )
            .is_ok(),
            "connection authority should cover distinct effects at its exact origin"
        );
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![json!({
                "id": offer_id,
                "adapter": {"hosted": {"egress_contract": "connection-v1"}}
            })],
        )
        .unwrap();
        create_grant_after_decision(dir.path(), offer_id, "text", "POST", &text, None, None)
            .unwrap();
        current_grant_for(dir.path(), offer_id, "text", "POST", &text, None, None).unwrap();
        let mut changed = text;
        changed.credential = Some("rotated-key".into());
        let changed_scope = egress_scope(offer_id, "text", "POST", &changed).unwrap();
        assert!(model_provider_egress_decision::active_connection(
            dir.path(),
            &changed_scope,
            &connection_scope(&changed_scope, &changed).unwrap(),
            Some(&proof),
        )
        .is_err());
        assert!(
            current_grant_for(dir.path(), offer_id, "text", "POST", &changed, None, None).is_err()
        );
    }

    // End preserves history; the next explicit request starts a new pending ID.
    #[test]
    fn sec1_end_allows_fresh_pending_for_same_scope() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let proof = admin_proof(dir.path());
        let destination = validation_fixture(
            "https://127.0.0.1:9999/models",
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        let offer_id = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        super::super::model_provider_config::stage_hosted_key(
            dir.path(),
            crate::api::HostedAiProvider::OpenRouter,
            offer_id,
            "fixture-key",
        )
        .unwrap();
        let scope = egress_scope(offer_id, "validate_models", "GET", &destination).unwrap();
        let connection = connection_scope(&scope, &destination).unwrap();
        let first = model_provider_egress_decision::request_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof),
        )
        .unwrap();
        assert_eq!(
            refusal_state(dir.path(), &scope, &destination).unwrap(),
            Some("pending")
        );
        let staged = serde_json::to_value(
            model_provider_egress_decision::staged_connections(dir.path()).unwrap(),
        )
        .unwrap();
        assert_eq!(staged[0]["status"], "pending");
        model_provider_egress_decision::approve(dir.path(), &first, &proof).unwrap();
        let staged = serde_json::to_value(
            model_provider_egress_decision::staged_connections(dir.path()).unwrap(),
        )
        .unwrap();
        assert_eq!(staged[0]["status"], "approved");
        create_grant_after_decision(
            dir.path(),
            offer_id,
            "validate_models",
            "GET",
            &destination,
            Some(&proof),
            None,
        )
        .unwrap();
        current_grant_for(
            dir.path(),
            offer_id,
            "validate_models",
            "GET",
            &destination,
            Some(&proof),
            None,
        )
        .unwrap();
        model_provider_egress_decision::end_decision(dir.path(), &first, &proof).unwrap();
        assert_eq!(
            refusal_state(dir.path(), &scope, &destination).unwrap(),
            Some("ended")
        );
        assert!(current_grant_for(
            dir.path(),
            offer_id,
            "validate_models",
            "GET",
            &destination,
            Some(&proof),
            None,
        )
        .is_err());
        let staged = serde_json::to_value(
            model_provider_egress_decision::staged_connections(dir.path()).unwrap(),
        )
        .unwrap();
        assert_eq!(staged[0]["status"], "ended");
        assert!(model_provider_egress_decision::active_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof)
        )
        .is_err());
        let next = model_provider_egress_decision::request_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof),
        )
        .expect("next explicit attempt should create a pending Inbox decision");
        assert_ne!(next, first);
        assert_eq!(
            refusal_state(dir.path(), &scope, &destination).unwrap(),
            Some("pending")
        );
        let history = serde_json::to_value(
            model_provider_egress_decision::inbox_history(dir.path()).unwrap(),
        )
        .unwrap();
        let history = history.as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .any(|entry| entry["id"] == first && entry["status"] == "ended"));
        assert!(history
            .iter()
            .any(|entry| entry["id"] == next && entry["status"] == "pending"));
        model_provider_egress_decision::deny(dir.path(), &next, &proof).unwrap();
        assert_eq!(
            refusal_state(dir.path(), &scope, &destination).unwrap(),
            Some("denied")
        );
        assert!(model_provider_egress_decision::request_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof),
        )
        .is_err());
    }

    #[tokio::test]
    async fn sec1_broker_refusal_header_is_only_on_owner_access_response() {
        for (state, marker) in [
            (Some("pending"), Some("X-Elastos-Hosted-Access: pending")),
            (Some("denied"), Some("X-Elastos-Hosted-Access: denied")),
            (Some("ended"), Some("X-Elastos-Hosted-Access: ended")),
            (None, Some("X-Elastos-Hosted-Access: refused")),
        ] {
            let (mut broker, mut peer) = UnixStream::pair().unwrap();
            deny_access(&mut broker, state).await.unwrap();
            broker.shutdown().await.unwrap();
            let mut response = String::new();
            peer.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 403 Forbidden"));
            assert_eq!(
                response.contains("X-Elastos-Hosted-Access:"),
                marker.is_some()
            );
            if let Some(marker) = marker {
                assert!(response.contains(marker));
            }
        }
        let (mut broker, mut peer) = UnixStream::pair().unwrap();
        write_response_head(
            &mut broker,
            reqwest::StatusCode::FORBIDDEN,
            "application/json",
        )
        .await
        .unwrap();
        broker.shutdown().await.unwrap();
        let mut response = String::new();
        peer.read_to_string(&mut response).await.unwrap();
        assert!(!response.contains("X-Elastos-Hosted-Access:"));
    }

    #[tokio::test]
    async fn sec1_model_selection_keeps_connection_authority() {
        let dir = tempfile::tempdir().unwrap();
        let offer_id = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let save = |model| super::super::model_provider_config::HostedOfferSave {
            provider: crate::api::HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model,
            expected_response_model: None,
            privacy: None,
            name: "Fixture",
            instance_id: Some(offer_id),
        };
        super::super::model_provider_config::save_hosted_offer(
            dir.path(),
            None,
            save("fixture/one"),
        )
        .await
        .unwrap();
        let proof = admin_proof(dir.path());
        let destination = Destination {
            url: Url::parse(OPENROUTER_CHAT_URL).unwrap(),
            grant_url: OPENROUTER_CHAT_URL.into(),
            credential: Some("fixture-key".into()),
            job_backend_id: None,
            provider: "OpenRouter".into(),
            configuration_id: "a".repeat(64),
            fixture_ca_pem: None,
        };
        let scope = egress_scope(offer_id, "text", "POST", &destination).unwrap();
        let connection = connection_scope(&scope, &destination).unwrap();
        let id = model_provider_egress_decision::request_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof),
        )
        .unwrap();
        model_provider_egress_decision::approve(dir.path(), &id, &proof).unwrap();
        assert_eq!(
            saved_connection_state(dir.path(), offer_id).unwrap(),
            "approved"
        );
        assert!(model_provider_egress_decision::active_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof),
        )
        .is_ok());
        super::super::model_provider_config::save_hosted_offer(
            dir.path(),
            None,
            save("fixture/two"),
        )
        .await
        .unwrap();
        assert!(model_provider_egress_decision::active_connection(
            dir.path(),
            &scope,
            &connection,
            Some(&proof),
        )
        .is_ok());
        assert_eq!(
            saved_connection_state(dir.path(), offer_id).unwrap(),
            "approved"
        );
        let rotated = super::super::model_provider_config::HostedOfferSave {
            api_key: "rotated-key",
            ..save("fixture/two")
        };
        super::super::model_provider_config::save_hosted_offer(dir.path(), None, rotated)
            .await
            .unwrap();
        assert_eq!(
            saved_connection_state(dir.path(), offer_id).unwrap(),
            "none"
        );
    }

    #[test]
    fn approved_route_can_bind_more_than_128_distinct_runs() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let proof = admin_proof(dir.path());
        let destination = Destination {
            url: Url::parse("http://127.0.0.1:9999/chat").unwrap(),
            grant_url: "http://127.0.0.1:9999/chat".into(),
            credential: None,
            job_backend_id: None,
            provider: "Fixture".into(),
            configuration_id: "a".repeat(64),
            fixture_ca_pem: None,
        };
        let scope = egress_scope(
            "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "text",
            "POST",
            &destination,
        )
        .unwrap();
        let id = model_provider_egress_decision::request(dir.path(), &scope, None).unwrap();
        model_provider_egress_decision::approve(dir.path(), &id, &proof).unwrap();
        for index in 0..130 {
            let run_id = format!("run:sha256:{index:064x}");
            let request_id = format!("request-{index}");
            create_grant_after_decision(
                dir.path(),
                &scope.offer_id,
                &scope.effect,
                &scope.method,
                &destination,
                None,
                Some((&run_id, &request_id)),
            )
            .unwrap();
            current_grant_for(
                dir.path(),
                &scope.offer_id,
                &scope.effect,
                &scope.method,
                &destination,
                None,
                Some((&run_id, &request_id)),
            )
            .unwrap();
        }
        assert_eq!(grant_file(dir.path()).unwrap().grants.len(), 130);
    }

    #[tokio::test]
    async fn public_validation_requests_exact_owner_decision_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let proof = admin_proof(dir.path());
        assert!(fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            &proof,
        )
        .await
        .is_err());
        assert_eq!(
            model_provider_egress_decision::offer_state(dir.path(), "validation:openrouter")
                .unwrap(),
            "pending"
        );
        assert!(grant_file(dir.path()).unwrap().grants.is_empty());
    }

    #[tokio::test]
    async fn hosted_job_effects_require_the_persisted_create_result() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let create = EffectRequest {
            offer_id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            effect: "job_create".into(),
            run_id: format!("run:sha256:{}", "0".repeat(64)),
            request_id: "request-1".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: json!({"offer_id":"model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","request_id":"request-1"}).to_string().into_bytes(),
        };
        let backend_id = "a".repeat(64);
        let mut status = EffectRequest {
            effect: "job_status".into(),
            job_id: Some("job-1".into()),
            method: reqwest::Method::GET,
            body: Vec::new(),
            ..create.clone()
        };
        assert!(current_job_binding(dir.path(), &status, &backend_id).is_err());
        assert!(record_job_create(dir.path(), &create, &backend_id, br#"{}"#).is_err());
        assert!(read_hosted_job_bindings(dir.path()).unwrap().is_none());
        mark_job_create_attempt(dir.path(), &create, &backend_id).unwrap();
        assert!(recorded_job_create(dir.path(), &create, &backend_id).is_err());
        record_job_create(dir.path(), &create, &backend_id, br#"{"job_id":"job-1"}"#).unwrap();
        assert!(job_create_has_capacity(dir.path(), &create, 0).is_err());
        assert_eq!(
            recorded_job_create(dir.path(), &create, &backend_id)
                .unwrap()
                .as_deref(),
            Some("job-1")
        );
        assert!(recorded_job_create(dir.path(), &create, &"b".repeat(64)).is_err());
        assert!(current_job_binding(dir.path(), &status, &backend_id).is_ok());
        assert!(current_job_binding(dir.path(), &status, &"b".repeat(64)).is_err());
        let mut cancel = EffectRequest {
            effect: "job_cancel".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: br#"{"job_id":"job-1"}"#.to_vec(),
            ..status.clone()
        };
        assert!(current_job_binding(dir.path(), &cancel, &backend_id).is_ok());
        cancel.body = br#"{"job_id":"job-other"}"#.to_vec();
        assert!(current_job_binding(dir.path(), &cancel, &backend_id).is_err());
        status = EffectRequest {
            effect: "job_status".into(),
            job_id: Some("job-other".into()),
            method: reqwest::Method::GET,
            body: Vec::new(),
            ..cancel
        };
        assert!(current_job_binding(dir.path(), &status, &backend_id).is_err());
        status.job_id = Some("job-1".into());
        status.request_id = "request-other".into();
        assert!(current_job_binding(dir.path(), &status, &backend_id).is_err());
        status.request_id = create.request_id.clone();
        status.run_id = format!("run:sha256:{}", "1".repeat(64));
        assert!(current_job_binding(dir.path(), &status, &backend_id).is_err());

        let proof = admin_proof(dir.path());
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://127.0.0.1:{}/create",
            sink.local_addr().unwrap().port()
        );
        let destination = Destination {
            url: Url::parse(&url).unwrap(),
            grant_url: url,
            credential: None,
            job_backend_id: Some(backend_id),
            provider: "Fixture".into(),
            configuration_id: "a".repeat(64),
            fixture_ca_pem: None,
        };
        approve_fixture(
            dir.path(),
            &create.offer_id,
            "job_create",
            "POST",
            &destination,
            &proof,
            Some((&create.run_id, &create.request_id)),
        );
        let (mut broker, mut provider) = UnixStream::pair().unwrap();
        forward(&mut broker, dir.path(), &create, &destination, || true)
            .await
            .unwrap();
        broker.shutdown().await.unwrap();
        let mut replay = String::new();
        provider.read_to_string(&mut replay).await.unwrap();
        assert!(replay.starts_with("HTTP/1.1 200 OK"));
        assert!(replay.contains("\"job_id\":\"job-1\""));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), sink.accept())
                .await
                .is_err()
        );
    }

    /// The other computer does not answer at all, so it got nothing. The same request
    /// goes out as soon as it is there again, and no such try takes a place for ever.
    #[tokio::test]
    async fn a_hosted_job_that_reached_nobody_can_be_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        // The port is taken, but nobody listens yet.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = socket.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/create");
        write_private(
            &dir.path()
                .join("providers/model-provider/validate-fixtures.json"),
            json!({
                "openrouter_models_url":format!("http://127.0.0.1:{port}/models"),
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models"),
                "openrouter_chat_url":url
            })
            .to_string()
            .as_bytes(),
        );
        let request = |request_id: &str| EffectRequest {
            offer_id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            effect: "job_create".into(),
            run_id: format!("run:sha256:{}", "0".repeat(64)),
            request_id: request_id.into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: json!({ "request_id": request_id }).to_string().into_bytes(),
        };
        let (lost, again) = (request("request-lost"), request("request-again"));
        let backend_id = "a".repeat(64);
        let destination = Destination {
            url: Url::parse(&url).unwrap(),
            grant_url: url,
            credential: None,
            job_backend_id: Some(backend_id.clone()),
            provider: "Fixture".into(),
            configuration_id: "a".repeat(64),
            fixture_ca_pem: None,
        };
        approve_fixture(
            dir.path(),
            &again.offer_id,
            "job_create",
            "POST",
            &destination,
            &proof,
            Some((&again.run_id, &again.request_id)),
        );
        // Beside it stands a request whose end is not known.
        mark_job_create_attempt(dir.path(), &lost, &backend_id).unwrap();
        let ask = || async {
            let (mut broker, mut provider) = UnixStream::pair().unwrap();
            forward(&mut broker, dir.path(), &again, &destination, || true)
                .await
                .unwrap();
            broker.shutdown().await.unwrap();
            let mut answer = String::new();
            provider.read_to_string(&mut answer).await.unwrap();
            answer
        };
        for _ in 0..2 {
            let answer = ask().await;
            assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
            let kept = job_bindings(dir.path()).unwrap().bindings;
            assert_eq!(kept.len(), 1, "a try that reached nobody keeps a place");
            assert_eq!(kept[0].request_id, "request-lost");
        }

        let sink = socket.listen(1).unwrap();
        let upstream = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\"request-again\"}") {
                let mut chunk = [0u8; 1024];
                let count = socket.read(&mut chunk).await.unwrap();
                assert!(count > 0 && asked.len() + count <= 4096);
                asked.extend_from_slice(&chunk[..count]);
            }
            let body = r#"{"job_id":"job-1"}"#;
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close";
            let answer = format!("{head}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
            socket.write_all(answer.as_bytes()).await.unwrap();
        });
        let answer = ask().await;
        assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
        upstream.await.unwrap();
        let known = recorded_job_create(dir.path(), &again, &backend_id).unwrap();
        assert_eq!(known.as_deref(), Some("job-1"));
        assert!(recorded_job_create(dir.path(), &lost, &backend_id).is_err());
    }

    #[tokio::test]
    async fn hosted_job_create_with_lost_response_blocks_identical_retry() {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/create");
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let root = dir.path().join("providers/model-provider");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url":format!("http://127.0.0.1:{port}/models"),
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models"),
                "openrouter_chat_url":url
            })
            .to_string()
            .as_bytes(),
        );
        let request = EffectRequest {
            offer_id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            effect: "job_create".into(),
            run_id: format!("run:sha256:{}", "0".repeat(64)),
            request_id: "request-lost".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: br#"{"request_id":"request-lost"}"#.to_vec(),
        };
        let backend_id = "a".repeat(64);
        let destination = Destination {
            url: Url::parse(&url).unwrap(),
            grant_url: url,
            credential: None,
            job_backend_id: Some(backend_id.clone()),
            provider: "Fixture".into(),
            configuration_id: "a".repeat(64),
            fixture_ca_pem: None,
        };
        approve_fixture(
            dir.path(),
            &request.offer_id,
            "job_create",
            "POST",
            &destination,
            &proof,
            Some((&request.run_id, &request.request_id)),
        );
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut request_bytes = Vec::new();
            loop {
                let mut chunk = [0u8; 1024];
                let count = socket.read(&mut chunk).await.unwrap();
                assert!(count > 0 && request_bytes.len() + count <= 4096);
                request_bytes.extend_from_slice(&chunk[..count]);
                let Some(header_end) = request_bytes
                    .windows(4)
                    .position(|part| part == b"\r\n\r\n")
                else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&request_bytes[..header_end]);
                assert!(headers.starts_with("POST /create "));
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|value| value.parse().ok())
                    })
                    .unwrap();
                if request_bytes.len() >= header_end + 4 + length {
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(
                            &request_bytes[header_end + 4..header_end + 4 + length]
                        )
                        .unwrap()["request_id"],
                        "request-lost"
                    );
                    break;
                }
            }
            drop(socket); // Upstream accepted create but lost its response.
            sink
        });
        let (mut broker, mut provider) = UnixStream::pair().unwrap();
        forward(&mut broker, dir.path(), &request, &destination, || true)
            .await
            .unwrap();
        broker.shutdown().await.unwrap();
        let mut first_response = String::new();
        provider.read_to_string(&mut first_response).await.unwrap();
        assert!(
            first_response.starts_with("HTTP/1.1 502"),
            "{first_response}"
        );
        let sink = sink_task.await.unwrap();
        assert!(job_bindings(dir.path()).unwrap().bindings[0]
            .job_id
            .is_none());
        assert!(recorded_job_create(dir.path(), &request, &backend_id).is_err());

        let (mut broker, mut provider) = UnixStream::pair().unwrap();
        forward(&mut broker, dir.path(), &request, &destination, || true)
            .await
            .unwrap();
        broker.shutdown().await.unwrap();
        let mut retry_response = String::new();
        provider.read_to_string(&mut retry_response).await.unwrap();
        assert!(retry_response.starts_with("HTTP/1.1 403"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), sink.accept())
                .await
                .is_err()
        );
    }

    #[test]
    fn hosted_job_backend_identity_covers_all_three_routes() {
        let dir = tempfile::tempdir().unwrap();
        let request = EffectRequest {
            offer_id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            effect: "job_create".into(),
            run_id: format!("run:sha256:{}", "0".repeat(64)),
            request_id: "request-1".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: br#"{"offer_id":"model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","request_id":"request-1"}"#.to_vec(),
        };
        let seed = |cancel_url: &str, bearer_token: &str| {
            super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
                dir.path(),
                vec![json!({
                    "id":request.offer_id,"enabled":true,
                    "adapter":{
                        "kind":"http_job_artifact",
                        "create_url":"https://jobs.example/create",
                        "status_url":"https://jobs.example/status",
                        "cancel_url":cancel_url,
                        "bearer_token":bearer_token
                    }
                })],
            )
            .unwrap();
        };
        seed("https://jobs.example/cancel", "account-a");
        let create = resolve_effect(dir.path(), &request).unwrap();
        let status = resolve_effect(
            dir.path(),
            &EffectRequest {
                effect: "job_status".into(),
                job_id: Some("job-1".into()),
                method: reqwest::Method::GET,
                body: Vec::new(),
                ..request.clone()
            },
        )
        .unwrap();
        assert_eq!(create.job_backend_id, status.job_backend_id);
        seed("https://jobs.example/cancel-v2", "account-a");
        let changed = resolve_effect(dir.path(), &request).unwrap();
        assert_ne!(create.job_backend_id, changed.job_backend_id);
        seed("https://jobs.example/cancel", "account-b");
        let changed_account = resolve_effect(dir.path(), &request).unwrap();
        assert_ne!(create.job_backend_id, changed_account.job_backend_id);
    }

    struct StreamedReplyFixture<T = tokio::net::TcpListener> {
        dir: tempfile::TempDir,
        proof: String,
        sink: T,
        request: EffectRequest,
        destination: Destination,
        decision: String,
    }

    /// An approved hosted text route whose upstream is a local listener.
    async fn streamed_reply_fixture() -> StreamedReplyFixture {
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        text_fixture(sink, port)
    }

    fn text_fixture<T>(sink: T, port: u16) -> StreamedReplyFixture<T> {
        let mut f = undecided_text_fixture(sink, port);
        f.decision = approve_fixture(
            f.dir.path(),
            &f.request.offer_id,
            "text",
            "POST",
            &f.destination,
            &f.proof,
            Some((&f.request.run_id, &f.request.request_id)),
        );
        f
    }

    fn undecided_text_fixture<T>(sink: T, port: u16) -> StreamedReplyFixture<T> {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        let path = format!("http://127.0.0.1:{port}/openrouter/api/v1/chat/completions");
        let offer_id = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![json!({
                "id":offer_id,"title":"Fixture","operation":"text.generate",
                "input_modalities":["text/plain"],"output_modalities":["text/plain"],"enabled":true,
                "policy":{"inline_output_bytes_limit":128},
                "adapter":{
                    "kind":"open_ai_compatible_text",
                    "api_url":"https://openrouter.ai/api/v1/chat/completions",
                    "api_key":"fixture-secret","model":"fixture/model",
                    "hosted":{
                        "backend_provider_label":"OpenRouter","selection_mode":"pinned",
                        "privacy_policy_ref":"fixture:privacy:v1","terms_ref":"fixture:terms:v1",
                        "upstream_routing_fallback_assertion":"operator_asserted_disabled"
                    }
                }
            })],
        )
        .unwrap();
        write_private(
            &dir.path()
                .join("providers/model-provider/validate-fixtures.json"),
            json!({
                "openrouter_models_url":format!("http://127.0.0.1:{port}/models"),
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models"),
                "openrouter_chat_url":path,
            })
            .to_string()
            .as_bytes(),
        );
        let request = EffectRequest {
            offer_id: offer_id.into(),
            effect: "text".into(),
            run_id: format!("run:sha256:{}", "0".repeat(64)),
            request_id: "fixture-request".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: br#"{"model":"fixture/model","stream":true,"messages":[],"max_tokens":32}"#
                .to_vec(),
        };
        let destination = resolve_effect(dir.path(), &request).unwrap();
        StreamedReplyFixture {
            dir,
            proof,
            sink,
            request,
            destination,
            decision: String::new(),
        }
    }

    #[tokio::test]
    async fn carrier_www_validation_rechecks_after_inbox_wait() -> anyhow::Result<()> {
        let f = undecided_text_fixture((), 8080);
        let home = f.dir.path();
        let endpoint = ValidationEndpoint::OpenRouterModels;
        let lock = model_provider_egress_decision::transition_gate(home)
            .lock_owned()
            .await;
        let fetch = fetch_validation(home, endpoint, "key", &f.proof);
        tokio::pin!(fetch);
        assert!(futures_util::poll!(&mut fetch).is_pending());
        www::set_policy(home, false, None)?;
        drop(lock);
        assert!(fetch.await.unwrap_err().is::<www::CarrierWwwUnavailable>());
        assert_eq!(
            model_provider_egress_decision::offer_state(home, endpoint.grant_binding().0)?,
            "none"
        );
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_validation_reports_end_before_revoked_grant() -> anyhow::Result<()> {
        let f = undecided_text_fixture((), 8080);
        let home = f.dir.path();
        let endpoint = ValidationEndpoint::OpenRouterModels;
        let dest = validation_fixture("http://127.0.0.1:8080/models", "key", endpoint);
        let (offer, effect) = endpoint.grant_binding();
        approve_fixture(home, offer, effect, "GET", &dest, &f.proof, None);

        // Queue validation first, then start End while validation waits for admission.
        let gate = admission_gate(home, offer);
        let hold = gate.lock.write().await;
        let fetch = fetch_validation(home, endpoint, "key", &f.proof);
        tokio::pin!(fetch);
        assert!(futures_util::poll!(&mut fetch).is_pending());
        assert_eq!(model_provider_egress_decision::end_offer(home, offer)?, 1);
        let end = begin_hosted_end(home, offer);
        tokio::pin!(end);
        assert!(futures_util::poll!(&mut end).is_pending());
        drop(hold);
        assert_eq!(
            fetch.await.unwrap_err().to_string(),
            "hosted access is ending"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_www_validation_end_interrupts_header_wait() -> anyhow::Result<()> {
        let f = undecided_text_fixture((), 8080);
        let home = f.dir.path();
        let endpoint = ValidationEndpoint::OpenRouterModels;
        let dest = validation_fixture("http://127.0.0.1:8080/models", "key", endpoint);
        let (offer, effect) = endpoint.grant_binding();
        approve_fixture(home, offer, effect, "GET", &dest, &f.proof, None);

        // Keep the grant valid so only the End notification can stop the send.
        let (sent, waiting) = tokio::sync::oneshot::channel();
        let held: FixtureReply = Box::pin(async move {
            sent.send(()).unwrap();
            std::future::pending().await
        });
        let fetch = fetch_validation(home, endpoint, "key", &f.proof);
        let fetch = REPLY.scope(std::cell::Cell::new(Some(held)), fetch);
        let end = async {
            waiting.await.unwrap();
            tokio::time::timeout(Duration::from_secs(1), begin_hosted_end(home, offer))
                .await
                .expect("End must drain validation while headers are pending")
        };
        let (result, _guard) = tokio::join!(fetch, end);
        assert_eq!(
            result.unwrap_err().to_string(),
            "hosted access ended during send"
        );
        Ok(())
    }

    type FixtureReply = futures_util::future::BoxFuture<'static, reqwest::Response>;
    tokio::task_local! {
        static REPLY: std::cell::Cell<Option<FixtureReply>>;
    }

    pub(super) async fn send_or_fixture(
        send: impl Future<Output = reqwest::Result<reqwest::Response>>,
    ) -> reqwest::Result<reqwest::Response> {
        match REPLY.try_with(std::cell::Cell::take) {
            Ok(reply) => Ok(reply.expect("one upstream request").await),
            Err(_) => send.await,
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Cutoff {
        Chunk,
        Eof,
        Stalled,
    }

    // Change policy inside the body poll, after select! polled cancellation.
    // A direct policy rewrite sends no notification. Reading again after the
    // cutoff would let the next poll or the EOF check mask a missed chunk check.
    async fn with_www_cutoff<T>(
        home: &Path,
        first: &'static [u8],
        cutoff: Cutoff,
        request: impl Future<Output = T>,
    ) -> T {
        use std::task::Poll;
        www::set_policy(home, true, None).unwrap();
        let home = home.to_owned();
        let mut first = Some(first);
        let mut stopped = false;
        let body = futures_util::stream::poll_fn(move |_| {
            if let Some(bytes) = first.take() {
                return Poll::Ready(Some(Ok::<_, io::Error>(bytes::Bytes::from_static(bytes))));
            }
            if matches!(cutoff, Cutoff::Stalled) {
                if !stopped {
                    www::set_policy(&home, false, None).unwrap();
                    stopped = true;
                }
                return Poll::Pending;
            }
            assert!(!stopped, "read another chunk after www was turned off");
            stopped = true;
            fs::write(
                home.join("carrier/www-policy.json"),
                br#"{"schema":"elastos.carrier.www-policy/v1","enabled":false}"#,
            )
            .unwrap();
            match cutoff {
                Cutoff::Chunk => {
                    Poll::Ready(Some(Ok(bytes::Bytes::from_static(b"data: late\n\n"))))
                }
                Cutoff::Eof => Poll::Ready(None),
                Cutoff::Stalled => unreachable!(),
            }
        });
        let response = axum::http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(reqwest::Body::wrap_stream(body))
            .unwrap();
        let ready: FixtureReply = Box::pin(std::future::ready(response.into()));
        let reply = REPLY.scope(std::cell::Cell::new(Some(ready)), request);
        tokio::time::timeout(Duration::from_secs(1), reply)
            .await
            .expect("www cutoff did not stop the response")
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_www_refuses_while_waiting_for_headers() -> anyhow::Result<()> {
        let f = text_fixture((), 8080);
        let home = f.dir.path().to_owned();
        www::set_policy(&home, true, None)?;
        let (mut broker, mut peer) = UnixStream::pair()?;
        // Only the first poll of the upstream send can turn www off.
        let held: FixtureReply = Box::pin(async move {
            www::set_policy(&home, false, None).unwrap();
            std::future::pending().await
        });
        {
            let send = forward(
                &mut broker,
                f.dir.path(),
                &f.request,
                &f.destination,
                || true,
            );
            let send = REPLY.scope(std::cell::Cell::new(Some(held)), send);
            tokio::time::timeout(Duration::from_secs(1), send).await??;
        }
        drop(broker);
        let mut reply = String::new();
        peer.read_to_string(&mut reply).await?;
        assert!(reply.starts_with("HTTP/1.1 403 Forbidden"), "{reply}");
        assert!(reply.contains("X-Elastos-Hosted-Access: refused"));
        assert!(reply.contains("X-Elastos-Carrier-Refusal: carrier_www_unavailable"));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_www_stops_next_chunk_and_final_flush() -> anyhow::Result<()> {
        for cutoff in [Cutoff::Chunk, Cutoff::Eof, Cutoff::Stalled] {
            let f = text_fixture((), 8080);
            let home = f.dir.path();
            let (mut broker, mut peer) = UnixStream::pair()?;
            let send = forward(&mut broker, home, &f.request, &f.destination, || true);
            let first =
                b": elastos-hosted-access carrier_www_unavailable\r\n\r\ndata: ok\n\ndata: held";
            let error = with_www_cutoff(home, first, cutoff, send)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            drop(broker);
            let mut reply = String::new();
            peer.read_to_string(&mut reply).await?;
            assert!(reply.contains("data: ok"));
            assert!(
                !reply.contains("held") && !reply.contains("late"),
                "{reply}"
            );
            assert_eq!(reply.matches("carrier_www_unavailable").count(), 1);
            assert!(reply.ends_with(": elastos-hosted-access carrier_www_unavailable\n\n\r\n"));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_www_job_create_refuses_chunk_and_completion() -> anyhow::Result<()> {
        for cutoff in [Cutoff::Chunk, Cutoff::Eof, Cutoff::Stalled] {
            let mut f = undecided_text_fixture((), 8080);
            let home = f.dir.path();
            f.request.effect = "job_create".into();
            f.request.request_id = "www-job".into();
            f.request.body = br#"{"request_id":"www-job"}"#.to_vec();
            f.destination.job_backend_id = Some("a".repeat(64));
            approve_fixture(
                home,
                &f.request.offer_id,
                "job_create",
                "POST",
                &f.destination,
                &f.proof,
                Some((&f.request.run_id, &f.request.request_id)),
            );
            let (mut broker, mut peer) = UnixStream::pair()?;
            let send = forward(&mut broker, home, &f.request, &f.destination, || true);
            with_www_cutoff(home, br#"{"job_id":"job-1"}"#, cutoff, send).await?;
            drop(broker);
            let mut reply = String::new();
            peer.read_to_string(&mut reply).await?;
            assert!(reply.starts_with("HTTP/1.1 403 Forbidden"), "{reply}");
            assert!(reply.contains("X-Elastos-Carrier-Refusal: carrier_www_unavailable"));
            assert!(job_bindings(home)?.bindings[0].job_id.is_none());
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_www_validation_stops_on_chunk_eof_or_stall() -> anyhow::Result<()> {
        for cutoff in [Cutoff::Chunk, Cutoff::Eof, Cutoff::Stalled] {
            let f = undecided_text_fixture((), 8080);
            let home = f.dir.path();
            let endpoint = ValidationEndpoint::OpenRouterModels;
            let dest = validation_fixture("http://127.0.0.1:8080/models", "key", endpoint);
            let (offer, effect) = endpoint.grant_binding();
            approve_fixture(home, offer, effect, "GET", &dest, &f.proof, None);
            let fetch = fetch_validation(home, endpoint, "key", &f.proof);
            let result = with_www_cutoff(home, b"{}", cutoff, fetch).await;
            assert!(
                result.unwrap_err().is::<www::CarrierWwwUnavailable>(),
                "{cutoff:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_handle_refuses_before_inbox_and_after_waiting() -> anyhow::Result<()> {
        let f = undecided_text_fixture((), 8080);
        let home = f.dir.path();
        for initially_on in [false, true] {
            www::set_policy(home, initially_on, None)?;
            let lock = model_provider_egress_decision::transition_gate(home)
                .lock_owned()
                .await;
            let (broker, mut peer) = UnixStream::pair()?;
            let handle = handle_effect(
                broker,
                home,
                &f.request,
                &f.destination,
                || true,
                async |_| panic!("refused request reached upstream"),
            );
            tokio::pin!(handle);
            if initially_on {
                assert!(futures_util::poll!(&mut handle).is_pending());
                www::set_policy(home, false, None)?;
                drop(lock);
            }
            // With www already off, refusal must not wait for the Inbox lock.
            timeout_on_a_still_clock(Duration::from_secs(1), handle).await??;
            let mut reply = String::new();
            peer.read_to_string(&mut reply).await?;
            assert!(reply.starts_with("HTTP/1.1 403 Forbidden"));
            assert!(reply.contains("X-Elastos-Carrier-Refusal: carrier_www_unavailable"));
            assert_eq!(
                model_provider_egress_decision::offer_state(home, &f.request.offer_id)?,
                "none"
            );
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn carrier_www_handle_drops_upstream_when_reader_stalls() -> anyhow::Result<()> {
        let f = text_fixture((), 8080);
        let home = f.dir.path();
        let (broker, _stalled_reader) = UnixStream::pair()?;
        let (mut upstream, mut server) = UnixStream::pair()?;
        server.write_all(b"data: ok\n\n").await?;
        let (blocked, waiting) = tokio::sync::oneshot::channel();
        let send = handle_effect(
            broker,
            home,
            &f.request,
            &f.destination,
            || true,
            async move |stream| {
                let mut line = [0; 10];
                upstream.read_exact(&mut line).await?;
                stream.write_all(&line).await?;
                let padding = [0; 8192];
                loop {
                    match stream.try_write(&padding) {
                        Ok(_) => (),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => return Err(e),
                    }
                }
                blocked.send(()).unwrap();
                stream.write_all(&padding).await
            },
        );
        tokio::pin!(send);
        tokio::select! {
            result = &mut send => panic!("unexpected completion: {result:?}"),
            ready = waiting => ready?,
        }
        current_grant(home, &f.request, &f.destination)?;
        www::set_policy(home, false, None)?;
        let limit = ENDED_REQUEST_GRACE + 2 * AUTHORITY_CHECK_INTERVAL;
        let error = tokio::time::timeout(limit, send).await?.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(server.read(&mut [0]).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_waits_for_end_before_lookup() -> anyhow::Result<()> {
        let f = text_fixture((), 8080);
        let home = f.dir.path();
        let end = begin_hosted_end(home, &f.request.offer_id).await;
        let (mut broker, mut peer) = UnixStream::pair()?;
        // A refusal must be able to write immediately if admission is skipped.
        broker.writable().await?;
        {
            let send = forward(&mut broker, home, &f.request, &f.destination, || true);
            let send = LOOKUP_SPY.scope(|| panic!("unexpected DNS"), send);
            tokio::pin!(send);
            assert!(tokio::time::timeout(Duration::from_millis(100), &mut send)
                .await
                .is_err());
            model_provider_egress_decision::end_offer(home, &f.request.offer_id)?;
            drop(end);
            timeout_on_a_still_clock(Duration::from_secs(1), send).await??;
        }
        drop(broker);
        let mut reply = String::new();
        peer.read_to_string(&mut reply).await?;
        assert!(reply.starts_with("HTTP/1.1 403 Forbidden"));
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_end_can_drain_during_lookup() -> anyhow::Result<()> {
        let f = text_fixture((), 8080);
        let home = f.dir.path();
        let (mut broker, _peer) = UnixStream::pair()?;
        let send = forward(&mut broker, home, &f.request, &f.destination, || true);
        let lookup = LOOKUP_SPY.scope(|| std::task::Poll::Pending, send);
        tokio::pin!(lookup);
        assert!(futures_util::poll!(&mut lookup).is_pending());
        // End must take the write lock without another poll of the resolver.
        let end = begin_hosted_end(home, &f.request.offer_id);
        let _guard = timeout_on_a_still_clock(Duration::from_millis(100), end).await?;
        timeout_on_a_still_clock(Duration::from_millis(100), lookup).await??;
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_rechecks_authority_after_lookup() -> anyhow::Result<()> {
        let f = text_fixture((), 8080);
        let home = f.dir.path();
        let backend = "a".repeat(64);
        let create = EffectRequest {
            effect: "job_create".into(),
            ..f.request.clone()
        };
        let status = EffectRequest {
            effect: "job_status".into(),
            job_id: Some("job-1".into()),
            ..create.clone()
        };
        mark_job_create_attempt(home, &create, &backend)?;
        record_job_create(home, &create, &backend, br#"{"job_id":"job-1"}"#)?;
        for revoke in ["run", "job", "grant"] {
            let live = std::cell::Cell::new(true);
            let check = || {
                anyhow::ensure!(live.get(), "run ended");
                current_grant(home, &f.request, &f.destination)?;
                if revoke == "job" {
                    current_job_binding(home, &status, &backend)?;
                }
                Ok(())
            };
            check()?;
            let resolve = async {
                let client = crate::tls_provider::reqwest_client_builder()
                    .build()
                    .unwrap();
                match revoke {
                    "run" => live.set(false),
                    "job" => write_hosted_job_bindings(
                        home,
                        br#"{"schema":"elastos.model.egress-job-bindings/v1","bindings":[]}"#,
                    )
                    .unwrap(),
                    _ => update_fixture_grant(home, |file| file["grants"] = json!([])),
                }
                Ok(client)
            };
            let error = www::client(
                home,
                &f.destination.url,
                check,
                resolve,
                std::future::pending(),
            )
            .await
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                check().unwrap_err().to_string(),
                "{revoke}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_notices_downstream_close() -> anyhow::Result<()> {
        let (mut broker, peer) = UnixStream::pair()?;
        use tokio::time::timeout;
        let idle = Duration::from_millis(10);
        assert!(timeout(idle, disconnected(&mut broker)).await.is_err());
        peer.writable().await?;
        assert_eq!(peer.try_write(b"x")?, 1);
        broker.readable().await?;
        assert!(
            timeout(idle, disconnected(&mut broker)).await.is_err(),
            "a byte is not EOF"
        );
        drop(peer);
        timeout_on_a_still_clock(Duration::from_millis(500), disconnected(&mut broker)).await?;
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_stream_end_uses_the_single_marker() -> io::Result<()> {
        use www::WwwRefusal::*;
        for (reason, marker) in [
            (None, "ended"),
            (Some(WwwOff), "carrier_www_unavailable"),
            (Some(HostNotAllowed), "carrier_www_unavailable"),
            (Some(PolicyUnavailable), "carrier_www_unavailable"),
        ] {
            let error = match reason {
                Some(refusal) => anyhow::Error::new(refusal),
                None => anyhow::anyhow!("hosted access ended"),
            };
            let (mut broker, mut peer) = UnixStream::pair()?;
            let result = end_stream_for_lost_access(&mut broker, true, error).await;
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            drop(broker);
            let mut reply = String::new();
            peer.read_to_string(&mut reply).await?;
            assert_eq!(reply.matches("elastos-hosted-access").count(), 1, "{reply}");
            assert!(
                reply.contains(&format!(": elastos-hosted-access {marker}\n\n")),
                "{reply}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_cancels_silent_upstream() -> anyhow::Result<()> {
        let denied = streamed_reply_fixture().await;
        check_refusals(&denied).await?;
        let sink = denied.sink.into_std()?;
        assert_eq!(sink.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        for action in ["close", "off", "rewrite", "validation"] {
            let f = streamed_reply_fixture().await;
            let home = f.dir.path();
            www::set_policy(home, true, Some(vec!["127.0.0.1".into()]))?;
            let (mut broker, mut peer) = UnixStream::pair()?;
            let endpoint = ValidationEndpoint::OpenRouterModels;
            let request = async {
                if action == "validation" {
                    let url = format!("http://{}/models", f.sink.local_addr()?);
                    let dest = validation_fixture(&url, "key", endpoint);
                    let (offer, effect) = endpoint.grant_binding();
                    approve_fixture(home, offer, effect, "GET", &dest, &f.proof, None);
                    let result = fetch_validation(home, endpoint, "key", &f.proof).await;
                    assert!(result.unwrap_err().is::<www::CarrierWwwUnavailable>());
                } else {
                    let send = forward(&mut broker, home, &f.request, &f.destination, || true);
                    assert!(send.await.is_err());
                    drop(broker);
                }
                Ok::<_, io::Error>(())
            };
            let sink = async {
                let mut tcp = f.sink.accept().await?.0;
                read_upstream_request(&mut tcp).await;
                if action != "validation" {
                    let head =
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: ok\n\n";
                    tcp.write_all(head).await?;
                    let mut reply = Vec::new();
                    while !reply.ends_with(b"data: ok\n\n") {
                        reply.push(peer.read_u8().await?);
                    }
                }
                if action == "close" {
                    drop(peer);
                } else {
                    if action == "rewrite" {
                        let path = home.join("carrier/www-policy.json");
                        let mut policy: serde_json::Value =
                            serde_json::from_slice(&fs::read(&path)?).unwrap();
                        policy["enabled"] = json!(false);
                        fs::write(path, policy.to_string())?;
                    } else {
                        www::set_policy(home, false, None).unwrap();
                    }
                    if action != "validation" {
                        let mut rest = String::new();
                        peer.read_to_string(&mut rest).await?;
                        assert!(
                            rest.contains(": elastos-hosted-access carrier_www_unavailable\n\n")
                        );
                    }
                }
                assert_eq!(tcp.read(&mut [0]).await?, 0);
                Ok(())
            };
            let both = async { tokio::try_join!(request, sink) };
            tokio::time::timeout(Duration::from_secs(3), both).await??;
        }
        Ok(())
    }

    #[tokio::test]
    async fn carrier_www_checks_before_lookup_and_inbox() -> anyhow::Result<()> {
        check_refusals(&text_fixture((), 8080)).await
    }

    async fn check_refusals<T>(f: &StreamedReplyFixture<T>) -> anyhow::Result<()> {
        let dir = f.dir.path();
        let dest = &f.destination;
        let spy = || panic!("unexpected DNS");
        for case in ["off", "list", "empty", "run", "grant"] {
            let hosts = match case {
                "list" => Some(vec!["OTHER.test".into()]),
                "empty" => Some(vec![]),
                _ => None,
            };
            www::set_policy(dir, case != "off", hosts)?;
            if case == "grant" {
                update_fixture_grant(dir, |file| file["grants"] = json!([]));
            }
            let (mut broker, mut peer) = UnixStream::pair()?;
            let send = forward(&mut broker, dir, &f.request, dest, || case != "run");
            LOOKUP_SPY.scope(spy, send).await?;
            drop(broker);
            let mut reply = String::new();
            peer.read_to_string(&mut reply).await?;
            assert!(reply.contains("X-Elastos-Hosted-Access: refused"));
            if !matches!(case, "run" | "grant") {
                assert!(reply.contains("carrier_www_unavailable"));
                let endpoint = ValidationEndpoint::OpenRouterModels;
                let fetch = fetch_validation(dir, endpoint, "key", &f.proof);
                let error = LOOKUP_SPY.scope(spy, fetch).await.unwrap_err();
                assert_eq!(error.to_string(), "carrier_www_unavailable");
                let state =
                    model_provider_egress_decision::offer_state(dir, "validation:openrouter")?;
                assert_eq!(state, "none");
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_peer_requires_a_process_of_the_runtime_user() {
        let uid = unsafe { libc::geteuid() };
        assert_eq!(checked_peer_pid(2, uid).unwrap(), 2);
        for (pid, user) in [(-1, uid), (0, uid), (1, uid), (2, uid ^ 1)] {
            assert_eq!(
                checked_peer_pid(pid, user).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    fn caller_needs_both_the_peer_pid_and_the_original_process_birth() {
        let identity = (42, 500);
        let opener = connection_opener(42);
        assert!(model_client_matches(opener, identity, Some(identity)));
        assert!(!model_client_matches(43, identity, Some(identity)));
        assert!(!model_client_matches(opener, identity, Some((42, 501))));
        assert!(!model_client_matches(opener, identity, None));
        #[cfg(target_os = "linux")]
        assert!(!model_client_matches(42, identity, Some(identity)));
    }

    #[tokio::test]
    async fn broker_identifies_the_connecting_child_and_refuses_an_unbound_caller() {
        const SOCKET: &str = "ELASTOS_TEST_HOSTED_PEER_SOCKET";
        if let Some(path) = std::env::var_os(SOCKET) {
            for _ in 0..2 {
                let mut stream = UnixStream::connect(PathBuf::from(&path)).await.unwrap();
                // Send nothing. Admission must finish before the first request byte.
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            }
            return;
        }
        let fixture = streamed_reply_fixture().await;
        let home = fixture.dir.path();
        let bridge = Arc::new(ProviderBridge::from_io(
            tokio::io::empty(),
            tokio::io::sink(),
        ));
        let sockets = tempfile::tempdir_in("/tmp").unwrap();
        let listener = UnixListener::bind(sockets.path().join("start")).unwrap();
        let err = start(listener, bridge.clone(), home.to_owned()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(err.to_string(), "model identity changed");

        let path = sockets.path().join("peer");
        let listener = UnixListener::bind(&path).unwrap();
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .arg("broker_identifies_the_connecting_child_and_refuses_an_unbound_caller")
            .env(SOCKET, &path)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let child_pid = child.id().unwrap();
        assert_ne!(child_pid, std::process::id());
        tokio::time::timeout(Duration::from_secs(10), async {
            for expected in [std::process::id(), child_pid] {
                let (stream, _) = listener.accept().await.unwrap();
                assert_eq!(peer_pid(&stream).unwrap(), child_pid);
                let err = handle(stream, &bridge, (expected, 1), &PaidRuns::default(), home)
                    .await
                    .unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(err.to_string(), "wrong model client");
            }
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .unwrap();
        let sink = fixture.sink.into_std().unwrap();
        assert_eq!(sink.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }

    async fn read_upstream_request(socket: &mut tokio::net::TcpStream) {
        let mut bytes = vec![0u8; 4096];
        let _ = socket.read(&mut bytes).await.unwrap();
    }

    fn shrink_unix_stream_buffers(stream: &impl AsRawFd) {
        let fd = stream.as_raw_fd();
        // 8192 keeps Linux small-write fill above the 99-byte head. A 2048
        // shrink filled only 125 bytes on 64-bit Linux, 26 bytes past the head.
        let size: libc::c_int = 8192;
        for option in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    option,
                    (&size as *const libc::c_int).cast(),
                    std::mem::size_of_val(&size) as libc::socklen_t,
                )
            };
            assert_eq!(rc, 0, "unix stream buffer");
        }
    }

    /// Bytes already written to the Unix pair and not yet read by the provider.
    fn unix_unread_bytes(stream: &impl AsRawFd) -> usize {
        let mut queued: libc::c_int = 0;
        let rc = unsafe { libc::ioctl(stream.as_raw_fd(), libc::FIONREAD, &mut queued) };
        assert_eq!(rc, 0, "unix unread");
        assert!(queued >= 0, "unix unread");
        queued as usize
    }

    /// True when `poll` reports `events` on this socket without waiting.
    fn unix_fd_ready(stream: &impl AsRawFd, events: libc::c_short) -> bool {
        let mut pfd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        assert!(rc >= 0, "unix poll");
        rc > 0 && (pfd.revents & events) != 0
    }

    /// Bytes a shrunk Unix pair holds when the reader never reads. Fill uses
    /// the same `write_all` pieces as `forward`, because Linux charges each
    /// small Unix write as its own buffer slot. A 512-byte fill can report
    /// thousands of unread bytes while those small writes already block.
    async fn unix_pair_unread_capacity() -> usize {
        let capacity = unix_pair_forward_write_unread().await;
        assert!(
            capacity > STALLED_REPLY_HEAD.len() + 3,
            "shrunk unix pair holds the head and a body write: {capacity}"
        );
        assert!(
            capacity > STALLED_END_CHUNK.len(),
            "shrunk unix pair holds the End chunk: {capacity}"
        );
        capacity
    }

    /// Fill a shrunk pair with the same `write_all` pieces `forward` uses:
    /// the response head, then `9\r\n`, `data: x\n\n`, `\r\n` for each line.
    /// Linux charges each small Unix write as its own `sk_buff`, so this
    /// payload can sit far below a 512-byte fill of the same pair.
    async fn unix_pair_forward_write_unread() -> usize {
        const FILL_BOUND: usize = 1024 * 1024;
        let (writer, reader) = UnixStream::pair().unwrap();
        shrink_unix_stream_buffers(&writer);
        shrink_unix_stream_buffers(&reader);
        writer.writable().await.unwrap();
        let line = b"data: x\n\n";
        let header = format!("{:X}\r\n", line.len());
        let mut pieces: Vec<&[u8]> = vec![STALLED_REPLY_HEAD];
        let mut written = 0usize;
        let mut spins = 0usize;
        let mut piece = 0usize;
        loop {
            if piece >= pieces.len() {
                pieces.push(header.as_bytes());
                pieces.push(line);
                pieces.push(b"\r\n");
            }
            let chunk = pieces[piece];
            let mut rest = chunk;
            let mut blocked = false;
            while !rest.is_empty() {
                match writer.try_write(rest) {
                    Ok(0) => {
                        blocked = true;
                        break;
                    }
                    Ok(n) => {
                        written = written.saturating_add(n);
                        assert!(
                            written <= FILL_BOUND,
                            "unix forward fill stayed bounded: {written}"
                        );
                        rest = &rest[n..];
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if unix_fd_ready(&writer, libc::POLLOUT) {
                            spins = spins.saturating_add(1);
                            assert!(
                                spins <= FILL_BOUND,
                                "unix forward fill retries stayed bounded: {spins}"
                            );
                            writer.writable().await.unwrap();
                            continue;
                        }
                        blocked = true;
                        break;
                    }
                    Err(error) => panic!("unix forward fill: {error}"),
                }
            }
            if blocked {
                break;
            }
            piece = piece.saturating_add(1);
        }
        unix_unread_bytes(&reader)
    }

    /// The chunked 200 head `write_response_head` writes for this fixture.
    const STALLED_REPLY_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\n\
Content-Type: text/event-stream\r\n\
Transfer-Encoding: chunked\r\n\
Connection: close\r\n\
\r\n";

    /// Chunked framing Runtime writes for the hosted-access End line.
    /// `write_all` of this 37-byte chunk needs that much free space.
    const STALLED_END_CHUNK: &[u8] = b"1F\r\n: elastos-hosted-access ended\n\n\r\n";

    /// True when End may treat the unread pair as full: body bytes have
    /// arrived and free space cannot hold the End chunk. On 64-bit Linux a
    /// shrunk pair filled with Runtime's small writes can hold fewer than
    /// head + End bytes, so the head alone already leaves too little room
    /// for End. Treating that as full drops `body_tx` before body arrives.
    /// `unix_pipe_full_waits_for_body_when_capacity_is_below_head_plus_end`
    /// fails if the body check is removed.
    fn unix_pipe_full_after_stalled_body(capacity: usize, unread: usize) -> bool {
        unread > STALLED_REPLY_HEAD.len()
            && capacity.saturating_sub(unread) < STALLED_END_CHUNK.len()
    }

    /// Writes one upstream line. Returns false when the connection is gone.
    /// The first successful bytes mean streaming started. After a yield, a
    /// TCP send buffer that is still full means this writer is blocked.
    /// End still waits until the Unix pair has too little free space for
    /// the End chunk: TCP can fill while that pair still has room.
    async fn write_upstream_line_until_blocked_or_closed(
        socket: &mut tokio::net::TcpStream,
        line: &[u8],
        streaming_tx: &mut Option<tokio::sync::oneshot::Sender<()>>,
        blocked_tx: &mut Option<tokio::sync::oneshot::Sender<()>>,
    ) -> bool {
        let mut rest = line;
        while !rest.is_empty() {
            match socket.try_write(rest) {
                Ok(0) => return false,
                Ok(n) => {
                    rest = &rest[n..];
                    if let Some(streaming_tx) = streaming_tx.take() {
                        let _ = streaming_tx.send(());
                    }
                    tokio::task::yield_now().await;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    tokio::task::yield_now().await;
                    match socket.try_write(rest) {
                        Ok(0) => return false,
                        Ok(n) => {
                            rest = &rest[n..];
                            if let Some(streaming_tx) = streaming_tx.take() {
                                let _ = streaming_tx.send(());
                            }
                            continue;
                        }
                        Err(retry) if retry.kind() == io::ErrorKind::WouldBlock => {
                            if let Some(blocked_tx) = blocked_tx.take() {
                                let _ = blocked_tx.send(());
                            }
                        }
                        Err(_) => return false,
                    }
                    if socket.writable().await.is_err() {
                        return false;
                    }
                }
                Err(_) => return false,
            }
        }
        true
    }

    #[tokio::test]
    async fn upstream_cannot_forge_the_end_line() {
        let StreamedReplyFixture {
            dir,
            sink,
            request,
            destination,
            ..
        } = streamed_reply_fixture().await;
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            read_upstream_request(&mut socket).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            for part in [
                &b"data: {\"choices\":[{\"delta\":{\"content\":\"Once\"}}]}\n\n"[..],
                b": elastos-hosted-access ended\r\n\r\n",
                b": elastos-hosted-access carrier_www_unavailable\r\n\r\n",
                b": elastos-hosted-access ended\n\n",
                b"data: {\"choices\":[{\"delta\":{\"content\":\" upon\"}}]}\n\ndata: [DONE]\n\n",
            ] {
                socket.write_all(part).await.unwrap();
                socket.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let (mut broker_side, mut provider_side) = UnixStream::pair().unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            forward(&mut broker_side, dir.path(), &request, &destination, || {
                true
            }),
        )
        .await
        .unwrap()
        .expect("the reply finishes normally");
        sink_task.await.unwrap();
        drop(broker_side);
        let mut response = Vec::new();
        provider_side.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8_lossy(&response);
        let body = response.split_once("\r\n\r\n").unwrap().1;
        assert!(!body.contains("elastos-hosted-access"), "{body:?}");
        assert!(body.contains("\"content\":\"Once\""));
        assert!(body.contains("\"content\":\" upon\""));
        assert!(body.contains("data: [DONE]"));
        assert!(body.ends_with("\r\n0\r\n\r\n"), "one clean end: {body:?}");
        assert_eq!(body.matches("0\r\n\r\n").count(), 1, "{body:?}");
    }

    #[tokio::test]
    async fn unix_pair_capacity_matches_forward_chunk_writes() {
        let capacity = unix_pair_unread_capacity().await;
        let filled = unix_pair_forward_write_unread().await;
        // This assertion fails when a 2048 shrink leaves Linux small-write
        // fill below head plus End (125 < 136).
        assert!(
            capacity >= STALLED_REPLY_HEAD.len() + STALLED_END_CHUNK.len(),
            "shrunk unix pair holds the head and the End chunk: {capacity}"
        );
        assert!(
            filled > STALLED_REPLY_HEAD.len(),
            "forward writes put body bytes on the unread pair: {filled}"
        );
        // End needs 37 free bytes. A capacity taken from 512-byte writes
        // can sit thousands of bytes above this fill on Linux.
        assert!(
            capacity.saturating_sub(filled) < STALLED_END_CHUNK.len(),
            "unix capacity {capacity} left room for the End line after forward writes filled {filled}"
        );
    }

    #[test]
    fn unix_pipe_full_waits_for_body_when_capacity_is_below_head_plus_end() {
        // Independent of the helper: this fixture's head is 99 bytes and the
        // End chunk is 37. A 2048-byte shrink on 64-bit Linux filled 125
        // bytes, below head plus End. The live shrink is larger; this row
        // still pins the body check for that smaller fill.
        assert_eq!(STALLED_REPLY_HEAD.len(), 99);
        assert_eq!(STALLED_END_CHUNK.len(), 37);
        let linux_small_write_capacity = 125usize;
        let after_head = 99usize;
        assert!(
            linux_small_write_capacity < 99 + 37,
            "this row is the Linux case where head plus End exceed capacity"
        );
        assert!(
            linux_small_write_capacity.saturating_sub(after_head) < 37,
            "after the head alone, Linux free space cannot hold the End chunk"
        );
        assert!(
            !unix_pipe_full_after_stalled_body(linux_small_write_capacity, after_head),
            "the head alone is not a filled pipe: body bytes have not arrived"
        );
        let after_body = 100usize;
        assert!(
            unix_pipe_full_after_stalled_body(linux_small_write_capacity, after_body),
            "once body bytes arrive and free space cannot hold End, the pipe is full"
        );
        let roomy_capacity = 8192usize;
        assert!(
            !unix_pipe_full_after_stalled_body(roomy_capacity, after_head),
            "a roomy pair still has room for End after the head alone"
        );
        assert!(
            unix_pipe_full_after_stalled_body(roomy_capacity, roomy_capacity),
            "a filled roomy pair cannot hold the End chunk"
        );
    }

    #[tokio::test]
    async fn end_drops_a_reply_whose_provider_stopped_reading() {
        let StreamedReplyFixture {
            dir,
            proof,
            sink,
            request,
            destination,
            decision,
        } = streamed_reply_fixture().await;
        let (streaming_tx, streaming_rx) = tokio::sync::oneshot::channel();
        let (blocked_tx, blocked_rx) = tokio::sync::oneshot::channel();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let (filled_sink_tx, filled_sink_rx) = tokio::sync::oneshot::channel();
        let upstream_closed = Arc::new(AtomicBool::new(false));
        let sink_closed = Arc::clone(&upstream_closed);
        // The provider side is never read.
        let (mut broker_side, provider_side) = UnixStream::pair().unwrap();
        shrink_unix_stream_buffers(&broker_side);
        shrink_unix_stream_buffers(&provider_side);
        let pipe_capacity = unix_pair_unread_capacity().await;
        let unread_bytes = Arc::new(AtomicUsize::new(0));
        let sink_unread = Arc::clone(&unread_bytes);
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            read_upstream_request(&mut socket).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            // Body starts only after `forward` has written the response head
            // onto the Unix pair. Otherwise this task can fill TCP and report
            // `WouldBlock` before `forward` has written a byte.
            filled_sink_rx.await.unwrap();
            // Short lines keep each Unix `write_all` smaller than the End
            // chunk. A 500-byte `write_all` can block with hundreds of bytes
            // still free, and End would then write the End line into that gap.
            let line = "data: x\n\n";
            let long = line.repeat(1_000);
            let mut streaming_tx = Some(streaming_tx);
            let mut blocked_tx = Some(blocked_tx);
            loop {
                // Sample unread before the write. The write yields, and
                // `provider_hold` can store this line's bytes during that
                // yield. A sample after the write would already include
                // them, and the wait would never see unread grow.
                let before = sink_unread.load(Ordering::SeqCst);
                let has_room = pipe_capacity.saturating_sub(before) >= STALLED_END_CHUNK.len();
                // Upstream keeps streaming until Runtime drops the response. What
                // is left to fill then is the TCP buffer, hundreds of kilobytes.
                // Short lines would need much of the 30 s on a busy computer.
                let text = if has_room { line } else { long.as_str() };
                if !write_upstream_line_until_blocked_or_closed(
                    &mut socket,
                    text.as_bytes(),
                    &mut streaming_tx,
                    &mut blocked_tx,
                )
                .await
                {
                    break;
                }
                // Flush one short line at a time so Runtime cannot coalesce a
                // large `write_all` that blocks with room left for the End line.
                if socket.flush().await.is_err() {
                    break;
                }
                // Wait until that line reaches the Unix pair, but only while
                // the pair still has room. After it is full, keep writing so
                // the TCP send buffer can fill and report `WouldBlock`.
                if has_room {
                    // 30_000 waits of 1 ms match the 30 s hang guard.
                    let mut waits = 0usize;
                    loop {
                        if sink_unread.load(Ordering::SeqCst) > before {
                            break;
                        }
                        waits = waits.saturating_add(1);
                        assert!(
                            waits <= 30_000,
                            "unix unread grew after a short upstream line"
                        );
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }
            }
            sink_closed.store(true, Ordering::SeqCst);
            let _ = closed_tx.send(());
        });
        let (filled_tx, filled_rx) = tokio::sync::oneshot::channel();
        let (body_tx, body_rx) = tokio::sync::oneshot::channel();
        let (pipe_full_tx, pipe_full_rx) = tokio::sync::oneshot::channel();
        let provider_hold = tokio::spawn(async move {
            provider_side.readable().await.unwrap();
            // Record unread before the sink starts. Otherwise the sink can
            // sample 0, see the head as growth, and skip waiting for body.
            let unread = unix_unread_bytes(&provider_side);
            unread_bytes.store(unread, Ordering::SeqCst);
            let _ = filled_tx.send(());
            let _ = filled_sink_tx.send(());
            // The head stays unread, so `readable` remains ready. Yield until
            // body bytes have arrived and free space cannot hold the End
            // chunk; TCP `WouldBlock` can fire while this pipe still has room
            // for that line. On Linux the head alone can already leave too
            // little room for End, so body must arrive first.
            let mut body_tx = Some(body_tx);
            // 30_000 waits of 1 ms match the 30 s hang guard.
            let mut waits = 0usize;
            loop {
                let unread = unix_unread_bytes(&provider_side);
                unread_bytes.store(unread, Ordering::SeqCst);
                if unread > STALLED_REPLY_HEAD.len() {
                    if let Some(body_tx) = body_tx.take() {
                        let _ = body_tx.send(());
                    }
                }
                // End only after body bytes arrived and free space cannot
                // hold the End chunk.
                if unix_pipe_full_after_stalled_body(pipe_capacity, unread) {
                    let _ = pipe_full_tx.send(());
                    break;
                }
                waits = waits.saturating_add(1);
                assert!(
                    waits <= 30_000,
                    "unread provider pipe was not full after body: {unread} unread of {pipe_capacity}"
                );
                // A 1 ms pause lets `forward` keep writing under CPU load.
                // `yield_now` alone can spin this task and starve the writer.
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            // Hold the unread provider side until the test takes it back.
            provider_side
        });
        let guard = RequestGrant::hold(dir.path(), &request, &destination);
        create_grant_after_decision(
            dir.path(),
            &request.offer_id,
            &request.effect,
            request.method.as_str(),
            &destination,
            None,
            Some((&request.run_id, &request.request_id)),
        )
        .unwrap();
        let data_dir = dir.path().to_path_buf();
        // Hang guards only. Product End grace is 1 s, then the 250 ms authority
        // check; both are shorter than these 30 s outer waits, which are not
        // the measured result.
        const HANG: Duration = Duration::from_secs(30);
        let ender = tokio::spawn(async move {
            tokio::time::timeout(HANG, async {
                streaming_rx.await.unwrap();
                filled_rx.await.unwrap();
                body_rx.await.unwrap();
                // TCP `WouldBlock` is not enough: loopback can fill the TCP
                // send buffer while the Unix pipe still has room for the End
                // line. End only after that free space cannot hold the End
                // chunk and the writer stays blocked.
                pipe_full_rx.await.unwrap();
                blocked_rx.await.unwrap();
            })
            .await
            .expect("the unread provider pipe fills and the upstream writer blocks");
            assert!(
                !upstream_closed.load(Ordering::SeqCst),
                "upstream stayed open until End"
            );
            model_provider_egress_decision::end_decision(&data_dir, &decision, &proof).unwrap();
        });
        let finished = tokio::time::timeout(
            HANG,
            drive_forward(
                forward(&mut broker_side, dir.path(), &request, &destination, || {
                    true
                }),
                || true,
                || current_grant(dir.path(), &request, &destination).is_ok(),
            ),
        )
        .await;
        assert!(
            finished.is_ok(),
            "End stops a request whose provider stopped reading"
        );
        let result = finished.unwrap();
        assert_eq!(
            result.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied,
            "End refuses the stalled reply"
        );
        ender.await.unwrap();
        drop(guard);
        let mut provider_side = tokio::time::timeout(HANG, provider_hold)
            .await
            .expect("provider hold finishes")
            .unwrap();
        drop(broker_side);
        let mut unread = Vec::new();
        tokio::time::timeout(HANG, provider_side.read_to_end(&mut unread))
            .await
            .expect("provider unread bytes finish")
            .unwrap();
        assert!(
            unread.starts_with(STALLED_REPLY_HEAD),
            "the unread provider side still starts with the response head"
        );
        assert!(
            unread.len() > STALLED_REPLY_HEAD.len(),
            "the unread provider side still holds more than the response head: {}",
            unread.len()
        );
        assert!(
            pipe_capacity.saturating_sub(unread.len()) < STALLED_END_CHUNK.len(),
            "the unread provider pipe left room for the End line: {} free of {pipe_capacity}",
            pipe_capacity.saturating_sub(unread.len())
        );
        let unread_text = String::from_utf8_lossy(&unread);
        assert!(
            !unread_text.contains(": elastos-hosted-access ended"),
            "End dropped the stalled reply before Runtime wrote the End line: {unread_text:?}"
        );
        let closed = tokio::time::timeout(HANG, closed_rx).await;
        assert!(
            matches!(closed, Ok(Ok(()))),
            "after End the upstream side sees the closed connection"
        );
        assert!(
            !grant_file(dir.path())
                .unwrap()
                .grants
                .iter()
                .any(|grant| { grant.request_id.as_deref() == Some(request.request_id.as_str()) }),
            "the request grant is gone"
        );
        let sink_joined = tokio::time::timeout(HANG, sink_task).await;
        assert!(
            sink_joined.is_ok(),
            "upstream writer ends after the connection closes"
        );
        sink_joined.unwrap().unwrap();
    }

    #[tokio::test]
    async fn end_during_a_streamed_reply_is_reported_on_its_own_line() {
        let StreamedReplyFixture {
            dir,
            proof,
            sink,
            request,
            destination,
            decision,
        } = streamed_reply_fixture().await;
        let (streaming_tx, streaming_rx) = tokio::sync::oneshot::channel();
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut bytes = vec![0u8; 4096];
            let _ = socket.read(&mut bytes).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            socket
                .write_all(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"Once\"}}]}\n\ndata: {\"partial",
                )
                .await
                .unwrap();
            socket.flush().await.unwrap();
            streaming_tx.send(()).unwrap();
            tokio::time::sleep(Duration::from_secs(10)).await;
            drop(socket);
        });
        let (mut broker_side, mut provider_side) = UnixStream::pair().unwrap();
        let data_dir = dir.path().to_path_buf();
        let ender = tokio::spawn(async move {
            streaming_rx.await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            model_provider_egress_decision::end_decision(&data_dir, &decision, &proof).unwrap();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            forward(&mut broker_side, dir.path(), &request, &destination, || {
                true
            }),
        )
        .await
        .expect("End stops the streamed reply");
        assert!(result.is_err());
        ender.await.unwrap();
        drop(broker_side);
        let mut response = Vec::new();
        provider_side.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8_lossy(&response);
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        let body = response.split_once("\r\n\r\n").unwrap().1;
        assert!(body.contains("\"content\":\"Once\""));
        assert!(
            !body.contains("partial"),
            "a partial line is never forwarded"
        );
        assert!(
            body.contains("\n: elastos-hosted-access ended\n\n"),
            "End is reported on its own line: {body:?}"
        );
        sink_task.abort();
    }

    #[tokio::test]
    async fn exact_fixture_grant_routes_one_text_effect_and_revoke_denies_next_effect() {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let path = format!("http://127.0.0.1:{port}/openrouter/api/v1/chat/completions");
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![json!({
                "id":"model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "title":"Fixture",
                "operation":"text.generate",
                "input_modalities":["text/plain"],
                "output_modalities":["text/plain"],
                "enabled":true,
                "policy":{"inline_output_bytes_limit":128},
                "adapter":{
                    "kind":"open_ai_compatible_text",
                    "api_url":"https://openrouter.ai/api/v1/chat/completions",
                    "api_key":"fixture-secret",
                    "model":"fixture/model",
                    "hosted":{
                        "backend_provider_label":"OpenRouter",
                        "selection_mode":"pinned",
                        "privacy_policy_ref":"fixture:privacy:v1",
                        "terms_ref":"fixture:terms:v1",
                        "upstream_routing_fallback_assertion":"operator_asserted_disabled"
                    }
                }
            })],
        )
        .unwrap();
        let root = dir.path().join("providers/model-provider");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url":format!("http://127.0.0.1:{port}/models"),
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models"),
                "openrouter_chat_url":path,
            })
            .to_string()
            .as_bytes(),
        );
        let request = EffectRequest {
            offer_id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            effect: "text".into(),
            run_id: format!("run:sha256:{}", "0".repeat(64)),
            request_id: "fixture-request".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body:
                br#"{"model":"wrong/model","model":"fixture/model","messages":[],"max_tokens":32}"#
                    .to_vec(),
        };
        let destination = resolve_effect(dir.path(), &request).unwrap();
        assert_eq!(destination.url.as_str(), path);
        assert!(current_grant(dir.path(), &request, &destination).is_err());
        approve_fixture(
            dir.path(),
            &request.offer_id,
            "text",
            "POST",
            &destination,
            &proof,
            Some((&request.run_id, &request.request_id)),
        );
        let grant_path = root.join("egress-grants.json");
        let valid_grant = fs::read(&grant_path).unwrap();
        update_fixture_grant(dir.path(), |file| {
            file["grants"][0].as_object_mut().unwrap().remove("run_id");
        });
        assert!(current_grant(dir.path(), &request, &destination).is_err());
        let (mut denied, mut denied_peer) = UnixStream::pair().unwrap();
        forward(&mut denied, dir.path(), &request, &destination, || true)
            .await
            .unwrap();
        denied.shutdown().await.unwrap();
        let mut denial = String::new();
        denied_peer.read_to_string(&mut denial).await.unwrap();
        assert!(denial.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(denial.contains("X-Elastos-Hosted-Access: refused"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), sink.accept())
                .await
                .is_err()
        );
        fs::write(&grant_path, &valid_grant).unwrap();
        current_grant(dir.path(), &request, &destination).unwrap();
        let (mut denied, mut denied_peer) = UnixStream::pair().unwrap();
        forward(&mut denied, dir.path(), &request, &destination, || false)
            .await
            .unwrap();
        denied.shutdown().await.unwrap();
        let mut denial = String::new();
        denied_peer.read_to_string(&mut denial).await.unwrap();
        assert!(denial.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(denial.contains("X-Elastos-Hosted-Access: refused"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), sink.accept())
                .await
                .is_err()
        );
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut bytes = vec![0u8; 4096];
            let count = socket.read(&mut bytes).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
            (sink, String::from_utf8_lossy(&bytes[..count]).to_string())
        });
        let (mut broker_side, mut provider_side) = UnixStream::pair().unwrap();
        forward(&mut broker_side, dir.path(), &request, &destination, || {
            true
        })
        .await
        .unwrap();
        broker_side.shutdown().await.unwrap();
        let mut response = String::new();
        provider_side.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        let (sink, observed) = sink_task.await.unwrap();
        assert!(observed.starts_with("POST /openrouter/api/v1/chat/completions "));
        assert!(!observed.contains("wrong/model"));
        assert!(
            observed.contains("authorization: Bearer fixture-secret")
                || observed.contains("Authorization: Bearer fixture-secret")
        );
        let continued = EffectRequest {
            run_id: format!("run:sha256:{}", "1".repeat(64)),
            request_id: "fixture-continue".into(),
            ..request.clone()
        };
        assert!(current_grant(dir.path(), &continued, &destination).is_err());
        create_grant_after_decision(
            dir.path(),
            &continued.offer_id,
            "text",
            "POST",
            &destination,
            None,
            Some((&continued.run_id, &continued.request_id)),
        )
        .unwrap();
        current_grant(dir.path(), &continued, &destination).unwrap();
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let slow_sink = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut first = [0u8; 1];
            socket.read_exact(&mut first).await.unwrap();
            accepted_tx.send(()).unwrap();
            let _ = release_rx.await;
            drop(socket);
            sink
        });
        let (mut slow, mut slow_peer) = UnixStream::pair().unwrap();
        let slow_send = forward(&mut slow, dir.path(), &continued, &destination, || true);
        let end_during_send = async {
            accepted_rx.await.unwrap();
            let end = tokio::time::timeout(
                Duration::from_secs(1),
                begin_hosted_end(dir.path(), &continued.offer_id),
            )
            .await
            .expect("End must cancel an unresolved send promptly");
            drop(end);
        };
        let (slow_result, ()) = tokio::join!(slow_send, end_during_send);
        slow_result.unwrap();
        slow.shutdown().await.unwrap();
        let mut slow_response = String::new();
        slow_peer.read_to_string(&mut slow_response).await.unwrap();
        assert!(slow_response.starts_with("HTTP/1.1 502 Bad Gateway"));
        release_tx.send(()).unwrap();
        let sink = slow_sink.await.unwrap();
        let end = begin_hosted_end(dir.path(), &continued.offer_id).await;
        let (mut racing, mut racing_peer) = UnixStream::pair().unwrap();
        {
            let racing_send = forward(&mut racing, dir.path(), &continued, &destination, || true);
            tokio::pin!(racing_send);
            assert!(
                tokio::time::timeout(Duration::from_millis(200), &mut racing_send)
                    .await
                    .is_err(),
                "a send must wait while End owns admission"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(100), sink.accept())
                    .await
                    .is_err(),
                "End must prevent a new upstream request before its decision write"
            );
            model_provider_egress_decision::end_offer(dir.path(), &request.offer_id).unwrap();
            drop(end);
            racing_send.await.unwrap();
        }
        racing.shutdown().await.unwrap();
        let mut racing_response = String::new();
        racing_peer
            .read_to_string(&mut racing_response)
            .await
            .unwrap();
        assert!(racing_response.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(current_grant(dir.path(), &request, &destination).is_err());
        assert!(current_grant(dir.path(), &continued, &destination).is_err());
        let (mut denied, mut denied_peer) = UnixStream::pair().unwrap();
        forward(&mut denied, dir.path(), &continued, &destination, || true)
            .await
            .unwrap();
        denied.shutdown().await.unwrap();
        let mut denial = String::new();
        denied_peer.read_to_string(&mut denial).await.unwrap();
        assert!(denial.contains("X-Elastos-Hosted-Access: refused"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), sink.accept())
                .await
                .is_err()
        );
        let mut other = EffectRequest {
            effect: "decisions".into(),
            ..request
        };
        assert!(current_grant(dir.path(), &other, &destination).is_err());
        other.effect = "text".into();
        other.offer_id = "model:hosted-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
        assert!(current_grant(dir.path(), &other, &destination).is_err());
    }

    #[test]
    fn home_pays_once_for_a_run_and_only_within_the_daily_limit() {
        use crate::api::hosted_limits::set;
        const OFFER: &str = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let request = |run: &str, effect: &str| EffectRequest {
            offer_id: OFFER.into(),
            effect: effect.into(),
            run_id: run.into(),
            request_id: format!("request-{run}"),
            job_id: None,
            method: reqwest::Method::POST,
            body: Vec::new(),
        };
        let paid = PaidRuns::default();
        let cost = |run, effect| admit_cost(home, &request(run, effect), &paid, |_| true);
        for effect in ["text", "responses", "decisions"] {
            assert_eq!(cost(effect, effect), Ok(()));
            assert_eq!(cost(effect, effect), Err(None), "{effect}: paid twice");
        }
        // Runs that ended are forgotten; they are refused before this question.
        let next = request("next", "text");
        assert_eq!(
            admit_cost(home, &next, &paid, |run| run.1 == "text"),
            Ok(())
        );
        assert_eq!(paid.0.lock().unwrap().len(), 2);

        set(home, OFFER, Some(2)).unwrap();
        assert_eq!(cost("a", "text"), Ok(()));
        assert_eq!(cost("job", "job_create"), Ok(()));
        for (run, effect) in [("b", "text"), ("other-job", "job_create")] {
            assert_eq!(cost(run, effect), Err(Some("limit")), "{effect}");
        }
        // Asking about a job and ending it stay possible.
        assert_eq!(cost("job", "job_status"), Ok(()));
        assert_eq!(cost("job", "job_cancel"), Ok(()));
    }

    #[test]
    fn a_request_ends_soon_after_the_limit_of_its_offer() {
        let dir = tempfile::tempdir().unwrap();
        let offer = |id: &str, limit: u64| {
            json!({"id": id, "policy": {"runtime_ms_limit": limit},
                "adapter": {"kind": "open_ai_compatible_text"}})
        };
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![offer("usual", 120_000), offer("endless", u64::MAX)],
        )
        .unwrap();
        for (id, limit) in [
            ("usual", Duration::from_secs(125)),
            ("endless", STREAM_TIMEOUT),
            ("gone", STREAM_TIMEOUT),
        ] {
            assert_eq!(effect_time_limit(dir.path(), id), limit, "{id}");
        }
    }

    enum BrokerCase {
        TextV1,
        TextV2,
        #[cfg(target_os = "linux")]
        OtherPid,
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn confined_broker_rejects_changed_prompt_for_active_run() {
        confined_broker_text_fixture(BrokerCase::TextV1).await;
    }

    #[tokio::test]
    async fn confined_broker_text_v2_preserves_exact_conversation() {
        confined_broker_text_fixture(BrokerCase::TextV2).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn live_broker_refuses_a_different_pid_before_reading() {
        confined_broker_text_fixture(BrokerCase::OtherPid).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn live_broker_admits_the_provider_and_stops_after_shutdown() {
        confined_broker_text_fixture(BrokerCase::TextV1).await;
    }

    async fn confined_broker_text_fixture(case: BrokerCase) {
        let v2 = matches!(case, BrokerCase::TextV2);
        let heavy = crate::test_support::enter_heavy_test().await;
        use elastos_model_contract::{
            model_input_hash, model_run_id, RuntimeCreateBinding, RUNTIME_CREATE_BINDING_SCHEMA,
        };
        use elastos_runtime::provider::bridge::{ProviderRequest, ProviderResponse};

        let dir = Arc::new(tempfile::tempdir().unwrap());
        let proof = admin_proof(dir.path());
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/openrouter/api/v1/chat/completions");
        let offer_id = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let request_id = "fixture-bound-request";
        let messages = if v2 {
            json!([
                {"role":"system","content":"Be concise."},
                {"role":"user","content":"first"},
                {"role":"assistant","content":"reply"},
                {"role":"user","content":"authorized text"}
            ])
        } else {
            json!([{"role":"user","content":"authorized text"}])
        };
        let input = if v2 {
            json!({"schema":elastos_model_contract::TEXT_INPUT_V2_SCHEMA,"messages":messages})
        } else {
            json!({"schema":elastos_model_contract::TEXT_INPUT_V1_SCHEMA,"prompt":"authorized text"})
        };
        let binding = RuntimeCreateBinding {
            schema: RUNTIME_CREATE_BINDING_SCHEMA.into(),
            principal_id: "principal:fixture".into(),
            session_id: "session:fixture".into(),
            capsule_id: "assistant".into(),
            grant_id: "grant:fixture".into(),
            request_id: request_id.into(),
            offer_id: offer_id.into(),
            operation: "text.generate".into(),
            input_hash: model_input_hash(&input).unwrap(),
        };
        let run_id = model_run_id(&binding);
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![json!({
                "id":offer_id,"title":"Fixture","operation":"text.generate",
                "input_modalities":["text/plain"],"output_modalities":["text/plain"],"enabled":true,
                "policy":{"inline_output_bytes_limit":128},
                "adapter":{
                    "kind":"open_ai_compatible_text",
                    "api_url":"https://openrouter.ai/api/v1/chat/completions",
                    "api_key":"fixture-secret","model":"fixture/model",
                    "hosted":{
                        "backend_provider_label":"OpenRouter","selection_mode":"pinned",
                        "privacy_policy_ref":"fixture:privacy:v1","terms_ref":"fixture:terms:v1",
                        "upstream_routing_fallback_assertion":"operator_asserted_disabled"
                    }
                }
            })],
        )
        .unwrap();
        let root = dir.path().join("providers/model-provider");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url":format!("http://127.0.0.1:{port}/models"),
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models"),
                "openrouter_chat_url":url,
            })
            .to_string()
            .as_bytes(),
        );
        let altered = EffectRequest {
            offer_id: offer_id.into(),
            effect: "text".into(),
            run_id: run_id.clone(),
            request_id: request_id.into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: serde_json::to_vec(
                &json!({"model":"fixture/model","stream":true,"max_tokens":32,
                "messages":[{"role":"user","content":"changed text"}]}),
            )
            .unwrap(),
        };
        let destination = resolve_effect(dir.path(), &altered).unwrap();
        let (bridge, hosted_listener, socket) = spawn_hosted_probe(&dir, &heavy, None).await;
        let hosted_socket = socket.as_str();
        #[cfg(target_os = "linux")]
        if matches!(case, BrokerCase::OtherPid) {
            let identity = bridge.confined_model_identity().unwrap();
            let mut client = tokio::process::Command::new("python3")
                .args(["-c", "import socket, sys; client = socket.socket(socket.AF_UNIX); client.connect(sys.argv[1]); client.recv(1)"])
                .arg(hosted_socket)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (stream, _) = hosted_listener.accept().await.unwrap();
            let peer = peer_pid(&stream).unwrap();
            assert_eq!(Some(peer), client.id());
            assert!(peer != identity.0 && peer != std::process::id());
            let paid = PaidRuns::default();
            let result = handle(stream, &bridge, identity, &paid, dir.path());
            let error = tokio::time::timeout(Duration::from_secs(2), result)
                .await
                .expect("the broker waited for request bytes")
                .unwrap_err();
            assert_eq!(bridge.confined_model_identity(), Some(identity));
            bridge.shutdown().await.unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(error.to_string(), "wrong model client");
            client.wait().await.unwrap();
            return;
        }
        // Shutdown removes the socket's folder. A second name still shows whether anybody listens.
        #[cfg(target_os = "linux")]
        let kept_socket = dir.path().join("kept.sock");
        #[cfg(target_os = "linux")]
        fs::hard_link(hosted_socket, &kept_socket).unwrap();
        #[cfg(target_os = "linux")]
        let owners_before_start = Arc::strong_count(&bridge);
        assert_eq!(broker_state(dir.path()), Err(BrokerMissing::NotRunning));
        start(hosted_listener, bridge.clone(), dir.path().to_path_buf()).unwrap();
        assert_eq!(broker_state(dir.path()), Ok(()));
        bridge
            .send_raw(&json!({"op":"runs_create","offer_id":offer_id,
            "operation":"text.generate","input":input,"runtime_binding":binding}))
            .await
            .unwrap();

        let (observed_tx, mut observed_rx) = tokio::sync::mpsc::unbounded_channel();
        let sink_task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = sink.accept().await.unwrap();
                let mut bytes = Vec::new();
                loop {
                    let mut chunk = [0u8; 1024];
                    let count = socket.read(&mut chunk).await.unwrap();
                    if count == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..count]);
                    if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..end]);
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|v| v.parse().ok())
                            })
                            .unwrap();
                        if bytes.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                observed_tx.send(bytes).unwrap();
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
            }
        });
        let probe = |kind: &str| {
            let mut probe_messages = messages.clone();
            let array = probe_messages.as_array_mut().unwrap();
            match kind {
                "altered" => array.last_mut().unwrap()["content"] = json!("changed text"),
                "extra-message" => array.push(json!({"role":"user","content":"extra"})),
                "extra-field" => array[0]["name"] = json!("hidden"),
                "changed-role" => array[0]["role"] = json!("assistant"),
                "swapped" => array.swap(0, 1),
                _ => {}
            }
            let mut body = json!({"model":"fixture/model","stream":true,
                "max_tokens":32,"messages":probe_messages});
            if kind == "raised-cap" {
                body["max_tokens"] = json!(33);
            }
            if kind == "missing-cap" {
                body.as_object_mut().unwrap().remove("max_tokens");
            }
            ProviderRequest::Exists {
                path: format!(
                    "{hosted_socket}|{offer_id}|{run_id}|{request_id}|{}",
                    hex::encode(serde_json::to_vec(&body).unwrap())
                ),
                token: String::new(),
            }
        };
        // Exercise the complete handle path with a valid provider and no decision.
        www::set_policy(dir.path(), false, None).unwrap();
        let denied = bridge.request(probe("authorized")).await.unwrap();
        let ProviderResponse::Ok { data: Some(denied) } = denied else {
            panic!("missing www refusal")
        };
        let raw = hex::decode(denied["http_reply"].as_str().unwrap()).unwrap();
        assert!(String::from_utf8(raw)
            .unwrap()
            .contains("X-Elastos-Carrier-Refusal: carrier_www_unavailable"));
        assert_eq!(
            model_provider_egress_decision::offer_state(dir.path(), offer_id).unwrap(),
            "none"
        );
        www::set_policy(dir.path(), true, None).unwrap();
        approve_fixture(
            dir.path(),
            offer_id,
            "text",
            "POST",
            &destination,
            &proof,
            Some((&run_id, request_id)),
        );

        // The provider itself reaches neither the key nor the service.
        use crate::api::hosted_limits::{allowance, set};
        set(dir.path(), offer_id, Some(2)).unwrap();
        let secrets = root.canonicalize().unwrap().join("secrets");
        let key = fs::read_dir(&secrets).unwrap().next().unwrap().unwrap();
        assert!(!fs::read(key.path()).unwrap().is_empty());
        for reach in [
            format!("open:{}", key.path().display()),
            format!(
                "open:{}",
                secrets.with_file_name("hosted-limits.json").display()
            ),
            format!("dial:{port}"),
        ] {
            let asked = ProviderRequest::Exists {
                path: reach.clone(),
                token: String::new(),
            };
            let ProviderResponse::Ok { data: Some(told) } = bridge.request(asked).await.unwrap()
            else {
                panic!("no answer from inside the box")
            };
            let refused = [libc::EACCES, libc::EPERM].map(|errno| json!(errno));
            assert!(refused.contains(&told["errno"]), "{reach}: {told}");
        }

        let changed = bridge.request(probe("altered")).await.unwrap();
        let ProviderResponse::Ok {
            data: Some(changed),
        } = changed
        else {
            panic!("missing changed response")
        };
        assert_eq!(changed["http_status"], "HTTP/1.1 403 Forbidden");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), observed_rx.recv())
                .await
                .is_err()
        );
        let mut rejected_paths = vec![
            "raised-cap",
            "missing-cap",
            "extra-message",
            "extra-field",
            "changed-role",
        ];
        if v2 {
            rejected_paths.push("swapped");
        }
        for path in rejected_paths {
            let rejected = bridge.request(probe(path)).await.unwrap();
            let ProviderResponse::Ok {
                data: Some(rejected),
            } = rejected
            else {
                panic!("missing cap response")
            };
            assert_eq!(rejected["http_status"], "HTTP/1.1 403 Forbidden");
            assert!(
                tokio::time::timeout(Duration::from_millis(100), observed_rx.recv())
                    .await
                    .is_err()
            );
        }
        // Nothing of this was sent, and nothing was counted.
        let used = || allowance(dir.path(), offer_id).unwrap().unwrap().used;
        assert_eq!(used(), 0);
        let valid = bridge.request(probe("authorized")).await.unwrap();
        let ProviderResponse::Ok { data: Some(valid) } = valid else {
            panic!("missing valid response")
        };
        assert_eq!(valid["http_status"], "HTTP/1.1 200 OK");
        assert_eq!(used(), 1);
        let bytes = tokio::time::timeout(Duration::from_secs(1), observed_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let captured = String::from_utf8(bytes).unwrap();
        let body: serde_json::Value =
            serde_json::from_str(captured.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["messages"], messages);
        // The same run is not paid for twice, though its day has room.
        let again = bridge.request(probe("authorized")).await.unwrap();
        let ProviderResponse::Ok { data: Some(again) } = again else {
            panic!("missing second response")
        };
        assert_eq!(again["http_status"], "HTTP/1.1 403 Forbidden");
        assert_eq!(used(), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), observed_rx.recv())
                .await
                .is_err()
        );
        sink_task.abort();
        #[cfg(target_os = "linux")]
        assert!(Arc::strong_count(&bridge) > owners_before_start);
        bridge.shutdown().await.unwrap();
        assert_eq!(broker_state(dir.path()), Err(BrokerMissing::NotRunning));
        #[cfg(target_os = "linux")]
        {
            assert_eq!(bridge.confined_model_identity(), None);
            tokio::time::timeout(Duration::from_secs(5), async {
                while Arc::strong_count(&bridge) > owners_before_start {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("broker still holds the bridge after shutdown");
            // The folder of the socket goes with the provider.
            assert!(!Path::new(hosted_socket).exists());
            assert_eq!(
                UnixStream::connect(kept_socket).await.unwrap_err().kind(),
                io::ErrorKind::ConnectionRefused
            );
            assert_eq!(
                UnixStream::connect(hosted_socket).await.unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
    }

    fn grant_count(data_dir: &Path) -> usize {
        grant_file(data_dir).unwrap().grants.len()
    }

    #[test]
    fn hosted_request_grants_end_with_their_request_and_never_fill_up() {
        let heavy = crate::test_support::enter_heavy_test_blocking();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(hosted_request_grants_journey(heavy));
    }

    async fn hosted_request_grants_journey(heavy: crate::test_support::HeavyTestPermit) {
        use elastos_model_contract::{
            model_input_hash, model_run_id, RuntimeCreateBinding, RUNTIME_CREATE_BINDING_SCHEMA,
        };
        use elastos_runtime::provider::bridge::{ProviderRequest, ProviderResponse};

        let dir = Arc::new(tempfile::tempdir().unwrap());
        let proof = admin_proof(dir.path());
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/openrouter/api/v1/chat/completions");
        let offer_id = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let input = json!({"schema":elastos_model_contract::TEXT_INPUT_V1_SCHEMA,"prompt":"hello"});
        let body = json!({"model":"fixture/model","stream":true,"max_tokens":32,
            "messages":[{"role":"user","content":"hello"}]});
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![json!({
                "id":offer_id,"title":"Fixture","operation":"text.generate",
                "input_modalities":["text/plain"],"output_modalities":["text/plain"],"enabled":true,
                "policy":{"inline_output_bytes_limit":128},
                "adapter":{
                    "kind":"open_ai_compatible_text",
                    "api_url":"https://openrouter.ai/api/v1/chat/completions",
                    "api_key":"fixture-secret","model":"fixture/model",
                    "hosted":{
                        "backend_provider_label":"OpenRouter","selection_mode":"pinned",
                        "privacy_policy_ref":"fixture:privacy:v1","terms_ref":"fixture:terms:v1",
                        "upstream_routing_fallback_assertion":"operator_asserted_disabled"
                    }
                }
            })],
        )
        .unwrap();
        write_private(
            &dir.path()
                .join("providers/model-provider/validate-fixtures.json"),
            json!({
                "openrouter_models_url":format!("http://127.0.0.1:{port}/models"),
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models"),
                "openrouter_chat_url":url,
            })
            .to_string()
            .as_bytes(),
        );
        let seed_run = format!("run:sha256:{}", "b".repeat(64));
        let template = EffectRequest {
            offer_id: offer_id.into(),
            effect: "text".into(),
            run_id: seed_run.clone(),
            request_id: "seed-request".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: serde_json::to_vec(&body).unwrap(),
        };
        let destination = resolve_effect(dir.path(), &template).unwrap();
        let first_decision = approve_fixture(
            dir.path(),
            offer_id,
            "text",
            "POST",
            &destination,
            &proof,
            Some((&seed_run, "seed-request")),
        );
        assert_eq!(grant_count(dir.path()), 1);

        let (bridge, hosted_listener, hosted_socket) = spawn_hosted_probe(&dir, &heavy, None).await;
        start(hosted_listener, bridge.clone(), dir.path().to_path_buf()).unwrap();
        let sink_task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = sink.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    loop {
                        let mut chunk = [0u8; 1024];
                        let count = socket.read(&mut chunk).await.unwrap_or(0);
                        if count == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&chunk[..count]);
                        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&bytes[..end]);
                            let length: usize = headers
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length: ")
                                        .and_then(|v| v.parse().ok())
                                })
                                .unwrap_or(0);
                            if bytes.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
                });
            }
        });
        let data_dir = dir.path().to_path_buf();
        let run_once = |index: usize| {
            let bridge = bridge.clone();
            let hosted_socket = hosted_socket.clone();
            let input = input.clone();
            let body = body.clone();
            let data_dir = data_dir.clone();
            async move {
                let request_id = format!("grant-request-{index}");
                let binding = RuntimeCreateBinding {
                    schema: RUNTIME_CREATE_BINDING_SCHEMA.into(),
                    principal_id: "principal:fixture".into(),
                    session_id: "session:fixture".into(),
                    capsule_id: "assistant".into(),
                    grant_id: "grant:fixture".into(),
                    request_id: request_id.clone(),
                    offer_id: offer_id.into(),
                    operation: "text.generate".into(),
                    input_hash: model_input_hash(&input).unwrap(),
                };
                let run_id = model_run_id(&binding);
                bridge
                    .send_raw(&json!({"op":"runs_create","offer_id":offer_id,
                    "operation":"text.generate","input":input,"runtime_binding":binding}))
                    .await
                    .unwrap();
                let response = bridge
                    .request(ProviderRequest::Exists {
                        path: format!(
                            "{hosted_socket}|{offer_id}|{run_id}|{request_id}|{}",
                            hex::encode(serde_json::to_vec(&body).unwrap())
                        ),
                        token: String::new(),
                    })
                    .await
                    .unwrap();
                let ProviderResponse::Ok { data: Some(data) } = response else {
                    panic!("missing hosted response for request {index}")
                };
                assert_eq!(
                    data["http_status"], "HTTP/1.1 200 OK",
                    "hosted request {index}"
                );
                for _ in 0..100 {
                    let file = grant_file(&data_dir).unwrap();
                    if !file
                        .grants
                        .iter()
                        .any(|grant| grant.request_id.as_deref() == Some(request_id.as_str()))
                    {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("finished hosted request {index} left its grant behind");
            }
        };

        for index in 0..MAX_GRANTS + 1 {
            run_once(index).await;
        }
        assert_eq!(grant_count(dir.path()), 1, "only the seed grant remains");

        model_provider_egress_decision::end_decision(dir.path(), &first_decision, &proof).unwrap();
        // An ended request blocks a new one for the same route until it lapses;
        // age it out so the owner can approve again.
        let decisions = dir
            .path()
            .join("providers/model-provider/egress-decisions.json");
        let mut file: serde_json::Value =
            serde_json::from_slice(&fs::read(&decisions).unwrap()).unwrap();
        for decision in file["decisions"].as_array_mut().unwrap() {
            decision["expires_at_ms"] = json!(1);
        }
        fs::remove_file(&decisions).unwrap();
        write_private(&decisions, file.to_string().as_bytes());
        let scope = egress_scope(offer_id, "text", "POST", &destination).unwrap();
        let second = model_provider_egress_decision::request(dir.path(), &scope, None).unwrap();
        model_provider_egress_decision::approve(dir.path(), &second, &proof).unwrap();
        run_once(MAX_GRANTS + 1).await;
        assert_eq!(
            grant_count(dir.path()),
            0,
            "grants of the ended approval are pruned"
        );
        sink_task.abort();
        bridge.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn job_status_fixture_pins_the_configured_route_before_job_id() {
        let dir = tempfile::tempdir().unwrap();
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let root = dir.path().join("providers/model-provider");
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let route = format!("http://127.0.0.1:{port}/jobs/status");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url":route,
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/models"),
            })
            .to_string()
            .as_bytes(),
        );
        let status = Url::parse(&format!("{route}?job_id=job-1")).unwrap();
        assert!(pinned_client(dir.path(), &status, &route, None)
            .await
            .is_ok());
        assert!(
            pinned_client(dir.path(), &status, &format!("{route}-other"), None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn validation_uses_the_same_exact_grant_and_stops_after_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let root = dir.path().join("providers/model-provider");
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let models_url = format!("http://127.0.0.1:{port}/models");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url":models_url,
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models")
            })
            .to_string()
            .as_bytes(),
        );
        assert!(fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            &proof,
        )
        .await
        .is_err());
        let destination = validation_fixture(
            &models_url,
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        approve_fixture(
            dir.path(),
            "validation:openrouter",
            "validate_models",
            "GET",
            &destination,
            &proof,
            None,
        );
        assert!(fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            "proof:wrong-admin",
        )
        .await
        .is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), sink.accept())
                .await
                .is_err()
        );
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut bytes = vec![0u8; 4096];
            let count = socket.read(&mut bytes).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}").await.unwrap();
            (sink, String::from_utf8_lossy(&bytes[..count]).to_string())
        });
        let (status, body) = fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            &proof,
        )
        .await
        .unwrap();
        assert_eq!(status, reqwest::StatusCode::OK);
        assert_eq!(body, br#"{"data":[]}"#);
        let (sink, observed) = sink_task.await.unwrap();
        assert!(observed.starts_with("GET /models "));
        assert!(
            observed.contains("authorization: Bearer fixture-key")
                || observed.contains("Authorization: Bearer fixture-key")
        );
        let end = begin_hosted_end(dir.path(), "validation:openrouter").await;
        {
            let racing = fetch_validation(
                dir.path(),
                ValidationEndpoint::OpenRouterModels,
                "fixture-key",
                &proof,
            );
            tokio::pin!(racing);
            assert!(
                tokio::time::timeout(Duration::from_millis(200), &mut racing)
                    .await
                    .is_err(),
                "validation must wait while End owns admission"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(100), sink.accept())
                    .await
                    .is_err(),
                "End must prevent a new validation request"
            );
            model_provider_egress_decision::end_offer(dir.path(), "validation:openrouter").unwrap();
            drop(end);
            assert!(racing.await.is_err());
        }
        assert!(fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            &proof,
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn validation_redirect_never_contacts_unapproved_origin() {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let approved = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unapproved = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = approved.local_addr().unwrap().port();
        let approved_url = format!("http://127.0.0.1:{port}/models");
        let unapproved_url = format!(
            "http://127.0.0.1:{}/stolen",
            unapproved.local_addr().unwrap().port()
        );
        let root = dir.path().join("providers/model-provider");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url": approved_url,
                "venice_rate_limits_url": format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url": format!("http://127.0.0.1:{port}/venice-models"),
            })
            .to_string()
            .as_bytes(),
        );
        let destination = validation_fixture(
            &approved_url,
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        approve_fixture(
            dir.path(),
            "validation:openrouter",
            "validate_models",
            "GET",
            &destination,
            &proof,
            None,
        );
        let approved_task = tokio::spawn(async move {
            let mut observed = Vec::new();
            let responses = [
                format!("HTTP/1.1 302 Found\r\nLocation: {unapproved_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}".to_vec(),
            ];
            for response in responses {
                let (mut socket, _) = approved.accept().await.unwrap();
                let mut bytes = [0u8; 4096];
                let count = socket.read(&mut bytes).await.unwrap();
                observed.push(String::from_utf8_lossy(&bytes[..count]).to_string());
                socket.write_all(&response).await.unwrap();
            }
            observed
        });
        assert!(fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            &proof
        )
        .await
        .is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), unapproved.accept())
                .await
                .is_err()
        );
        let (status, body) = fetch_validation(
            dir.path(),
            ValidationEndpoint::OpenRouterModels,
            "fixture-key",
            &proof,
        )
        .await
        .unwrap();
        assert_eq!(status, reqwest::StatusCode::OK);
        assert_eq!(body, br#"{"data":[]}"#);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), unapproved.accept())
                .await
                .is_err()
        );
        let observed = approved_task.await.unwrap();
        assert_eq!(observed.len(), 2);
        assert!(observed
            .iter()
            .all(|request| request.starts_with("GET /models ")));
    }

    #[tokio::test]
    async fn active_validation_stops_while_upstream_waits_after_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let proof = admin_proof(dir.path());
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            dir.path(),
            vec![],
        )
        .unwrap();
        let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = sink.local_addr().unwrap().port();
        let models_url = format!("http://127.0.0.1:{port}/models");
        let root = dir.path().join("providers/model-provider");
        write_private(
            &root.join("validate-fixtures.json"),
            json!({
                "openrouter_models_url":models_url,
                "venice_rate_limits_url":format!("http://127.0.0.1:{port}/limits"),
                "venice_models_url":format!("http://127.0.0.1:{port}/venice-models")
            })
            .to_string()
            .as_bytes(),
        );
        let destination = validation_fixture(
            &models_url,
            "fixture-key",
            ValidationEndpoint::OpenRouterModels,
        );
        approve_fixture(
            dir.path(),
            "validation:openrouter",
            "validate_models",
            "GET",
            &destination,
            &proof,
            None,
        );
        let (accepted, observed) = tokio::sync::oneshot::channel();
        let sink_task = tokio::spawn(async move {
            let (mut socket, _) = sink.accept().await.unwrap();
            let mut bytes = [0u8; 4096];
            let _ = socket.read(&mut bytes).await.unwrap();
            let _ = accepted.send(());
            std::future::pending::<()>().await;
        });
        let data_dir = dir.path().to_path_buf();
        let proof_for_request = proof.clone();
        let validation = tokio::spawn(async move {
            fetch_validation(
                &data_dir,
                ValidationEndpoint::OpenRouterModels,
                "fixture-key",
                &proof_for_request,
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), observed)
            .await
            .unwrap()
            .unwrap();
        model_provider_egress_decision::end_offer(dir.path(), "validation:openrouter").unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), validation)
            .await
            .expect("revoked validation must stop before its 20-second timeout")
            .unwrap();
        assert!(result.is_err());
        sink_task.abort();
    }

    #[test]
    fn public_address_filter_denies_local_and_special_ranges() {
        for address in [
            "127.0.0.1",
            "10.1.2.3",
            "169.254.1.1",
            "100.64.0.1",
            "198.18.0.1",
            "192.0.2.1",
            "::1",
            "fe80::1",
            "2001:db8::1",
            "2002::1",
        ] {
            assert!(!public_ip(address.parse().unwrap()), "{address}");
        }
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert!(public_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn public_hosted_routes_bind_effect_provider_and_exact_url() {
        let destination = |raw: &str, provider: &str| Destination {
            url: Url::parse(raw).unwrap(),
            grant_url: raw.into(),
            credential: Some("private-key".into()),
            job_backend_id: None,
            provider: provider.into(),
            configuration_id: "configuration".into(),
            fixture_ca_pem: None,
        };
        let request = |effect: &str| EffectRequest {
            offer_id: "model:hosted-offer".into(),
            effect: effect.into(),
            run_id: format!("run:sha256:{}", "1".repeat(64)),
            request_id: "request".into(),
            job_id: None,
            method: reqwest::Method::POST,
            body: b"{}".to_vec(),
        };
        assert!(public_effect_destination_allowed(
            &request("text"),
            &destination(VENICE_CHAT_URL, "Venice")
        ));
        assert!(public_effect_destination_allowed(
            &request("text"),
            &destination(OPENROUTER_CHAT_URL, "OpenRouter")
        ));
        assert!(public_effect_destination_allowed(
            &request("decisions"),
            &destination(OPENROUTER_DECISIONS_URL, "OpenRouter")
        ));
        assert!(!public_effect_destination_allowed(
            &request("text"),
            &destination(OPENROUTER_DECISIONS_URL, "OpenRouter")
        ));
        assert!(!public_effect_destination_allowed(
            &request("responses"),
            &destination(VENICE_CHAT_URL, "Venice")
        ));
        assert!(!public_effect_destination_allowed(
            &request("text"),
            &destination(VENICE_CHAT_URL, "OpenRouter")
        ));
        for raw in [
            "http://api.venice.ai/api/v1/chat/completions",
            "https://api.venice.ai:443/api/v1/chat/completions",
            "https://api.venice.ai/api/v1/chat/completions?extra=1",
            "https://api.venice.ai.evil.invalid/api/v1/chat/completions",
            "https://user@api.venice.ai/api/v1/chat/completions",
        ] {
            assert!(!public_effect_destination_allowed(
                &request("text"),
                &destination(raw, "Venice")
            ));
        }
        assert!(public_validation_destination_allowed(
            ValidationEndpoint::VeniceModels,
            &destination(VENICE_MODELS_URL, "Venice")
        ));
        assert!(!public_validation_destination_allowed(
            ValidationEndpoint::VeniceAccess,
            &destination(VENICE_MODELS_URL, "Venice")
        ));
        let mut custom_ca = destination(VENICE_CHAT_URL, "Venice");
        custom_ca.fixture_ca_pem = Some("private CA".into());
        assert!(!public_effect_destination_allowed(
            &request("text"),
            &custom_ca
        ));
    }

    #[test]
    fn openrouter_validation_reaches_only_key_and_model_list() {
        let destination = |raw: &str| Destination {
            url: Url::parse(raw).unwrap(),
            grant_url: raw.into(),
            credential: Some("private-key".into()),
            job_backend_id: None,
            provider: "OpenRouter".into(),
            configuration_id: "configuration".into(),
            fixture_ca_pem: None,
        };
        let candidates = [
            OPENROUTER_KEY_URL,
            OPENROUTER_MODELS_URL,
            OPENROUTER_CHAT_URL,
            OPENROUTER_DECISIONS_URL,
            VENICE_ACCESS_URL,
            VENICE_MODELS_URL,
            VENICE_CHAT_URL,
            "https://openrouter.ai/api/v1/keys",
            "https://openrouter.ai/api/v1/credits",
            "https://openrouter.ai/api/v1/key?extra=1",
            "https://openrouter.ai/api/v1/key/",
            "http://openrouter.ai/api/v1/key",
            "https://openrouter.ai:443/api/v1/key",
            "https://user@openrouter.ai/api/v1/key",
            "https://openrouter.ai.evil.invalid/api/v1/key",
        ];
        for (endpoint, allowed) in [
            (ValidationEndpoint::OpenRouterKey, OPENROUTER_KEY_URL),
            (ValidationEndpoint::OpenRouterModels, OPENROUTER_MODELS_URL),
        ] {
            for raw in candidates {
                assert_eq!(
                    public_validation_destination_allowed(endpoint, &destination(raw)),
                    raw == allowed,
                    "{raw}"
                );
            }
        }
        assert_eq!(
            ValidationEndpoint::OpenRouterKey.grant_binding(),
            ("validation:openrouter", "validate_access")
        );
        let mut custom_ca = destination(OPENROUTER_KEY_URL);
        custom_ca.fixture_ca_pem = Some("private CA".into());
        assert!(!public_validation_destination_allowed(
            ValidationEndpoint::OpenRouterKey,
            &custom_ca
        ));
        // The key route is a validation route only, never a capsule effect.
        for effect in ["text", "decisions", "validate_access"] {
            assert!(!public_effect_route_allowed(
                effect,
                "GET",
                &destination(OPENROUTER_KEY_URL)
            ));
            assert!(!public_effect_route_allowed(
                effect,
                "POST",
                &destination(OPENROUTER_KEY_URL)
            ));
        }
    }

    #[test]
    fn public_hosted_dns_requires_every_address_to_be_public() {
        let address = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 443);
        assert!(approved_destination_addresses(
            DestinationClass::Public,
            &[address("8.8.8.8"), address("2606:4700:4700::1111")]
        ));
        assert!(!approved_destination_addresses(
            DestinationClass::Public,
            &[address("8.8.8.8"), address("127.0.0.1")]
        ));
        assert!(!approved_destination_addresses(
            DestinationClass::Public,
            &[]
        ));
    }
}
