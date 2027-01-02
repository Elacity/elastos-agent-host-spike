//! Standalone native-provider hosting for `elastos run <provider>`.
//!
//! A native provider (`execution: "native-provider"` in `components.json`) has
//! no `capsule.json` and speaks the stdio provider protocol, so it cannot be
//! exec'd like an app capsule — it needs the runtime's core planes underneath
//! it: an identity, a provider registry, the in-process content plane, and a
//! Carrier node whose inbound `provider_invoke` frames dispatch into that
//! registry. This module owns that composition; `run_cmd` only routes to it.
//!
//! Deliberately absent: any HTTP listener, TLS material, session registry, or
//! capability manager. A provider host serves peers over Carrier and nothing
//! else.

use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io::Write as _;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use elastos_runtime::provider::ProviderRegistry;
#[cfg(unix)]
use elastos_runtime::provider::{
    ProviderInvocation, ProviderInvocationTransport, ProviderTransfer,
};

#[cfg(unix)]
use crate::server_infra;

/// Where a running provider host publishes its readiness receipt.
#[cfg(unix)]
const READY_RECEIPT_RELATIVE_PATH: &str = "run/provider-host.ready.json";

/// The remedy for a custody host whose state root has not been provisioned.
#[cfg(unix)]
const CUSTODY_PROVISIONING_REMEDY: &str =
    "run `elastos protected-content-config provision-custody-node` on this home first";

/// The remedy for a chain plane without a protected-content network config.
/// A custody committee member settles every release through its own chain
/// rights evidence (`protected_content_rights_evidence`), so a host that
/// serves `custody` without `chain` fails every release closed.
#[cfg(unix)]
const CHAIN_CONFIG_REMEDY: &str = "install the protected-content chain configuration at \
     <data_dir>/protected-content/chain-provider.json (the client's network, with evidence RPC \
     URLs reachable from this host) first";

/// A native provider this host knows how to stand up.
///
/// One variant per registration routine: adding a future provider (a
/// standalone dKMS node, say) is one variant plus one `register` arm, and the
/// exhaustive match makes forgetting either a compile error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ProviderPlane {
    /// Runtime-only `custody` target: the custody committee member peers dial.
    Custody,
    /// `elastos://availability` — replica placement and attestation.
    Availability,
    /// `elastos://ipfs` — the block backend the content plane pins through.
    Ipfs,
    /// `elastos://chain` — the rights-evidence oracle a custody committee
    /// member settles releases against (protected-content network config).
    Chain,
}

impl ProviderPlane {
    /// Every plane, in the order a host registers them. Custody first so an
    /// unprovisioned committee member fails before anything else is spawned.
    const ALL: &'static [ProviderPlane] = &[
        ProviderPlane::Custody,
        ProviderPlane::Availability,
        ProviderPlane::Ipfs,
        ProviderPlane::Chain,
    ];

    /// The installed component name, which is also the binary's file name.
    const fn provider_name(self) -> &'static str {
        match self {
            ProviderPlane::Custody => "custody-provider",
            ProviderPlane::Availability => "availability-provider",
            ProviderPlane::Ipfs => "ipfs-provider",
            ProviderPlane::Chain => "chain-provider",
        }
    }

    fn from_provider_name(name: &str) -> Option<Self> {
        ProviderPlane::ALL
            .iter()
            .copied()
            .find(|plane| plane.provider_name() == name)
    }

    pub(crate) fn supported_set() -> String {
        ProviderPlane::ALL
            .iter()
            .map(|plane| plane.provider_name())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Fail closed on prerequisites this plane needs on disk, naming the
    /// command that creates them. Runs before anything is spawned.
    #[cfg(unix)]
    fn check_prerequisites(self, data_dir: &Path) -> anyhow::Result<()> {
        match self {
            ProviderPlane::Custody => {
                let state_root =
                    elastos_server::protected_content_runtime::inactive_custody_state_root(
                        data_dir,
                    );
                if !state_root.is_dir() {
                    anyhow::bail!(
                        "custody-provider has no provisioned custody state at {}: {}",
                        state_root.display(),
                        CUSTODY_PROVISIONING_REMEDY
                    );
                }
                Ok(())
            }
            ProviderPlane::Chain => {
                let config = elastos_server::protected_content_runtime::load_runtime_protected_content_chain_provider_config(
                    data_dir,
                )
                .with_context(|| format!("chain-provider configuration is invalid: {CHAIN_CONFIG_REMEDY}"))?;
                if config.is_none() {
                    anyhow::bail!(
                        "chain-provider has no protected-content network configuration: {CHAIN_CONFIG_REMEDY}"
                    );
                }
                Ok(())
            }
            ProviderPlane::Availability | ProviderPlane::Ipfs => Ok(()),
        }
    }

    /// Spawn the provider capsule and publish it on its registry target.
    #[cfg(unix)]
    async fn register(
        self,
        registry: &Arc<ProviderRegistry>,
        binary_path: &Path,
        data_dir: &Path,
    ) -> anyhow::Result<()> {
        tracing::debug!(
            provider = self.provider_name(),
            binary = %binary_path.display(),
            "spawning native provider capsule"
        );
        match self {
            ProviderPlane::Custody => {
                if !elastos_server::protected_content_runtime::protected_content_enabled(data_dir) {
                    tracing::info!("protected content is off; custody provider is not registered");
                    return Ok(());
                }
                // The unprovisioned case is already named precisely by
                // `check_prerequisites`; anything left here is a spawn or
                // handshake failure that must speak for itself.
                // The custody host keeps its one legacy root (Plan B T2.1).
                elastos_server::protected_content_runtime::register_custody_host_provider(
                    registry,
                    binary_path,
                    data_dir,
                )
                .await
            }
            ProviderPlane::Availability => {
                server_infra::register_availability_provider_plane(
                    registry,
                    binary_path,
                    server_infra::availability_provider_config_from_env()
                        .unwrap_or(serde_json::Value::Null),
                    data_dir,
                )
                .await
            }
            ProviderPlane::Ipfs => {
                server_infra::register_ipfs_provider_plane(registry, binary_path, data_dir).await
            }
            ProviderPlane::Chain => {
                server_infra::register_chain_provider_plane(registry, binary_path, data_dir).await
            }
        }
    }

    /// The registry target this plane answers on, for the readiness log line.
    #[cfg(any(unix, test))]
    const fn registry_target(self) -> &'static str {
        match self {
            ProviderPlane::Custody => "custody",
            ProviderPlane::Availability => "availability",
            ProviderPlane::Ipfs => "ipfs",
            ProviderPlane::Chain => "chain",
        }
    }
}

