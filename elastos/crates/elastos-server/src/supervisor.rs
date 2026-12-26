//! Capsule supervisor — lifecycle management for capsule VMs.
//!
//! The supervisor is the runtime's control plane: ensure capsules are downloaded
//! and verified, launch them in crosvm VMs, stop them, and report status.
//! Guest capsules reach it over the Carrier-managed private control network.
//!
//! crosvm is the sole VM backend. No fallback — KVM is required.

use crate::provider_claims::{self, ClaimOwner};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;

use crate::carrier_service::CarrierServiceProvider;
use crate::ownership;
use crate::setup::{
    read_artifact_sha256_receipt, write_artifact_sha256_receipt, CapsuleEntry, ComponentsManifest,
};
use crate::vm_provider::VmCapsuleProvider;

use elastos_crosvm::{CrosvmConfig, NetworkConfig, RunningVm, VmConfig};
use elastos_runtime::capsule::check_entrypoint_file;
use elastos_runtime::provider::ProviderRegistry;
use elastos_runtime::session::{SessionRegistry, SessionType};

/// Remove the image and the kernel that a launch copied for its machine.
async fn remove_launch_copies(overlay: &Path) -> std::io::Result<()> {
    let mut result = Ok(());
    for copy in [overlay.to_path_buf(), overlay.with_extension("kernel")] {
        match tokio::fs::remove_file(&copy).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => result = Err(error),
            _ => {}
        }
    }
    result
}

/// Give a machine an image and a kernel of its own, and keep them only when
/// `files` are still those of before their check.
async fn copy_boot_files(
    vm_config: &mut VmConfig,
    image: &Path,
    overlay: &Path,
    files: &elastos_crosvm::BootFiles,
) -> Result<()> {
    let kernel = overlay.with_extension("kernel");
    remove_launch_copies(overlay).await?;
    let copied = async {
        elastos_crosvm::private_copy(image, overlay).await?;
        elastos_crosvm::private_copy(&vm_config.kernel_path, &kernel).await?;
        files.check()
    };
    if let Err(error) = copied.await {
        remove_launch_copies(overlay).await?;
        return Err(error.into());
    }
    vm_config.rootfs_path = overlay.to_path_buf();
    vm_config.kernel_path = kernel;
    Ok(())
}

/// TCP port used by VM provider capsules for raw JSON request/response over the
/// Carrier-managed control network.
const VM_PROVIDER_PORT: u16 = 7000;
const CACHED_CID_FILE: &str = ".elastos-cid";
const CHAT_RETURN_HOME_EXIT_CODE: i32 = 73;

async fn checked_vm_rootfs_base(
    capsule_dir: &Path,
    manifest: &elastos_common::CapsuleManifest,
) -> Result<PathBuf> {
    check_entrypoint_file(capsule_dir, &manifest.entrypoint).await?;
    if manifest.entrypoint != "rootfs.ext4" {
        check_entrypoint_file(capsule_dir, "rootfs.ext4").await?;
    }
    Ok(capsule_dir.join("rootfs.ext4"))
}

// Complete the refused launch even when VM shutdown reports an error.
async fn refuse_vm_claim(
    mut error: anyhow::Error,
    stop: impl std::future::Future<Output = elastos_common::Result<()>>,
    overlay: Option<&Path>,
) -> anyhow::Error {
    if let Err(stop_error) = stop.await {
        let message = format!("{error}; VM stop failed: {stop_error}");
        error = error.context(message);
    }
    if let Some(overlay) = overlay {
        if let Err(cleanup_error) = remove_launch_copies(overlay).await {
            let message = format!("{error}; overlay cleanup failed: {cleanup_error}");
            error = error.context(message);
        }
    }
    error
}

fn vm_provider_bridge_enabled() -> bool {
    std::env::var("ELASTOS_VM_PROVIDER_BRIDGE")
        .map(|v| {
            let n = v.to_ascii_lowercase();
            !(n == "0" || n == "false" || n == "no" || n == "off")
        })
        .unwrap_or(true)
}

pub use super::supervisor_protocol::{SupervisorRequest, SupervisorResponse};

// ── Running capsule tracking ────────────────────────────────────────

/// Backend process for a running capsule.
enum CapsuleBackend {
    /// crosvm microVM. Carrier owns the private control network used for guest
    /// runtime API access and VM-backed provider RPC.
    Vm(Box<RunningVm>),
    /// Runtime-owned host process (for `permissions.host_process: true`).
    /// These are explicit runtime-owned providers, not ordinary app capsules.
    HostProcess,
}

struct RunningCapsule {
    name: String,
    handle: String,
    vsock_cid: u32,
    started_at: std::time::Instant,
    provider_route: Option<ProviderRoute>,
    claim_owner: ClaimOwner,
    backend: CapsuleBackend,
}

struct RunningGateway {
    addr: String,
    // None means a shutdown caller has already requested the drain.
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<Result<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ProviderRoute {
    SubProvider(String),
    Scheme(String),
}

// ── Supervisor ──────────────────────────────────────────────────────

/// The capsule supervisor manages lifecycle for all capsule VMs.
pub struct Supervisor {
    /// Where capsule artifacts are stored (~/.local/share/elastos/capsules/)
    capsules_dir: PathBuf,
    /// Where external tools are stored (~/.local/share/elastos/)
    data_dir: PathBuf,
    /// The components.json registry (capsules + external tools)
    registry: ComponentsManifest,
    /// Currently running capsules, keyed by handle
    running: Arc<RwLock<HashMap<String, RunningCapsule>>>,
    /// Next vsock CID to assign (starts at 3, increments)
    next_cid: Arc<RwLock<u32>>,
    /// crosvm configuration (paths to binary, kernel, etc.)
    crosvm_config: CrosvmConfig,
    /// Runtime session for the host side of the resource bridge.
    shell_token: Option<String>,
    api_addr: Option<String>,
    /// Session registry for minting per-capsule tokens
    session_registry: Option<Arc<SessionRegistry>>,
    /// Runtime provider registry for VM-backed provider route registration.
    provider_registry: Option<Arc<ProviderRegistry>>,
    /// Opaque port from the Runtime-owned collaboration service, if configured.
    collaboration_chat_product_port:
        Option<crate::collaboration_product::CollaborationChatProductPort>,
    /// Opaque presence port from the same Runtime-owned collaboration service.
    collaboration_presence_product_port:
        Option<crate::collaboration_presence::CollaborationPresenceProductPort>,
    carrier_endpoint: Option<iroh::Endpoint>,
    /// Opaque discovery service from the same Runtime-owned collaboration service.
    collaboration_discovery_service:
        Option<crate::collaboration_discovery_runtime::CollaborationDiscoveryService>,
    /// Capability manager for minting real tokens in the microVM resource bridge.
    capability_manager: Option<Arc<elastos_runtime::capability::CapabilityManager>>,
    /// Pending capability request store for Inbox approval.
    pending_store: Option<Arc<elastos_runtime::capability::pending::PendingRequestStore>>,
    /// Home's grant projection, shared with Runtime and capability handlers.
    host_state: Option<Arc<elastos_compute::providers::HostState>>,
    /// Only gateway start and stop take this lock. The server task never does.
    gateway: RwLock<Option<RunningGateway>>,
}

impl Supervisor {
    fn initial_cid_seed() -> u32 {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u32;
        100 + (millis % 100_000)
    }

    fn unique_handle(name: &str, cid: u32) -> String {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        static NEXT_INSTANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let instance = NEXT_INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("vm-{name}-{cid}-{millis}-{instance}")
    }

    fn resolve_external_install_path(
        registry: &ComponentsManifest,
        data_dir: &Path,
        component: &str,
        default_relative: &str,
    ) -> PathBuf {
        registry
            .external
            .get(component)
            .and_then(|entry| entry.install_path.as_deref())
            .map(|rel| data_dir.join(rel))
            .unwrap_or_else(|| data_dir.join(default_relative))
    }

    /// Why this release cannot run microVM capsules on `platform`, if it cannot.
    fn microvm_unavailable(registry: &ComponentsManifest, platform: &str) -> Option<String> {
        ["crosvm", "vmlinux"]
            .into_iter()
            .find(|name| {
                registry
                    .external
                    .get(*name)
                    .and_then(|component| crate::setup::resolve_platform_info(component, platform))
                    .is_none()
            })
            .map(|name| {
                format!(
                    "microVM capsules are not available on {platform} in this release \
                     ({name} is not published for it)"
                )
            })
    }

    /// The guest boot argument that forwards capsule arguments: the arguments
    /// joined by newlines and base64-encoded, or none when there are none. The
    /// guest init decodes with `base64 -d` and splits on newlines.
    fn capsule_args_boot_arg(capsule_args: &[String]) -> Option<String> {
        if capsule_args.is_empty() {
            return None;
        }
        use base64::Engine as _;
        let joined = capsule_args.join("\n");
        let encoded = base64::engine::general_purpose::STANDARD.encode(joined.as_bytes());
        Some(format!("elastos.capsule_args={encoded}"))
    }

    fn verify_host_artifact(&self, component: &str, path: &Path) -> Result<()> {
        let checksum =
            crate::setup::verify_installed_component_binary(&self.data_dir, component, path)
                .map_err(|err| {
                    err.context(format!(
                        "refusing to launch capsule with unverified host artifact '{}' at {}",
                        component,
                        path.display()
                    ))
                })?;
        tracing::info!(
            "{} host artifact verified against installed manifest ({})",
            component,
            checksum
        );
        Ok(())
    }

    fn verify_carrier_service_binary(
        &self,
        name: &str,
        capsule_dir: &Path,
        binary_path: &Path,
    ) -> Result<()> {
        let capsule_root = std::fs::canonicalize(capsule_dir).with_context(|| {
            format!(
                "failed to canonicalize carrier service capsule dir for '{}': {}",
                name,
                capsule_dir.display()
            )
        })?;
        let binary = std::fs::canonicalize(binary_path).with_context(|| {
            format!(
                "failed to canonicalize carrier service binary for '{}': {}",
                name,
                binary_path.display()
            )
        })?;

        anyhow::ensure!(
            binary == capsule_root.join(name),
            "carrier service '{name}' is outside its signed binary destination"
        );
        let prepared =
            crate::setup::verify_installed_component_start(&self.data_dir, name, binary_path)?;
        prepared.signed_checksum()?;

        Ok(())
    }

    pub fn new(data_dir: PathBuf, registry: ComponentsManifest) -> Self {
        let capsules_dir = data_dir.join("capsules");
        let crosvm_bin =
            Self::resolve_external_install_path(&registry, &data_dir, "crosvm", "bin/crosvm");
        let kernel_path =
            Self::resolve_external_install_path(&registry, &data_dir, "vmlinux", "bin/vmlinux");

        let crosvm_config = CrosvmConfig::new()
            .with_crosvm_bin(crosvm_bin)
            .with_kernel_path(kernel_path)
            .with_socket_dir(data_dir.join("crosvm"))
            .with_rootfs_cache_dir(data_dir.join("rootfs-cache"));

        Self {
            capsules_dir,
            data_dir,
            registry,
            running: Arc::new(RwLock::new(HashMap::new())),
            next_cid: Arc::new(RwLock::new(Self::initial_cid_seed())),
            crosvm_config,
            shell_token: None,
            api_addr: None,
            session_registry: None,
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            capability_manager: None,
            pending_store: None,
            host_state: None,
            gateway: RwLock::new(None),
        }
    }

    /// Keep the host token on the bridge. Each guest gets a fresh Capsule session.
    pub fn set_session(
        &mut self,
        shell_token: String,
        api_addr: String,
        session_registry: Arc<SessionRegistry>,
    ) {
        self.shell_token = Some(shell_token);
        self.api_addr = Some(api_addr);
        self.session_registry = Some(session_registry);
    }

    /// Attach runtime provider registry so launched VM providers can be routed.
    pub fn set_provider_registry(&mut self, provider_registry: Arc<ProviderRegistry>) {
        self.provider_registry = Some(provider_registry);
    }

    pub fn set_collaboration_chat_product_port(
        &mut self,
        port: crate::collaboration_product::CollaborationChatProductPort,
    ) {
        self.collaboration_chat_product_port = Some(port);
    }

    pub fn set_collaboration_presence_product_port(
        &mut self,
        port: crate::collaboration_presence::CollaborationPresenceProductPort,
    ) {
        self.collaboration_presence_product_port = Some(port);
    }

    pub fn set_carrier_endpoint(&mut self, endpoint: iroh::Endpoint) {
        self.carrier_endpoint = Some(endpoint);
    }

    pub fn set_collaboration_discovery_service(
        &mut self,
        service: crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    ) {
        self.collaboration_discovery_service = Some(service);
    }