/// One resolved provider: which plane, and the binary that implements it.
#[derive(Clone, Debug)]
struct HostedProvider {
    plane: ProviderPlane,
    binary_path: PathBuf,
}

/// A plan names installed providers. Composition rechecks the complete list
/// before taking the host lock or creating an identity.
#[derive(Clone, Debug)]
pub(crate) struct ProviderHostPlan {
    data_dir: PathBuf,
    providers: Vec<HostedProvider>,
    carrier_addr: Option<SocketAddr>,
}

impl ProviderHostPlan {
    /// Resolve `elastos run <target> [--with <extra>]… [--carrier-addr <addr>]`.
    ///
    /// Each target is either an installed provider name (`custody-provider`)
    /// or the exact path to that provider in this Home's bin directory.
    pub(crate) fn resolve(
        data_dir: PathBuf,
        target: &str,
        additional: &[String],
        carrier_addr: Option<&str>,
    ) -> anyhow::Result<Self> {
        let carrier_addr = carrier_addr
            .map(|addr| {
                addr.parse::<SocketAddr>().with_context(|| {
                    format!(
                        "--carrier-addr must be a socket address like 0.0.0.0:4433, got '{addr}'"
                    )
                })
            })
            .transpose()?;

        let mut providers = Vec::with_capacity(1 + additional.len());
        for name_or_path in std::iter::once(target).chain(additional.iter().map(String::as_str)) {
            let resolved = resolve_provider(&data_dir, name_or_path)?;
            if providers
                .iter()
                .any(|hosted: &HostedProvider| hosted.plane == resolved.plane)
            {
                anyhow::bail!(
                    "provider '{}' is named more than once",
                    resolved.plane.provider_name()
                );
            }
            providers.push(resolved);
        }

        Ok(Self {
            data_dir,
            providers,
            carrier_addr,
        })
    }

    pub(crate) fn provider_names(&self) -> Vec<&'static str> {
        self.providers
            .iter()
            .map(|hosted| hosted.plane.provider_name())
            .collect()
    }

    #[cfg(unix)]
    fn hosts_ipfs_plane(&self) -> bool {
        self.providers
            .iter()
            .any(|hosted| hosted.plane == ProviderPlane::Ipfs)
    }

    #[cfg(unix)]
    fn ready_receipt_path(&self) -> PathBuf {
        self.data_dir.join(READY_RECEIPT_RELATIVE_PATH)
    }
}

/// Interpret a `--with` / target argument as a binary path when it looks like
/// one, otherwise as an installed provider name.
///
/// Both forms select the same signed, installed component.
fn resolve_provider(data_dir: &Path, name_or_path: &str) -> anyhow::Result<HostedProvider> {
    let name = provider_name_of(name_or_path);
    let plane = ProviderPlane::from_provider_name(name).ok_or_else(|| {
        anyhow::anyhow!(
            "'{name_or_path}' is not a hostable native provider; supported providers are: {}",
            ProviderPlane::supported_set()
        )
    })?;

    let binary_path = if looks_like_path(name_or_path) {
        let path = PathBuf::from(name_or_path);
        if !path.is_file() {
            anyhow::bail!("provider binary '{}' is not a file", path.display());
        }
        path
    } else {
        let path = data_dir.join("bin").join(name);
        if !path.is_file() {
            anyhow::bail!("{name} is not installed.\n  Run:\n    elastos setup --with {name}");
        }
        elastos_server::binaries::verify_component_binary_with_data_dir(data_dir, name, &path).with_context(
            || {
                format!(
                    "installed {name} failed verification. Reinstall it with `elastos setup --with {name}`"
                )
            },
        )?;
        path
    };

    #[cfg(unix)]
    {
        elastos_server::setup::verify_provider_host_target(data_dir, name, &binary_path)?;
        Ok(HostedProvider { plane, binary_path })
    }
    #[cfg(not(unix))]
    {
        let _ = (plane, binary_path);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "native provider hosting requires Unix",
        )
        .into())
    }
}

/// Whether this name or path is one of the providers that can be hosted.
pub(crate) fn names_a_provider(name_or_path: &str) -> bool {
    ProviderPlane::from_provider_name(provider_name_of(name_or_path)).is_some()
}

fn looks_like_path(value: &str) -> bool {
    value.contains(std::path::MAIN_SEPARATOR)
}

/// The provider name an argument refers to: a path's file name, or the
/// argument itself.
fn provider_name_of(name_or_path: &str) -> &str {
    if looks_like_path(name_or_path) {
        Path::new(name_or_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(name_or_path)
    } else {
        name_or_path
    }
}

/// A composed, running provider host. Holding one means every plane is
/// registered and the readiness receipt is published.
pub(crate) struct ProviderHost {
    /// Owning handle for every registered plane. Holding it is what keeps the
    /// provider bridges — and their child processes — alive for the host's
    /// lifetime; dropping it reaps them.
    _registry: Arc<ProviderRegistry>,
    carrier: elastos_server::carrier::CarrierRuntimeService,
    receipt_path: PathBuf,
    _host_lock: elastos_server::host_lock::FileLock,
}

impl ProviderHost {
    #[cfg(unix)]
    #[cfg(test)]
    pub(crate) fn registry(&self) -> &Arc<ProviderRegistry> {
        &self._registry
    }

    #[cfg(all(test, unix))]
    pub(crate) fn carrier_endpoint(&self) -> iroh::Endpoint {
        self.carrier.endpoint().expect("composed Carrier endpoint")
    }

    pub(crate) fn receipt_path(&self) -> &Path {
        &self.receipt_path
    }

    /// Retract readiness, then settle the Carrier node. The host lock is
    /// released when the guard drops with `self`.
    pub(crate) async fn shutdown(mut self) -> anyhow::Result<()> {
        if let Err(err) = fs::remove_file(&self.receipt_path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    receipt = %self.receipt_path.display(),
                    "failed to remove provider host readiness receipt: {err}"
                );
            }
        }
        self.carrier.shutdown().await?;
        Ok(())
    }
}

/// Bring up the provider host's core planes and every planned provider.
///
/// Order matters: prerequisites are checked before anything is spawned, the
/// providers are registered before the Carrier node starts serving them, and
/// the readiness receipt is published only once every registration succeeded.
#[cfg(unix)]
pub(crate) async fn compose(plan: &ProviderHostPlan) -> anyhow::Result<ProviderHost> {
    for hosted in &plan.providers {
        elastos_server::setup::verify_provider_host_target(
            &plan.data_dir,
            hosted.plane.provider_name(),
            &hosted.binary_path,
        )?;
    }
    for hosted in &plan.providers {
        hosted.plane.check_prerequisites(&plan.data_dir)?;
    }

    let carrier_addr_label = plan
        .carrier_addr
        .map(|addr| addr.to_string())
        .unwrap_or_else(|| elastos_server::carrier::DEFAULT_CARRIER_BIND_ADDR.to_string());
    let host_lock = elastos_server::host_lock::acquire_host_process_lock(
        &plan.data_dir,
        "provider-host",
        &carrier_addr_label,
    )?;

    let device_key = elastos_identity::load_or_create_device_key(&plan.data_dir)
        .context("provider host identity is unavailable")?;
    let (signing_key, did) = elastos_identity::derive_did(&device_key);

    let registry = Arc::new(ProviderRegistry::new());
    #[cfg(test)]
    record_compose_registry(&registry);
    server_infra::register_content_plane(&registry, &plan.data_dir).await?;
    tracing::info!(target_name = "content", "provider host plane registered");

    for hosted in &plan.providers {
        hosted
            .plane
            .register(&registry, &hosted.binary_path, &plan.data_dir)
            .await?;
        tracing::info!(
            provider = hosted.plane.provider_name(),
            target_name = hosted.plane.registry_target(),
            "provider host plane registered"
        );
    }

    let carrier_node = server_infra::start_carrier_plane(
        &registry,
        &signing_key,
        &did,
        &plan.data_dir,
        plan.carrier_addr,
        &[],
        None,
    )
    .await
    .context("provider host Carrier plane failed to start")?;
    elastos_server::carrier::wait_for_startup_relay(&carrier_node.endpoint).await;
    #[cfg(test)]
    let carrier_node = ObservedCarrierNode::new(carrier_node);
    let carrier_bound = carrier_node
        .endpoint
        .bound_sockets()
        .first()
        .copied()
        .ok_or_else(|| {
            anyhow::anyhow!("provider host Carrier endpoint reported no bound socket")
        })?;
    tracing::info!(
        target_name = "carrier",
        did = %did,
        bound = %carrier_bound,
        "provider host plane registered"
    );

    let ipfs_identity = if plan.hosts_ipfs_plane() {
        ensure_ipfs_started(&registry).await
    } else {
        None
    };

    let receipt_path = plan.ready_receipt_path();
    write_ready_receipt(
        &receipt_path,
        &did,
        &carrier_bound.to_string(),
        &plan.provider_names(),
        ipfs_identity.as_ref(),
    )?;

    #[cfg(test)]
    let carrier_node = carrier_node.into_inner();
    Ok(ProviderHost {
        _registry: registry,
        carrier: elastos_server::carrier::CarrierRuntimeService::new(carrier_node),
        receipt_path,
        _host_lock: host_lock,
    })
}