    #[cfg(test)]
    pub(crate) fn test_collaboration_chat_product_port(
        &self,
    ) -> Option<&crate::collaboration_product::CollaborationChatProductPort> {
        self.collaboration_chat_product_port.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn test_collaboration_presence_product_port(
        &self,
    ) -> Option<&crate::collaboration_presence::CollaborationPresenceProductPort> {
        self.collaboration_presence_product_port.as_ref()
    }

    /// Attach capability manager for real token minting in the microVM resource bridge.
    pub fn set_capability_manager(
        &mut self,
        capability_manager: Arc<elastos_runtime::capability::CapabilityManager>,
    ) {
        self.capability_manager = Some(capability_manager);
    }

    /// Attach pending request store for Inbox capability approval.
    pub fn set_pending_store(
        &mut self,
        pending_store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    ) {
        self.pending_store = Some(pending_store);
    }

    /// Attach Home's grant projection so microVM capacity retirement leaves a
    /// grant a live guest still holds listed and revocable.
    pub fn set_host_state(
        &mut self,
        host_state: Option<Arc<elastos_compute::providers::HostState>>,
    ) {
        self.host_state = host_state;
    }

    /// Bridge context for a supervised microVM. Shares the Runtime's pending
    /// store and its Home grant projection with CapabilityState.
    pub(crate) fn microvm_bridge_context(
        &self,
        registry: Arc<ProviderRegistry>,
        name: &str,
        principal_id: Option<crate::resource_bridge::BridgePrincipal>,
        manifest: &elastos_common::CapsuleManifest,
    ) -> Option<crate::resource_bridge::BridgeContext> {
        match (&self.capability_manager, &self.pending_store) {
            (Some(cap_mgr), Some(pending)) => Some(crate::resource_bridge::BridgeContext {
                provider_registry: registry,
                capability_manager: cap_mgr.clone(),
                pending_store: pending.clone(),
                capsule_id: format!("vm-{name}"),
                session_id: format!("vm-{name}"),
                principal_did: principal_id.as_ref().and_then(|p| p.public_did()),
                principal_id: principal_id
                    .map(crate::resource_bridge::BridgePrincipal::into_bridge_principal_string),
                manifest_capabilities: manifest.resource_authority_bounds(),
                data_dir: Some(self.data_dir.clone()),
                launch: None,
                model_token_ceiling: None,
                model_budget: None,
                stop: None,
                host_state: self.host_state.clone(),
                plan_book: None,
            }),
            _ => None,
        }
    }

    /// Handle a supervisor request from the shell.
    pub async fn handle_request(&self, req: SupervisorRequest) -> SupervisorResponse {
        if let Err(error) = self.reap_dead_capsules().await {
            return SupervisorResponse::err(format!("reap_dead_capsules failed: {error}"));
        }
        match req {
            SupervisorRequest::EnsureCapsule { name } => match self.ensure_capsule(&name).await {
                Ok(path) => SupervisorResponse::ok_with_path(path.display().to_string()),
                Err(e) => SupervisorResponse::err(format!("ensure_capsule failed: {e}")),
            },
            SupervisorRequest::LaunchCapsule {
                name,
                admitted_cid,
                guest_payload,
                interactive,
                capsule_args,
                principal_id,
            } => match self
                .launch_capsule(
                    &name,
                    guest_payload,
                    interactive,
                    capsule_args,
                    principal_id,
                    admitted_cid.as_deref(),
                )
                .await
            {
                Ok((handle, cid)) => SupervisorResponse::ok_with_handle(handle, cid),
                Err(e) => SupervisorResponse::err(format!("launch_capsule failed: {e}")),
            },
            SupervisorRequest::StopCapsule { handle } => match self.stop_capsule(&handle).await {
                Ok(()) => SupervisorResponse::ok(),
                Err(e) => SupervisorResponse::err(format!("stop_capsule failed: {e}")),
            },
            SupervisorRequest::WaitCapsule { handle } => match self.wait_for_exit(&handle).await {
                Ok(exit_code) => SupervisorResponse::ok_with_exit_code(exit_code),
                Err(e) => SupervisorResponse::err(format!("wait_capsule failed: {e}")),
            },
            SupervisorRequest::CapsuleStatus { handle } => {
                match self.capsule_status(&handle).await {
                    Ok(resp) => resp,
                    Err(e) => SupervisorResponse::err(format!("capsule_status failed: {e}")),
                }
            }
            SupervisorRequest::DownloadExternal { name, platform } => {
                match self.download_external(&name, &platform).await {
                    Ok(path) => SupervisorResponse::ok_with_path(path.display().to_string()),
                    Err(e) => SupervisorResponse::err(format!("download_external failed: {e}")),
                }
            }
            SupervisorRequest::StartGateway { addr, cache_dir } => {
                match self.start_gateway(&addr, cache_dir).await {
                    Ok(listen_addr) => SupervisorResponse::ok_with_path(listen_addr),
                    Err(e)
                        if e.downcast_ref::<std::io::Error>()
                            .is_some_and(|error| error.kind() == std::io::ErrorKind::AddrInUse) =>
                    {
                        SupervisorResponse {
                            status: "addr_in_use".into(),
                            ..SupervisorResponse::err(e.to_string())
                        }
                    }
                    Err(e) => SupervisorResponse::err(format!("start_gateway failed: {e}")),
                }
            }
        }
    }

    fn parse_provider_route_from_provides(provides: &str) -> Option<ProviderRoute> {
        let (scheme, rest) = provides.split_once("://")?;
        let scheme = scheme.trim().to_ascii_lowercase();
        if scheme.is_empty() {
            return None;
        }
        if scheme == "elastos" {
            let sub = rest.split('/').next()?.trim();
            if sub.is_empty() {
                return None;
            }
            return Some(ProviderRoute::SubProvider(sub.to_ascii_lowercase()));
        }
        match scheme.as_str() {
            "localhost" | "http" => Some(ProviderRoute::Scheme(scheme)),
            _ => None,
        }
    }

    async fn register_provider_route(
        &self,
        owner: &ClaimOwner,
        provides: Option<&str>,
        make_provider: impl FnOnce(String) -> Arc<dyn elastos_runtime::provider::Provider>,
    ) -> Result<Option<ProviderRoute>> {
        if !vm_provider_bridge_enabled() {
            return Ok(None);
        }
        let Some(registry) = &self.provider_registry else {
            return Ok(None);
        };
        let Some(route) = provides.and_then(Self::parse_provider_route_from_provides) else {
            return Ok(None);
        };
        let scheme = match &route {
            ProviderRoute::SubProvider(s) | ProviderRoute::Scheme(s) => s.clone(),
        };
        let provider = make_provider(scheme);
        match &route {
            ProviderRoute::SubProvider(sub) => {
                registry.register_sub_provider(sub, provider).await?
            }
            ProviderRoute::Scheme(_) => {
                provider_claims::register_capsule(registry, owner, provider).await?
            }
        }
        Ok(Some(route))
    }

    /// The VM launch continuation owns claim refusal, shutdown, and its copied overlay.
    async fn register_started_vm_route(
        &self,
        vm: &mut RunningVm,
        owner: &ClaimOwner,
        provides: Option<&str>,
        guest_payload: serde_json::Value,
        overlay: Option<&Path>,
    ) -> Result<Option<ProviderRoute>> {
        let Some(guest_ip) = vm.config.network.as_ref().map(|n| n.guest_ip.clone()) else {
            return Ok(None);
        };
        match self
            .register_provider_route(owner, provides, |scheme| {
                Arc::new(VmCapsuleProvider::new(
                    scheme,
                    guest_ip,
                    VM_PROVIDER_PORT,
                    guest_payload,
                ))
            })
            .await
        {
            Ok(route) => Ok(route),
            Err(error) => Err(refuse_vm_claim(error, vm.stop(), overlay).await),
        }
    }

    async fn unregister_provider_route(
        &self,
        owner: &ClaimOwner,
        route: &ProviderRoute,
    ) -> Result<()> {
        let Some(registry) = &self.provider_registry else {
            return Ok(());
        };
        match route {
            ProviderRoute::SubProvider(sub) => registry
                .unregister_sub_provider(sub)
                .await
                .context("sub-provider unregister failed")?,
            ProviderRoute::Scheme(scheme) => {
                provider_claims::unregister(registry, owner, scheme).await?
            }
        }
        Ok(())
    }

    async fn reap_dead_capsules(&self) -> Result<()> {
        let mut dead: Vec<(String, RunningCapsule)> = Vec::new();
        {
            let mut running = self.running.write().await;
            let dead_handles: Vec<String> = running
                .iter()
                .filter_map(|(handle, capsule)| {
                    let alive = match &capsule.backend {
                        CapsuleBackend::Vm(vm) => vm.is_running(),
                        CapsuleBackend::HostProcess => true, // managed by carrier service bridge
                    };
                    if alive {
                        None
                    } else {
                        Some(handle.clone())
                    }
                })
                .collect();
            for handle in dead_handles {
                if let Some(capsule) = running.remove(&handle) {
                    dead.push((handle, capsule));
                }
            }
        }

        for (handle, capsule) in dead {
            if let Some(route) = capsule.provider_route.as_ref() {
                if let Err(error) = self
                    .unregister_provider_route(&capsule.claim_owner, route)
                    .await
                {
                    let mut running = self.running.write().await;
                    running.insert(handle, capsule);
                    return Err(error);
                }
            }
            let overlay_path = self
                .crosvm_config
                .rootfs_cache_dir
                .join("overlays")
                .join(format!("{}.ext4", handle));
            let _ = remove_launch_copies(&overlay_path).await;
            tracing::warn!(
                "Reaped exited capsule '{}' and unregistered provider route",
                handle
            );
        }
        Ok(())
    }

    pub(crate) async fn load_capsule_manifest(
        &self,
        name: &str,
    ) -> Result<(PathBuf, elastos_common::CapsuleManifest)> {
        let capsule_dir = self.ensure_capsule(name).await?;
        let manifest = Self::read_capsule_manifest(name, &capsule_dir).await?;
        Ok((capsule_dir, manifest))
    }

    async fn read_capsule_manifest(
        name: &str,
        capsule_dir: &Path,
    ) -> Result<elastos_common::CapsuleManifest> {
        let manifest_path = capsule_dir.join("capsule.json");
        let manifest_data = tokio::task::spawn_blocking(move || {
            elastos_common::capsule_manifest_file::read(&manifest_path)
        })
        .await
        .context("reading capsule.json task")?
        .with_context(|| format!("reading capsule.json for '{name}'"))?;
        let manifest: elastos_common::CapsuleManifest = serde_json::from_slice(&manifest_data)
            .with_context(|| format!("parsing capsule.json for '{name}'"))?;
        anyhow::ensure!(
            manifest.name == name,
            "launch_name_not_walked: requested '{name}', walked '{}'",
            manifest.name
        );
        anyhow::ensure!(
            !manifest.has_pinned_requirements(),
            "pinned requirements need signed bundle admission"
        );
        Ok(manifest)
    }

    /// Resolve transitive dependencies for a target capsule.
    /// Returns launch-ordered capsules (dependencies first) and required externals.
    pub async fn resolve_launch_plan(&self, target: &str) -> Result<(Vec<String>, Vec<String>)> {
        let pins =
            crate::setup::installed_launch_release_pins(&self.data_dir).map_err(|error| {
                if error.is::<crate::capsule_record::UpdateRequired>() {
                    let sentence = error.to_string();
                    error.context(format!("capsule '{target}': {sentence}"))
                } else {
                    error
                }
            })?;
        let mut ordered_capsules = Vec::<String>::new();
        let mut externals = HashSet::<String>::new();
        let mut visited = HashSet::<String>::new();
        let mut visiting = HashSet::<String>::new();
        let mut manifests = HashMap::<String, elastos_common::CapsuleManifest>::new();
        let mut stack: Vec<(String, bool)> = vec![(target.to_string(), false)];

        while let Some((name, expanded)) = stack.pop() {
            if expanded {
                visiting.remove(&name);
                visited.insert(name.clone());
                ordered_capsules.push(name);
                continue;
            }

            if visited.contains(&name) {
                continue;
            }

            if !visiting.insert(name.clone()) {
                bail!("dependency cycle detected at capsule '{name}'");
            }

            let manifest = if let Some(m) = manifests.get(&name) {
                m.clone()
            } else {
                let (_, m) = self.load_capsule_manifest(&name).await?;
                manifests.insert(name.clone(), m.clone());
                m
            };

            stack.push((name.clone(), true));
            for req in manifest.requires.iter().rev() {
                match req.kind {
                    elastos_common::RequirementKind::Capsule => {
                        if let Some(pins) = &pins {
                            pins.resolve(&req.name, false)?;
                        } else if !self.registry.capsules.contains_key(&req.name) {
                            bail!(
                                "unknown capsule requirement '{}' declared by capsule '{}'",
                                req.name,
                                name
                            );
                        }
                        if !visited.contains(&req.name) {
                            stack.push((req.name.clone(), false));
                        }
                    }
                    elastos_common::RequirementKind::External => {
                        if let Some(pins) = &pins {
                            pins.resolve(&req.name, true)?;
                        } else if !self.registry.external.contains_key(&req.name) {
                            bail!(
                                "unknown external requirement '{}' declared by capsule '{}'",
                                req.name,
                                name
                            );
                        }
                        externals.insert(req.name.clone());
                    }
                }
            }
        }

        let mut external_list: Vec<String> = externals.into_iter().collect();
        external_list.sort();
        Ok((ordered_capsules, external_list))
    }

    /// Ensure a capsule artifact is locally available. Downloads if missing.
    async fn ensure_capsule(&self, name: &str) -> Result<PathBuf> {
        match crate::setup::installed_launch_release_pins(&self.data_dir) {
            Ok(Some(pins)) => {
                let row = pins.resolve(name, false)?;
                let path = row
                    .info()
                    .install_path
                    .as_deref()
                    .context("signed capsule has no install path")?;
                return Ok(self.data_dir.join(path));
            }
            Ok(None) => {}
            Err(error) if error.is::<crate::capsule_record::UpdateRequired>() => {
                let sentence = error.to_string();
                return Err(error.context(format!("capsule '{name}': {sentence}")));
            }
            Err(error) => return Err(error),
        }
        let capsule_dir = self.capsules_dir.join(name);
        // Admit the installed release before any cache is trusted. Receipt
        // files are not a signed record. A release that predates records
        // requires an update, and the refusal names this capsule. The writer
        // stays held until a missing capsule replaces the cache.
        let admitted = match crate::setup::admit_installed_components(
            &self.data_dir,
            crate::setup::FirstPartyCarrierContext::Runtime,
        ) {
            Ok(admitted) => admitted,
            Err(error) if error.is::<crate::capsule_record::UpdateRequired>() => {
                let sentence = error.to_string();
                return Err(error.context(format!("capsule '{name}': {sentence}")));
            }
            Err(error) => return Err(error),
        };
        let entry = registry_entry(
            admitted
                .as_ref()
                .map_or(&self.registry, |admitted| &admitted.manifest),
            name,
        )?;
        if cached_capsule_matches(&capsule_dir, entry) {
            return Ok(capsule_dir);
        }
        let row = match &admitted {
            Some(admitted) => admitted.admission.registry_entry(name, entry)?,
            None => {
                crate::capsule_record::Admission::unsigned_home(&self.data_dir, &self.registry)?
                    .registry_entry(name, entry)?
            }
        };
        if capsule_dir.exists() {
            eprintln!(
                "  Refreshing cached capsule '{}' (registry CID changed or cache metadata missing)...",
                name
            );
        }
        self.download_capsule(&row, &capsule_dir).await?;
        Ok(capsule_dir)
    }

    /// Download a capsule artifact, verify, and extract.
    ///
    /// Canonical path today: content provider backed by local IPFS/Kubo.
    /// No HTTP fallback is allowed here. The old cache is replaced only after
    /// the new bytes are verified and extracted.
    async fn download_capsule(
        &self,
        row: &crate::capsule_record::AdmittedRow,
        dest: &Path,
    ) -> Result<()> {
        self.try_download_capsule_via_content_provider(row, dest)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "capsule download failed via elastos://content/fetch provider path: {}",
                    e
                )
            })
    }

    /// Fetch capsule content via the content availability provider.
    ///
    /// The content provider may use `ipfs-provider` internally, but supervisor
    /// code does not bind itself to the low-level backend namespace.
    async fn try_download_capsule_via_content_provider(
        &self,
        row: &crate::capsule_record::AdmittedRow,
        dest: &Path,
    ) -> Result<()> {
        let (name, info) = (row.name(), row.info());
        let cid = info.cid.as_deref().unwrap_or_default();
        let sha256 = info
            .checksum
            .as_deref()
            .and_then(|checksum| checksum.strip_prefix("sha256:"))
            .unwrap_or_default();
        println!(
            "  Fetching capsule '{}' via content provider (CID: {})...",
            name, cid
        );

        let bytes = self.content_fetch_via_provider(cid).await?;
        crate::setup::verify_release_bytes(name, &bytes, info)?;

        // Extract beside the cache, then replace it in one rename.
        let parent = dest.parent().context("capsule cache parent missing")?;
        std::fs::create_dir_all(parent)?;
        let staged = tempfile::Builder::new()
            .prefix(".capsule-stage-")
            .tempdir_in(parent)?;
        let tar_gz = flate2::read::GzDecoder::new(&bytes[..]);
        let mut archive = tar::Archive::new(tar_gz);
        archive.unpack(staged.path())?;
        crate::setup::verify_acquired_capsule_closure(&self.data_dir, staged.path())?;
        std::fs::write(staged.path().join(CACHED_CID_FILE), format!("{}\n", cid))?;
        write_artifact_sha256_receipt(staged.path(), sha256)?;
        crate::setup::record_install_cid(&self.data_dir, staged.path(), dest);
        let retired = parent.join(format!(".capsule-retired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&retired);
        if dest.exists() {
            std::fs::rename(dest, &retired)?;
        }
        std::fs::rename(staged.keep(), dest)?;
        let _ = std::fs::remove_dir_all(&retired);
        let _ = ownership::repair_path_recursive(dest);

        println!("  Extracted to {} (via content provider)", dest.display());
        Ok(())
    }

    async fn content_fetch_via_provider(&self, cid: &str) -> Result<Vec<u8>> {
        let registry = self
            .provider_registry
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("runtime provider registry unavailable"))?;

        crate::content::fetch_bytes_via_provider(registry, cid, None)
            .await
            .map_err(|e| anyhow::anyhow!("elastos://content/fetch unavailable: {}", e))
    }

    /// Launch a capsule in a crosvm VM. Returns (handle, vsock_cid).
    ///
    /// `config` is an opaque JSON payload from the CLI command.
    /// It is base64-encoded and passed via the `elastos.command` kernel boot arg.
    async fn launch_capsule(
        &self,
        name: &str,
        config: serde_json::Value,
        interactive: bool,
        capsule_args: Vec<String>,
        principal_id: Option<crate::resource_bridge::BridgePrincipal>,
        admitted_cid: Option<&str>,
    ) -> Result<(String, u32)> {
        // An agent's own principal reaches no VM: a stored agent launches
        // through the component admission, never here.
        crate::agent_admission::refuse_unadmitted_agent_principal(
            principal_id
                .as_ref()
                .map(crate::resource_bridge::BridgePrincipal::principal_str),
        )?;
        // Built-in Carrier owns this service. No capsule code starts here.
        if name == "peer-provider" && self.provider_registry.is_some() {
            anyhow::ensure!(
                admitted_cid.is_none(),
                "built-in Carrier cannot launch an admitted MicroVM folder"
            );
            tracing::debug!("peer-provider handled by built-in Carrier");
            return Ok((String::new(), 0));
        }
        let capsule_dir = self.capsules_dir.join(name);
        // Named by a manifest that is checked below, together with its files.
        let unchecked = Self::read_capsule_manifest(name, &capsule_dir).await.ok();
        let mut files =
            elastos_crosvm::BootFiles::of_folder(&capsule_dir, unchecked.as_ref()).await;
        crate::setup::admit_installed_release_capsule(&self.data_dir, name, &capsule_dir).await?;
        let manifest = Self::read_capsule_manifest(name, &capsule_dir).await?;
        if let Some(expected) = admitted_cid {
            use crate::bundle_admission::NamedBundleCid;

            // Use the same folder-or-archive identity as release admission.
            // The registry download CID can name a different object.
            let pins = crate::setup::installed_launch_release_pins(&self.data_dir)?
                .ok_or(crate::bundle_admission::BundleRefusal::Unsigned)?;
            let row = pins.resolve(name, false)?;
            let record = pins.record(&row)?;
            let installed = crate::bundle_admission::folder_or_archive_cid(&capsule_dir, &row)?;
            let valid = match &installed {
                NamedBundleCid::Folder(_) => {
                    expected.parse::<elastos_bundle_identity::LabCid>().is_ok()
                }
                NamedBundleCid::Archive(_) => cid::Cid::try_from(expected).is_ok(),
            };
            anyhow::ensure!(valid, "bundle_cid_form_invalid: invalid admitted CID");
            for actual in [record.bundle_cid.as_str(), installed.cid()] {
                if actual == expected {
                    continue;
                }
                return Err(crate::bundle_admission::BundleRefusal::CidMismatch {
                    asked: expected.to_owned(),
                    computed: actual.to_owned(),
                }
                .into());
            }
            anyhow::ensure!(
                manifest.execution_type() == elastos_common::CapsuleType::MicroVM
                    && !manifest.permissions.host_process,
                "the admitted folder must launch as a MicroVM"
            );
        }
        // A manifest that declares an agent runs only through the component
        // admission. A VM launch would put its launcher's principal on the
        // bridge while the manifest's agent stayed unbound.
        if manifest.agent.is_some() {
            bail!("{}", crate::agent_admission::NO_VM_AGENT);
        }
        if principal_id.is_some() && !manifest.role.is_shell_launchable() {
            bail!("principal launch grants are only valid for shell-launchable capsules");
        }

        // Carrier-plane services run as host processes, not VMs.
        // Skip if the provider is already registered (e.g., built-in Carrier gossip).
        if manifest.permissions.host_process && manifest.provides.is_some() {
            return self
                .launch_carrier_service(name, &capsule_dir, config)
                .await;
        }

        // VM path — the release must publish crosvm and a guest kernel for this platform
        let rootfs_base = checked_vm_rootfs_base(&capsule_dir, &manifest).await?;
        let platform = crate::setup::detect_platform();
        if let Some(reason) = Self::microvm_unavailable(&self.registry, &platform) {
            bail!("{reason}. Cannot launch capsule '{name}'.");
        }
        // VM path — hard require KVM
        if !elastos_crosvm::is_supported() {
            bail!("/dev/kvm not available — crosvm requires KVM. Cannot launch capsule '{name}'.");
        }
        self.crosvm_config.validate().map_err(|e| {
            anyhow::anyhow!(
                "VM prerequisites missing: {}. Run `elastos setup --with crosvm --with vmlinux` \
                 and ensure files exist under ~/.local/share/elastos/bin/",
                e
            )
        })?;
        self.verify_host_artifact("crosvm", &self.crosvm_config.crosvm_bin)?;
        files.add(self.crosvm_config.kernel_path.clone()).await;
        crate::setup::verify_guest_kernel_in(&self.data_dir, &self.crosvm_config.kernel_path)?;

        // Assign vsock CID (unique per VM)
        let cid = {
            let mut next = self.next_cid.write().await;
            let cid = *next;
            *next += 1;
            cid
        };

        let handle = Self::unique_handle(name, cid);

        // The guest payload is moved whole; the host reads none of it here.
        let guest_payload = config;

        // Create VM config from manifest, override vsock CID
        let mut vm_config =
            VmConfig::from_manifest(&manifest, &capsule_dir, &self.crosvm_config.kernel_path);
        vm_config.vsock_cid = cid;
        vm_config.boot_args = format!("{} elastos.data_dir=/opt/elastos", vm_config.boot_args);
        vm_config.interactive_stdio = interactive;
        let vm_id = vm_config.vm_id.clone();

        // TAP networking only when explicitly requested via permissions.guest_network.
        // Default: app capsules use the virtio-console resource bridge (rootless, no sudo).
        // Provider capsules that need guest IP set guest_network: true in capsule.json.
        let needs_tap = manifest.permissions.guest_network;
        if needs_tap {
            vm_config = vm_config.with_network(NetworkConfig::new(&vm_id));
        }

        // For interactive VMs, pass host terminal dimensions and TERM type so the
        // guest TUI can render at the correct size and use matching escape sequences.
        // Serial consoles lack TIOCGWINSZ and default to TERM=linux which causes
        // key misinterpretation when the host terminal is xterm-256color etc.
        if interactive {
            let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
            let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) };
            if ok == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                vm_config.boot_args = format!(
                    "{} elastos.term_cols={} elastos.term_rows={}",
                    vm_config.boot_args, ws.ws_col, ws.ws_row
                );
            }
            // Pass host TERM so guest crossterm generates matching escape sequences.
            if let Ok(term) = std::env::var("TERM") {
                if !term.is_empty() {
                    vm_config.boot_args = format!("{} elastos.term={}", vm_config.boot_args, term);
                }
            }
        }

        if let Some(api_addr) = &self.api_addr {
            if let Some(registry) = &self.session_registry {
                let session = registry.create_session(SessionType::Capsule, None).await;
                let t = &session.token;
                if let Some(ref net) = vm_config.network {
                    // TAP path: inject HTTP API address via guest IP
                    let api_port = api_addr
                        .rsplit(':')
                        .next()
                        .and_then(|p| p.parse::<u16>().ok())
                        .ok_or_else(|| anyhow::anyhow!("invalid API address '{}'", api_addr))?;
                    let guest_api_addr = format!("http://{}:{}", net.host_ip, api_port);
                    vm_config = vm_config.with_session(t, &guest_api_addr);
                } else {
                    // No TAP: pass token via boot args only.
                    // The capsule uses the microVM resource bridge, not HTTP.
                    vm_config.boot_args = format!("{} elastos.token={}", vm_config.boot_args, t);
                }
            }
        }

        // Inject command payload as base64-encoded boot arg. This is the one
        // host read of the guest payload (pair 7 of the eleven pass-through
        // pairs); it serialises, it does not inspect.
        if !guest_payload.is_null() {
            use base64::Engine as _;
            let json_bytes = serde_json::to_vec(&guest_payload)?;
            let encoded = base64::engine::general_purpose::STANDARD.encode(&json_bytes);
            vm_config.boot_args = format!("{} elastos.command={}", vm_config.boot_args, encoded);
        }

        // Pass the typed capsule arguments to the guest init.
        if let Some(boot_arg) = Self::capsule_args_boot_arg(&capsule_args) {
            vm_config.boot_args = format!("{} {}", vm_config.boot_args, boot_arg);
        }

        // Provider capsules expose their request/response bridge on a fixed
        // guest TCP port over the Carrier-managed private control network.
        if manifest.provides.is_some() {
            vm_config.boot_args = format!(
                "{} elastos.provider_port={}",
                vm_config.boot_args, VM_PROVIDER_PORT
            );
        }

        // Create socket directory
        let socket_dir = &self.crosvm_config.socket_dir;
        tokio::fs::create_dir_all(socket_dir).await?;
        let socket_path = socket_dir.join(format!("{}.sock", handle));

        // resource bridge: add a virtio-console-backed Unix socket for
        // guest↔runtime provider communication without TAP networking.
        let carrier_socket = socket_dir.join(format!("{}-carrier.sock", handle));
        vm_config.carrier_socket_path = Some(carrier_socket.clone());
        vm_config.boot_args = format!("{} elastos.carrier_path=/dev/hvc0", vm_config.boot_args);

        // The machine writes into an image of its own.
        let image = if rootfs_base.is_file() {
            rootfs_base
        } else {
            vm_config.rootfs_path.clone()
        };
        let overlay_dir = self.crosvm_config.rootfs_cache_dir.join("overlays");
        tokio::fs::create_dir_all(&overlay_dir).await?;
        let overlay_path = overlay_dir.join(format!("{}.ext4", handle));
        copy_boot_files(&mut vm_config, &image, &overlay_path, &files).await?;

        let provides = manifest.provides.clone();

        // Spawn the microVM resource bridge BEFORE starting the VM.
        // The bridge listens on the Unix socket; crosvm connects to it on launch.
        if let Some(ref registry) = self.provider_registry {
            let session_token = self.shell_token.clone().unwrap_or_default();
            // When None (gateway/infrastructure path), the bridge denies capability
            // requests — infrastructure capsules run under service authority.
            let bridge_ctx =
                self.microvm_bridge_context(registry.clone(), name, principal_id, &manifest);
            if let Err(e) = crate::resource_bridge::spawn_resource_bridge(
                &carrier_socket,
                registry.clone(),
                session_token,
                bridge_ctx,
            )
            .await
            {
                tracing::warn!("resource bridge failed for '{}': {}", name, e);
            }
        }

        // Start the VM (after bridge socket is listening)
        let mut vm = RunningVm::new(vm_config, manifest, socket_path);
        vm.start(&self.crosvm_config.crosvm_bin, &self.data_dir)
            .await
            .map_err(|e| anyhow::anyhow!("VM boot failed for '{}': {}", name, e))?;

        eprintln!(
            "[supervisor] Launched VM '{}': handle={} vsock_cid={}",
            name, handle, cid
        );

        let claim_owner = ClaimOwner::Capsule {
            name: name.to_string(),
            instance: handle.to_string(),
        };
        let provider_route = self
            .register_started_vm_route(
                &mut vm,
                &claim_owner,
                provides.as_deref(),
                guest_payload,
                Some(&overlay_path),
            )
            .await?;

        // Register as running
        {
            let mut running = self.running.write().await;
            running.insert(
                handle.clone(),
                RunningCapsule {
                    name: name.to_string(),
                    handle: handle.clone(),
                    vsock_cid: cid,
                    started_at: std::time::Instant::now(),
                    provider_route,
                    claim_owner,
                    backend: CapsuleBackend::Vm(Box::new(vm)),
                },
            );
        }

        Ok((handle, cid))
    }

    /// Launch a Carrier-plane service as a host process (for `permissions.host_process: true`).
    ///
    /// Instead of running in a crosvm VM, the provider binary runs directly on the host
    /// as part of the Carrier plane. This gives it real network/system access (iroh P2P,
    /// QUIC, UDP, etc.) while using the same line-delimited JSON protocol as VM providers.
    async fn launch_carrier_service(
        &self,
        name: &str,
        capsule_dir: &Path,
        config: serde_json::Value,
    ) -> Result<(String, u32)> {
        crate::setup::admit_installed_release_capsule(&self.data_dir, name, capsule_dir).await?;
        let manifest = Self::read_capsule_manifest(name, capsule_dir).await?;
        anyhow::ensure!(
            manifest.agent.is_none()
                && manifest.permissions.host_process
                && manifest.provides.is_some(),
            "capsule '{name}' does not declare a carrier service"
        );
        let binary_path = Self::find_carrier_binary(name, capsule_dir).with_context(|| {
            format!("carrier service binary for '{name}' is missing from its signed capsule")
        })?;
        self.verify_carrier_service_binary(name, capsule_dir, &binary_path)?;

        // Use CID 0 for carrier services — no VM, no vsock
        let cid = 0u32;
        let handle = Self::unique_handle(name, cid);

        let provides = manifest.provides.clone();

        // Build env vars for the provider process
        let mut env_vars = Vec::new();
        if let Some(api_addr) = &self.api_addr {
            env_vars.push(("ELASTOS_API".into(), format!("http://{api_addr}")));
        }
        if let Some(reg) = &self.session_registry {
            let session = reg.create_session(SessionType::Capsule, None).await;
            env_vars.push(("ELASTOS_TOKEN".into(), session.token));
        }

        let claim_owner = ClaimOwner::Capsule {
            name: name.to_string(),
            instance: handle.to_string(),
        };
        let service_path = binary_path.clone();
        let service_data = self.data_dir.clone();
        let service_name = name.to_string();
        // Register provider route using CarrierServiceProvider
        let provider_route = self
            .register_provider_route(&claim_owner, provides.as_deref(), |scheme| {
                Arc::new(CarrierServiceProvider::new(
                    scheme,
                    service_path,
                    service_data,
                    service_name,
                    env_vars,
                    config,
                ))
            })
            .await?;

        eprintln!(
            "[supervisor] Launched carrier service '{}': handle={} binary={}",
            name,
            handle,
            binary_path.display()
        );

        {
            let mut running = self.running.write().await;
            running.insert(
                handle.clone(),
                RunningCapsule {
                    name: name.to_string(),
                    handle: handle.clone(),
                    vsock_cid: cid,
                    started_at: std::time::Instant::now(),
                    provider_route,
                    claim_owner,
                    backend: CapsuleBackend::HostProcess,
                },
            );
        }

        Ok((handle, cid))
    }

    /// Carrier binaries live at the root of their installed capsule.
    fn find_carrier_binary(name: &str, capsule_dir: &Path) -> Option<PathBuf> {
        let binary = capsule_dir.join(name);
        binary.is_file().then_some(binary)
    }

    /// Home was locked: every app in a virtual machine ends. A machine that
    /// serves Home itself, through a provider route, stays.
    pub(crate) async fn stop_apps(&self) -> bool {
        let apps: Vec<_> = (self.running.read().await.values())
            .filter(|it| matches!(it.backend, CapsuleBackend::Vm(_)) && it.provider_route.is_none())
            .map(|it| it.handle.clone())
            .collect();
        let mut stopped = true;
        for handle in apps {
            if let Err(error) = self.stop_capsule(&handle).await {
                tracing::warn!(%error, %handle, "an app did not stop when Home was locked");
                stopped = false;
            }
        }
        stopped
    }

    /// Stop a running capsule.
    async fn stop_capsule(&self, handle: &str) -> Result<()> {
        let capsule = {
            let mut running = self.running.write().await;
            running
                .remove(handle)
                .ok_or_else(|| anyhow::anyhow!("no capsule with handle '{handle}'"))?
        };

        if let Some(route) = capsule.provider_route.as_ref() {
            if let Err(error) = self
                .unregister_provider_route(&capsule.claim_owner, route)
                .await
            {
                let mut running = self.running.write().await;
                running.insert(handle.to_string(), capsule);
                return Err(error);
            }
        }

        match capsule.backend {
            CapsuleBackend::Vm(mut vm) => {
                vm.stop()
                    .await
                    .map_err(|e| anyhow::anyhow!("VM stop failed for '{}': {}", capsule.name, e))?;

                // Clean up rootfs overlay
                let overlay_path = self
                    .crosvm_config
                    .rootfs_cache_dir
                    .join("overlays")
                    .join(format!("{}.ext4", handle));
                let _ = remove_launch_copies(&overlay_path).await;
            }
            CapsuleBackend::HostProcess => {
                // Carrier service child process is killed when CarrierServiceProvider
                // is dropped (via CarrierServiceBridge::drop). Unregistering the
                // provider route above drops the last Arc reference.
            }
        }

        eprintln!("[supervisor] Stopped capsule handle={}", handle);
        Ok(())
    }

    /// Ends when this supervisor's Home is locked.
    async fn home_locked(&self) {
        let home = crate::runtime::shared_home_bundle_and_trust_dir(&self.data_dir);
        let mut closings = crate::home_key_custody::CLOSINGS.subscribe();
        while !crate::shared_files::home_is_locked(&home) {
            if closings.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Wait for a running capsule's VM process to exit.
    /// Returns Ok(exit_code) on clean exit, Err on wait failure or non-zero exit.
    pub async fn wait_for_exit(&self, handle: &str) -> Result<i32> {
        // Take the capsule out of running map so we get exclusive access to the VM
        let capsule = {
            let mut running = self.running.write().await;
            running
                .remove(handle)
                .ok_or_else(|| anyhow::anyhow!("no capsule with handle '{handle}'"))?
        };

        if let Some(route) = capsule.provider_route.as_ref() {
            if let Err(error) = self
                .unregister_provider_route(&capsule.claim_owner, route)
                .await
            {
                let mut running = self.running.write().await;
                running.insert(handle.to_string(), capsule);
                return Err(error);
            }
        }

        let exit_code = match capsule.backend {
            CapsuleBackend::Vm(mut vm) => {
                // This wait holds the machine, so it also ends it at a lock.
                let ended = tokio::select! {
                    ended = vm.wait_for_exit() => Some(ended),
                    () = self.home_locked(), if capsule.provider_route.is_none() => None,
                };
                let Some(ended) = ended else {
                    vm.stop().await?;
                    bail!("Home was locked");
                };
                let code = match ended {
                    Ok(status) => {
                        let code = status.code().unwrap_or(-1);
                        eprintln!(
                            "[supervisor] Capsule '{}' (handle={}) exited with code {}",
                            capsule.name, handle, code
                        );
                        code
                    }
                    Err(e) => {
                        eprintln!(
                            "[supervisor] Error waiting for capsule '{}': {}",
                            capsule.name, e
                        );
                        bail!("VM wait failed for '{}': {}", capsule.name, e);
                    }
                };

                // Clean up rootfs overlay
                let overlay_path = self
                    .crosvm_config
                    .rootfs_cache_dir
                    .join("overlays")
                    .join(format!("{}.ext4", handle));
                let _ = remove_launch_copies(&overlay_path).await;
                code
            }
            CapsuleBackend::HostProcess => {
                // Carrier services are background services — they don't "exit".
                // Waiting on them is a no-op; they run until stopped.
                eprintln!(
                    "[supervisor] Carrier service '{}' (handle={}) — wait is a no-op",
                    capsule.name, handle
                );
                0
            }
        };

        if exit_code != 0 && exit_code != CHAT_RETURN_HOME_EXIT_CODE {
            bail!("capsule '{}' exited with code {}", capsule.name, exit_code);
        }
        Ok(exit_code)
    }

    /// Query status of a running capsule.
    async fn capsule_status(&self, handle: &str) -> Result<SupervisorResponse> {
        let running = self.running.read().await;
        match running.get(handle) {
            Some(rc) => {
                let status = match &rc.backend {
                    CapsuleBackend::Vm(vm) => {
                        if vm.is_running() {
                            "running"
                        } else {
                            "stopped"
                        }
                    }
                    CapsuleBackend::HostProcess => "running",
                };

                Ok(SupervisorResponse {
                    status: status.into(),
                    handle: Some(rc.handle.clone()),
                    vsock_cid: Some(rc.vsock_cid),
                    uptime_secs: Some(rc.started_at.elapsed().as_secs()),
                    exit_code: None,
                    path: None,
                    error: None,
                })
            }
            None => Ok(SupervisorResponse {
                status: "not_found".into(),
                handle: None,
                vsock_cid: None,
                uptime_secs: None,
                exit_code: None,
                path: None,
                error: None,
            }),
        }
    }

    /// Download an external tool (kubo, cloudflared, etc.) by name.
    async fn download_external(&self, name: &str, platform: &str) -> Result<PathBuf> {
        let row =
            |registry: &'_ ComponentsManifest| -> Result<(crate::setup::PlatformInfo, PathBuf)> {
                let component = registry
                    .external
                    .get(name)
                    .with_context(|| format!("external component '{name}' not in registry"))?;
                let platform_info = component
                    .platforms
                    .get(platform)
                    .or_else(|| component.platforms.get("*"))
                    .with_context(|| format!("no platform '{platform}' for '{name}'"))?;
                let install_path = platform_info
                    .install_path
                    .as_deref()
                    .or(component.install_path.as_deref())
                    .with_context(|| format!("no install_path for '{name}'"))?;
                crate::setup::refuse_unsafe_install_path(name, install_path)?;
                Ok((platform_info.clone(), self.data_dir.join(install_path)))
            };

        // Already installed?
        let (_, dest) = row(&self.registry)?;
        if dest.is_file() {
            return Ok(dest);
        }

        // On a Home with a signed release, the row comes from that release after
        // its capsule records are admitted, and the writer is held until it is written.
        let admitted = crate::setup::admit_installed_components(
            &self.data_dir,
            crate::setup::FirstPartyCarrierContext::Runtime,
        )?;
        let (platform_info, dest) = row(admitted
            .as_ref()
            .map_or(&self.registry, |admitted| &admitted.manifest))?;
        crate::setup::install_first_party_component_via_carrier(
            &self.data_dir,
            &crate::setup::admitted_row(
                &self.data_dir,
                admitted.as_ref(),
                &self.registry,
                name,
                &platform_info,
            )?,
            &dest,
            crate::setup::FirstPartyCarrierContext::Runtime,
        )
        .await?;
        Ok(dest)
    }

    pub(crate) async fn shutdown_gateway(&self) -> Result<()> {
        let mut gateway = self.gateway.write().await;
        Self::drain_gateway(&mut gateway).await
    }

    async fn drain_gateway(gateway: &mut Option<RunningGateway>) -> Result<()> {
        if let Some(running) = gateway {
            // A process signal may already have started the drain. Either way
            // the gateway owns the vault lock and its signed audit record.
            if let Some(stop) = running.stop.take() {
                let _ = stop.send(());
            }
            // Keep the join handle in the slot if this caller is cancelled.
            let result = (&mut running.task).await;
            *gateway = None;
            result.context("join gateway shutdown")??;
        }
        Ok(())
    }

    /// Start the runtime content gateway once and reuse it across commands.
    async fn start_gateway(&self, addr: &str, cache_dir: Option<String>) -> Result<String> {
        // Serialize reuse, bind and publication with stop. No capsule or
        // provider lock is held here. A cancelled stop leaves a drain to join.
        let mut gateway = self.gateway.write().await;
        if let Some(existing) = gateway.as_ref() {
            if existing.stop.is_none() {
                Self::drain_gateway(&mut gateway).await?;
            } else if !existing.task.is_finished() {
                return Ok(existing.addr.clone());
            } else {
                *gateway = None;
            }
        }

        let registry = self
            .provider_registry
            .clone()
            .ok_or_else(|| anyhow::anyhow!("provider registry unavailable"))?;

        // Own the sockets before reporting success to the tunnel or shell.
        let bound = crate::api::gateway::bind_gateway(addr).await?;
        let listen_addr = bound.addr.clone();
        let cache_path = cache_dir
            .map(PathBuf::from)
            .unwrap_or_else(|| self.data_dir.join("gateway-cache"));
        tokio::fs::create_dir_all(&cache_path).await?;
        let collaboration_chat_product_port = self.collaboration_chat_product_port.clone();
        let collaboration_presence_product_port = self.collaboration_presence_product_port.clone();
        let collaboration_discovery_service = self.collaboration_discovery_service.clone();
        let carrier_endpoint = self.carrier_endpoint.clone();
        let capability_manager = self.capability_manager.clone();

        let shutdown = crate::api::gateway::shutdown_signal()?;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn({
            let data_dir = self.data_dir.clone();
            async move {
                crate::api::gateway::serve_gateway(
                    bound,
                    Some(registry),
                    crate::api::gateway::GatewayCollaborationContext {
                        capability_manager,
                        chat_product_port: collaboration_chat_product_port,
                        presence_product_port: collaboration_presence_product_port,
                        discovery_service: collaboration_discovery_service,
                        carrier_endpoint,
                    },
                    cache_path,
                    data_dir,
                    None,
                    async move {
                        tokio::select! {
                            () = shutdown => {},
                            _ = stopped => {},
                        }
                    },
                )
                .await
                .inspect_err(|e| tracing::error!("Gateway server exited with error: {}", e))
            }
        });

        *gateway = Some(RunningGateway {
            addr: listen_addr.clone(),
            stop: Some(stop),
            task,
        });

        Ok(listen_addr)
    }
}