#[cfg(windows)]
pub(crate) async fn compose(_plan: &ProviderHostPlan) -> anyhow::Result<ProviderHost> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "native provider hosting requires an owner-only readiness receipt on Windows",
    )
    .into())
}

/// One stderr line for a custody host whose chain fence refused the start.
///
/// The container log is this process's stderr. A multi-line error becomes
/// one line so the reason is visible in that log.
pub(crate) fn custody_fence_refusal_line(reason: &str) -> Option<String> {
    let flat = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let fence = flat.contains("provider start is refused")
        || flat.contains("linux confinement refused")
        || flat.contains("landlock install refused")
        || flat.contains("seccomp install refused")
        || flat.contains("seccomp install report refused")
        || flat.contains("could not close inherited descriptors")
        || flat.contains("provider exec refused");
    if fence && flat.contains("chain-provider") {
        Some(format!("chain-provider start is refused: {flat}"))
    } else {
        None
    }
}

/// Host the planned providers until SIGTERM or SIGINT, then retract readiness.
pub(crate) async fn run(plan: ProviderHostPlan) -> anyhow::Result<()> {
    let host = match compose(&plan).await {
        Ok(host) => host,
        Err(err) => {
            let refused = if plan
                .providers
                .iter()
                .any(|hosted| hosted.plane == ProviderPlane::Custody)
            {
                custody_fence_refusal_line(&format!("{err:#}"))
            } else {
                None
            };
            if let Some(line) = refused {
                eprintln!("{}", elastos_server::words::again(line));
                std::process::exit(1);
            }
            return Err(err);
        }
    };
    tracing::info!(
        providers = %plan.provider_names().join(","),
        receipt = %host.receipt_path().display(),
        "provider host ready"
    );

    wait_for_shutdown_signal().await?;
    tracing::info!("provider host shutting down");
    host.shutdown().await
}

// The observer runs on the composing test thread, including each poll made by
// on_provider_runtime. Restore the previous observer on both return and unwind.
#[cfg(all(test, unix))]
type ComposeRegistry = Arc<std::sync::Mutex<Option<Arc<ProviderRegistry>>>>;

#[cfg(all(test, unix))]
type ComposeObservation = (ComposeRegistry, crate::test_support::HeavyTestPermit);

#[cfg(all(test, unix))]
thread_local! {
    static COMPOSE_REGISTRY: std::cell::RefCell<Option<ComposeObservation>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(all(test, unix))]
pub(crate) struct ComposeRegistryObserver(Option<ComposeObservation>);

#[cfg(all(test, unix))]
pub(crate) fn observe_compose_registry(
    registry: ComposeRegistry,
    permit: crate::test_support::HeavyTestPermit,
) -> ComposeRegistryObserver {
    ComposeRegistryObserver(COMPOSE_REGISTRY.with(|slot| slot.replace(Some((registry, permit)))))
}

#[cfg(all(test, unix))]
impl Drop for ComposeRegistryObserver {
    fn drop(&mut self) {
        COMPOSE_REGISTRY.with(|slot| slot.replace(self.0.take()));
    }
}

#[cfg(all(test, unix))]
fn record_compose_registry(registry: &Arc<ProviderRegistry>) {
    COMPOSE_REGISTRY.with(|slot| {
        if let Some((observed, _permit)) = slot.borrow().as_ref() {
            *observed.lock().unwrap_or_else(|error| error.into_inner()) = Some(registry.clone());
        }
    });
}

#[cfg(all(test, unix))]
struct ObservedCarrierNode {
    node: Option<elastos_server::carrier::CarrierNode>,
    permit: Option<crate::test_support::HeavyTestPermit>,
}

#[cfg(all(test, unix))]
impl ObservedCarrierNode {
    fn new(node: elastos_server::carrier::CarrierNode) -> Self {
        let permit =
            COMPOSE_REGISTRY.with(|slot| slot.borrow().as_ref().map(|(_, permit)| permit.clone()));
        Self {
            node: Some(node),
            permit,
        }
    }

    fn into_inner(mut self) -> elastos_server::carrier::CarrierNode {
        self.node.take().unwrap()
    }
}

#[cfg(all(test, unix))]
impl std::ops::Deref for ObservedCarrierNode {
    type Target = elastos_server::carrier::CarrierNode;
    fn deref(&self) -> &Self::Target {
        self.node.as_ref().unwrap()
    }
}

#[cfg(all(test, unix))]
impl Drop for ObservedCarrierNode {
    fn drop(&mut self) {
        if let (Some(node), Some(permit)) = (self.node.take(), self.permit.as_ref()) {
            permit.on_release(async move {
                elastos_server::carrier::CarrierRuntimeService::new(node)
                    .shutdown()
                    .await
                    .unwrap();
            });
        }
    }
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() -> anyhow::Result<()> {
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("failed to install SIGTERM handler")?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.context("failed to await SIGINT")?,
        _ = sigterm.recv() => {}
    }
    Ok(())
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() -> anyhow::Result<()> {
    tokio::signal::ctrl_c()
        .await
        .context("failed to await SIGINT")
}

/// Bring this host's kubo up and report its libp2p identity for the receipt.
///
/// Deliberately two things at once.
///
/// The receipt half: the deployment has no other way to learn a node's kubo
/// peer id, and it needs every node's id to build the other nodes' peering
/// lists (`ipfs-peering.json`, and `node peer add --ipfs-peer-id`).
///
/// The eager-start half: kubo is otherwise started lazily, on first use. A
/// protected-content mint publishes a fresh CID and immediately requires
/// remote replicas to pin it — but a kubo spawned seconds earlier has no DHT
/// provider record out yet and no peer that has ever met it, so the remote
/// pin hangs instead of resolving. Peering only protects connections that
/// exist, so the connections have to exist before the first publish, not
/// after it. Calling `ensure_started` here moves kubo's cold start to
/// provider-host startup, minutes ahead of any mint.
///
/// Non-fatal by design: a node with no working kubo is still a usable custody
/// committee member, and failing the whole host here would take its custody
/// and chain planes down with it. The receipt then simply carries no `ipfs`
/// block, which the deployment reads as "this node contributes no peer id".
#[cfg(unix)]
async fn ensure_ipfs_started(registry: &Arc<ProviderRegistry>) -> Option<serde_json::Value> {
    let response = registry
        .invoke_provider(ProviderInvocation {
            source: "provider-host".to_string(),
            target: "ipfs".to_string(),
            op: "ensure_started".to_string(),
            request: serde_json::json!({ "op": "ensure_started" }),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Local,
        })
        .await;

    let response = match response {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!(
                "ipfs plane did not start eagerly; this node publishes no kubo peer id and its \
                 first content operation pays the kubo cold start: {err}"
            );
            return None;
        }
    };
    if response.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        tracing::warn!(
            code = response
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown"),
            "ipfs plane refused ensure_started; this node publishes no kubo peer id: {}",
            response
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("no message")
        );
        return None;
    }

    // `ensure_started` never reports success with a null identity, so an
    // absent peer id here is protocol drift rather than a cold daemon.
    let data = response.get("data");
    let peer_id = data
        .and_then(|data| data.get("peer_id"))
        .and_then(serde_json::Value::as_str);
    let Some(peer_id) = peer_id.filter(|peer_id| !peer_id.is_empty()) else {
        tracing::warn!(
            "ipfs plane reported ready without a peer id; omitting the receipt's ipfs block"
        );
        return None;
    };
    let swarm_addrs = data
        .and_then(|data| data.get("swarm_addrs"))
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));

    tracing::info!(
        peer_id = %peer_id,
        "ipfs plane started eagerly; kubo identity published in the readiness receipt"
    );
    Some(serde_json::json!({
        "peer_id": peer_id,
        "swarm_addrs": swarm_addrs,
    }))
}