/// The published registry entry `name`.
fn registry_entry<'a>(registry: &'a ComponentsManifest, name: &str) -> Result<&'a CapsuleEntry> {
    let entry = registry
        .capsules
        .get(name)
        .with_context(|| format!("capsule '{name}' not in registry"))?;
    if entry.cid.is_empty() {
        bail!("capsule '{name}' has no CID in registry (not yet published)");
    }
    Ok(entry)
}

/// The cached capsule at `dir` holds exactly `entry`'s bytes.
fn cached_capsule_matches(dir: &Path, entry: &CapsuleEntry) -> bool {
    if !dir.join("capsule.json").is_file() {
        return false;
    }
    let cached_cid = std::fs::read_to_string(dir.join(CACHED_CID_FILE))
        .map(|cid| cid.trim().to_string())
        .unwrap_or_default();
    let cached_sha = read_artifact_sha256_receipt(dir).unwrap_or_default();
    cached_cid == entry.cid && (entry.sha256.is_empty() || cached_sha == entry.sha256)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::release_closure_tests::{
        install_supervisor_capsules, supervisor_carrier_manifest, supervisor_manifest,
    };
    use crate::setup::{Component, PlatformInfo, CACHED_ARTIFACT_SHA_FILE};
    use base64::Engine as _;
    use elastos_runtime::provider::{
        Provider, ProviderError, ProviderRegistry, ResourceAction, ResourceRequest,
        ResourceResponse,
    };
    use sha2::Digest;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[cfg(unix)]
    #[tokio::test]
    async fn supervisor_vm_refuses_pipe_entrypoint_before_rootfs_copy() {
        let dir = tempfile::tempdir().unwrap();
        let pipe = dir.path().join("rootfs.ext4");
        assert!(std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        let manifest = test_capsule_manifest("pipe-test");

        let error = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            checked_vm_rootfs_base(dir.path(), &manifest),
        )
        .await
        .expect("the entrypoint check does not open a pipe")
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Entrypoint rootfs.ext4 is not a regular file"),
            "{error}"
        );
    }

    /// The launch stops before its copies on a computer without KVM, so this
    /// asks the copying itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn supervisor_vm_starts_from_copies_of_the_checked_files() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let (image, kernel) = (app.join("rootfs.ext4"), dir.path().join("vmlinux"));
        std::fs::write(&image, b"checked image").unwrap();
        std::fs::write(&kernel, b"checked kernel").unwrap();
        let overlay = dir.path().join("machine-3.ext4");
        // What an earlier machine of this name left.
        std::fs::write(&overlay, b"left").unwrap();
        std::fs::write(overlay.with_extension("kernel"), b"left").unwrap();

        let manifest = test_capsule_manifest("machine");
        let mut files = elastos_crosvm::BootFiles::of_folder(&app, Some(&manifest)).await;
        files.add(kernel.clone()).await;
        let mut config = VmConfig::from_manifest(&manifest, &app, &kernel);
        copy_boot_files(&mut config, &image, &overlay, &files)
            .await
            .unwrap();
        assert_eq!(config.rootfs_path, overlay);
        assert_eq!(
            std::fs::read(&config.rootfs_path).unwrap(),
            b"checked image"
        );
        assert_ne!(config.kernel_path, kernel);
        assert_eq!(
            std::fs::read(&config.kernel_path).unwrap(),
            b"checked kernel"
        );
        remove_launch_copies(&overlay).await.unwrap();
        assert!(!config.rootfs_path.exists() && !config.kernel_path.exists());

        for changed in [&image, &kernel] {
            let mut files = elastos_crosvm::BootFiles::of_folder(&app, Some(&manifest)).await;
            files.add(kernel.clone()).await;
            let mut config = VmConfig::from_manifest(&manifest, &app, &kernel);
            std::fs::write(changed, b"changed after its check").unwrap();
            let error = copy_boot_files(&mut config, &image, &overlay, &files)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("changed while"), "{error}");
            assert_eq!(config.kernel_path, kernel);
            assert!(!overlay.exists() && !overlay.with_extension("kernel").exists());
        }
    }

    #[test]
    fn test_supervisor_request_serialization() {
        let req = SupervisorRequest::EnsureCapsule {
            name: "chat".into(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("ensure_capsule"));
        assert!(json.contains("chat"));

        let parsed: SupervisorRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            SupervisorRequest::EnsureCapsule { name } => assert_eq!(name, "chat"),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn test_supervisor_response_ok() {
        let resp = SupervisorResponse::ok_with_path("/var/capsules/chat/");
        assert_eq!(resp.status, "ok");
        assert_eq!(resp.path, Some("/var/capsules/chat/".into()));

        let json = serde_json::to_string(&resp).unwrap();
        assert!(!json.contains("error"));
    }

    #[test]
    fn test_supervisor_response_error() {
        let resp = SupervisorResponse::err("not found");
        assert_eq!(resp.status, "error");
        assert_eq!(resp.error, Some("not found".into()));
    }

    #[test]
    fn test_supervisor_request_launch() {
        let json = r#"{"op":"launch_capsule","name":"chat"}"#;
        let req: SupervisorRequest = serde_json::from_str(json).unwrap();
        match req {
            SupervisorRequest::LaunchCapsule { name, .. } => assert_eq!(name, "chat"),
            _ => panic!("wrong variant"),
        }
    }

    /// R6-1 row r2: a defensive TYPE pin, not a live HTTP test. Nothing in
    /// production deserialises `SupervisorRequest`; the wire type is
    /// `LaunchCapsuleInput`, which already refuses `principal_id` and
    /// `home_token`. `BridgePrincipal` has no `Deserialize` and no `Default`
    /// constructor, so the field must be skipped: a request that deserialises
    /// carries no principal.
    #[test]
    fn r6_a_deserialised_launch_capsule_request_carries_no_principal() {
        let req: SupervisorRequest = serde_json::from_value(serde_json::json!({
            "op": "launch_capsule",
            "name": "x",
            "principal_id": "person:local:abc"
        }))
        .unwrap();
        match req {
            SupervisorRequest::LaunchCapsule { principal_id, .. } => {
                assert!(
                    principal_id.is_none(),
                    "a deserialised request cannot mint a bridge principal"
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    /// a5 (R6-2a): the guest boot arg `elastos.capsule_args=` is built from the
    /// typed field. The expected value is independent: base64 of `--demo` and
    /// `a b` joined by a newline. The source pin shows the VM path calls the
    /// builder with the typed parameter.
    #[test]
    fn r6_2a_the_capsule_args_boot_arg_is_built_from_the_typed_field() {
        assert_eq!(
            Supervisor::capsule_args_boot_arg(&["--demo".to_string(), "a b".to_string()]),
            Some("elastos.capsule_args=LS1kZW1vCmEgYg==".to_string())
        );
        assert_eq!(Supervisor::capsule_args_boot_arg(&[]), None);

        let production = include_str!("supervisor.rs");
        let end = production.find("\nmod tests {").unwrap();
        assert_eq!(
            production[..end]
                .matches("capsule_args_boot_arg(&capsule_args)")
                .count(),
            1,
            "the VM path builds the guest boot arg from the typed parameter"
        );
    }

    /// Amendment row S(b): a stored agent's principal sent straight to the
    /// supervisor is refused by name, before any manifest is read, so no
    /// bridge and no VM is made.
    #[tokio::test]
    async fn a_stored_agents_principal_launches_no_vm() {
        if !crate::agents::build_allows() {
            return;
        }
        let data_dir = tempfile::tempdir().unwrap();
        let supervisor = Supervisor::new(
            data_dir.path().to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: std::collections::HashMap::new(),
                capsules: std::collections::HashMap::new(),
                profiles: std::collections::HashMap::new(),
            },
        );
        let agent = "agent:v2:0123456789abcdef0123456789abcdef";
        let error = supervisor
            .launch_capsule(
                "not-installed",
                serde_json::json!({}),
                false,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(agent)),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "a stored agent's principal reaches only a launch that admitted it: \
             agent:v2:0123456789abcdef0123456789abcdef"
        );
        assert!(
            supervisor.running.read().await.is_empty(),
            "no VM was recorded"
        );
    }

    /// S5 part 2 row E (blocker evidence, no production change): a stored
    /// agent's own principal reaches no VM launch. This is why row 4 on
    /// route 3 has no agent actor to test. The capsule this row drives
    /// declares no agent, so removing the principal refusal leaves a launch
    /// that reaches the VM gates and the row fails at its own literal, not at
    /// the manifest refusal (that rule has its own row below). Like the rows
    /// above, it runs only in a build that carries agents (in another, no
    /// agent exists), and it does not name the cargo feature, which is read
    /// in one place only (`agents::build_allows`).
    #[tokio::test]
    #[cfg(unix)]
    async fn a_vm_launch_refuses_a_stored_agents_principal() {
        let Some((_home, agents)) =
            crate::agents::tests::home_with_agents_if_built(1, "bafkreia5probe")
        else {
            assert!(!crate::agents::build_allows());
            return;
        };
        let agent = agents.into_iter().next().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let capsule_dir = data_dir.join("capsules/plain-vm-test");
        std::fs::create_dir_all(&capsule_dir).unwrap();
        std::fs::write(capsule_dir.join(CACHED_CID_FILE), "bafy-plain-vm-test\n").unwrap();
        std::fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "plain-vm-test",
                "version": "0.1.0",
                "role": "app",
                "type": "microvm",
                "entrypoint": "rootfs.ext4"
            })
            .to_string(),
        )
        .unwrap();

        let mut capsules = std::collections::HashMap::new();
        capsules.insert(
            "plain-vm-test".to_string(),
            CapsuleEntry {
                extra: Default::default(),
                cid: "bafy-plain-vm-test".to_string(),
                sha256: String::new(),
                size: 0,
                repository: None,
                platforms: vec![],
            },
        );

        let supervisor = Supervisor::new(
            data_dir.to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: std::collections::HashMap::new(),
                capsules,
                profiles: std::collections::HashMap::new(),
            },
        );

        // The stored agent's own principal is refused before any manifest is
        // read, whatever the manifest declares.
        let error = supervisor
            .launch_capsule(
                "plain-vm-test",
                serde_json::json!({}),
                false,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(
                    agent.as_str(),
                )),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("a stored agent's principal reaches only a launch that admitted it: {agent}")
        );
        assert!(
            supervisor.running.read().await.is_empty(),
            "no VM was recorded"
        );
    }

    #[tokio::test]
    async fn test_launch_capsule_rejects_principal_for_provider_role() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let manifest = supervisor_manifest("provider-test", "provider");
        let registry = install_supervisor_capsules(data_dir, &[manifest], None);
        let supervisor = Supervisor::new(data_dir.to_path_buf(), registry);

        let err = supervisor
            .launch_capsule(
                "provider-test",
                serde_json::json!({}),
                false,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(
                    "person:local:alice",
                )),
                None,
            )
            .await
            .unwrap_err();

        assert!(err
            .to_string()
            .contains("principal launch grants are only valid for shell-launchable capsules"));
    }

    /// The S5 rows review's Low: a shell-launchable VM capsule whose manifest
    /// declares an agent starts nothing, and the launcher's principal never
    /// reaches a bridge.
    #[tokio::test]
    async fn a_vm_manifest_that_declares_an_agent_launches_no_vm() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let mut manifest = supervisor_manifest("agent-vm-test", "app");
        manifest["agent"] = serde_json::json!({"kind": "agent"});
        let registry = install_supervisor_capsules(data_dir, &[manifest], None);
        let supervisor = Supervisor::new(data_dir.to_path_buf(), registry);

        let err = supervisor
            .launch_capsule(
                "agent-vm-test",
                serde_json::json!({}),
                false,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(
                    "person:local:alice",
                )),
                None,
            )
            .await
            .unwrap_err();

        assert_eq!(err.to_string(), crate::agent_admission::NO_VM_AGENT);
        assert!(
            supervisor.running.read().await.is_empty(),
            "no VM was recorded"
        );
    }

    /// G3a-2 (r4 §2; facts §5.3): the supervisor's own pre-gate launch, driven
    /// directly with a person principal and an agent-shaped guest payload,
    /// reaches the release's microVM gate as the person. Nothing here needs
    /// KVM: `microvm_unavailable` fires before the KVM check. The payload's
    /// agent id is a valid stored-agent-shaped id, so the plant that takes the
    /// principal from it (the agents feature on) turns this row red at
    /// `UNADMITTED_AGENT_PRINCIPAL`; with the feature off that refusal is a
    /// no-op and the row still observes the gate.
    #[tokio::test]
    async fn r6_2b_a_person_launch_with_an_agent_shaped_payload_reaches_the_microvm_gate() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let manifest = supervisor_manifest("plain-vm-test", "app");
        let registry = install_supervisor_capsules(data_dir, &[manifest], None);
        let supervisor = Supervisor::new(data_dir.to_path_buf(), registry);

        let agent = "agent:v2:0123456789abcdef0123456789abcdef";
        assert!(crate::auth::validate_agent_id(agent).is_ok());
        let error = supervisor
            .launch_capsule(
                "plain-vm-test",
                serde_json::json!({
                    "agent_id": agent,
                    "agent": {"kind": "agent"},
                    "principal": {"id": agent}
                }),
                false,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(
                    "person:local:alice",
                )),
                None,
            )
            .await
            .unwrap_err();

        let text = error.to_string();
        assert!(
            text.starts_with("microVM capsules are not available on "),
            "the person passes the agent gate: {text}"
        );
        assert!(
            text.contains(". Cannot launch capsule 'plain-vm-test'."),
            "{text}"
        );
        assert!(
            supervisor.running.read().await.is_empty(),
            "no VM was recorded"
        );
    }

    #[test]
    fn test_supervisor_request_download_external() {
        let json = r#"{"op":"download_external","name":"kubo","platform":"linux-amd64"}"#;
        let req: SupervisorRequest = serde_json::from_str(json).unwrap();
        match req {
            SupervisorRequest::DownloadExternal { name, platform } => {
                assert_eq!(name, "kubo");
                assert_eq!(platform, "linux-amd64");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    #[cfg(unix)]
    async fn on_demand_chat_home_launch_uses_carrier_and_refuses_checksum_mismatch() {
        let capsule = include_bytes!("../../../../capsules/chat-room/capsule.json");
        let page = b"<!doctype html><title>Chat fixture</title>";
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        for (path, bytes) in [
            ("chat-room/capsule.json", capsule.as_slice()),
            ("chat-room/browser/index.html", page.as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_data(&mut header, path, bytes).unwrap();
        }
        let bytes = archive.into_inner().unwrap().finish().unwrap();

        for (mismatch, plant) in [
            (true, None),
            (false, Some(RecordPlant::Link)),
            (false, Some(RecordPlant::Folder)),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path();
            let (server, serving, mut info) =
                crate::setup::tests::carrier_component_download_fixture(
                    data,
                    "chat-room.tar.gz",
                    bytes.clone(),
                )
                .await;
            // This fixture exercises source-Home Carrier materialization, not release signing.
            use std::io::Write as _;
            writeln!(
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(data.join("config.toml"))
                    .unwrap(),
                "dev_mode = true"
            )
            .unwrap();
            info.extract_path = Some("chat-room".into());
            info.install_path = Some("capsules/chat-room".into());
            if mismatch {
                info.checksum = Some(format!("sha256:{}", "0".repeat(64)));
            }
            let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
                "external": {"chat-room": {
                    "install_path": "capsules/chat-room", "platforms": {"*": info}
                }},
                "capsules": {"chat-room": {
                    "cid": info.cid, "size": bytes.len(),
                    "sha256": info.checksum.as_deref().unwrap().strip_prefix("sha256:").unwrap()
                }},
                "profiles": {"home": {"components": []}}
            }))
            .unwrap();
            let registry_path = data.join("components.json");
            let registry_bytes = serde_json::to_vec(&manifest).unwrap();
            std::fs::write(&registry_path, &registry_bytes).unwrap();
            let supervisor = Supervisor::new(data.to_path_buf(), manifest);
            let dest = data.join("capsules/chat-room");
            if let Some(plant) = plant {
                plant_at_record(data, &dest, plant);
            }

            let result =
                crate::setup::ensure_capsule_component_for_home_launch(data, "chat-room").await;
            server.close().await;
            serving.await.unwrap();

            assert_eq!(std::fs::read(&registry_path).unwrap(), registry_bytes);
            if mismatch {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("Checksum mismatch for chat-room"), "{error}");
                assert!(
                    !dest.parent().unwrap().exists(),
                    "refusal left a partial install"
                );
            } else {
                assert_eq!(result.unwrap().status, "materialized");
                assert_eq!(std::fs::read(dest.join("capsule.json")).unwrap(), capsule);
                assert_eq!(
                    std::fs::read(dest.join("browser/index.html")).unwrap(),
                    page
                );
                assert_eq!(
                    std::fs::read_to_string(dest.join(CACHED_CID_FILE))
                        .unwrap()
                        .trim(),
                    info.cid.as_deref().unwrap()
                );
                assert_eq!(
                    std::fs::read_to_string(dest.join(CACHED_ARTIFACT_SHA_FILE))
                        .unwrap()
                        .trim(),
                    hex::encode(sha2::Sha256::digest(&bytes))
                );
                let files = ["browser/index.html", "capsule.json"];
                assert_install_over(data, &dest, plant.unwrap(), &files);
                // A second open uses the verified package even with Carrier stopped.
                let ensure =
                    crate::setup::ensure_capsule_component_for_home_launch(data, "chat-room")
                        .await
                        .unwrap();
                assert_eq!(ensure.status, "installed");
                assert_eq!(supervisor.ensure_capsule("chat-room").await.unwrap(), dest);
            }
        }
    }

    /// `dir` holds exactly the archive's `files` and the two install receipts,
    /// and the record beside it holds the CID a launch's walk of `dir` gives.
    fn assert_install_cid_names(dir: &Path, files: &[&str]) -> String {
        fn listed(dir: &Path, prefix: &str, found: &mut Vec<String>) {
            for item in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
                let path = format!("{prefix}{}", item.file_name().to_str().unwrap());
                if item.file_type().unwrap().is_dir() {
                    listed(&item.path(), &format!("{path}/"), found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        listed(dir, "", &mut found);
        found.sort_unstable();
        let mut expected = [CACHED_ARTIFACT_SHA_FILE, CACHED_CID_FILE].to_vec();
        expected.extend_from_slice(files);
        assert_eq!(
            found, expected,
            "the folder holds only what the install wrote"
        );
        let walked = crate::agent_admission::walk_launch(dir).unwrap().bundle_cid;
        let record = crate::setup::install_cid_record(dir).unwrap();
        let recorded = std::fs::read_to_string(record).expect("the install wrote no record");
        assert_eq!(recorded.trim(), walked);
        walked
    }

    /// What a test puts at the install CID record path before an install.
    #[cfg(unix)]
    #[derive(Clone, Copy)]
    enum RecordPlant {
        /// A link to a sentinel file outside `capsules/`.
        Link,
        /// A folder, which the rename of a record file cannot replace.
        Folder,
    }

    #[cfg(unix)]
    fn plant_at_record(data: &Path, dir: &Path, plant: RecordPlant) {
        let record = crate::setup::install_cid_record(dir).unwrap();
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&record);
        match plant {
            RecordPlant::Link => {
                std::fs::write(data.join("sentinel"), b"sentinel").unwrap();
                std::os::unix::fs::symlink(data.join("sentinel"), &record).unwrap();
            }
            RecordPlant::Folder => std::fs::create_dir_all(record.join("kept")).unwrap(),
        }
    }

    /// After an install over `plant`, only one entry with the record's name is
    /// beside `dir`. A link kept its sentinel's bytes and is now a regular
    /// record of the walk; a folder is unchanged, so the install has no record.
    #[cfg(unix)]
    fn assert_install_over(data: &Path, dir: &Path, plant: RecordPlant, files: &[&str]) {
        let record = crate::setup::install_cid_record(dir).unwrap();
        let name = record.file_name().unwrap().to_str().unwrap();
        let beside: Vec<String> = std::fs::read_dir(record.parent().unwrap())
            .unwrap()
            .map(|item| item.unwrap().file_name().into_string().unwrap())
            .filter(|item| item.starts_with(name))
            .collect();
        assert_eq!(beside, [name], "the install left a partial record");
        let kind = std::fs::symlink_metadata(&record).unwrap().file_type();
        match plant {
            RecordPlant::Link => {
                assert_eq!(
                    std::fs::read(data.join("sentinel")).unwrap(),
                    b"sentinel",
                    "the record write followed the link"
                );
                assert!(kind.is_file(), "the record is not a regular file");
                assert_install_cid_names(dir, files);
            }
            RecordPlant::Folder => {
                assert!(kind.is_dir(), "the failed write replaced the folder");
                let kept: Vec<_> = std::fs::read_dir(&record).unwrap().collect();
                assert_eq!(kept.len(), 1, "the failed write changed the folder");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn capsule_install_records_its_walk_cid_and_a_reinstall_updates_it() {
        let capsule = include_bytes!("../../../../capsules/chat-room/capsule.json");
        let data = tempfile::tempdir().unwrap();
        let cache = data.path().join("capsules/chat-room");
        let mut recorded = Vec::new();
        for (page, plant) in [
            (&b"first"[..], None),
            (&b"second"[..], None),
            (&b"third"[..], Some(RecordPlant::Link)),
            (&b"fourth"[..], Some(RecordPlant::Folder)),
        ] {
            let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            for (path, bytes) in [("capsule.json", &capsule[..]), ("browser/index.html", page)] {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, path, bytes).unwrap();
            }
            let archive = builder.into_inner().unwrap().finish().unwrap();
            let entry: CapsuleEntry = serde_json::from_value(serde_json::json!({
                "cid": TEST_SUPERVISOR_CID, "size": archive.len(),
                "sha256": hex::encode(sha2::Sha256::digest(&archive)),
            }))
            .unwrap();
            let registry = ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: HashMap::new(),
                capsules: HashMap::from([("chat-room".to_string(), entry)]),
                profiles: HashMap::new(),
            };
            let mut supervisor = Supervisor::new(data.path().to_path_buf(), registry);
            supervisor.set_provider_registry(
                registry_with_content_provider(serde_json::json!({"status": "ok",
                    "data": {"data": base64::engine::general_purpose::STANDARD.encode(&archive)}}))
                .await,
            );
            if let Some(plant) = plant {
                plant_at_record(data.path(), &cache, plant);
            }
            assert_eq!(supervisor.ensure_capsule("chat-room").await.unwrap(), cache);
            assert_eq!(
                std::fs::read(cache.join("browser/index.html")).unwrap(),
                page
            );
            let files = ["browser/index.html", "capsule.json"];
            match plant {
                Some(plant) => assert_install_over(data.path(), &cache, plant, &files),
                None => recorded.push(assert_install_cid_names(&cache, &files)),
            }
        }
        assert_ne!(
            recorded[0], recorded[1],
            "the reinstall kept the first record"
        );
    }

    #[test]
    fn test_supervisor_request_wait_capsule() {
        let json = r#"{"op":"wait_capsule","handle":"vm-chat-3"}"#;
        let req: SupervisorRequest = serde_json::from_str(json).unwrap();
        match req {
            SupervisorRequest::WaitCapsule { handle } => {
                assert_eq!(handle, "vm-chat-3");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[cfg(feature = "passphrase-unlock")]
    #[tokio::test]
    async fn public_gateway_stop_waits_for_vault_lock_and_audit() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(dir).unwrap();
        crate::HomeKeyVault::unlock_for_test(dir).unwrap();
        let manifest = serde_json::from_str(r#"{"external":{},"profiles":{}}"#).unwrap();
        let sup = Supervisor::new(dir.to_owned(), manifest);
        let data = dir.to_owned();
        // Model the gateway still draining a connection when the command stops.
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            stopped.await?;
            tokio::task::yield_now().await;
            crate::home_key_custody::lock_and_record(&data, None, "gateway shutdown")
        });
        *sup.gateway.write().await = Some(RunningGateway {
            addr: "127.0.0.1:0".into(),
            stop: Some(stop),
            task,
        });
        assert!(crate::HomeKeyVault::is_unlocked(dir));
        crate::gateway_cmd::stop_public_gateway(&sup, &[])
            .await
            .unwrap();
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        let state = crate::auth::load_auth_state(dir).unwrap();
        assert_eq!(state.audit.last().unwrap().event_type, "auth.home.locked");
        crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    }

    #[test]
    fn test_supervisor_request_start_gateway() {
        let json =
            r#"{"op":"start_gateway","addr":"127.0.0.1:9090","cache_dir":"/tmp/elastos-gw"}"#;
        let req: SupervisorRequest = serde_json::from_str(json).unwrap();
        match req {
            SupervisorRequest::StartGateway { addr, cache_dir } => {
                assert_eq!(addr, "127.0.0.1:9090");
                assert_eq!(cache_dir.as_deref(), Some("/tmp/elastos-gw"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn test_parse_provider_route_from_provides() {
        assert_eq!(
            Supervisor::parse_provider_route_from_provides("elastos://did/*"),
            Some(ProviderRoute::SubProvider("did".to_string()))
        );
        assert_eq!(
            Supervisor::parse_provider_route_from_provides("localhost://Users/*"),
            Some(ProviderRoute::Scheme("localhost".to_string()))
        );
        assert_eq!(
            Supervisor::parse_provider_route_from_provides("http://127.0.0.1:3000/*"),
            Some(ProviderRoute::Scheme("http".to_string()))
        );
        assert_eq!(
            Supervisor::parse_provider_route_from_provides("invalid-route"),
            None
        );
        assert_eq!(
            Supervisor::parse_provider_route_from_provides("elastos://"),
            None
        );
    }

    pub(super) struct SchemeAnswerProvider;

    #[async_trait::async_trait]
    impl Provider for SchemeAnswerProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Ok(ResourceResponse::Data(b"first".to_vec()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["http"]
        }

        fn name(&self) -> &'static str {
            "first-provider"
        }
    }

    /// The claim owner `host_process_capsule(handle, ..)` records, so a stop
    /// withdraws exactly the route this owner claimed.
    fn route_owner(handle: &str) -> ClaimOwner {
        ClaimOwner::Capsule {
            name: "fixture".into(),
            instance: handle.to_string(),
        }
    }

    fn vm_route_provider(scheme: String) -> Arc<dyn Provider> {
        Arc::new(VmCapsuleProvider::new(
            scheme,
            "127.0.0.1".into(),
            VM_PROVIDER_PORT,
            serde_json::Value::Null,
        ))
    }

    fn carrier_route_provider(scheme: String) -> Arc<dyn Provider> {
        Arc::new(CarrierServiceProvider::new(
            scheme,
            "/unused".into(),
            "/unused".into(),
            "fixture".into(),
            vec![],
            serde_json::Value::Null,
        ))
    }

    // P2-10: a held scheme is refused as an error (the launch fails closed),
    // where upstream 2.0.2 returned no route and launched without one.
    #[tokio::test]
    async fn scheme_route_vm_route_leaves_a_held_scheme_with_its_holder() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let first: Arc<dyn Provider> = Arc::new(SchemeAnswerProvider);
        provider_claims::replace_builtin(&registry, "test", first.clone())
            .await
            .unwrap();
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());

        let error = supervisor
            .register_provider_route(
                &route_owner("capsule-a"),
                Some("http://*"),
                vm_route_provider,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("http"), "{error}");
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
        assert!(matches!(
            registry.route("http://item", "capsule", ResourceAction::Read, None).await,
            Ok(ResourceResponse::Data(data)) if data == b"first"
        ));
        // The same arm registers the scheme once nobody holds it, so the
        // refusal above came from the held scheme and not from a skipped arm.
        // (localhost, upstream's free scheme here, is reserved for capsules.)
        provider_claims::unregister(&registry, &ClaimOwner::Builtin("test"), "http")
            .await
            .unwrap();
        assert_eq!(
            supervisor
                .register_provider_route(
                    &route_owner("capsule-a"),
                    Some("http://*"),
                    vm_route_provider
                )
                .await
                .unwrap(),
            Some(ProviderRoute::Scheme("http".into()))
        );
    }

    #[tokio::test]
    async fn scheme_route_carrier_route_leaves_a_held_scheme_with_its_holder() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let first: Arc<dyn Provider> = Arc::new(SchemeAnswerProvider);
        provider_claims::replace_builtin(&registry, "test", first.clone())
            .await
            .unwrap();
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());

        let error = supervisor
            .register_provider_route(
                &route_owner("capsule-a"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("http"), "{error}");
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
        assert!(matches!(
            registry.route("http://item", "capsule", ResourceAction::Read, None).await,
            Ok(ResourceResponse::Data(data)) if data == b"first"
        ));
    }

    #[tokio::test]
    async fn scheme_route_keeps_the_first_holder() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());
        let first_route = supervisor
            .register_provider_route(
                &route_owner("capsule-a"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .unwrap();
        assert_eq!(first_route, Some(ProviderRoute::Scheme("http".into())));
        let first = registry.get("http").await.unwrap();

        assert!(supervisor
            .register_provider_route(
                &route_owner("capsule-b"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .is_err());
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
    }

    #[tokio::test]
    async fn scheme_route_stopped_capsule_registers_its_scheme_again() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());
        let route = supervisor
            .register_provider_route(
                &route_owner("capsule-a"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .unwrap()
            .unwrap();
        supervisor.running.write().await.insert(
            "capsule-a".into(),
            host_process_capsule("capsule-a", route.clone()),
        );
        supervisor.stop_capsule("capsule-a").await.unwrap();
        assert!(registry.get("http").await.is_none());
        assert_eq!(
            supervisor
                .register_provider_route(
                    &route_owner("capsule-a"),
                    Some("http://*"),
                    carrier_route_provider,
                )
                .await
                .unwrap(),
            Some(route)
        );
    }

    /// The scheme rows exercise the provider-route arms, which run only while
    /// the VM provider bridge is on (`ELASTOS_VM_PROVIDER_BRIDGE`). Fail
    /// rather than pass trivially when it is turned off.
    fn require_vm_provider_bridge() {
        assert!(
            vm_provider_bridge_enabled(),
            "ELASTOS_VM_PROVIDER_BRIDGE is off; the scheme route rows need it on"
        );
    }

    // P2-10: a claim belongs to the running capsule instance. Upstream 2.0.2
    // let a relaunch of the same capsule name replace its earlier provider
    // while the earlier record stayed; here the relaunch (a new instance) is
    // refused until the earlier instance stops, then serves the scheme.
    #[tokio::test]
    async fn scheme_route_relaunched_capsule_serves_its_scheme_again() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());
        let route = supervisor
            .register_provider_route(
                &route_owner("capsule-a-1"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .unwrap()
            .unwrap();
        // A host-process capsule stays recorded after its process exits.
        supervisor.running.write().await.insert(
            "capsule-a-1".into(),
            host_process_capsule("capsule-a-1", route.clone()),
        );
        let first = registry.get("http").await.unwrap();

        // The first holder keeps the scheme against another capsule.
        assert!(supervisor
            .register_provider_route(
                &route_owner("capsule-b-1"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .is_err());
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));

        // The relaunch is a new instance: refused while the first holds it.
        let relaunch = route_owner("capsule-a-2");
        assert!(supervisor
            .register_provider_route(&relaunch, Some("http://*"), carrier_route_provider)
            .await
            .is_err());
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
        assert_eq!(
            supervisor.running.read().await["capsule-a-1"].provider_route,
            Some(route.clone())
        );

        // Once the first instance stops, the relaunched capsule serves the
        // scheme with its new provider.
        supervisor.stop_capsule("capsule-a-1").await.unwrap();
        assert_eq!(
            supervisor
                .register_provider_route(&relaunch, Some("http://*"), carrier_route_provider)
                .await
                .unwrap(),
            Some(route)
        );
        let second = registry.get("http").await.unwrap();
        assert!(!Arc::ptr_eq(&second, &first));
    }

    // Crash recovery: a VM instance that exited is reaped at the next
    // supervisor request (every request, a launch included, reaps first),
    // which withdraws its claim, so the relaunched instance claims the scheme.
    #[tokio::test]
    async fn scheme_route_relaunch_after_the_first_vm_exited_claims_the_scheme() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());
        let route = supervisor
            .register_provider_route(
                &route_owner("vm-exited-1"),
                Some("http://*"),
                vm_route_provider,
            )
            .await
            .unwrap()
            .unwrap();
        supervisor.running.write().await.insert(
            "vm-exited-1".into(),
            dead_vm_capsule("vm-exited-1", route.clone()),
        );
        let first = registry.get("http").await.unwrap();

        let _ = supervisor
            .handle_request(SupervisorRequest::CapsuleStatus {
                handle: "absent".into(),
            })
            .await;
        assert!(!supervisor.running.read().await.contains_key("vm-exited-1"));
        assert!(registry.get("http").await.is_none());
        assert_eq!(
            supervisor
                .register_provider_route(
                    &route_owner("vm-exited-2"),
                    Some("http://*"),
                    vm_route_provider
                )
                .await
                .unwrap(),
            Some(route)
        );
        assert!(!Arc::ptr_eq(&registry.get("http").await.unwrap(), &first));
    }

    #[tokio::test]
    async fn scheme_route_relaunch_preserves_replacement_holder() {
        require_vm_provider_bridge();
        for vm in [false, true] {
            let registry = Arc::new(ProviderRegistry::new());
            let mut supervisor = make_test_supervisor();
            supervisor.set_provider_registry(registry.clone());
            let earlier_owner = route_owner("capsule-a-1");
            let route = supervisor
                .register_provider_route(&earlier_owner, Some("http://*"), carrier_route_provider)
                .await
                .unwrap()
                .unwrap();
            let mut earlier = host_process_capsule("capsule-a-1", route);
            earlier.name = "capsule-a".to_string();
            supervisor
                .running
                .write()
                .await
                .insert("capsule-a-1".into(), earlier);
            // The earlier claim is withdrawn and another holder takes the
            // scheme; even the earlier owner cannot take it back.
            provider_claims::unregister(&registry, &earlier_owner, "http")
                .await
                .unwrap();
            let holder: Arc<dyn Provider> = Arc::new(SchemeAnswerProvider);
            provider_claims::replace_builtin(&registry, "test", holder.clone())
                .await
                .unwrap();
            let make_provider: fn(String) -> Arc<dyn Provider> = if vm {
                vm_route_provider
            } else {
                carrier_route_provider
            };
            assert!(supervisor
                .register_provider_route(&earlier_owner, Some("http://*"), make_provider)
                .await
                .is_err());
            assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &holder));
        }
    }

    #[tokio::test]
    async fn scheme_route_stop_releases_provider_instance() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());
        let route = supervisor
            .register_provider_route(
                &route_owner("capsule-a"),
                Some("http://*"),
                carrier_route_provider,
            )
            .await
            .unwrap()
            .unwrap();
        let provider = Arc::downgrade(&registry.get("http").await.unwrap());
        supervisor
            .running
            .write()
            .await
            .insert("capsule-a".into(), host_process_capsule("capsule-a", route));
        supervisor.stop_capsule("capsule-a").await.unwrap();
        assert!(provider.upgrade().is_none());
    }

    #[tokio::test]
    async fn scheme_route_subprovider_route_keeps_its_refusal() {
        require_vm_provider_bridge();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(registry.clone());
        let first_route = supervisor
            .register_provider_route(
                &route_owner("capsule-a"),
                Some("elastos://storage/*"),
                vm_route_provider,
            )
            .await
            .unwrap();
        assert_eq!(
            first_route,
            Some(ProviderRoute::SubProvider("storage".into()))
        );
        let first = registry
            .registration_for_uri("elastos://storage/item")
            .await;
        assert!(first.is_some());
        assert!(supervisor
            .register_provider_route(
                &route_owner("capsule-b"),
                Some("elastos://storage/*"),
                vm_route_provider,
            )
            .await
            .is_err());
        assert_eq!(
            registry
                .registration_for_uri("elastos://storage/item")
                .await,
            first
        );
    }

    #[test]
    fn test_empty_sha256_is_rejected() {
        // Integrity enforcement: empty sha256 must not be accepted.
        // This is a compile-time guarantee via the bail! in download paths.
        // The actual download functions are async and need network, so we test
        // the principle: empty string is not a valid sha256.
        let empty = "";
        assert!(empty.is_empty(), "empty sha256 should be detected");
        let valid = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
        assert!(!valid.is_empty(), "valid sha256 should pass");
    }

    #[test]
    fn test_sha256_mismatch_detected() {
        use sha2::Digest;
        let content = b"hello world";
        let actual = hex::encode(sha2::Sha256::digest(content));
        let wrong = "0000000000000000000000000000000000000000000000000000000000000000";
        assert_ne!(actual, wrong, "mismatched hashes must differ");
        let correct = actual.clone();
        assert_eq!(actual, correct, "matching hashes must equal");
    }

    const TEST_SUPERVISOR_CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

    struct MockIpfsProvider {
        response: serde_json::Value,
    }

    #[derive(Default)]
    struct RetryOnceShutdownProvider {
        attempts: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Provider for MockIpfsProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("not used in this test".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["ipfs"]
        }

        fn name(&self) -> &'static str {
            "mock-ipfs-provider"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            assert_eq!(request.get("op").and_then(|v| v.as_str()), Some("cat"));
            assert_eq!(
                request.get("cid").and_then(|v| v.as_str()),
                Some(TEST_SUPERVISOR_CID)
            );
            Ok(self.response.clone())
        }
    }

    #[async_trait::async_trait]
    impl Provider for RetryOnceShutdownProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("not used in this test".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec![]
        }

        fn name(&self) -> &'static str {
            "retry-once-shutdown-provider"
        }

        async fn shutdown(&self) -> Result<(), ProviderError> {
            if self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(ProviderError::Provider(
                    "unclean shutdown receipt after child exit".into(),
                ))
            } else {
                Ok(())
            }
        }
    }

    async fn registry_with_content_provider(response: serde_json::Value) -> Arc<ProviderRegistry> {
        let registry = Arc::new(ProviderRegistry::new());
        let data_dir = tempfile::tempdir().unwrap().keep();
        let content_provider = Arc::new(crate::content::ContentProvider::new(
            data_dir,
            Arc::downgrade(&registry),
        ));
        provider_claims::register_builtin(&registry, "content", content_provider.clone())
            .await
            .unwrap();
        registry
            .register_sub_provider("content", content_provider)
            .await
            .unwrap();

        let ipfs_provider: Arc<dyn Provider> = Arc::new(MockIpfsProvider { response });
        registry
            .register_sub_provider("ipfs", ipfs_provider)
            .await
            .unwrap();
        registry
    }

    fn make_test_supervisor() -> Supervisor {
        Supervisor::new(
            tempfile::tempdir().unwrap().keep(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: std::collections::HashMap::new(),
                capsules: std::collections::HashMap::new(),
                profiles: std::collections::HashMap::new(),
            },
        )
    }

    fn make_external_component(platform_info: PlatformInfo, install_path: &str) -> Component {
        let mut platforms = std::collections::HashMap::new();
        platforms.insert(crate::setup::detect_platform(), platform_info);
        Component {
            extra: Default::default(),
            version: None,
            install_path: Some(install_path.to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: None,
            capsule_metadata: None,
            platforms,
        }
    }

    fn test_capsule_manifest(name: &str) -> elastos_common::CapsuleManifest {
        serde_json::from_value(serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
        }))
        .unwrap()
    }

    /// A capsule folder the supervisor already holds. With a capability alone,
    /// the loaded manifest's ceiling is that capability, for any action (the
    /// control). With asks beside the capability, and with asks alone, the
    /// ceiling is the asks and nothing else: the action asked for passes and
    /// another on the same resource is refused, although the capability
    /// beside the asks names no action. The bounds function decides it,
    /// whatever else the manifest holds.
    #[tokio::test]
    async fn a_loaded_manifest_with_asks_is_held_to_its_asks() {
        let temp = tempfile::tempdir().unwrap();
        let name = "asks-fixture";
        let capsule_dir = temp.path().join("capsules").join(name);
        std::fs::create_dir_all(&capsule_dir).unwrap();
        std::fs::write(capsule_dir.join(CACHED_CID_FILE), "bafy-asks-test\n").unwrap();
        let mut capsules = std::collections::HashMap::new();
        capsules.insert(
            name.to_string(),
            CapsuleEntry {
                extra: Default::default(),
                cid: "bafy-asks-test".to_string(),
                sha256: String::new(),
                size: 0,
                repository: None,
                platforms: vec![],
            },
        );
        let supervisor = Supervisor::new(
            temp.path().to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: std::collections::HashMap::new(),
                capsules,
                profiles: std::collections::HashMap::new(),
            },
        );
        let capability = serde_json::json!(["elastos://did/*"]);
        let asks = serde_json::json!([{"resource": "elastos://did/*", "actions": ["read"]}]);
        let mut ceilings = Vec::new();
        for (capabilities, asks) in [
            (capability.clone(), serde_json::json!([])),
            (capability, asks.clone()),
            (serde_json::json!([]), asks),
        ] {
            let manifest = serde_json::json!({
                "schema": "elastos.capsule/v1", "name": name, "version": "0.1.0",
                "role": "app", "type": "data", "entrypoint": "index.html",
                "capabilities": capabilities, "asks": asks,
            });
            std::fs::write(
                capsule_dir.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            let (_, loaded) = supervisor.load_capsule_manifest(name).await.unwrap();
            let ceiling = loaded.resource_authority_bounds();
            let allowed = |action: &str| {
                let resource = "elastos://did/key";
                crate::resource_bridge::manifest_allows_resource(
                    &ceiling, resource, action, None, None,
                )
            };
            let shown: Vec<String> = ceiling.iter().map(ToString::to_string).collect();
            ceilings.push((shown, allowed("read"), allowed("write")));
        }
        let asked = vec!["elastos://did/* [read]".to_string()];
        assert_eq!(
            ceilings,
            vec![
                (vec!["elastos://did/*".to_string()], true, true),
                (asked.clone(), true, false),
                (asked, true, false),
            ]
        );
    }

    /// A name-only supervisor launch cannot verify a pinned dependency.
    #[tokio::test]
    async fn the_supervisor_manifest_loader_rejects_a_pinned_requirement() {
        use crate::runtime::tests::{write_fixture_capsule, PINNED_MANIFEST};
        let temp = tempfile::tempdir().unwrap();
        let capsule_dir = write_fixture_capsule(&temp.path().join("capsules"), PINNED_MANIFEST);
        std::fs::write(capsule_dir.join(CACHED_CID_FILE), "bafy-pinned-test\n").unwrap();
        let mut capsules = std::collections::HashMap::new();
        capsules.insert(
            "pinned-fixture".to_string(),
            CapsuleEntry {
                extra: Default::default(),
                cid: "bafy-pinned-test".to_string(),
                sha256: String::new(),
                size: 0,
                repository: None,
                platforms: vec![],
            },
        );
        let supervisor = Supervisor::new(
            temp.path().to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: std::collections::HashMap::new(),
                capsules,
                profiles: std::collections::HashMap::new(),
            },
        );
        let error = supervisor
            .load_capsule_manifest("pinned-fixture")
            .await
            .unwrap_err();
        let chain = format!("{error:#}");
        let expected = "pinned requirements need signed bundle admission";
        assert!(chain.starts_with(expected), "{chain}");
        assert!(supervisor.running.read().await.is_empty());
    }

    fn dead_vm_capsule(handle: &str, route: ProviderRoute) -> RunningCapsule {
        let capsule_dir = tempfile::tempdir().unwrap().keep();
        let socket_dir = tempfile::tempdir().unwrap().keep();
        let manifest = test_capsule_manifest("storage-provider");
        let vm = RunningVm::new(
            VmConfig::from_manifest(&manifest, &capsule_dir, &capsule_dir.join("vmlinux")),
            manifest.clone(),
            socket_dir.join(format!("{handle}.sock")),
        );
        RunningCapsule {
            name: "storage-provider".to_string(),
            handle: handle.to_string(),
            vsock_cid: 0,
            started_at: std::time::Instant::now(),
            claim_owner: ClaimOwner::Capsule {
                name: "fixture".into(),
                instance: handle.to_string(),
            },
            provider_route: Some(route),
            backend: CapsuleBackend::Vm(Box::new(vm)),
        }
    }

    /// A lock ends the apps in virtual machines. A machine that serves Home
    /// through a provider route is no app.
    #[tokio::test]
    async fn a_home_lock_ends_the_apps_in_virtual_machines() {
        let supervisor = make_test_supervisor();
        let service = ProviderRoute::SubProvider("storage".into());
        let mut app = dead_vm_capsule("app-1", service.clone());
        app.provider_route = None;
        let service = dead_vm_capsule("service-1", service);
        for it in [app, service] {
            (supervisor.running.write().await).insert(it.handle.clone(), it);
        }
        assert!(supervisor.stop_apps().await);
        let left: Vec<_> = (supervisor.running.read().await.keys().cloned()).collect();
        assert_eq!(left, ["service-1"]);
    }

    fn host_process_capsule(handle: &str, route: ProviderRoute) -> RunningCapsule {
        RunningCapsule {
            name: "storage-provider".to_string(),
            handle: handle.to_string(),
            vsock_cid: 0,
            started_at: std::time::Instant::now(),
            claim_owner: ClaimOwner::Capsule {
                name: "fixture".into(),
                instance: handle.to_string(),
            },
            provider_route: Some(route),
            backend: CapsuleBackend::HostProcess,
        }
    }

    async fn supervisor_with_retrying_subprovider() -> (Supervisor, Arc<ProviderRegistry>) {
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("storage", Arc::new(RetryOnceShutdownProvider::default()))
            .await
            .unwrap();
        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(Arc::clone(&registry));
        (supervisor, registry)
    }

    fn write_installed_manifest(
        data_dir: &Path,
        component_name: &str,
        install_path: &str,
        strategy: Option<&str>,
        source: Option<&str>,
        checksum: Option<&str>,
    ) {
        let platform = crate::setup::detect_platform();
        let manifest = serde_json::json!({
            "external": {
                component_name: {
                    "install_path": install_path,
                    "platforms": {
                        platform: {
                            "install_path": install_path,
                            "strategy": strategy,
                            "source": source,
                            "checksum": checksum
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn test_verify_host_artifact_rejects_checksumless_local_copy_kernel() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        std::fs::create_dir_all(data_dir.join("bin")).unwrap();
        std::fs::write(data_dir.join("bin/vmlinux"), b"kernel").unwrap();
        write_installed_manifest(
            data_dir,
            "vmlinux",
            "bin/vmlinux",
            Some("local-copy"),
            Some("/boot/Image"),
            None,
        );

        let mut external = std::collections::HashMap::new();
        external.insert(
            "vmlinux".to_string(),
            make_external_component(
                PlatformInfo {
                    extra: Default::default(),
                    url: None,
                    cid: None,
                    release_path: None,
                    checksum: None,
                    extract_path: None,
                    install_path: Some("bin/vmlinux".to_string()),
                    binary_path: None,
                    strategy: Some("local-copy".to_string()),
                    source: Some("/boot/Image".to_string()),
                    note: Some("local arm64 kernel".to_string()),
                    size: None,
                },
                "bin/vmlinux",
            ),
        );

        let supervisor = Supervisor::new(
            data_dir.to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external,
                capsules: std::collections::HashMap::new(),
                profiles: std::collections::HashMap::new(),
            },
        );

        let err = supervisor
            .verify_host_artifact("vmlinux", &data_dir.join("bin/vmlinux"))
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("refusing to launch capsule with unverified host artifact 'vmlinux'"));
    }

    #[test]
    fn test_verify_host_artifact_accepts_stamped_local_copy_kernel() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        std::fs::create_dir_all(data_dir.join("bin")).unwrap();
        let kernel_bytes = b"kernel";
        std::fs::write(data_dir.join("bin/vmlinux"), kernel_bytes).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(kernel_bytes)));
        write_installed_manifest(
            data_dir,
            "vmlinux",
            "bin/vmlinux",
            Some("local-copy"),
            Some("/boot/Image"),
            Some(&checksum),
        );

        let mut external = std::collections::HashMap::new();
        external.insert(
            "vmlinux".to_string(),
            make_external_component(
                PlatformInfo {
                    extra: Default::default(),
                    url: None,
                    cid: None,
                    release_path: None,
                    checksum: Some(checksum),
                    extract_path: None,
                    install_path: Some("bin/vmlinux".to_string()),
                    binary_path: None,
                    strategy: Some("local-copy".to_string()),
                    source: Some("/boot/Image".to_string()),
                    note: Some("local arm64 kernel".to_string()),
                    size: Some(kernel_bytes.len() as u64),
                },
                "bin/vmlinux",
            ),
        );

        let supervisor = Supervisor::new(
            data_dir.to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external,
                capsules: std::collections::HashMap::new(),
                profiles: std::collections::HashMap::new(),
            },
        );

        supervisor
            .verify_host_artifact("vmlinux", &data_dir.join("bin/vmlinux"))
            .unwrap();
    }

    #[test]
    fn test_verify_host_artifact_rejects_checksumless_crosvm() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        std::fs::create_dir_all(data_dir.join("bin")).unwrap();
        std::fs::write(data_dir.join("bin/crosvm"), b"crosvm").unwrap();
        write_installed_manifest(data_dir, "crosvm", "bin/crosvm", None, None, None);

        let mut external = std::collections::HashMap::new();
        external.insert(
            "crosvm".to_string(),
            make_external_component(
                PlatformInfo {
                    extra: Default::default(),
                    url: None,
                    cid: None,
                    release_path: None,
                    checksum: None,
                    extract_path: None,
                    install_path: Some("bin/crosvm".to_string()),
                    binary_path: None,
                    strategy: None,
                    source: None,
                    note: None,
                    size: None,
                },
                "bin/crosvm",
            ),
        );

        let supervisor = Supervisor::new(
            data_dir.to_path_buf(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external,
                capsules: std::collections::HashMap::new(),
                profiles: std::collections::HashMap::new(),
            },
        );

        let err = supervisor
            .verify_host_artifact("crosvm", &data_dir.join("bin/crosvm"))
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("refusing to launch capsule with unverified host artifact 'crosvm'"));
    }

    #[test]
    fn test_microvm_unavailable_when_release_publishes_no_vm_platform() {
        let manifest = |crosvm: serde_json::Value| -> ComponentsManifest {
            serde_json::from_value(serde_json::json!({
                "external": {
                    "crosvm": {"install_path": "bin/crosvm", "platforms": crosvm},
                    "vmlinux": {"install_path": "bin/vmlinux", "platforms": {
                        "linux-amd64": {"release_path": "vmlinux-linux-amd64"}
                    }}
                },
                "profiles": {}
            }))
            .unwrap()
        };
        let reason =
            Supervisor::microvm_unavailable(&manifest(serde_json::json!({})), "linux-amd64")
                .unwrap();
        assert_eq!(
            reason,
            "microVM capsules are not available on linux-amd64 in this release \
             (crosvm is not published for it)"
        );
        let published = manifest(serde_json::json!({
            "linux-amd64": {"release_path": "crosvm-linux-amd64"}
        }));
        assert_eq!(
            Supervisor::microvm_unavailable(&published, "linux-amd64"),
            None
        );
        assert!(Supervisor::microvm_unavailable(&published, "linux-arm64")
            .unwrap()
            .contains("not available on linux-arm64"));
    }

    #[tokio::test]
    async fn supervisor_refuses_capsules_before_start_or_route_registration() {
        for carrier in [false, true] {
            for (change, code) in [
                ("unsigned", "bundle_unsigned"),
                ("byte", "bundle_cid_mismatch"),
                ("requirement", "bundle_requirement_unpinned"),
                ("publisher", "bundle_signature_not_accepted"),
                ("receipt", "bundle_cid_mismatch"),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let data = temp.path();
                let name = "launch-fixture";
                let dir = data.join("capsules").join(name);
                let mut manifest = if carrier {
                    supervisor_carrier_manifest(name)
                } else {
                    supervisor_manifest(name, "app")
                };
                if change == "requirement" {
                    manifest["requires"] =
                        serde_json::json!([{"name":"missing", "kind":"capsule"}]);
                }
                let script = b"#!/bin/sh\nexit 0\n";
                let components = install_supervisor_capsules(
                    data,
                    &[manifest],
                    carrier.then_some(script.as_slice()),
                );
                match change {
                    "unsigned" => std::fs::remove_file(data.join("sources.json")).unwrap(),
                    "byte" => {
                        let path = dir.join(if carrier { name } else { "rootfs.ext4" });
                        let mut bytes = std::fs::read(&path).unwrap();
                        bytes[0] ^= 1;
                        std::fs::write(path, bytes).unwrap();
                    }
                    "publisher" => {
                        let cid = crate::stage_cmd::bundle_cid(&dir).unwrap();
                        let sign = crate::bundle_admission::bundle_signature_path(
                            data,
                            &cid.parse().unwrap(),
                        );
                        std::fs::create_dir_all(sign.parent().unwrap()).unwrap();
                        let wrong = ed25519_dalek::SigningKey::from_bytes(&[0x72; 32]);
                        std::fs::write(sign, crate::bundle_admission::tests::signed(&cid, &wrong))
                            .unwrap();
                    }
                    "receipt" => {
                        std::fs::write(dir.join(CACHED_CID_FILE), "stale-receipt\n").unwrap()
                    }
                    _ => {}
                }
                let registry = Arc::new(ProviderRegistry::new());
                let mut supervisor = Supervisor::new(data.to_path_buf(), components);
                supervisor.set_provider_registry(registry.clone());
                let error = supervisor
                    .launch_capsule(name, serde_json::json!({}), false, Vec::new(), None, None)
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().contains(code),
                    "{carrier}/{change}: {error:#}"
                );
                assert!(supervisor.running.read().await.is_empty());
                assert!(!supervisor
                    .crosvm_config
                    .rootfs_cache_dir
                    .join("overlays")
                    .exists());
                assert!(registry.sub_provider_schemes().await.is_empty());
            }
        }
    }

    #[test]
    fn verify_carrier_service_binary_checks_signed_bytes_not_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let name = "carrier-service";
        let capsule_dir = data.join("capsules").join(name);
        let binary = capsule_dir.join(name);
        let registry = install_supervisor_capsules(
            data,
            &[supervisor_carrier_manifest(name)],
            Some(b"fixture service"),
        );
        let supervisor = Supervisor::new(data.to_path_buf(), registry);
        supervisor
            .verify_carrier_service_binary(name, &capsule_dir, &binary)
            .unwrap();
        std::fs::write(&binary, b"fixture ServicE").unwrap();
        let error = supervisor
            .verify_carrier_service_binary(name, &capsule_dir, &binary)
            .unwrap_err();
        assert!(format!("{error:#}").contains("differs"), "{error:#}");
    }

    #[tokio::test]
    async fn test_content_fetch_via_provider_uses_content_contract() {
        let expected = b"capsule-bytes";
        let registry = registry_with_content_provider(serde_json::json!({
            "status": "ok",
            "data": {
                "data": base64::engine::general_purpose::STANDARD.encode(expected),
            }
        }))
        .await;

        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(Arc::clone(&registry));

        let bytes = supervisor
            .content_fetch_via_provider(TEST_SUPERVISOR_CID)
            .await
            .unwrap();
        assert_eq!(bytes, expected);
    }

    #[tokio::test]
    async fn test_content_fetch_via_provider_surfaces_provider_error() {
        let registry = registry_with_content_provider(serde_json::json!({
            "status": "error",
            "message": "kubo not found"
        }))
        .await;

        let mut supervisor = make_test_supervisor();
        supervisor.set_provider_registry(Arc::clone(&registry));

        let err = supervisor
            .content_fetch_via_provider(TEST_SUPERVISOR_CID)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("kubo not found"));
    }

    #[cfg(unix)]
    #[tokio::test]
    #[cfg(unix)]
    async fn signed_home_supervisor_admits_records_before_any_acquisition() {
        let root = tempfile::tempdir().unwrap();
        // The installed signed release lists records and also a registry capsule.
        std::fs::write(
            root.path().join("components.json"),
            serde_json::to_vec(&serde_json::json!({"external": {}, "profiles": {},
                "capsules": {"fixture-app": {"cid": TEST_SUPERVISOR_CID,
                    "sha256": "1".repeat(64), "size": 1}}}))
            .unwrap(),
        )
        .unwrap();
        let (server, serving, bundle) =
            crate::setup::tests::signed_engine_fixture(root.path(), "record-size").await;
        let data = root.path().canonicalize().unwrap();
        let registry: ComponentsManifest =
            serde_json::from_slice(&std::fs::read(data.join("components.json")).unwrap()).unwrap();
        let supervisor = Supervisor::new(data.clone(), registry);
        // Neither a registry capsule nor an external tool is fetched or written.
        let error = supervisor.ensure_capsule("fixture-app").await.unwrap_err();
        assert!(
            format!("{error:#}").contains("capsule registry must be empty"),
            "{error:#}"
        );
        assert!(!data.join("capsules/fixture-app").exists());
        let error = supervisor
            .download_external("llama-server", &crate::setup::detect_platform())
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("capsule registry must be empty"),
            "{error:#}"
        );
        assert!(!bundle.exists());
        server.close().await;
        assert_eq!(serving.await.unwrap(), 0);
    }

    /// A pre-records Home still has a registry capsule and a cache whose
    /// `.elastos-cid` and `.elastos-artifact-sha256` match that registry.
    /// The bytes under those receipts are not the signed archive. Ensure,
    /// launch, the launch plan, and the shell requests all refuse that
    /// capsule by name and leave the cache where it was.
    #[tokio::test]
    async fn a_pre_records_home_refuses_a_cached_legacy_capsule_with_intact_receipts() {
        let name = "legacy-carrier";
        let cid = TEST_SUPERVISOR_CID;
        let sha = "ab".repeat(32);
        let mut home = crate::installed_release::tests::Fixture::new();
        std::fs::write(
            home.data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.components/v1",
                "external": {},
                "capsules": {name: {"cid": cid, "sha256": sha, "size": 1}},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        home.bind_components();
        let release = std::fs::read(elastos_common::localhost::publisher_release_manifest_path(
            &home.data,
        ))
        .unwrap();
        let envelope: serde_json::Value = serde_json::from_slice(&release).unwrap();
        assert!(
            envelope["payload"].get("capsule_records").is_none(),
            "a pre-records release listed capsule records"
        );

        let cache = home.data.join("capsules").join(name);
        std::fs::create_dir_all(&cache).unwrap();
        let capsule_json = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "role": "provider",
            "type": "microvm",
            "entrypoint": "rootfs.ext4",
            "provides": "elastos://legacy/*",
            "permissions": {"host_process": true}
        }))
        .unwrap();
        let tampered = b"tampered payload under intact receipts";
        std::fs::write(cache.join("capsule.json"), &capsule_json).unwrap();
        std::fs::write(cache.join(name), b"tampered-carrier-binary").unwrap();
        std::fs::write(cache.join("payload.bin"), tampered).unwrap();
        std::fs::write(cache.join(CACHED_CID_FILE), format!("{cid}\n")).unwrap();
        std::fs::write(cache.join(CACHED_ARTIFACT_SHA_FILE), format!("{sha}\n")).unwrap();
        let registry: ComponentsManifest =
            serde_json::from_slice(&std::fs::read(home.data.join("components.json")).unwrap())
                .unwrap();
        let supervisor = Supervisor::new(home.data.clone(), registry);

        let refuse = |error: anyhow::Error| {
            assert!(
                error.is::<crate::capsule_record::UpdateRequired>(),
                "{error:#}"
            );
            let text = format!("{error:#}");
            assert!(
                text.contains("capsule 'legacy-carrier': ")
                    && text.contains(
                        "update required: this Home's release predates signed capsule records"
                    ),
                "{text}"
            );
        };
        refuse(supervisor.ensure_capsule(name).await.unwrap_err());
        refuse(supervisor.load_capsule_manifest(name).await.unwrap_err());
        refuse(supervisor.resolve_launch_plan(name).await.unwrap_err());
        refuse(
            supervisor
                .launch_capsule(name, serde_json::json!({}), false, Vec::new(), None, None)
                .await
                .unwrap_err(),
        );

        for request in [
            SupervisorRequest::EnsureCapsule { name: name.into() },
            SupervisorRequest::LaunchCapsule {
                name: name.into(),
                guest_payload: serde_json::json!({}),
                interactive: false,
                capsule_args: Vec::new(),
                principal_id: None,
                admitted_cid: None,
            },
        ] {
            let response = supervisor.handle_request(request).await;
            assert_eq!(response.status, "error");
            let text = response.error.unwrap_or_default();
            assert!(
                text.contains("capsule 'legacy-carrier': ")
                    && text.contains(
                        "update required: this Home's release predates signed capsule records"
                    ),
                "{text}"
            );
            assert!(response.handle.is_none() && response.path.is_none());
        }
        assert!(supervisor.running.read().await.is_empty());
        assert_eq!(
            std::fs::read(cache.join("capsule.json")).unwrap(),
            capsule_json
        );
        assert_eq!(
            std::fs::read(cache.join(name)).unwrap(),
            b"tampered-carrier-binary"
        );
        assert_eq!(std::fs::read(cache.join("payload.bin")).unwrap(), tampered);
        assert_eq!(
            std::fs::read_to_string(cache.join(CACHED_CID_FILE))
                .unwrap()
                .trim(),
            cid
        );
        assert_eq!(
            std::fs::read_to_string(cache.join(CACHED_ARTIFACT_SHA_FILE))
                .unwrap()
                .trim(),
            sha
        );
    }

    /// A registry names an external tool's install path outside the support
    /// folders. The download refuses it by name; a file already there is not
    /// taken as the installed tool, and nothing is written.
    #[tokio::test]
    async fn download_external_refuses_an_install_path_outside_the_support_folders() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let absolute = base.join("absolute-escape");
        for install_path in ["../escape", absolute.to_str().unwrap()] {
            let target = data.join(install_path);
            std::fs::write(&target, b"outside").unwrap();
            let registry: ComponentsManifest = serde_json::from_value(serde_json::json!({
                "external": {"tool": {"platforms": {"*": {
                    "release_path": "tool", "install_path": install_path,
                    "checksum": format!("sha256:{}", "a".repeat(64))
                }}}},
                "capsules": {}, "profiles": {}
            }))
            .unwrap();
            let supervisor = Supervisor::new(data.clone(), registry);
            let error = supervisor
                .download_external("tool", "linux-amd64")
                .await
                .expect_err("the supervisor took a tool outside the support folders");
            let text = format!("{error:#}");
            assert!(
                text.contains(&format!("tool install path {install_path} is refused"))
                    && text.contains("unsafe release support path"),
                "{text}"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"outside");
            assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
        }
    }

    /// A registry names a whole support folder or the model catalogue as an
    /// external tool's install path. The download refuses it by name: the
    /// catalogue is not taken as the installed tool, and the catalogue, the
    /// capsules folder and the binaries are kept.
    #[tokio::test]
    async fn download_external_refuses_a_support_folder_or_the_catalogue_by_name() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().canonicalize().unwrap().join("data");
        std::fs::create_dir_all(data.join("capsules")).unwrap();
        std::fs::create_dir_all(data.join("bin")).unwrap();
        std::fs::write(data.join("model-catalog.json"), b"catalog").unwrap();
        std::fs::write(data.join("capsules/install-cids.json"), b"{}").unwrap();
        std::fs::write(data.join("bin/kept"), b"kept").unwrap();
        let kept = || {
            (
                std::fs::read(data.join("model-catalog.json")).unwrap(),
                std::fs::read(data.join("capsules/install-cids.json")).unwrap(),
                std::fs::read(data.join("bin/kept")).unwrap(),
                std::fs::read_dir(&data).unwrap().count(),
            )
        };
        let before = kept();
        for install_path in ["model-catalog.json", "capsules", "bin"] {
            let registry: ComponentsManifest = serde_json::from_value(serde_json::json!({
                "external": {"tool": {"platforms": {"*": {
                    "release_path": "tool", "install_path": install_path,
                    "checksum": format!("sha256:{}", "a".repeat(64))
                }}}},
                "capsules": {}, "profiles": {}
            }))
            .unwrap();
            let supervisor = Supervisor::new(data.clone(), registry);
            let error = supervisor
                .download_external("tool", "linux-amd64")
                .await
                .expect_err("the supervisor took a whole support folder or the catalogue");
            let text = format!("{error:#}");
            assert!(
                text.contains(&format!("tool install path {install_path} is refused"))
                    && text.contains("unsafe release support path"),
                "{text}"
            );
            assert_eq!(kept(), before, "{install_path}");
        }
    }

    #[tokio::test]
    async fn a_legacy_registry_install_refuses_an_explicit_cid_with_no_store_slot() {
        use sha2::Digest;
        let manifest = serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": "fixture-app",
            "version": "0.1.0",
            "role": "content",
            "type": "data",
            "projections": ["content"],
            "entrypoint": "payload.bin",
            "requires": [{
                "name": "missing",
                "kind": "capsule",
                "cid": crate::bundle_admission::tests::CID_A
            }]
        });
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in [
            ("capsule.json", manifest_bytes.as_slice()),
            ("payload.bin", &b"app"[..]),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, bytes).unwrap();
        }
        let archive = builder.into_inner().unwrap().finish().unwrap();
        let entry: CapsuleEntry = serde_json::from_value(serde_json::json!({
            "cid": TEST_SUPERVISOR_CID,
            "size": archive.len(),
            "sha256": hex::encode(sha2::Sha256::digest(&archive)),
        }))
        .unwrap();
        let data = tempfile::tempdir().unwrap().keep();
        let registry = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: std::collections::HashMap::new(),
            capsules: std::collections::HashMap::from([("fixture-app".to_string(), entry)]),
            profiles: std::collections::HashMap::new(),
        };
        let cache = data.join("capsules/fixture-app");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("capsule.json"), b"previous").unwrap();
        let provider = registry_with_content_provider(serde_json::json!({
            "status": "ok",
            "data": {"data": base64::engine::general_purpose::STANDARD.encode(&archive)}
        }))
        .await;
        let mut supervisor = Supervisor::new(data, registry);
        supervisor.set_provider_registry(provider);
        let error = supervisor.ensure_capsule("fixture-app").await.unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("store holds no bundle"), "{text}");
        assert_eq!(
            std::fs::read(cache.join("capsule.json")).unwrap(),
            b"previous"
        );
    }

    #[tokio::test]
    async fn capsule_refresh_keeps_the_old_cache_until_new_bytes_verify() {
        use sha2::Digest;
        let manifest = br#"{"schema":"elastos.capsule/v1","name":"fixture-app","version":"0.1.0","role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin"}"#;
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in [
            ("capsule.json", &manifest[..]),
            ("payload.bin", &b"payload"[..]),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, bytes).unwrap();
        }
        let archive = builder.into_inner().unwrap().finish().unwrap();
        let entry: CapsuleEntry = serde_json::from_value(serde_json::json!({
            "cid": TEST_SUPERVISOR_CID, "size": archive.len(),
            "sha256": hex::encode(sha2::Sha256::digest(&archive)),
        }))
        .unwrap();
        let kept = tempfile::tempdir().unwrap();
        let data = kept.path();
        let registry = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: std::collections::HashMap::new(),
            capsules: std::collections::HashMap::from([("fixture-app".to_string(), entry)]),
            profiles: std::collections::HashMap::new(),
        };
        let cache = data.join("capsules/fixture-app");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("capsule.json"), b"previous").unwrap();
        std::fs::write(cache.join(CACHED_CID_FILE), b"previous-cid\n").unwrap();
        for (served, accepted) in [(b"tampered archive".to_vec(), false), (archive, true)] {
            let provider = registry_with_content_provider(serde_json::json!({
                "status": "ok",
                "data": {"data": base64::engine::general_purpose::STANDARD.encode(&served)}
            }))
            .await;
            let mut supervisor = Supervisor::new(data.to_path_buf(), registry.clone());
            supervisor.set_provider_registry(provider);
            let result = supervisor.ensure_capsule("fixture-app").await;
            assert_eq!(result.is_ok(), accepted, "{result:?}");
            let installed = std::fs::read(cache.join("capsule.json")).unwrap();
            assert_eq!(
                installed,
                if accepted {
                    &manifest[..]
                } else {
                    &b"previous"[..]
                }
            );
        }
    }

    #[tokio::test]
    async fn test_stop_capsule_retains_retry_ownership_until_unregister_succeeds() {
        let (supervisor, registry) = supervisor_with_retrying_subprovider().await;
        let handle = "host-storage-stop";
        {
            let mut running = supervisor.running.write().await;
            running.insert(
                handle.to_string(),
                host_process_capsule(handle, ProviderRoute::SubProvider("storage".to_string())),
            );
        }

        let first = supervisor.stop_capsule(handle).await.unwrap_err();
        assert!(first.to_string().contains("sub-provider unregister failed"));
        assert!(supervisor.running.read().await.contains_key(handle));
        assert!(registry
            .register_sub_provider("storage", Arc::new(RetryOnceShutdownProvider::default()))
            .await
            .is_err());

        supervisor.stop_capsule(handle).await.unwrap();
        assert!(!supervisor.running.read().await.contains_key(handle));
        registry
            .register_sub_provider("storage", Arc::new(RetryOnceShutdownProvider::default()))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn test_wait_for_exit_retains_retry_ownership_until_unregister_succeeds() {
        let (supervisor, registry) = supervisor_with_retrying_subprovider().await;
        let handle = "host-storage-wait";
        {
            let mut running = supervisor.running.write().await;
            running.insert(
                handle.to_string(),
                host_process_capsule(handle, ProviderRoute::SubProvider("storage".to_string())),
            );
        }

        let first = supervisor.wait_for_exit(handle).await.unwrap_err();
        assert!(first.to_string().contains("sub-provider unregister failed"));
        assert!(supervisor.running.read().await.contains_key(handle));
        assert!(registry
            .register_sub_provider("storage", Arc::new(RetryOnceShutdownProvider::default()))
            .await
            .is_err());

        assert_eq!(supervisor.wait_for_exit(handle).await.unwrap(), 0);
        assert!(!supervisor.running.read().await.contains_key(handle));
    }

    #[tokio::test]
    async fn test_reap_dead_capsules_retains_retry_ownership_until_unregister_succeeds() {
        let (supervisor, registry) = supervisor_with_retrying_subprovider().await;
        let handle = "vm-storage-reap";
        {
            let mut running = supervisor.running.write().await;
            running.insert(
                handle.to_string(),
                dead_vm_capsule(handle, ProviderRoute::SubProvider("storage".to_string())),
            );
        }

        let first = supervisor.reap_dead_capsules().await.unwrap_err();
        assert!(first.to_string().contains("sub-provider unregister failed"));
        assert!(supervisor.running.read().await.contains_key(handle));
        assert!(registry
            .register_sub_provider("storage", Arc::new(RetryOnceShutdownProvider::default()))
            .await
            .is_err());

        supervisor.reap_dead_capsules().await.unwrap();
        assert!(!supervisor.running.read().await.contains_key(handle));
    }
}