/// Publish the owner-only readiness receipt peers' operators poll for.
///
/// `ipfs` is additive: everything that reads this file keys off `did`,
/// `carrier_bound` and the exact `providers` array, so a node whose kubo did
/// not come up writes the same receipt it always did, one key shorter.
#[cfg(unix)]
fn write_ready_receipt(
    path: &Path,
    did: &str,
    carrier_bound: &str,
    providers: &[&'static str],
    ipfs: Option<&serde_json::Value>,
) -> anyhow::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        anyhow::anyhow!("provider host readiness receipt has no parent directory")
    })?;
    fs::create_dir_all(parent).with_context(|| format!("failed to create {}", parent.display()))?;
    #[cfg(unix)]
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("failed to restrict {}", parent.display()))?;

    let mut receipt = serde_json::json!({
        "did": did,
        "carrier_bound": carrier_bound,
        "providers": providers,
        "started_at": elastos_server::auth::now_ts(),
    });
    if let Some(ipfs) = ipfs {
        receipt
            .as_object_mut()
            .expect("the receipt is built as a JSON object")
            .insert("ipfs".to_string(), ipfs.clone());
    }
    let bytes = serde_json::to_vec_pretty(&receipt)
        .context("failed to encode provider host readiness receipt")?;

    // A crashed predecessor can leave a stale receipt; truncate rather than
    // refuse, but never follow a symlink into someone else's file.
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let mut file = options
        .open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    #[cfg(unix)]
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to restrict {}", path.display()))?;
    file.write_all(&bytes)
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to flush {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_refuses_provider_host_before_side_effects() {
        let temp = tempfile::tempdir().unwrap();
        let plan = ProviderHostPlan {
            data_dir: temp.path().to_path_buf(),
            providers: Vec::new(),
            carrier_addr: None,
        };
        let error = compose(&plan).await.err().unwrap();
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind),
            Some(std::io::ErrorKind::Unsupported)
        );
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_custody_fence_refusal_is_one_stderr_line() {
        let line = custody_fence_refusal_line(
            "failed to spawn chain-provider: provider start is refused: libc.so.6\nwas not in /lib, /usr/lib",
        )
        .expect("a chain fence refusal is named");
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains("libc.so.6"), "{line}");
        assert!(line.contains("was not in /lib, /usr/lib"), "{line}");
        assert!(
            line.starts_with("chain-provider start is refused: "),
            "{line}"
        );
        assert!(custody_fence_refusal_line("chain-provider configuration is invalid").is_none());
        assert!(
            custody_fence_refusal_line("provider start is refused: localhost-provider").is_none()
        );
        let closed = custody_fence_refusal_line(
            "failed to spawn chain-provider: the probe child could not close inherited descriptors: errno 1",
        )
        .expect("a close_range failure is a fence refusal");
        assert_eq!(closed.lines().count(), 1, "{closed}");
        assert!(closed.contains("close inherited descriptors"), "{closed}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_custody_line_is_driven_by_a_real_chain_refusal() {
        use sha2::Digest as _;
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("chain-provider-bin");
        std::fs::write(&program, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let digest = hex::encode(sha2::Sha256::digest(std::fs::read(&program).unwrap()));
        let checked = elastos_runtime::provider::CheckedExecutable::pinned(
            &program,
            &format!("sha256:{digest}"),
        )
        .unwrap();
        std::os::unix::fs::symlink("missing-target", temp.path().join("chain-provider")).unwrap();
        let manifest_path = format!(
            "{}/../../../capsules/chain-provider/capsule.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_str(&std::fs::read_to_string(manifest_path).unwrap()).unwrap();
        let error = elastos_runtime::provider::ProviderBridge::spawn_path_allow(
            "chain-provider",
            &manifest.authority.unwrap(),
            &checked,
            temp.path(),
            elastos_runtime::provider::BridgeProviderConfig::default(),
        )
        .await
        .expect_err("a symlinked chain directory is refused");
        let composed = format!("failed to spawn chain-provider: {error}");
        let line = custody_fence_refusal_line(&composed).unwrap_or_else(|| panic!("{composed}"));
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains("chain-provider"), "{line}");
        assert!(line.contains("provider start is refused"), "{line}");
        let source = include_str!("provider_host.rs");
        let run_fn = source.split("pub(crate) async fn run(").nth(1).unwrap();
        assert!(run_fn.contains("custody_fence_refusal_line"));
        assert!(run_fn.contains("std::process::exit(1)"));
    }

    #[test]
    fn provider_names_resolve_to_planes_and_registry_targets() {
        for plane in ProviderPlane::ALL {
            assert_eq!(
                ProviderPlane::from_provider_name(plane.provider_name()),
                Some(*plane)
            );
            assert!(!plane.registry_target().is_empty());
        }
        assert_eq!(ProviderPlane::from_provider_name("dkms-provider"), None);
    }

    #[test]
    fn a_path_argument_names_its_plane_by_file_name() {
        assert_eq!(
            provider_name_of("/opt/elastos/bin/custody-provider"),
            "custody-provider"
        );
        assert_eq!(provider_name_of("ipfs-provider"), "ipfs-provider");
    }

    #[test]
    fn a_missing_provider_binary_path_fails_closed() {
        let error = resolve_provider(Path::new("/nonexistent"), "/nonexistent/dir/ipfs-provider")
            .expect_err("a missing binary must fail closed");
        assert!(error.to_string().contains("is not a file"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn the_same_provider_cannot_be_hosted_twice() {
        let temp = tempfile::tempdir().unwrap();
        let data = data_dir_stamping(temp.path(), b"genuine provider");
        let binary = data.join("bin/availability-provider");
        fs::write(&binary, b"genuine provider").unwrap();
        crate::server_infra::sign_test_home(&data);
        let binary = binary.to_string_lossy().into_owned();
        let error = ProviderHostPlan::resolve(data, &binary, std::slice::from_ref(&binary), None)
            .expect_err("a repeated provider must fail closed");
        assert!(error.to_string().contains("more than once"), "{error}");
    }

    /// Serialises the rows that set a provider override in the environment.
    static PROVIDER_NAME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    const AVAILABILITY_OVERRIDE_ENV: &str = "ELASTOS_AVAILABILITY_PROVIDER_BIN";

    struct OverrideEnv(Option<std::ffi::OsString>);

    impl OverrideEnv {
        fn set(path: &Path) -> Self {
            let previous = std::env::var_os(AVAILABILITY_OVERRIDE_ENV);
            std::env::set_var(AVAILABILITY_OVERRIDE_ENV, path);
            Self(previous)
        }
    }

    impl Drop for OverrideEnv {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var(AVAILABILITY_OVERRIDE_ENV, value),
                None => std::env::remove_var(AVAILABILITY_OVERRIDE_ENV),
            }
        }
    }

    fn current_platform() -> &'static str {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-amd64",
            ("linux", "aarch64") => "linux-arm64",
            ("macos", "aarch64") => "darwin-arm64",
            (os, arch) => panic!("unsupported test platform {os}-{arch}"),
        }
    }

    /// A data dir whose `components.json` stamps `availability-provider` with
    /// the checksum of `genuine`.
    fn data_dir_stamping(temp: &Path, genuine: &[u8]) -> PathBuf {
        use sha2::Digest as _;
        let data_dir = temp.join("data");
        std::fs::create_dir_all(data_dir.join("bin")).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(genuine)));
        let manifest = serde_json::json!({
            "external": {
                "availability-provider": {
                    "install_path": "bin/availability-provider",
                    "platforms": {
                        current_platform(): {
                            "checksum": checksum,
                            "install_path": "bin/availability-provider"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        data_dir
    }

    fn override_binary(temp: &Path) -> PathBuf {
        let dir = temp.join("elsewhere");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("availability-provider");
        std::fs::write(&path, b"some other program").unwrap();
        path
    }

    #[test]
    fn a_provider_name_resolves_only_to_the_installed_copy() {
        let _lock = PROVIDER_NAME_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let data_dir = data_dir_stamping(temp.path(), b"genuine provider");
        let _env = OverrideEnv::set(&override_binary(temp.path()));

        let error = ProviderHostPlan::resolve(data_dir, "availability-provider", &[], None)
            .expect_err("a provider name resolves only to the checked installed copy");
        assert!(error.to_string().contains("not installed"), "{error}");
    }

    #[test]
    fn a_provider_name_refuses_an_installed_binary_that_fails_its_checksum() {
        let _lock = PROVIDER_NAME_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let data_dir = data_dir_stamping(temp.path(), b"genuine provider");
        std::fs::write(
            data_dir.join("bin").join("availability-provider"),
            b"replaced provider",
        )
        .unwrap();
        let _env = OverrideEnv::set(&override_binary(temp.path()));

        let error = ProviderHostPlan::resolve(data_dir, "availability-provider", &[], None)
            .expect_err("a provider whose bytes differ from components.json must be refused");
        assert!(
            format!("{error:#}").contains("failed checksum verification"),
            "{error:#}"
        );
    }

    #[cfg(unix)]
    fn unsigned_provider_host(explicit: bool) {
        let temp = tempfile::tempdir().unwrap();
        let data = data_dir_stamping(temp.path(), b"genuine provider");
        let installed = data.join("bin/availability-provider");
        fs::write(&installed, b"genuine provider").unwrap();
        let target = if explicit {
            installed.to_str().unwrap()
        } else {
            "availability-provider"
        };
        let check = || {
            let error = ProviderHostPlan::resolve(data.clone(), target, &[], None)
                .expect_err("a stamped provider needs a signed release");
            assert!(
                format!("{error:#}").contains("No trusted source"),
                "{error:#}"
            );
        };
        let config = data.join("config.toml");
        check();
        for value in ["false", "[", "true"] {
            fs::write(&config, format!("dev_mode = {value}")).unwrap();
            check();
        }
        let linked = temp.path().join("dev.toml");
        fs::rename(&config, &linked).unwrap();
        std::os::unix::fs::symlink(linked, config).unwrap();
        check();
    }

    #[cfg(unix)]
    #[test]
    fn provider_host_requires_signed_release_by_name() {
        unsigned_provider_host(false);
    }

    #[cfg(unix)]
    #[test]
    fn provider_host_requires_signed_release_by_path() {
        unsigned_provider_host(true);
    }

    #[cfg(unix)]
    #[test]
    fn a_provider_name_resolves_to_the_verified_installed_binary() {
        let _lock = PROVIDER_NAME_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let data_dir = data_dir_stamping(temp.path(), b"genuine provider");
        let installed = data_dir.join("bin").join("availability-provider");
        std::fs::write(&installed, b"genuine provider").unwrap();
        let _env = OverrideEnv::set(&override_binary(temp.path()));

        crate::server_infra::sign_test_home(&data_dir);
        let plan = ProviderHostPlan::resolve(data_dir, "availability-provider", &[], None)
            .expect("the verified installed provider must resolve");
        assert_eq!(plan.providers.len(), 1);
        assert_eq!(plan.providers[0].binary_path, installed);
    }

    #[test]
    fn a_provider_name_without_current_platform_metadata_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = data_dir_stamping(temp.path(), b"genuine provider");
        let installed = data_dir.join("bin/availability-provider");
        std::fs::write(&installed, b"genuine provider").unwrap();
        let path = data_dir.join("components.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest["external"]["availability-provider"]["platforms"]
            .as_object_mut()
            .unwrap()
            .remove(current_platform());
        std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let error = ProviderHostPlan::resolve(data_dir.clone(), "availability-provider", &[], None)
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains(&format!("no platform entry for {}", current_platform())),
            "{message}"
        );
        assert!(!message.contains("pass a binary path"), "{message}");
        assert!(
            ProviderHostPlan::resolve(data_dir, installed.to_str().unwrap(), &[], None).is_err()
        );
    }

    #[test]
    fn a_malformed_carrier_addr_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let error = ProviderHostPlan::resolve(
            temp.path().to_path_buf(),
            "ipfs-provider",
            &[],
            Some("not-an-address"),
        )
        .expect_err("a malformed --carrier-addr must fail closed");
        assert!(error.to_string().contains("--carrier-addr"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn the_ready_receipt_is_owner_only_and_overwrites_a_stale_one() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(READY_RECEIPT_RELATIVE_PATH);
        write_ready_receipt(
            &path,
            "did:key:zStale",
            "0.0.0.0:4433",
            &["ipfs-provider"],
            None,
        )
        .unwrap();
        write_ready_receipt(
            &path,
            "did:key:zFresh",
            "0.0.0.0:4433",
            &["custody-provider", "ipfs-provider"],
            None,
        )
        .unwrap();

        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(receipt["did"], "did:key:zFresh");
        assert_eq!(
            receipt["providers"],
            serde_json::json!(["custody-provider", "ipfs-provider"])
        );
        // A node whose kubo did not come up writes the receipt it always did.
        assert!(receipt.get("ipfs").is_none(), "{receipt}");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[cfg(unix)]
    #[test]
    fn compose_registry_observer_restores_on_panic() {
        let outer = Arc::new(std::sync::Mutex::new(None));
        let permit = crate::test_support::enter_heavy_test_blocking();
        let _outer = observe_compose_registry(outer.clone(), permit.clone());
        let inner = Arc::new(std::sync::Mutex::new(None));
        let registry = Arc::new(ProviderRegistry::new());
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _inner = observe_compose_registry(inner.clone(), permit.clone());
            record_compose_registry(&registry);
            panic!("planted compose observer panic");
        }))
        .is_err());
        assert!(outer.lock().unwrap().is_none());
        assert!(Arc::ptr_eq(
            inner.lock().unwrap().as_ref().unwrap(),
            &registry
        ));
        record_compose_registry(&registry);
        assert!(Arc::ptr_eq(
            outer.lock().unwrap().as_ref().unwrap(),
            &registry
        ));
    }

    #[test]
    fn compose_does_not_contain_encryption_key() {
        let source = include_str!("provider_host.rs");
        let unix_body = source
            .split_once("pub(crate) async fn compose(plan: &ProviderHostPlan)")
            .unwrap()
            .1
            .split_once("\n#[cfg(windows)]")
            .unwrap()
            .0;
        let windows_body = source
            .split_once("pub(crate) async fn compose(_plan: &ProviderHostPlan)")
            .unwrap()
            .1
            .split_once("\npub(crate) async fn run(")
            .unwrap()
            .0;
        assert!(unix_body.contains("load_or_create_device_key"));
        assert!(unix_body.contains("derive_did"));
        assert!(!unix_body.contains("encryption_key"), "{unix_body}");
        assert!(!windows_body.contains("encryption_key"), "{windows_body}");
    }

    #[cfg(unix)]
    #[test]
    fn the_kubo_identity_is_additive_and_leaves_the_providers_array_alone() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(READY_RECEIPT_RELATIVE_PATH);
        write_ready_receipt(
            &path,
            "did:key:zNode",
            "0.0.0.0:4433",
            &["custody-provider", "ipfs-provider"],
            Some(&serde_json::json!({
                "peer_id": "12D3KooWExample",
                "swarm_addrs": ["/ip4/172.18.0.2/tcp/4001/p2p/12D3KooWExample"],
            })),
        )
        .unwrap();

        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        // The deployment reads this array by exact equality; the kubo block
        // must never leak into it.
        assert_eq!(
            receipt["providers"],
            serde_json::json!(["custody-provider", "ipfs-provider"])
        );
        assert_eq!(receipt["ipfs"]["peer_id"], "12D3KooWExample");
        assert_eq!(
            receipt["ipfs"]["swarm_addrs"],
            serde_json::json!(["/ip4/172.18.0.2/tcp/4001/p2p/12D3KooWExample"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_a_plan_that_hosts_the_ipfs_plane_reports_a_kubo_identity() {
        let temp = tempfile::tempdir().unwrap();
        let custody_only = ProviderHostPlan {
            data_dir: temp.path().to_path_buf(),
            providers: vec![HostedProvider {
                plane: ProviderPlane::Custody,
                binary_path: PathBuf::from("/opt/elastos/bin/custody-provider"),
            }],
            carrier_addr: None,
        };
        assert!(!custody_only.hosts_ipfs_plane());

        let storage = ProviderHostPlan {
            data_dir: temp.path().to_path_buf(),
            providers: vec![
                HostedProvider {
                    plane: ProviderPlane::Custody,
                    binary_path: PathBuf::from("/opt/elastos/bin/custody-provider"),
                },
                HostedProvider {
                    plane: ProviderPlane::Ipfs,
                    binary_path: PathBuf::from("/opt/elastos/bin/ipfs-provider"),
                },
            ],
            carrier_addr: None,
        };
        assert!(storage.hosts_ipfs_plane());
    }
}