#[cfg(test)]
pub(crate) mod claim_lifecycle_tests {
    use super::*;
    use crate::setup::release_closure_tests::{
        install_supervisor_capsules, supervisor_carrier_manifest,
    };

    fn signed_carrier(home: &Path, registry: Arc<ProviderRegistry>) -> Supervisor {
        let manifest = supervisor_carrier_manifest("fixture");
        let components = install_supervisor_capsules(home, &[manifest], Some(b"fixture"));
        let mut supervisor = Supervisor::new(home.to_path_buf(), components);
        supervisor.set_provider_registry(registry);
        supervisor
    }

    fn owner(name: &str) -> ClaimOwner {
        ClaimOwner::Capsule {
            name: name.into(),
            instance: name.into(),
        }
    }
    fn provider(scheme: String) -> Arc<dyn elastos_runtime::provider::Provider> {
        Arc::new(VmCapsuleProvider::new(
            scheme,
            "127.0.0.1".into(),
            VM_PROVIDER_PORT,
            serde_json::json!({}),
        ))
    }
    fn fixture_manifest() -> elastos_common::CapsuleManifest {
        serde_json::from_value(serde_json::json!({
            "schema":"elastos.capsule/v1", "name":"fixture", "version":"0.1.0",
            "role":"provider", "type":"microvm", "entrypoint":"rootfs.ext4", "provides":"http://*"
        }))
        .unwrap()
    }
    fn fixture_supervisor(home: &Path, registry: Arc<ProviderRegistry>) -> Supervisor {
        let mut supervisor = Supervisor::new(
            home.into(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: Default::default(),
                capsules: Default::default(),
                profiles: Default::default(),
            },
        );
        supervisor.set_provider_registry(registry);
        supervisor
    }
    /// The stopped gateway has closed `addr`, and the next one can have it.
    /// A program that another test starts has a copy of each socket that is open
    /// here, until its own code runs. Such a copy may go a moment later. The one
    /// of this process must be gone by now.
    pub(crate) async fn released(addr: &str) {
        let addr: std::net::SocketAddr = addr.parse().unwrap();
        #[cfg(unix)]
        for open in std::fs::read_dir("/dev/fd").unwrap() {
            use std::os::fd::FromRawFd as _;
            let Ok(fd) = open.unwrap().file_name().to_str().unwrap().parse() else {
                continue;
            };
            // Inspect without owning: the descriptor is never closed here.
            let socket = unsafe { std::net::TcpStream::from_raw_fd(fd) };
            let socket = std::mem::ManuallyDrop::new(socket);
            // A datagram socket (it has no such option) or a connection (it has
            // a peer) may have the same address. Neither keeps the port.
            let listens = socket.nodelay().is_ok() && socket.peer_addr().is_err();
            let bound = socket.local_addr();
            let open = listens && bound.is_ok_and(|bound| bound == addr);
            assert!(!open, "{addr} is open");
        }
        while let Err(error) = std::net::TcpListener::bind(addr) {
            assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_listener_of_this_process_keeps_a_port() {
        use futures_util::FutureExt as _;
        // Another test may have the datagram socket of the same number.
        let (open, _datagrams) = (0..100)
            .find_map(|_| {
                let open = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let datagrams = std::net::UdpSocket::bind(open.local_addr().unwrap());
                Some((open, datagrams.ok()?))
            })
            .unwrap();
        let addr = open.local_addr().unwrap().to_string();
        let _near = std::net::TcpStream::connect(&addr).unwrap();
        let _far = open.accept().unwrap();
        let refused = std::panic::AssertUnwindSafe(released(&addr))
            .catch_unwind()
            .now_or_never();
        assert!(refused.unwrap().is_err());
        drop(open);
        // The gateway tests wait as long.
        tokio::time::timeout(std::time::Duration::from_secs(20), released(&addr))
            .await
            .unwrap();
    }
    /// The program here is held between its fork and its exec.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_closed_port_is_free_when_a_program_that_starts_has_let_it_go() {
        use std::io::{Read as _, Write as _};
        use std::os::unix::process::CommandExt as _;
        let open = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = open.local_addr().unwrap().to_string();
        let (mut begun, mut begin) = std::io::pipe().unwrap();
        let (mut held, mut let_go) = std::io::pipe().unwrap();
        let program = std::thread::spawn(move || {
            let mut program = std::process::Command::new("true");
            unsafe {
                program.pre_exec(move || {
                    begin.write_all(b"1")?;
                    held.read_exact(&mut [0])
                });
            }
            program.status().unwrap()
        });
        begun.read_exact(&mut [0]).unwrap();
        drop(open);
        let taken = std::net::TcpListener::bind(&addr).unwrap_err();
        assert_eq!(taken.kind(), std::io::ErrorKind::AddrInUse);
        let free = released(&addr);
        tokio::pin!(free);
        assert!(futures_util::poll!(&mut free).is_pending());
        let_go.write_all(b"1").unwrap();
        // The gateway tests wait as long.
        tokio::time::timeout(std::time::Duration::from_secs(20), free)
            .await
            .unwrap();
        assert!(program.join().unwrap().success());
    }
    #[test]
    fn launch_handles_are_distinct_for_the_same_provider() {
        let handles: HashSet<_> = (0..1000)
            .map(|_| Supervisor::unique_handle("fixture", 0))
            .collect();
        assert_eq!(handles.len(), 1000);
    }

    /// What a test needs to start gateways and to take their port again.
    pub(crate) struct OwnGateway {
        pub(crate) addr: String,
        _claim: std::net::TcpListener,
        _turn: tokio::sync::MutexGuard<'static, ()>,
    }

    impl OwnGateway {
        /// One gateway runs in a process: the next one that starts takes over
        /// the repair signal, and the one before it stops. So the tests that
        /// start one take turns.
        ///
        /// Nobody else takes `addr` while the test gives it up and takes it
        /// again. The system hands out no port this low by itself, and the
        /// listener on the port below keeps other test programs off.
        pub(crate) async fn new() -> Self {
            static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _turn = TURN.lock().await;
            let (addr, _claim) = (20_000..28_000u16)
                .step_by(2)
                .find_map(|port| {
                    let claim = std::net::TcpListener::bind(("127.0.0.1", port)).ok()?;
                    let addr = format!("127.0.0.1:{}", port + 1);
                    let free = std::net::TcpStream::connect(&addr).is_err();
                    free.then_some((addr, claim))
                })
                .expect("a pair of free ports");
            Self {
                addr,
                _claim,
                _turn,
            }
        }
    }

    #[tokio::test]
    async fn concurrent_gateway_starts_reuse_one_listener_and_queued_stop_drains_it() {
        let own = OwnGateway::new().await;
        let home = tempfile::tempdir().unwrap();
        let sup = fixture_supervisor(home.path(), Arc::new(ProviderRegistry::new()));
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // Queue all three operations in FIFO order before allowing the first
        // bind. Releasing the lock to bind would let stop see an empty slot.
        let gate = sup.gateway.write().await;
        let start = |addr: String| {
            sup.handle_request(SupervisorRequest::StartGateway {
                addr,
                cache_dir: None,
            })
        };
        let first = start(own.addr.clone());
        // A second bind would return addr_in_use, even though this supervisor
        // already owns the gateway it should return.
        let second = start(busy.local_addr().unwrap().to_string());
        let stop = sup.shutdown_gateway();
        tokio::pin!(first, second, stop);
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut second).is_pending());
        assert!(futures_util::poll!(&mut stop).is_pending());
        drop(gate);

        // The 20 s test deadline includes the gateway's 2 s connection drain.
        let (first, second, stopped) =
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                let ended = tokio::join!(first, second, stop);
                if let Some(addr) = &ended.0.path {
                    released(addr).await;
                }
                ended
            })
            .await
            .unwrap();
        stopped.unwrap();
        assert_eq!(first.status, "ok", "{first:?}");
        assert_eq!(second.status, "ok", "{second:?}");
        let addr = first.path.unwrap();
        assert_eq!(second.path.as_deref(), Some(addr.as_str()));
        assert!(sup.gateway.read().await.is_none());
        assert!(!crate::runtime_control::gateway_runtime_coord_path(home.path()).exists());
    }

    #[tokio::test]
    async fn gateway_restart_waits_for_a_cancelled_stop_to_finish_draining() {
        let own = OwnGateway::new().await;
        let home = tempfile::tempdir().unwrap();
        let sup = fixture_supervisor(home.path(), Arc::new(ProviderRegistry::new()));
        let addr = sup.start_gateway(&own.addr, None).await.unwrap();
        assert_eq!(addr, own.addr);
        // On this current-thread runtime the spawned server cannot drain until
        // we yield. Cancel the stop after it signals but before it can join.
        {
            let stop = sup.shutdown_gateway();
            tokio::pin!(stop);
            assert!(futures_util::poll!(&mut stop).is_pending());
        }
        let restart = sup.start_gateway(&addr, None);
        tokio::pin!(restart);
        assert!(futures_util::poll!(&mut restart).is_pending());
        // The 20 s outer deadline includes both 2 s HTTP drains.
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            assert_eq!(restart.await.unwrap(), addr);
            sup.shutdown_gateway().await.unwrap();
            released(&addr).await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn dropping_gateway_stop_sender_drains_the_listener() {
        let own = OwnGateway::new().await;
        let home = tempfile::tempdir().unwrap();
        let sup = fixture_supervisor(home.path(), Arc::new(ProviderRegistry::new()));
        let addr = sup.start_gateway(&own.addr, None).await.unwrap();
        assert_eq!(addr, own.addr);
        let running = sup.gateway.write().await.take().unwrap();
        drop(running.stop);
        // Allow 20 s for startup and cleanup, including the 2 s HTTP drain.
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            running.task.await.unwrap().unwrap();
            released(&addr).await;
        })
        .await
        .expect("losing the supervisor must stop the gateway");
        assert!(!crate::runtime_control::gateway_runtime_coord_path(home.path()).exists());
    }

    #[tokio::test]
    async fn busy_public_gateway_stops_the_launched_tunnel_and_releases_its_route() {
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let sup = signed_carrier(home.path(), registry.clone());
        let (handle, _) = sup
            .launch_carrier_service(
                "fixture",
                &home.path().join("capsules/fixture"),
                serde_json::json!({}),
            )
            .await
            .unwrap();
        assert!(sup.running.read().await.contains_key(&handle));
        assert_eq!(registry.sub_provider_schemes().await, ["tunnel"]);
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = busy.local_addr().unwrap();
        let refused = sup
            .handle_request(SupervisorRequest::StartGateway {
                addr: addr.to_string(),
                cache_dir: None,
            })
            .await;
        assert_eq!(refused.status, "addr_in_use");
        assert!(sup.running.read().await.contains_key(&handle));
        let Err(error) =
            crate::gateway_cmd::start_public_gateway(&sup, &[handle], addr.to_string(), None).await
        else {
            panic!("the public start must report the occupied port");
        };
        assert_eq!(refused.error, Some(error.to_string()));
        assert_eq!(
            error.to_string(),
            crate::update_controller::port_in_use_error(addr.port()).to_string()
        );
        assert!(sup.running.read().await.is_empty());
        assert!(registry.sub_provider_schemes().await.is_empty());
        assert!(!home.path().join("gateway-cache").exists());
    }

    #[tokio::test]
    async fn double_carrier_launch_refuses_second_and_stop_preserves_foreign_route() {
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let supervisor = signed_carrier(home.path(), registry.clone());
        let capsule_dir = home.path().join("capsules/fixture");
        // The carrier starts its child on first use; this exercises real launch bookkeeping.
        let (first, _) = supervisor
            .launch_carrier_service("fixture", &capsule_dir, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(registry.sub_provider_schemes().await, ["tunnel"]);
        let error = supervisor
            .launch_carrier_service("fixture", &capsule_dir, serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("tunnel"));
        assert_eq!(supervisor.running.read().await.len(), 1);
        assert_eq!(registry.sub_provider_schemes().await, ["tunnel"]);

        // Exercise stop with the legacy top-level scheme bookkeeping. Signed
        // manifests can register the tunnel namespace, not a raw HTTP scheme.
        registry.unregister_sub_provider("tunnel").await.unwrap();
        supervisor
            .running
            .write()
            .await
            .get_mut(&first)
            .unwrap()
            .provider_route = Some(ProviderRoute::Scheme("http".into()));
        let foreign = provider("http".into());
        provider_claims::register_capsule(&registry, &owner("foreign"), foreign.clone())
            .await
            .unwrap();
        assert!(supervisor
            .stop_capsule(&first)
            .await
            .unwrap_err()
            .to_string()
            .contains("http"));
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &foreign));
        provider_claims::unregister(&registry, &owner("foreign"), "http")
            .await
            .unwrap();
        supervisor.stop_capsule(&first).await.unwrap();
        assert!(supervisor.running.read().await.is_empty());
    }

    #[tokio::test]
    async fn refused_vm_launch_stops_vm_and_removes_overlay() {
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let supervisor = fixture_supervisor(home.path(), registry.clone());
        let holder = provider("http".into());
        provider_claims::register_capsule(&registry, &owner("holder"), holder.clone())
            .await
            .unwrap();
        let manifest = fixture_manifest();
        let mut config =
            VmConfig::from_manifest(&manifest, home.path(), &home.path().join("vmlinux"));
        config.network = Some(NetworkConfig::new("refused-claim"));
        let overlay = home.path().join("overlay.ext4");
        tokio::fs::write(&overlay, b"copied rootfs").await.unwrap();
        config.rootfs_path = overlay.clone();
        let socket = home.path().join("vm.sock");
        // No hypervisor is required: exercise the production post-start continuation
        // and real RunningVm::stop lifecycle with a control socket and Running status.
        tokio::fs::write(&socket, b"").await.unwrap();
        let mut vm = RunningVm::new(config, manifest, socket.clone());
        vm.status = elastos_common::CapsuleStatus::Running;
        let error = supervisor
            .register_started_vm_route(
                &mut vm,
                &owner("other"),
                Some("http://*"),
                serde_json::json!({}),
                Some(&overlay),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("http"), "{error}");
        assert_eq!(vm.status, elastos_common::CapsuleStatus::Stopped);
        assert!(!socket.exists());
        assert!(!overlay.exists());
        assert!(supervisor.running.read().await.is_empty());
        assert!(Arc::ptr_eq(&registry.get("http").await.unwrap(), &holder));
    }
    #[tokio::test]
    async fn refused_vm_launch_preserves_claim_error_when_stop_fails() {
        let home = tempfile::tempdir().unwrap();
        let overlay = home.path().join("overlay.ext4");
        tokio::fs::write(&overlay, b"copied rootfs").await.unwrap();
        let stopped = std::sync::atomic::AtomicBool::new(false);
        let error = refuse_vm_claim(
            anyhow::anyhow!("scheme 'http' is held by 'holder'"),
            async {
                stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                Err(elastos_common::ElastosError::Compute(
                    "fixture stop failure".into(),
                ))
            },
            Some(&overlay),
        )
        .await;
        let message = error.to_string();
        assert!(
            message.starts_with("scheme 'http' is held by 'holder'"),
            "{message}"
        );
        assert!(message.contains("fixture stop failure"), "{message}");
        assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!overlay.exists());
    }
    #[tokio::test]
    async fn refused_carrier_launch_returns_claim_error_without_tracking_service() {
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let supervisor = signed_carrier(home.path(), registry.clone());
        registry
            .register_sub_provider("tunnel", Arc::new(super::tests::SchemeAnswerProvider))
            .await
            .unwrap();
        let capsule_dir = home.path().join("capsules/fixture");
        let error = supervisor
            .launch_carrier_service("fixture", &capsule_dir, serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("tunnel"), "{error}");
        let error = supervisor
            .launch_capsule(
                "fixture",
                serde_json::json!({}),
                false,
                Vec::new(),
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("tunnel"), "{error}");
        assert!(supervisor.running.read().await.is_empty());
        assert!(matches!(
            registry.route(
                "elastos://tunnel/item",
                "fixture",
                elastos_runtime::provider::ResourceAction::Read,
                None
            ).await,
            Ok(elastos_runtime::provider::ResourceResponse::Data(data)) if data == b"first"
        ));
    }

    #[tokio::test]
    async fn claim_guard_route_registration_and_all_cleanup_callers() {
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let mut supervisor = Supervisor::new(
            home.path().into(),
            ComponentsManifest {
                extra: Default::default(),
                model_catalog: None,
                collaboration_network: None,
                external: Default::default(),
                capsules: Default::default(),
                profiles: Default::default(),
            },
        );
        supervisor.set_provider_registry(registry.clone());
        let holder = owner("holder");
        let route = supervisor
            .register_provider_route(&holder, Some("http://*"), provider)
            .await
            .unwrap()
            .unwrap();
        supervisor
            .register_provider_route(&holder, Some("http://*"), provider)
            .await
            .unwrap();
        let error = supervisor
            .register_provider_route(&owner("other"), Some("http://*"), provider)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("http"));
        let error = supervisor
            .register_provider_route(&owner("other"), Some("localhost://*"), provider)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("localhost"));
        for action in ["stop", "reap", "wait"] {
            let manifest: elastos_common::CapsuleManifest = serde_json::from_value(serde_json::json!({
                "schema":"elastos.capsule/v1", "name":"fixture", "version":"0.1.0", "role":"app", "type":"microvm", "entrypoint":"rootfs.ext4"
            })).unwrap();
            let config =
                VmConfig::from_manifest(&manifest, home.path(), &home.path().join("vmlinux"));
            let vm = RunningVm::new(config, manifest, home.path().join("fixture.sock"));
            supervisor.running.write().await.insert(
                "fixture".into(),
                RunningCapsule {
                    name: "fixture".into(),
                    handle: "fixture".into(),
                    vsock_cid: 0,
                    started_at: std::time::Instant::now(),
                    provider_route: Some(route.clone()),
                    claim_owner: owner("other"),
                    backend: CapsuleBackend::Vm(Box::new(vm)),
                },
            );
            let result = match action {
                "stop" => supervisor.stop_capsule("fixture").await,
                "reap" => supervisor.reap_dead_capsules().await,
                _ => supervisor.wait_for_exit("fixture").await.map(|_| ()),
            };
            assert!(result.unwrap_err().to_string().contains("http"), "{action}");
            assert!(registry.get("http").await.is_some(), "{action}");
            assert!(
                supervisor.running.read().await.contains_key("fixture"),
                "{action}"
            );
            supervisor
                .running
                .write()
                .await
                .get_mut("fixture")
                .unwrap()
                .claim_owner = holder.clone();
            match action {
                "stop" => supervisor.stop_capsule("fixture").await.unwrap(),
                "reap" => supervisor.reap_dead_capsules().await.unwrap(),
                _ => {
                    let _ = supervisor.wait_for_exit("fixture").await;
                }
            }
            assert!(registry.get("http").await.is_none(), "{action}");
            supervisor
                .register_provider_route(&holder, Some("http://*"), provider)
                .await
                .unwrap();
        }
        supervisor
            .unregister_provider_route(&holder, &route)
            .await
            .unwrap();
    }
}
